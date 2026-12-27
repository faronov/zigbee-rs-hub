//! The hub's own settings: time zone and NTP servers with the clock they
//! keep, developer mode, Wi-Fi, the API token, the boot mode and the
//! radio (local or remote).

use super::*;

/// The hub's time settings and clock state.
pub(super) struct ClockState {
    tz: clock::Tz,
    tz_text: String,
    tz_name: Option<String>,
    servers: Vec<String>,
    source: Option<&'static str>,
    /// Engine ms → Unix ms.
    offset_ms: i64,
    /// When the clock was first known this run, Unix s.
    last_set: Option<i64>,
    /// The platform has the local time's offset (log times).
    offset_sent: bool,
}

impl Default for ClockState {
    fn default() -> Self {
        ClockState {
            tz: clock::Tz::default(),
            tz_text: clock::DEFAULT_TZ.into(),
            tz_name: None,
            servers: vec![clock::DEFAULT_SERVER.into()],
            source: None,
            offset_ms: 0,
            last_set: None,
            offset_sent: false,
        }
    }
}

/// A time zone's display name: an IANA-like token, never interpreted.
fn zone_name(n: &str) -> bool {
    (1..=64).contains(&n.len()) && n.as_bytes()[0].is_ascii_alphabetic() && n.bytes().all(|c| c.is_ascii_alphanumeric() || b"/_+-".contains(&c))
}

/// `0.7.8` of a platform's version (`0.7.8`, `zrh-hub 0.7.8`,
/// `tbr-hub-0.7.8`).
fn plain_version(v: &str) -> Option<&str> {
    let v = v.split_whitespace().last()?;
    v.match_indices(|c: char| c.is_ascii_digit()).map(|(i, _)| i).find(|i| *i == 0 || v.as_bytes()[i - 1] == b'-').map(|i| &v[i..])
}

pub(super) fn wall_s() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

struct WifiReq {
    ssid: String,
    password: String,
}

struct ModeReq {
    mode: String,
}

impl WifiReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { ssid: need(text(v, "ssid")?, "ssid")?.to_string(), password: text(v, "password")?.unwrap_or_default().to_string() })
    }
}

impl ModeReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { mode: need(text(v, "mode")?, "mode")?.to_string() })
    }
}

/// Stores the radio setting: the answer of `hub/radio/set`.
#[cfg(feature = "remote-radio")]
fn store_radio(p: &dyn Platform, cfg: crate::radio::RadioConfig, found: Option<String>) -> Result<J, ApiError> {
    p.set_radio_setting(&cfg.to_json().to_string()).map_err(|e| ApiError::new("failed", e))?;
    warn!("radio: {} set for the next boot{}", cfg.radio.url(), found.as_ref().map_or(String::new(), |f| format!(" ({f})")));
    Ok(json!({"configured": cfg.to_json(), "found": found, "applies": "at the next boot (hub/reboot)"}))
}

impl Admin {
    /// The platform that keeps a radio setting (`hub/radio/set`).
    #[cfg(feature = "remote-radio")]
    fn radio_platform(&self) -> Option<&Arc<dyn Platform>> {
        self.platform.as_ref().filter(|p| p.features().contains(&"radio"))
    }

    /// `hub/radio`: the radio running, the one set for the next boot, and
    /// the backends this image runs on a remote radio.
    #[cfg(feature = "remote-radio")]
    pub(super) fn radio_info(&self) -> J {
        use crate::radio::{RadioConfig, remote_backends};
        let kind = self.backend.map(BackendKind::as_str);
        let running = match &self.remote {
            Some(l) => {
                let mut o = crate::radio::status_json(&l.status());
                o["radio"] = l.url().into();
                o["backend"] = kind.into();
                o
            }
            None => json!({"radio": "local", "backend": kind}),
        };
        let configured = self.radio_platform().map(|p| RadioConfig::load(p.radio_setting().as_deref()));
        let restart = configured.as_ref().is_some_and(|c| {
            c.radio.url() != running["radio"].as_str().unwrap_or_default()
                || (c.remote().is_some() && c.remote_backend().map(BackendKind::as_str) != kind)
        });
        json!({
            "running": running,
            "configured": configured.map(|c| c.to_json()),
            "restart_required": restart,
            "backends": remote_backends().into_iter().map(BackendKind::as_str).collect::<Vec<_>>(),
            "default_port": hub_link::DEFAULT_PORT,
        })
    }

