//! The network's link health API: the passive map, `network/health` and
//! `devices/health`, the health settings, the hourly sample and the
//! periodic light scan.

use super::*;

/// The NCP's counters and the coordinator's tables (and capacities) into
/// `health`, with the hub's delivery counters `aps` (a job thread: the
/// reads block).
#[cfg(feature = "health-extras")]
fn take_sample(net: &dyn NetworkAdmin, health: &Mutex<Health>, aps: (u64, u64)) {
    let d = net.diagnostics(0xFF, false);
    let t = net.coordinator_tables(true);
    let caps = net.status().and_then(|s| s.caps);
    let sample = Sampled::new(&d, &t, caps.as_deref(), aps);
    health.lock().unwrap().sample(&sample);
}

/// Between two channels of the light scan: the radio back on the
/// network's channel.
#[cfg(feature = "health-extras")]
const LIGHT_SCAN_GAP: Duration = Duration::from_millis(if cfg!(test) { 1 } else { 500 });

impl Admin {
    /// `network/paths`: the passive map now (no airtime, no job).
    pub(super) fn passive_map(&self, ctx: &Ctx<'_>, id: u64) -> Result<String, ApiError> {
        let snap = self.paths.lock().unwrap().snapshot();
        let known = (ctx.known)();
        let coord_ieee = ctx.status.ncp.as_ref().and_then(|n| n.ieee);
        let route_records = ctx.status.caps.as_ref().is_some_and(|c| c.route_records);
        let mut notes: Vec<&str> = Vec::new();
        notes.extend(match self.backend {
            Some(BackendKind::Ezsp) => Some("EmberZNet names no last hop: paths come from Route Records only"),
            Some(BackendKind::Zrhp) if route_records => Some("paths from the zigbee-rs NCP's Route Records and the last hop of every frame"),
            Some(BackendKind::Zrhp) => Some("the zigbee-rs NCP sends no Route Records yet: a device behind routers shows its last hop only"),
            Some(BackendKind::Znp) => Some("paths from Route Records and the last hop of every frame (Z-Stack reports no RSSI)"),
            // The ZiGate (feature `zigate`, which hub-coord may have from another crate).
            #[allow(unreachable_patterns)]
            Some(_) => Some("the ZiGate reports no Route Records, last hop or RSSI: a device shows the LQI of its last relay"),
            None => None,
        });
        if snap.is_empty() {
            notes.push("no device heard yet");
        }
        snap.reply(id, &known, coord_ieee, ctx.now_s, &notes, self.paths_reply_bytes)
    }

