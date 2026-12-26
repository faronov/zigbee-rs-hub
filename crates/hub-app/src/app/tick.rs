//! The once-a-second tick and its housekeeping: the link health and its
//! jobs, the app thread's stack and the host store watched, the OTA
//! server and the catalog service pumped.

use super::*;

/// The app thread's stack never used below which the app warns once
/// ([`Runner::stack_tick`]).
const STACK_LOW: usize = 2048;

impl Runner {
    /// A frame for the link health ([`crate::health`]): a unicast of a
    /// Zigbee device the engine knows, with its path and measured hop as
    /// the passive map has them now.
    pub(super) fn health_frame(&mut self, i: &hub_devices::transport::ApsIndication) {
        let unicast = !i.broadcast && i.group.is_none() && crate::paths::announced(i).is_none();
        if !unicast || i.src_nwk == 0 || i.src_nwk >= 0xFFF8 {
            return;
        }
        let Some(ieee) = self.engine.device_by_nwk(i.src_nwk).and_then(|d| d.ieee()) else { return };
        // A late frame of the device that had the address before.
        if i.src_ieee.is_some_and(|x| x != 0 && x != ieee) {
            return;
        }
        let (route, link) = self.admin.paths.lock().unwrap().route_of(i.src_nwk).unwrap_or((None, None));
        // Z-Stack's ZDO frames carry no LQI (the backend says 0, RSSI unknown).
        let lqi = Some(i.lqi).filter(|q| *q > 0 || i.rssi().is_some());
        self.admin.health.lock().unwrap().frame(ieee, i.src_nwk, lqi, i.rssi(), link, route);
    }

    /// Once a second: the delivery outcomes into the link health (with
    /// `health-extras`: whether the radio is idle, the light scan waits for
    /// it); once a minute the health judged again (its events) and the
    /// hourly sample and the light scan when due.
    #[inline(never)]
    #[cfg_attr(not(feature = "health-extras"), allow(unused_variables))]
    fn health_tick(&mut self, ready: bool) {
        let deliveries = self.engine.transport.take_deliveries();
        if !deliveries.is_empty() {
            let who: Vec<(u64, bool)> = deliveries
                .into_iter()
                .filter_map(|(dst, ok)| {
                    let ieee = match dst {
                        hub_coord::ApsDst::Ieee(i) => i,
                        hub_coord::ApsDst::Nwk(n) => self.engine.device_by_nwk(n)?.ieee()?,
                        hub_coord::ApsDst::Group(_) => return None,
                    };
                    Some((ieee, ok))
                })
                .collect();
            let mut h = self.admin.health.lock().unwrap();
            for (ieee, ok) in who {
                h.delivery(ieee, ok);
            }
        }
        #[cfg(feature = "health-extras")]
        {
            // A device OTA transfer has nothing in flight between its
            // blocks, but the next one is due any moment.
            #[cfg(feature = "ota")]
            let ota = self.ota.transferring();
            #[cfg(not(feature = "ota"))]
            let ota = false;
            let idle = ready
                && self.permit_left == 0
                && self.admin.jobs_running() <= 1
                && self.engine.transport.aps_in_flight() == 0
                && !ota
                && crate::selfupdate::LOCK.holder().is_none();
            self.admin.idle.store(idle, Ordering::Relaxed);
        }
        if !self.t0.elapsed().as_secs().is_multiple_of(self.cfg.health_eval_s.max(1)) {
            return;
        }
        let st = self.engine.transport.status();
        let channel = st.network.as_ref().map(|n| n.channel);
        let engine = &self.engine;
        let events = {
            let mut h = self.admin.health.lock().unwrap();
            h.retain(|ieee| engine.device(&hub_devices::hub::zigbee_id(ieee)).is_some());
            h.evaluate(channel)
        };
        for ev in events {
            self.engine.app_event_text("network", ev);
        }
        #[cfg(feature = "health-extras")]
        self.health_jobs(ready, &st);
    }

    /// The hourly sample and the light scan when due (each counts once its
    /// job started).
    #[cfg(feature = "health-extras")]
    fn health_jobs(&mut self, ready: bool, st: &hub_coord::CoordStatus) {
        if !ready || st.network_state != NetState::Up {
            return;
        }
        let out = self.job_out();
        let (sample, light) = {
            let h = self.admin.health.lock().unwrap();
            let scan = st.caps.as_ref().is_some_and(|c| c.radio.energy_scan);
            (h.sample_due(), scan && h.light_scan_due())
        };
        let aps = &self.engine.transport.counters;
        let aps = (aps.delivered, aps.not_delivered);
        if sample {
            self.admin.health_sample(&self.net, out.clone(), aps);
        }
        if light {
            self.admin.light_scan(&self.net, out);
        }
    }

