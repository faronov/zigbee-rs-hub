//! NCP jobs: energy scans with a channel recommendation, active scans,
//! channel and TX power changes, NCP diagnostics and log, the network
//! map's topology job and the backup export, on the job threads.

use hub_coord::StackReport;

use super::*;

/// Centre frequency (MHz) of a 2.4 GHz Wi-Fi channel.
fn wifi_mhz(ch: u8) -> i32 {
    if ch == 14 { 2484 } else { 2407 + 5 * i32::from(ch) }
}

/// Centre frequency (MHz) of a Zigbee channel.
fn zigbee_mhz(ch: u8) -> i32 {
    2405 + 5 * (i32::from(ch) - 11)
}

/// Zigbee channel under a 20 MHz Wi-Fi channel (±11 MHz of its centre):
/// Wi-Fi 1 → 11–14, 6 → 16–19, 11 → 21–24.
pub fn wifi_overlap(zigbee: u8, wifi: u8) -> bool {
    (zigbee_mhz(zigbee) - wifi_mhz(wifi)).abs() < 12
}

/// Score per channel (lower is better) and the recommendation: energy,
/// plus a penalty under the hub's Wi-Fi channel and next to it, plus one
/// for 26 (lower power or unsupported on some devices); the Light Link
/// primaries 11/15/20/25 win ties.
pub fn recommend(scan: &[EnergyChannel], wifi: Option<u8>) -> (Option<u8>, Vec<(u8, bool, u32)>) {
    let scored: Vec<(u8, bool, u32)> = scan
        .iter()
        .map(|c| {
            let overlap = wifi.is_some_and(|w| wifi_overlap(c.channel, w));
            let near = wifi.is_some_and(|w| (zigbee_mhz(c.channel) - wifi_mhz(w)).abs() < 17);
            let mut score = u32::from(c.energy) * 4;
            if overlap {
                score += 1000;
            } else if near {
                score += 120;
            }
            if c.channel == 26 {
                score += 160;
            }
            if !matches!(c.channel, 11 | 15 | 20 | 25) {
                score += 30;
            }
            (c.channel, overlap, score)
        })
        .collect();
    let best = scored.iter().min_by_key(|(ch, _, s)| (*s, *ch)).map(|(ch, _, _)| *ch);
    (best, scored)
}

struct ScanReq {
    passes: Option<u8>,
    channels: Option<Vec<u8>>,
    duration_exp: Option<u8>,
    count: Option<u8>,
}

struct ChannelReq {
    channel: u8,
}

struct TxPowerReq {
    dbm: i8,
}

struct DiagReq {
    reset: bool,
    groups: Option<u8>,
}

/// `network/ncp_log`: `level` 0 off, 1 error … 5 trace (absent: read).
struct NcpLogReq {
    level: Option<u8>,
}

pub(super) struct TopologyReq {
    pub(super) refresh: bool,
    routes: bool,
}

impl ScanReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { channels: channels(v, "channels")?, duration_exp: num(v, "duration_exp")?, count: num(v, "count")?, passes: num(v, "passes")? })
    }
}

impl ChannelReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { channel: need(num(v, "channel")?, "channel")? })
    }
}

impl TxPowerReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { dbm: need(num(v, "dbm")?, "dbm")? })
    }
}

impl DiagReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { reset: flag(v, "reset", false)?, groups: num(v, "groups")? })
    }
}

impl NcpLogReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        let level = num(v, "level")?;
        if level.is_some_and(|l: u8| l > 5) {
            return Err(bad("level: 0 (off) … 5 (trace)"));
        }
        Ok(Self { level })
    }
}

fn ncp_log_json(l: &hub_coord::NcpLog) -> J {
    json!({"level": l.level, "forwarded": l.forwarded, "suppressed": l.suppressed, "dropped": l.dropped})
}

impl TopologyReq {
    pub(super) fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { refresh: flag(v, "refresh", true)?, routes: flag(v, "routes", true)? })
    }
}

pub(super) fn mask_of(channels: &[u8]) -> Result<u32, ApiError> {
    channels.iter().try_fold(0u32, |m, c| if (11..=26).contains(c) { Ok(m | 1 << c) } else { Err(bad(format!("channel {c} outside 11–26"))) })
}