    /// `hub/radio/set`: `radio` (`local`, `tcp://host:port`), `backend`
    /// (`auto`, `ezsp`, `zrhp`, `znp`), `baud` (the bridge's UART rate, optional),
    /// stored for the next boot. `auto` asks the radio now (a job): a
    /// remote radio boots with a definite backend.
    #[cfg(feature = "remote-radio")]
    pub(super) fn radio_set(&mut self, ctx: Ctx<'_>, sid: SessionId, id: u64, v: &J) -> Vec<String> {
        use crate::backend::select::Setting;
        use crate::radio::{RadioConfig, remote_backends};
        let fail = |e: ApiError| vec![frame(id, Err(e))];
        let Some(p) = self.radio_platform().cloned() else {
            return fail(ApiError::new(
                "unsupported",
                "this hub's radio is not set through the API: the board's own radio only, or the Linux daemon's configuration (radio, backend)",
            ));
        };
        let mut cfg = match RadioConfig::from_json(v) {
            Ok(c) => c,
            Err(e) => return fail(bad(e)),
        };
        cfg.detected = None;
        let Some(addr) = cfg.remote().cloned() else {
            return vec![frame(id, store_radio(&*p, RadioConfig::default(), None))];
        };
        let backends = remote_backends();
        if let Some(k) = cfg.backend.fixed()
            && !backends.contains(&k)
        {
            let has: Vec<&str> = backends.iter().map(|b| b.as_str()).collect();
            return fail(ApiError::new(
                "unsupported",
                format!("this firmware image has no {k} backend for a remote radio (it has: {})", has.join(", ")),
            ));
        }
        if cfg.backend != Setting::Auto {
            return vec![frame(id, store_radio(&*p, cfg, None))];
        }
        // The radio running now: what runs is what answers (a probe would
        // be a second client on its bridge).
        if self.remote.as_ref().is_some_and(|l| l.config().addr == addr) {
            cfg.detected = self.backend;
            return vec![frame(id, store_radio(&*p, cfg, None))];
        }
        let mut b = [0u8; 4];
        while u32::from_le_bytes(b) == 0 {
            p.random(&mut b);
        }
        let cookie = u32::from_le_bytes(b);
        self.spawn("radio probe", ctx.out.clone(), sid, id, move |_| {
            let found = crate::radio::probe(&addr, cfg.baud, cookie, Duration::from_secs(8)).map_err(|e| ApiError::new("failed", e))?;
            cfg.detected = found.backend();
            store_radio(&*p, cfg, Some(found.describe())).map(Reply::Json)
        })
    }

    /// Time settings from the host store; hands them to the platform.
    #[inline(never)]
    pub fn load_clock(&mut self, kv: &dyn KvStore) {
        let (tz, name, ntp) = kv::with(kv, |s| {
            let get = |k| s.get(k).and_then(|b| String::from_utf8(b).ok());
            (get(TZ_KEY), get(TZ_NAME_KEY), get(NTP_KEY))
        });
        if let Some(t) = tz.as_deref().and_then(clock::parse) {
            self.clock.tz = t;
            self.clock.tz_text = tz.unwrap_or_default();
            self.clock.tz_name = name.filter(|n| zone_name(n));
        }
        if let Some(n) = ntp {
            self.clock.servers = n.split(',').map(str::to_string).collect();
        }
        if let Some(p) = &self.platform
            && let Err(e) = p.set_time(&self.clock.servers)
        {
            warn!("time: {e}");
        }
    }