    /// Delivery of a job's results to the app thread.
    pub(super) fn job_out(&self) -> admin::Out {
        let jobs = Mutex::new(self.jobs.clone());
        Arc::new(move |o| {
            let _ = jobs.lock().unwrap().send(Input::Admin(o));
        })
    }

    /// Once a minute, the least of the app thread's stack ever left (the
    /// platform's high-water mark): a warning the first time it is below
    /// [`STACK_LOW`]. `tools/check-gateway-stacks.sh` sizes the deepest
    /// paths in CI; the calls through trait objects it estimates.
    fn stack_tick(&mut self) {
        if self.stack_low || !self.t0.elapsed().as_secs().is_multiple_of(60) {
            return;
        }
        let Some(left) = self.cfg.platform.as_ref().and_then(|p| p.stack_high_water()) else {
            return;
        };
        if left < STACK_LOW {
            self.stack_low = true;
            warn!(
                "app: {left} B of the app thread's {} B stack never used: a deeper path would run past its end",
                self.cfg.stack_size
            );
        }
    }

    /// Devices whose record the store refused (`storage full`): the
    /// warning `not_saved` (shown with the device) and an event (topic
    /// `network`, `store_refused` with the `device`); cleared once the
    /// record is taken.
    pub(super) fn note_unsaved(&mut self) {
        for (id, on) in self.registry.take_unsaved() {
            if self.engine.set_warning(&id, hub_devices::persist::NOT_SAVED, on) && on {
                self.engine.network_event(hub_devices::json!({"topic": "store_refused", "device": id}));
            }
        }
    }

    /// The host store filling up, not opened or its compactions stuck: an
    /// event (topic `network`, `store`) when its state changes (`ok`,
    /// `almost_full` from 80 %, `full`, `unavailable` and `error` with the
    /// `error`), a log line when it is not `ok`.
    fn store_tick(&mut self) {
        let j = self.records.stats();
        let state = crate::backend::store_state(&j, self.store_state);
        let was = self.store_state.replace(state);
        if was == Some(state) || (was.is_none() && state == "ok") {
            return;
        }
        let mut ev = hub_devices::json!({"topic": "store", "state": state, "fill_pct": j.fill_pct()});
        if let Some(e) = j.unavailable {
            warn!("host store unavailable ({e}): RAM only, what is paired now is lost at the next restart");
            ev["error"] = e.into();
        } else if let Some(e) = crate::backend::store_error(&j) {
            warn!("host store {e}: records that would take the room kept for compacting are refused");
            ev["error"] = e.into();
        } else if state != "ok" {
            warn!("host store {state}: {} of {} bytes ({} %)", j.used_bytes, j.capacity_bytes, j.fill_pct());
        }
        self.engine.network_event(ev);
    }

    /// The OTA server: client commands, paced responses, persistence and
    /// the streams' block requests.
    #[cfg(feature = "ota")]
    pub(super) fn pump_ota(&mut self, now: Millis) {
        self.ota.frames(&mut self.engine, now);
        self.ota.poll(&mut self.engine, &*self.records, now);
        // Streams of sessions that are gone wait for a client.
        let sinks = &self.sinks;
        self.ota.prune(|sid| sinks.contains_key(&sid), now);
        for (sid, frame) in self.ota.outbox() {
            self.send_owned(sid, frame);
        }
    }