/// The channel the network runs on now.
pub(super) fn current_channel(net: &dyn NetworkAdmin) -> Option<u8> {
    net.status().and_then(|s| s.network).map(|n| n.channel)
}

/// `(channel mask, duration_exp, passes)` of a scan request.
#[inline(never)]
fn scan_params(v: &J, max_exp: u8) -> Result<(u32, u8, u32), ApiError> {
    let q = ScanReq::from(v)?;
    let mask = q.channels.as_deref().map(mask_of).transpose()?.unwrap_or(0x07FF_F800);
    if mask == 0 {
        return Err(bad("no channels"));
    }
    Ok((mask, q.duration_exp.unwrap_or(3).min(max_exp), u32::from(q.passes.unwrap_or(q.count.unwrap_or(1)).clamp(1, 10))))
}

/// Radio time of one scan pass (spec 7.2: 15.36 ms × (2ⁿ + 1) per channel),
/// ×1.5 for the NCP interleaving it with the stack.
fn scan_estimate(mask: u32, duration_exp: u8) -> Duration {
    let per_us = 15_360 * ((1u64 << duration_exp.min(14)) + 1);
    Duration::from_micros(per_us * u64::from((mask & 0x07FF_F800).count_ones()) * 3 / 2 + 200_000)
}

/// The energy-scan result after `done` passes: average and peak energy per
/// channel, the recommendation on the averages.
#[allow(clippy::too_many_arguments)]
fn energy_result(
    agg: &[(u32, u8, i8); 16],
    mask: u32,
    done: u32,
    passes: u32,
    cancelled: bool,
    wifi: Option<u8>,
    current: Option<u8>,
    t: std::time::Instant,
) -> Result<String, ApiError> {
    let avg: Vec<EnergyChannel> = (11u8..=26)
        .filter(|c| mask & (1 << c) != 0)
        .map(|c| {
            let a = agg[usize::from(c - 11)];
            EnergyChannel { channel: c, max_rssi_dbm: a.2, energy: (a.0 / done.max(1)) as u8 }
        })
        .collect();
    let (best, scored) = recommend(&avg, wifi);
    let mut w = Jw::value(200 + 110 * avg.len())?;
    w.obj().key("passes").num(done).key("passes_requested").num(passes).key("cancelled").num(cancelled).key("channels").arr();
    for (c, (_, overlap, score)) in avg.iter().zip(&scored) {
        w.obj().key("channel").num(c.channel).key("energy").num(c.energy).key("energy_max").num(agg[usize::from(c.channel - 11)].1);
        w.key("max_rssi_dbm").num(c.max_rssi_dbm).key("wifi_overlap").num(overlap).key("score").num(score).end_obj();
    }
    w.end_arr();
    for (k, v) in [("current", current), ("wifi_channel", wifi), ("recommended", best)] {
        w.key(k);
        match v {
            Some(v) => w.num(v),
            None => w.null(),
        };
    }
    w.key("duration_ms").num(t.elapsed().as_millis() as u64).end_obj();
    w.finish_value()
}