    /// Once a second: the wall-clock offset, the engine's time zone and its
    /// Time cluster clock.
    #[inline(never)]
    pub fn clock_tick(&mut self, engine: &mut hub_devices::hub::HubConfig, now: hub_devices::device::Millis) {
        let source = match &self.platform {
            Some(p) => p.time_source(),
            None => (wall_s() >= clock::VALID_AFTER_UNIX).then_some("system"),
        };
        let wall_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        let c = &mut self.clock;
        c.source = source;
        if source.is_some() {
            let off = wall_ms - now as i64;
            // Small corrections are SNTP slewing; the offset only follows jumps.
            if (off - c.offset_ms).abs() > 1000 {
                c.offset_ms = off;
                hub_devices::device::set_wall_offset(off);
            }
            c.last_set.get_or_insert(wall_ms / 1000);
        }
        hub_devices::device::set_time_synced(source.is_some());
        let t = wall_ms / 1000;
        let off = c.tz.offset_at(t).0;
        // Also at the first tick: until then the platform stamps its log
        // lines with the uptime, not a wall time in a wrong zone.
        if (i64::from(off) != engine.tz_offset_s || !c.offset_sent)
            && let Some(p) = &self.platform
        {
            p.set_utc_offset(off);
            c.offset_sent = true;
        }
        engine.tz_offset_s = i64::from(off);
        engine.clock = clock::zcl_clock(&c.tz, t, source.is_some(), c.last_set);
    }

    /// The `hub/time` result frame.
    pub(super) fn time_frame(&self, id: u64) -> String {
        let c = &self.clock;
        let t = wall_s();
        let (off, in_dst) = c.tz.offset_at(t);
        let synced = c.source.is_some();
        let w = Jw::result(id, 400).map(|mut w| {
            let opt = |w: &mut Jw, k: &str, v: Option<i64>| {
                w.key(k);
                match v {
                    Some(v) => w.num(v),
                    None => w.null(),
                };
            };
            w.obj();
            opt(&mut w, "time_utc", synced.then_some(t));
            w.key("time_synced").num(synced).key("source");
            match c.source {
                Some(s) => w.str(s),
                None => w.null(),
            };
            w.key("local");
            if synced { w.str(&clock::civil(t, off)) } else { w.null() };
            w.key("tz").str(&c.tz_text).key("tz_name");
            match &c.tz_name {
                Some(n) => w.str(n),
                None => w.null(),
            };
            w.key("tz_offset_s").num(off).key("dst");
            match c.tz.dst_utc(clock::civil_from_days(t.div_euclid(86_400)).0) {
                Some((s, e, shift)) => w.obj().key("start").num(s).key("end").num(e).key("shift_s").num(shift).key("active").num(in_dst).end_obj(),
                None => w.null(),
            };
            w.key("servers").arr();
            for s in &c.servers {
                w.str(s);
            }
            w.end_arr();
            opt(&mut w, "last_set", c.last_set);
            w.end_obj();
            w
        });
        w.and_then(Jw::finish).unwrap_or_else(|e| frame(id, Err(e)))
    }

    /// The kept developer mode (`hub/info` `developer_mode`, with the
    /// advanced console only) and the image's `edition` and `version`.
    pub fn load_developer(&mut self, kv: &dyn KvStore, api: &mut ApiServer) {
        if let Some(p) = &self.platform {
            p.system_parts(&mut |k, v| {
                if let Some(v) = v.as_str().filter(|_| k == "version").and_then(plain_version) {
                    api.set_info("version", v.into());
                }
            });
        }
        api.set_info("edition", if cfg!(feature = "dev") { "devtools" } else { "standard" }.into());
        if cfg!(feature = "advanced") {
            let on = kv::get(kv, DEVELOPER_KEY).is_some();
            self.developer.store(on, Ordering::Relaxed);
            api.set_info("developer_mode", on.into());
        }
    }

    pub(super) fn set_developer(&mut self, kv: &dyn KvStore, api: &mut ApiServer, out: &Out, v: &J) -> Result<J, ApiError> {
        if !cfg!(feature = "advanced") {
            return Err(ApiError::new("unsupported", "this image has no developer tools"));
        }
        let on = field(v, "enabled").and_then(J::as_bool).ok_or_else(|| bad("enabled: true or false"))?;
        kv::with(kv, |s| if on { s.put(DEVELOPER_KEY, b"1") } else { s.delete(DEVELOPER_KEY) })
            .map_err(|e| ApiError::new("failed", e.to_string()))?;
        self.developer.store(on, Ordering::Relaxed);
        api.set_info("developer_mode", on.into());
        // Other pages follow without a reconnect (topic `network`).
        out(JobOut::Event(json!({"topic": "hub_updated", "developer_mode": on})));
        info!("admin: developer mode {}", if on { "on" } else { "off" });
        Ok(json!({"developer_mode": on}))
    }