    #[inline(never)]
    pub(super) fn tick(&mut self) {
        let now = self.now();
        // While an import is applied, the records its restore opens load
        // right before its devices go in (`apply_import`).
        if !self.admin.import_holds() {
            self.check_registry(now);
        }
        let probe = self.t0.elapsed().as_secs().is_multiple_of(KEEPALIVE_S);
        let dead: Vec<SessionId> = self
            .sinks
            .iter_mut()
            .filter_map(|(sid, s)| (!s.alive() || (probe && s.backlog() == 0 && !s.keepalive())).then_some(*sid))
            .collect();
        for sid in dead {
            self.drop_session(sid);
        }
        self.link_tick();
        let st = self.engine.transport.status();
        let ready = st.session == CoordSession::Ready;
        // Device traffic waits until the NCP's network is the records'
        // (`NcpNv` backends; always for ZRHP).
        let verified = self.records.verified();
        {
            let mut s = self.status.lock().unwrap();
            s.session_up = ready;
            s.network_up = ready && st.network_state == NetState::Up;
            s.jobs = self.admin.jobs_running();
        }
        #[cfg(feature = "host-gp")]
        self.gp_network();
        self.store_tick();
        self.stack_tick();
        // The NCP health watchdog's resets go into the network log (its
        // count includes earlier runs').
        if let Some(w) = self.net.watchdog()
            && self.ncp_resets.replace(w.resets).is_some_and(|n| n != w.resets)
        {
            let reason = w.last_reason.map_or("", |r| r.as_str());
            self.engine.on_ncp_reset(self.engine.cfg.coordinator_ieee, reason, now);
            self.admin.health.lock().unwrap().ncp_reset();
        }
        // A radio whose stack keeps failing, recovered or restarted for it:
        // clients read `network/info` again.
        let stack = self.net.stack_report().map_or((false, 0), |s| (s.failing.is_some(), s.restarts));
        if std::mem::replace(&mut self.stack_health, stack) != stack {
            self.engine.network_event(hub_devices::json!({"topic": "network_updated", "reason": "stack_health"}));
        }
        let cookie = st.epoch;
        if ready && self.maintenance_for != cookie {
            self.maintenance_for = cookie;
            #[cfg(feature = "ota")]
            self.ota.set_asdu(st.caps.as_ref().map(|c| u32::from(c.max_asdu)));
            self.set_maintenance(true, st.caps.as_deref());
            // The hub endpoint's groups: as many as the NCP's group table holds.
            self.engine.cfg.hub_groups_max = st.caps.as_ref().and_then(|c| c.hub_groups());
        }
        // Group memberships of the hub endpoint, once per NCP session.
        if self.registered && ready && verified && self.groups_for != cookie {
            self.groups_for = cookie;
            let n = self.engine.groups_resync(now);
            if n > 0 {
                info!("app: hub endpoint joined {n} groups");
            }
        }
        if self.registered && ready && verified && (self.engine.gp_waits() || self.gp_for != cookie) {
            self.gp_for = cookie;
            self.engine.gp_resume(now);
        }
        // Not while a migration imports its devices: the NCP's would all
        // be interviewed first.
        if self.registered && self.cfg.import_ncp_devices && ready && verified && !self.admin.import_holds() {
            self.import_ncp_devices(cookie);
        }
        self.refresh(ready && verified, now);
        #[cfg(feature = "remote-radio")]
        self.radio_tick();
        self.admin.clock_tick(&mut self.engine.cfg, now);
        self.admin.import_tick();
        // Background maintenance jobs report progress once a second.
        for ev in self.admin.progress_events() {
            self.engine.network_event(ev);
        }
        for h in &mut self.hooks {
            if let Some(ev) = h.event() {
                self.engine.network_event(ev);
            }
        }
        // Requests that waited for the records' decision in vain end.
        self.engine.transport.expire_waiting();
        self.mfr_pump(now);
        // Confirms first: the tick fails undeliverable requests at once.
        for (id, t) in self.engine.transport.take_done() {
            self.engine.on_outcome(id, t.into(), now);
        }
        self.health_tick(ready && verified);
        self.engine.tick(now);
        self.settled();
        self.with_automations(|a, w, clk| a.tick(w, clk));
        let now = self.now();
        if let Some(c) = self.catalog.as_mut()
            && self.registered
        {
            c.tick(&self.engine);
            c.poll(&mut self.engine, now);
        }
    }

    /// Catalog events to subscribers, changed catalog settings to the store.
    #[inline(never)]
    pub(super) fn pump_catalog(&mut self) {
        let Some(c) = self.catalog.as_mut() else { return };
        let evs = std::mem::take(&mut c.events);
        if c.config_dirty {
            c.config_dirty = false;
            let v = c.cfg.to_json().to_string();
            if let Err(e) = kv::with(&*self.records, |s| s.put(CONFIG_KEY, v.as_bytes())) {
                warn!("catalog: saving the settings: {e}");
            }
        }
        if c.state_dirty {
            c.state_dirty = false;
            let v = c.state.to_json().to_string();
            if let Err(e) = kv::with(&*self.records, |s| s.put(crate::catalog::state::KEY, v.as_bytes())) {
                warn!("catalog: saving its state: {e}");
            }
        }
        for e in evs {
            for (sid, frame) in self.api.publish("catalog", e) {
                self.send(sid, &frame);
            }
        }
    }
}