    /// What `network/health` notes of this backend and the samples.
    #[cfg_attr(not(feature = "health-extras"), allow(unused_variables))]
    fn health_notes(&self, health: &Health, route_records: bool) -> Vec<&'static str> {
        let mut notes: Vec<&'static str> = Vec::new();
        notes.extend(match self.backend {
            Some(BackendKind::Ezsp) => Some("EmberZNet names no last hop: a device's LQI and RSSI are its last relay's once its Route Record says it is relayed"),
            Some(BackendKind::Zrhp) if route_records => None,
            Some(BackendKind::Zrhp) => Some("the zigbee-rs NCP sends no Route Records yet: route changes are changes of a device's last hop"),
            Some(BackendKind::Znp) => Some("Z-Stack reports no RSSI and few NCP counters: the hub's own delivery counters stand in"),
            #[allow(unreachable_patterns)]
            Some(_) => Some("the ZiGate reports no RSSI, Route Records or NCP counters: the hub's own delivery counters stand in"),
            None => None,
        });
        #[cfg(feature = "health-extras")]
        if !health.sampled() {
            notes.push("the NCP's counters are read five minutes after the start, then hourly (refresh reads them now)");
        }
        notes
    }

    /// `network/health` at once: the network and a page of devices
    /// (`offset`, `limit`), within the reply limit.
    pub(super) fn health_reply(&self, ctx: &Ctx<'_>, id: u64, v: &J) -> Result<String, ApiError> {
        let (offset, limit) = (num::<usize>(v, "offset")?.unwrap_or(0), num::<usize>(v, "limit")?);
        let members = (ctx.members)();
        let snap = self.paths.lock().unwrap().snapshot();
        let channel = ctx.status.network.as_ref().map(|n| n.channel);
        let h = self.health.lock().unwrap();
        let notes = self.health_notes(&h, ctx.status.caps.as_ref().is_some_and(|c| c.route_records));
        let view = View { members: &members, paths: Some(&snap), channel, now_s: ctx.now_s, notes: &notes, incidents: flag(v, "incidents", false)? };
        h.reply(id, &view, offset, limit, self.paths_reply_bytes)
    }

    /// `devices/health`: one device (with `health-extras` every hour of its
    /// ring).
    pub(super) fn device_health(&self, ctx: &Ctx<'_>, id: u64, v: &J) -> Result<String, ApiError> {
        let dev = need(text(v, "device")?, "device")?;
        let members = (ctx.members)();
        let m = members.iter().find(|m| m.id == dev).ok_or_else(|| ApiError::new("not_found", format!("no Zigbee device {dev}")))?;
        let snap = self.paths.lock().unwrap().snapshot();
        let channel = ctx.status.network.as_ref().map(|n| n.channel);
        let view = View { members: &members, paths: Some(&snap), channel, now_s: ctx.now_s, notes: &[], incidents: false };
        self.health.lock().unwrap().device_reply(id, m, &view)
    }

    /// `network/health/set`: `light_scan_h` (0 off, 1–24: the periodic
    /// light scan's interval), kept in the host store.
    #[cfg(feature = "health-extras")]
    pub(super) fn set_health(&mut self, kv: &dyn KvStore, v: &J) -> Result<J, ApiError> {
        let h: u8 = need(num(v, "light_scan_h")?, "light_scan_h")?;
        if h > 24 {
            return Err(bad("light_scan_h: 0 (off) to 24"));
        }
        let text = format!("{{\"light_scan_h\":{h}}}");
        kv::with(kv, |s| s.put(HEALTH_KEY, text.as_bytes())).map_err(|e| ApiError::new("failed", format!("not stored: {e}")))?;
        self.health.lock().unwrap().set_light_scan_h(h);
        Ok(json!({"light_scan_h": h}))
    }

    /// Without `health-extras`: no light scan to set.
    #[cfg(not(feature = "health-extras"))]
    pub(super) fn set_health(&mut self, _kv: &dyn KvStore, _v: &J) -> Result<J, ApiError> {
        Err(ApiError::new("unsupported", "this image has no light scan (the 4 MB image leaves out the health extras)"))
    }

    /// The health settings from the host store (at the start).
    #[cfg(feature = "health-extras")]
    pub fn load_health(&mut self, kv: &dyn KvStore) {
        let v = kv::with(kv, |s| s.get(HEALTH_KEY)).and_then(|b| serde_json::from_slice::<J>(&b).ok());
        if let Some(h) = v.as_ref().and_then(|v| v["light_scan_h"].as_u64()).filter(|h| *h <= 24) {
            self.health.lock().unwrap().set_light_scan_h(h as u8);
        }
    }

    /// `network/health` with `refresh`: a health sample on the light lane
    /// (the NCP's counters and the coordinator's tables into
    /// [`Self::health`]), then the answer.
    #[cfg(feature = "health-extras")]
    pub(super) fn health_job(&mut self, ctx: &Ctx<'_>, sid: SessionId, id: u64, v: &J) -> Vec<String> {
        let (offset, limit, incidents) = match (num::<usize>(v, "offset"), num::<usize>(v, "limit"), flag(v, "incidents", false)) {
            (Ok(o), Ok(l), Ok(i)) => (o.unwrap_or(0), l, i),
            (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => return vec![frame(id, Err(e))],
        };
        let (net, health, paths, aps) = (ctx.net.clone(), self.health.clone(), self.paths.clone(), ctx.aps);
        let members = (ctx.members)();
        let channel = ctx.status.network.as_ref().map(|n| n.channel);
        let notes = self.health_notes(&health.lock().unwrap(), ctx.status.caps.as_ref().is_some_and(|c| c.route_records));
        let (now_s, max) = (ctx.now_s, self.paths_reply_bytes);
        self.spawn("health", ctx.out.clone(), sid, id, move |_| {
            take_sample(&*net, &health, aps);
            let snap = paths.lock().unwrap().snapshot();
            let view = View { members: &members, paths: Some(&snap), channel, now_s, notes: &notes, incidents };
            health.lock().unwrap().reply(id, &view, offset, limit, max).map(Reply::Frame)
        })
    }

    /// The hourly health sample (the app's tick): nothing when a light job
    /// runs, the next evaluation tries again (the sample counts once its
    /// job started).
    #[cfg(feature = "health-extras")]
    pub fn health_sample(&mut self, net: &Arc<dyn NetworkAdmin>, out: Out, aps: (u64, u64)) {
        let health = self.health.clone();
        let net = net.clone();
        let r = self.spawn("health", out, INTERNAL_SESSION, 0, move |_| {
            take_sample(&*net, &health, aps);
            Ok(Reply::Frame(String::new()))
        });
        if r.is_empty() {
            self.health.lock().unwrap().sample_started();
        } else {
            log::debug!("health: sample not taken now (a light job runs)");
        }
    }

    /// The periodic light scan (heavy lane, the app's tick): each channel
    /// alone at the shortest duration (15.36 ms × 3), the network's first,
    /// half a second apart, each only while [`Self::idle`] (up to a minute
    /// each; else it ends there and keeps what it has). Refused while a
    /// heavy job runs: the next evaluation tries again.
    #[cfg(feature = "health-extras")]
    pub fn light_scan(&mut self, net: &Arc<dyn NetworkAdmin>, out: Out) {
        let health = self.health.clone();
        let idle = self.idle.clone();
        let net = net.clone();
        let r = self.spawn("light_scan", out, INTERNAL_SESSION, 0, move |_| {
            let own = current_channel(&*net);
            let order = own.into_iter().chain((11u8..=26).filter(|c| Some(*c) != own));
            let mut seen: Vec<(u8, u8, u8)> = Vec::new();
            'channels: for c in order {
                let t = std::time::Instant::now();
                while !idle.load(Ordering::Relaxed) {
                    if t.elapsed() > Duration::from_secs(60) {
                        break 'channels;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
                match net.energy_scan(1 << c, 1) {
                    Ok(r) => seen.extend(r.iter().filter(|e| e.channel == c).map(|e| (c, e.energy, e.energy))),
                    Err(e) if matches!(e.meaning(), CoordError::Unsupported) => break,
                    Err(e) => warn!("health: light scan of channel {c}: {e}"),
                }
                std::thread::sleep(LIGHT_SCAN_GAP);
            }
            info!("health: light scan, {} channels", seen.len());
            health.lock().unwrap().scan(&seen, true);
            Ok(Reply::Frame(String::new()))
        });
        if r.is_empty() {
            self.health.lock().unwrap().light_scan_started();
        } else {
            log::debug!("health: light scan not started now (a heavy job runs)");
        }
    }
}