    #[inline(never)]
    pub(super) fn set_time(&mut self, kv: &dyn KvStore, v: &J) -> Result<(), ApiError> {
        let name = text(v, "tz_name")?.map(str::trim).filter(|n| !n.is_empty());
        if let Some(tz) = text(v, "tz")? {
            let t = clock::parse(tz).ok_or_else(|| bad("tz: a POSIX TZ string such as EET-2EEST,M3.5.0/3,M10.5.0/4"))?;
            if name.is_some_and(|n| !zone_name(n)) {
                return Err(bad("tz_name: an IANA zone name such as Europe/Kyiv (1–64 of A–Z a–z 0–9 / _ + -)"));
            }
            kv::with(kv, |s| {
                s.put(TZ_KEY, tz.trim().as_bytes())?;
                match name {
                    Some(n) => s.put(TZ_NAME_KEY, n.as_bytes()),
                    None => s.delete(TZ_NAME_KEY),
                }
            })
            .map_err(|e| ApiError::new("failed", e.to_string()))?;
            self.clock.tz = t;
            self.clock.tz_text = tz.trim().to_string();
            self.clock.tz_name = name.map(str::to_string);
        } else if name.is_some() {
            return Err(bad("tz_name: only with tz"));
        }
        if let Some(list) = field(v, "servers") {
            let servers: Vec<String> = list
                .as_array()
                .and_then(|a| a.iter().map(|s| s.as_str().map(|s| s.trim().to_string())).collect::<Option<Vec<_>>>())
                .filter(|l| (1..=3).contains(&l.len()) && l.iter().all(|s| (1..=64).contains(&s.len()) && !s.contains(',')))
                .ok_or_else(|| bad("servers: 1–3 host names"))?;
            kv::with(kv, |s| s.put(NTP_KEY, servers.join(",").as_bytes())).map_err(|e| ApiError::new("failed", e.to_string()))?;
            self.clock.servers = servers;
        }
        if let Some(p) = &self.platform {
            p.set_time(&self.clock.servers).map_err(|e| ApiError::new("failed", e))?;
        }
        info!("time: zone {} ({}), servers {}", self.clock.tz_text, self.clock.tz_name.as_deref().unwrap_or("-"), self.clock.servers.join(","));
        Ok(())
    }

    pub(super) fn wifi(&self, v: &J) -> Result<J, ApiError> {
        let q = WifiReq::from(v)?;
        if q.ssid.is_empty() || q.ssid.len() > 32 {
            return Err(bad("ssid: 1–32 bytes"));
        }
        if !q.password.is_empty() && !(8..=63).contains(&q.password.len()) {
            return Err(bad("password: empty (open network) or 8–63 characters"));
        }
        self.platform()?.set_wifi(&q.ssid, &q.password).map_err(|e| ApiError::new("failed", e))?;
        warn!("admin: Wi-Fi credentials changed (SSID {:?})", q.ssid);
        Ok(json!({"stored": true, "reconnecting": true}))
    }

    pub(super) fn rotate_token(&self, api: &mut ApiServer) -> Result<J, ApiError> {
        let p = self.platform()?;
        let mut b = [0u8; 12];
        p.random(&mut b);
        let token = hex(&b);
        p.save_token(&token).map_err(|e| ApiError::new("failed", e))?;
        api.set_token(token.clone());
        warn!("admin: API token rotated");
        Ok(json!({"token": token}))
    }

    pub(super) fn mode(&self, v: &J) -> Result<J, ApiError> {
        let q = ModeReq::from(v)?;
        if q.mode != "hub" && q.mode != "bridge" {
            return Err(bad("mode: hub or bridge"));
        }
        self.platform()?.set_mode(&q.mode).map_err(|e| ApiError::new("failed", e))?;
        Ok(json!({"mode": q.mode, "rebooting": true}))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_version_without_the_firmware_name() {
        let of = super::plain_version;
        for v in ["0.7.8-rc1", "zigbee-rs-hub 0.7.8-rc1", "zrh-s31hub-0.7.8-rc1"] {
            assert_eq!(of(v), Some("0.7.8-rc1"));
        }
        assert_eq!((of("zrh-s31hub"), of("")), (None, None));
    }
}