/// The `network/diagnostics` result frame; `radio`: the remote radio's
/// link (its status, and for `errors` a connection that is down or garbage
/// on the stream).
fn diagnostics(d: &Diagnostics, stack: Option<StackReport>, radio: Option<(J, Option<String>)>, id: u64) -> Result<String, ApiError> {
    let mut w = Jw::result(id, 1350 + 75 * d.counters.len() + 50 * d.host_link.len())?;
    w.obj().key("ncp");
    match &d.status {
        Some(s) => {
            w.obj().key("network_state").num(s.network_state);
            for (k, v) in [("uptime_s", s.uptime_s), ("free_aps_slots", s.free_aps_slots.map(u32::from))] {
                w.key(k);
                match v {
                    Some(v) => w.num(v),
                    None => w.null(),
                };
            }
            w.key("host_absent_queue").num(s.host_absent_queue);
            w.key("dirty_writebacks").num(s.dirty_writebacks).key("restore_in_progress").num(s.restore_in_progress);
            for (on, k) in [
                (s.key_export_locked, "key_export_locked"),
                (s.paging_active, "paging_active"),
                (s.pta_coex, "pta_coex"),
                (s.gp_commissioning, "gp_commissioning"),
                (s.permit_join, "permit_join"),
            ] {
                w.key(k).num(on);
            }
            w.end_obj()
        }
        None => w.null(),
    };
    let mut hexid = String::new();
    w.key("counters").arr();
    for c in &d.counters {
        hexid.clear();
        let _ = std::fmt::Write::write_fmt(&mut hexid, format_args!("0x{:04X}", c.id));
        w.obj().key("id").str(&hexid).key("group").str(c.group);
        w.key("name").str(c.name.unwrap_or(&hexid)).key("value").num(c.value).end_obj();
    }
    w.end_arr().key("frame_counters");
    match &d.frame_counters {
        Some(f) => {
            w.obj().key("nwk").num(f.nwk).key("nwk_limit").num(f.nwk_limit).key("aps").num(f.aps);
            w.key("aps_limit").num(f.aps_limit).key("stride").num(f.stride).end_obj()
        }
        None => w.null(),
    };
    w.key("host_link").arr();
    for c in d.host_link.iter().filter(|c| c.value != 0) {
        w.obj().key("name").str(c.name.unwrap_or("?")).key("value").num(c.value).end_obj();
    }
    w.end_arr().key("pta").obj().key("capable").num(d.coex).key("enabled");
    match &d.status {
        Some(s) => w.num(s.pta_coex),
        None => w.null(),
    };
    w.end_obj().key("tx_power_set");
    match d.tx_power_set {
        Some(p) => w.num(p),
        None => w.null(),
    };
    if let Some(h) = d.ezsp_hashed_tclk {
        w.key("ezsp_hashed_tclk").num(h);
    }
    if let Some(l) = &d.ncp_log {
        w.key("ncp_log").obj().key("level").num(l.level).key("forwarded").num(l.forwarded);
        w.key("suppressed").num(l.suppressed).key("dropped").num(l.dropped).end_obj();
    }
    if let Some(g) = &d.watchdog {
        let opt = |w: &mut Jw, k: &str, v: Option<u64>| {
            w.key(k);
            match v {
                Some(v) => w.num(v),
                None => w.null(),
            };
        };
        w.key("watchdog").obj().key("resets").num(g.resets);
        w.opt_str("last_reason", g.last_reason.map(|r| r.as_str()));
        opt(&mut w, "last_reset_s", g.last_reset_s);
        w.key("backoff_s").num(g.backoff_s).opt_str("held", g.held);
        w.key("timeouts").num(g.timeouts).key("probe_misses").num(g.probe_misses).key("probes").num(g.probes);
        opt(&mut w, "not_ready_s", g.not_ready_s);
        w.key("deferred").num(g.deferred).key("failed").num(g.failed).key("reset_line").num(g.reset_line).end_obj();
    }
    if let Some(s) = stack {
        w.key("stack").raw(&crate::transport::stack_json(&s).to_string());
    }
    if let Some((r, _)) = &radio {
        w.key("radio").raw(&r.to_string());
    }
    w.key("unsupported").arr();
    for u in &d.unsupported {
        w.str(u);
    }
    w.end_arr().key("errors").arr();
    for e in &d.errors {
        w.str(e);
    }
    if let Some((_, Some(e))) = &radio {
        w.str(e);
    }
    w.end_arr().end_obj();
    w.finish()
}

impl Admin {
    pub(super) fn ncp_job(&mut self, ctx: Ctx<'_>, sid: SessionId, head: &Head, v: &J) -> Vec<String> {
        let id = head.id;
        let records = ctx.records.clone();
        let net = ctx.net.clone();
        let out = ctx.out.clone();
        let fail = |e: ApiError| vec![frame(id, Err(e))];
        match head.ty.as_str() {
            "network/energy_scan" => {
                let (mask, duration, passes) = match scan_params(v, 8) {
                    Ok(p) => p,
                    Err(e) => return fail(e),
                };
                let wifi = self.platform.as_ref().and_then(|p| p.wifi_channel());
                let est = scan_estimate(mask, duration);
                #[cfg(feature = "health-extras")]
                let health = self.health.clone();
                self.start_bg(
                    "energy_scan",
                    passes,
                    est,
                    out,
                    sid,
                    id,
                    Box::new(move |bg| {
                        let t = std::time::Instant::now();
                        // Per channel 11..=26: (sum, max) of the energy, max RSSI.
                        let mut agg = [(0u32, 0u8, i8::MIN); 16];
                        let mut done = 0;
                        let mut text = String::new();
                        while done < passes && !bg.cancelled() {
                            let p = std::time::Instant::now();
                            let scan = net.energy_scan(mask, duration).map_err(|e| ncp_error("energy scan", e))?;
                            for c in scan.iter().filter(|c| (11..=26).contains(&c.channel)) {
                                let a = &mut agg[usize::from(c.channel - 11)];
                                *a = (a.0 + u32::from(c.energy), a.1.max(c.energy), a.2.max(c.max_rssi_dbm));
                            }
                            done += 1;
                            bg.pass_done(done, p.elapsed());
                            text = energy_result(&agg, mask, done, passes, bg.cancelled(), wifi, current_channel(&*net), t)?;
                            if done < passes && !bg.cancelled() {
                                bg.partial(&text);
                            }
                        }
                        // The health page's history of scans.
                        #[cfg(feature = "health-extras")]
                        {
                            let seen: Vec<(u8, u8, u8)> = (11u8..=26)
                                .filter(|c| mask & (1 << c) != 0 && done > 0)
                                .map(|c| {
                                    let a = agg[usize::from(c - 11)];
                                    (c, (a.0 / done) as u8, a.1)
                                })
                                .collect();
                            health.lock().unwrap().scan(&seen, false);
                        }
                        Ok(text)
                    }),
                )
            }
            "network/active_scan" => {
                let (mask, duration, _) = match scan_params(v, 6) {
                    Ok(p) => p,
                    Err(e) => return fail(e),
                };
                self.start_bg(
                    "active_scan",
                    1,
                    scan_estimate(mask, duration),
                    out,
                    sid,
                    id,
                    Box::new(move |_| {
                        let t = std::time::Instant::now();
                        let found = net.active_scan(mask, duration).map_err(|e| ncp_error("active scan", e))?;
                        let own = net.status().and_then(|s| s.network).map(|n| (n.pan_id, n.ext_pan_id));
                        // Every router of a network beacons: one entry per
                        // network and channel, its best beacon, and the count.
                        let mut nets: Vec<(&Beacon, u32)> = Vec::new();
                        for b in &found {
                            match nets.iter_mut().find(|(n, _)| (n.channel, n.pan_id, n.ext_pan_id) == (b.channel, b.pan_id, b.ext_pan_id)) {
                                Some((n, c)) => {
                                    *c += 1;
                                    if b.lqi > n.lqi {
                                        *n = b;
                                    }
                                }
                                None => nets.push((b, 1)),
                            }
                        }
                        let mut w = Jw::value(100 + 200 * nets.len())?;
                        w.obj().key("networks").arr();
                        for (b, n) in nets {
                            w.obj().key("channel").num(b.channel).key("pan_id").num(b.pan_id).key("ext_pan_id").str(&be_hex(&b.ext_pan_id));
                            w.key("src").num(b.src).key("lqi").num(b.lqi).key("rssi").num(b.rssi).key("permit_join").num(b.permit_join);
                            w.key("stack_profile").num(b.stack_profile).key("update_id").num(b.update_id);
                            w.key("beacons").num(n).key("own").num(own == Some((b.pan_id, b.ext_pan_id))).end_obj();
                        }
                        w.end_arr().key("duration_ms").num(t.elapsed().as_millis() as u64).end_obj();
                        w.finish_value()
                    }),
                )
            }
            "network/change_channel" => {
                let q = match ChannelReq::from(v) {
                    Ok(q) => q,
                    Err(e) => return fail(e),
                };
                if !(11..=26).contains(&q.channel) {
                    return fail(bad("channel: 11–26"));
                }
                self.spawn("channel change", out, sid, id, move |out| {
                    let r = net.change_channel(q.channel).map_err(|e| ncp_error("channel change", e))?;
                    out(JobOut::Event(
                        json!({"topic": "network_updated", "reason": "channel_changed", "channel": r.channel, "nwk_update_id": r.nwk_update_id}),
                    ));
                    Ok(Reply::Json(json!({"channel": r.channel, "nwk_update_id": r.nwk_update_id})))
                })
            }
            "network/set_tx_power" => {
                let q = match TxPowerReq::from(v) {
                    Ok(q) => q,
                    Err(e) => return fail(e),
                };
                self.spawn("TX power", out, sid, id, move |out| {
                    let applied = net.set_tx_power(q.dbm).map_err(|e| ncp_error("TX power", e))?;
                    records.tx_power_set(q.dbm);
                    out(JobOut::Event(json!({"topic": "network_updated", "reason": "tx_power", "tx_power": applied})));
                    Ok(Reply::Json(json!({"requested_dbm": q.dbm, "applied_dbm": applied})))
                })
            }
            "network/ncp_log" => {
                let q = match NcpLogReq::from(v) {
                    Ok(q) => q,
                    Err(e) => return fail(e),
                };
                self.spawn("NCP log", out, sid, id, move |_| {
                    net.ncp_log(q.level).map(|l| Reply::Json(ncp_log_json(&l))).map_err(|e| ncp_error("NCP log", e))
                })
            }
            "network/diagnostics" => {
                let q = match DiagReq::from(v) {
                    Ok(q) => q,
                    Err(e) => return fail(e),
                };
                let groups = q.groups.unwrap_or(0xFF);
                #[cfg(feature = "remote-radio")]
                let remote = self.remote.clone();
                self.spawn("diagnostics", out, sid, id, move |_| {
                    #[cfg(feature = "remote-radio")]
                    let radio = remote.map(|l| {
                        let st = l.status();
                        let down = st.state != hub_link::LinkState::Connected || st.warning.is_some();
                        (crate::radio::status_json(&st), down.then(|| st.summary()))
                    });
                    #[cfg(not(feature = "remote-radio"))]
                    let radio = None;
                    diagnostics(&net.diagnostics(groups, q.reset), net.stack_report(), radio, id).map(Reply::Frame)
                })
            }
            "network/backup" => {
                let q = match BackupReq::from(v) {
                    Ok(q) => q,
                    Err(e) => return fail(e),
                };
                if q.keys && !keys_may_leave(ctx.api) {
                    return fail(ApiError::new("unauthorized", "backups with keys need an API token"));
                }
                if q.keep && !q.keys {
                    return fail(bad("keep: a kept backup holds the network key (keys true)"));
                }
                if !ctx.status.caps.as_ref().is_some_and(|c| c.backup.export) {
                    return fail(ApiError::new("unsupported", "the NCP has no BACKUP_RESTORE"));
                }
                let host = (ctx.host)();
                let source = self.source.clone();
                let now_s = ctx.now_s;
                self.spawn("backup", out, sid, id, move |_| {
                    let b = take_backup(&*net, &*records, q.keys, &host, &source, now_s, id)?;
                    if q.keep {
                        keep_replaced(&*records, &b)?;
                    }
                    Ok(Reply::Frame(b.frame))
                })
            }
            "network/reset" => self.reset(ctx, sid, id, v, Replace::Reset),
            "network/form" => self.reset(ctx, sid, id, v, Replace::Form),
            "network/adopt" => self.reset(ctx, sid, id, v, Replace::Adopt),
            other => fail(ApiError::new("unsupported", other.to_string())),
        }
    }

    pub(super) fn job_topology(&mut self, ctx: Ctx<'_>, sid: SessionId, id: u64, q: TopologyReq) -> Vec<String> {
        let net = ctx.net.clone();
        let known = (ctx.known)();
        let now_s = ctx.now_s;
        let paths = self.paths.clone();
        self.start_bg(
            jobs::TOPOLOGY,
            1,
            Duration::from_secs(10),
            ctx.out.clone(),
            sid,
            id,
            Box::new(move |bg| {
                let opts = ScanOpts { routes: q.routes, cancel: Some(bg.cancel_flag()), ..ScanOpts::default() };
                let mut progress = |scanned: usize, queued: usize| bg.fraction((scanned * 1000 / (scanned + queued).max(1)) as u32);
                topology::scan(&*net, &known, opts, now_s, Some(&paths), &mut progress)
            }),
        )
    }
}
