//! The coordinator backend: its events into the engine, each NCP
//! session's registration and device import, and the `hub/info` fields
//! of the radio and the maintenance features.

use super::*;

/// How long a new device's interview waits for the zigbee-rs NCP's
/// `EVT_DEVICE_AUTHORIZED` (older NCPs may not send it), as zigbee-herdsman's
/// ZRHP adapter.
const AUTHORIZE_WAIT_MS: Millis = 5_000;

impl Runner {
    /// A Green Power event whose frame was received at `heard`.
    pub(super) fn gp_event(&mut self, e: hub_coord::GpEvent, heard: hub_coord::Heard, now: Millis) {
        if !self.engine.on_gp_heard(e, heard, now) {
            warn!("app: a Green Power frame waited {} ms: dropped", heard.age().as_millis());
        }
    }

    /// One event of the coordinator. Out of line, as [`Self::tick`]: their
    /// locals stay out of the frames under every input and event
    /// ([`Self::after`], the event queue's drain).
    #[inline(never)]
    pub(super) fn coord_event(&mut self, ev: CoordEvent) {
        let now = self.now();
        // The sink must not miss the frames before the next tick.
        #[cfg(feature = "host-gp")]
        let session = matches!(ev, CoordEvent::NetworkState(_) | CoordEvent::Session(_) | CoordEvent::Ownership(_));
        match ev {
            CoordEvent::Indication(i) => {
                if self.removed_heard(&i, now) {
                    return;
                }
                let announced = crate::paths::announced(&i);
                if let Some(ieee) = announced {
                    self.admin.link_keys.lock().unwrap().heard(ieee);
                }
                if let Some(ieee) = announced.filter(|_| self.joining_open(now)) {
                    self.paired_again(ieee);
                    self.mfr_joined(ieee, true, now);
                }
                self.new_address(i.src_ieee, i.src_nwk, announced);
                self.admin.paths.lock().unwrap().frame(&i);
                self.health_frame(&i);
                self.engine.on_aps_indication(i, now);
            }
            // A removed device paired again is adopted: a new join (an
            // association the trust center admitted needs joining open on
            // the network, also when it was opened on one router only,
            // which the host core does not count), or a rejoin while
            // joining is open. A rejoin with the network key it kept while
            // joining is closed is not a pairing: asked to leave again.
            CoordEvent::DeviceJoined { ieee, nwk, kind } => {
                let paired = matches!(kind, JoinKind::Association | JoinKind::Direct) || self.joining_open(now);
                if self.removed.contains(ieee) {
                    if !paired {
                        self.remove_again(ieee, nwk, "rejoin", now);
                        return;
                    }
                    self.removed.clear(ieee);
                    info!("app: removed device {ieee:016x} joined again: paired again");
                }
                if paired {
                    self.paired_again(ieee);
                }
                // An association negotiates a new key; a rejoin keeps the
                // one it had, also while joining is open.
                {
                    let mut keys = self.admin.link_keys.lock().unwrap();
                    if matches!(kind, JoinKind::Association | JoinKind::Direct) {
                        keys.gone(&*self.records, ieee);
                    } else {
                        keys.heard(ieee);
                    }
                }
                // First: the device may read the coordinator's node
                // descriptor at once.
                self.mfr_joined(ieee, false, now);
                self.new_address(Some(ieee), nwk, Some(ieee));
                self.admin.paths.lock().unwrap().rejoined(nwk);
                if matches!(kind, JoinKind::SecuredRejoin | JoinKind::TcRejoin) {
                    self.admin.health.lock().unwrap().rejoined(ieee, nwk, kind == JoinKind::TcRejoin);
                }
                self.engine.on_join(ieee, nwk, kind, now);
            }
            CoordEvent::DeviceAuthorized { ieee, nwk, result } => {
                if result == 2 {
                    warn!("app: link key verification of {ieee:016x} (0x{nwk:04X}) failed");
                }
                if !self.removed.contains(ieee) {
                    self.engine.on_authorized(ieee, nwk, now);
                }
            }
            CoordEvent::JoinDenied { ieee, nwk, kind } => {
                warn!("app: {kind:?} of {ieee:016x} (0x{nwk:04X}) denied, joining {}", if self.permit_left == 0 { "closed" } else { "open" });
                self.engine.on_join_denied(ieee, nwk, kind, self.permit_left == 0, now);
            }
            // A device that said it leaves for good is removed, what the
            // user typed about it kept until it joins again
            // (`left_for_good`).
            // Any other stays: unavailable with the reason `left` until it
            // is heard again, unless it said it rejoins or only aged out of
            // the NCP's child table.
            CoordEvent::DeviceLeft { ieee, nwk, rejoin, aged_out } => {
                info!("app: device {ieee:016x} (0x{nwk:04X}) {}, rejoin {rejoin:?}", if aged_out { "aged out" } else { "left" });
                let removed = self.removed.contains(ieee);
                if !aged_out && rejoin != Some(true) {
                    self.admin.paths.lock().unwrap().forget(nwk);
                }
                let who = Some(ieee).filter(|i| *i != 0).or_else(|| self.engine.device_by_nwk(nwk).and_then(|d| d.ieee()));
                if let Some(who) = who {
                    self.admin.health.lock().unwrap().left(who, rejoin, aged_out);
                }
                if !aged_out && self.left_for_good(ieee, nwk, rejoin, now) {
                    self.device_gone(&hub_devices::hub::zigbee_id(ieee), now);
                    self.admin.link_keys.lock().unwrap().gone(&*self.records, ieee);
                    self.ncp_imported.remove(&ieee);
                } else {
                    self.engine.on_leave(ieee, nwk, rejoin, removed, aged_out, now);
                }
            }
            CoordEvent::ChildPoll { ieee, nwk, frame_pending } => {
                if let Some(ieee) = ieee {
                    self.admin.link_keys.lock().unwrap().heard(ieee);
                }
                self.engine.on_child_poll(ieee, nwk, frame_pending, now);
            }
            CoordEvent::RouteRecord { src, relays } => {
                let route = {
                    let mut p = self.admin.paths.lock().unwrap();
                    p.route_record(src, &relays);
                    p.route_of(src).and_then(|r| r.0)
                };
                if let (Some(r), Some(ieee)) = (route, self.engine.device_by_nwk(src).and_then(|d| d.ieee())) {
                    self.admin.health.lock().unwrap().route(ieee, src, r);
                }
            }
            CoordEvent::Gp(e, heard) => self.gp_event(*e, heard, now),
            CoordEvent::GpAps(i, _heard) => {
                #[cfg(feature = "host-gp")]
                if self.gp_input(&super::gp::GpIn::Aps(&i), _heard, now) {
                    return;
                }
                self.engine.on_aps_indication(*i, now);
            }
            CoordEvent::Gpdf(_f, _heard) => {
                #[cfg(feature = "host-gp")]
                self.gp_input(&super::gp::GpIn::Direct(&_f), _heard, now);
            }
            CoordEvent::NetworkState(c) => {
                let state = match c {
                    NetChange::Down => "down",
                    NetChange::Forming => "forming",
                    NetChange::Up => "up",
                    NetChange::Leaving => "leaving",
                };
                self.engine.network_event(hub_devices::json!({"topic": "network_state", "state": state}));
            }
            // The host core's remaining time decides (see `observe_permit`).
            CoordEvent::PermitJoin { .. } => {}
            CoordEvent::ScanProgress { done, total, .. } => self.admin.scan_progress(done, total),
            CoordEvent::Progress { id, p } => self.outcome(id, p.into(), now),
            CoordEvent::Done { id, t } => self.outcome(id, t.into(), now),
            CoordEvent::Session(s) => match *s {
                // The zigbee-rs NCP reports when the trust center sees a new
                // device use its network key (0.1.5: at its first
                // announcement): the interview waits for it, at most as
                // long as zigbee-herdsman's ZRHP adapter waits; EZSP's
                // devices are interviewed at their join, as before.
                SessionEvent::Up { info, caps, .. } => {
                    self.engine.cfg.authorize_wait_ms = (caps.backend == BackendKind::Zrhp).then_some(AUTHORIZE_WAIT_MS);
                    self.engine.cfg.gp_direct = caps.green_power().then_some(caps.gp.direct || caps.backend == BackendKind::Zrhp);
                    self.engine.cfg.gp_own_sink = caps.gp.host_sink;
                    self.engine.gp_session();
                    // Reads under way are lost with the last session: what
                    // is still unknown is asked again in this one.
                    self.refreshed = false;
                    self.register(&info)
                }
                // The NCP's network is unknown until the next session's
                // ownership report.
                SessionEvent::Down | SessionEvent::Incompatible => self.records.observe(None),
            },
            CoordEvent::Ownership(o) => self.records.reported(&o, &self.engine.transport.status()),
            CoordEvent::Dropped { events } => warn!("app: {events} coordinator events lost"),
        }
        #[cfg(feature = "host-gp")]
        if session {
            self.gp_network();
        }
    }

    /// `ieee` uses `nwk`: the passive map forgets the path of the address
    /// it had (not for a frame without a short source: Z-Stack's 0xFFFE,
    /// ZRHP's 0xFFFF). `announced`: a join or a Device_annce, where the
    /// engine's record has the address it had too (a conflict resolved
    /// without a rejoin, an NCP that names no source IEEE: EmberZNet).
    fn new_address(&mut self, ieee: Option<u64>, nwk: u16, announced: Option<u64>) {
        let cached = ieee.and_then(|ieee| self.engine.transport.nwk.insert(ieee, nwk));
        let known = announced.and_then(|ieee| self.engine.device(&hub_devices::hub::zigbee_id(ieee))?.nwk());
        if nwk >= 0xFFF8 {
            return;
        }
        for old in [cached, known].into_iter().flatten().filter(|old| *old != nwk) {
            self.admin.paths.lock().unwrap().forget(old);
        }
    }

    /// The remote radio's link of the backend the app runs on.
    #[cfg(feature = "remote-radio")]
    pub(super) fn set_remote(&mut self, kind: hub_coord::BackendKind, remote: Option<hub_link::TcpLink>) {
        self.admin.remote = remote.clone();
        self.engine.transport.remote = remote.clone();
        self.remote = remote.map(|l| (kind, l));
        self.radio_tick();
    }

    /// `hub/info` `radio` of a remote radio (its state, a warning), once a
    /// second; also samples the backend's protocol errors for the warning.
    #[cfg(feature = "remote-radio")]
    pub(super) fn radio_tick(&mut self) {
        let Some((kind, l)) = &self.remote else { return };
        let v = crate::radio::info_json(&l.status(), *kind);
        self.set_infos([("radio", v)]);
    }

    /// `hub/info` `maintenance`: the admin features and the hooks'
    /// (`ncp_up`: the NCP session has been up, with `caps`).
    pub(super) fn set_maintenance(&mut self, ncp_up: bool, caps: Option<&hub_coord::Capabilities>) {
        let mut f = self.admin.features(ncp_up, caps);
        f.extend(self.hooks.iter().filter_map(|h| h.feature()));
        self.set_infos([("maintenance", f.into())]);
    }

    /// Sets `hub/info` fields; the changed ones are announced
    /// (`hub_updated`, topic `network`).
    fn set_infos<const N: usize>(&mut self, fields: [(&'static str, serde_json::Value); N]) {
        let mut changed = serde_json::Map::new();
        for (k, v) in fields {
            if self.api.set_info(k, v.clone()) {
                changed.insert(k.into(), v);
            }
        }
        if !changed.is_empty() {
            changed.insert("topic".into(), "hub_updated".into());
            self.engine.network_event(serde_json::Value::Object(changed));
        }
    }

    /// Every session: the coordinator IEEE (a restore may give the NCP the
    /// backup's: binds and the IAS CIE address follow it) and the NCP's
    /// board. Once per process, when the first session is up (the backend
    /// has registered the hub endpoint by then): the hub endpoint and the
    /// automations.
    fn register(&mut self, info: &NcpInfo) {
        if let Some(ieee) = info.ieee.map(u64::from_le_bytes) {
            if self.registered && ieee != self.engine.cfg.coordinator_ieee {
                warn!("app: coordinator now {ieee:016X} (was {:016X})", self.engine.cfg.coordinator_ieee);
                // Binds to the hub and IAS CIE addresses name the old one.
                if self.engine.cfg.coordinator_ieee != 0 {
                    self.engine.coordinator_changed();
                }
            }
            self.engine.cfg.coordinator_ieee = ieee;
            self.status.lock().unwrap().coordinator_ieee = Some(ieee);
            self.set_infos([
                ("coordinator_ieee", format!("{ieee:016x}").into()),
                ("ncp_board", info.board.clone().into()),
                ("ncp_product", info.product.clone().into()),
                // The NCP's firmware as its backend names it (Z-Stack:
                // SYS_VERSION's product, build, MT version, transport).
                ("ncp_fw", info.fw.clone().into()),
            ]);
        }
        if self.registered {
            return;
        }
        self.registered = true;
        self.engine.cfg.hub_endpoint = self.cfg.endpoint.ep;
        info!("app: hub endpoint {} registered, coordinator {:016X}", self.cfg.endpoint.ep, self.engine.cfg.coordinator_ieee);
        self.with_automations(|a, w, clk| a.started(w, clk));
    }

    /// Once per NCP session: the NCP's devices are read
    /// ([`Self::own_outcome`] imports them).
    pub(super) fn import_ncp_devices(&mut self, cookie: Option<u32>) {
        let Some(cookie) = cookie else { return };
        if self.imported_in == Some(cookie)
            || self.import.is_some()
            || self.import_retry.is_some_and(|(c, t)| c == cookie && Instant::now() < t)
        {
            return;
        }
        match self.engine.transport.submit_own(Request::DeviceInventory) {
            Ok(id) => self.import = Some((id, cookie, self.import_gen)),
            Err(e) => {
                warn!("app: NCP device inventory: {e}");
                self.import_retry = Some((cookie, Instant::now() + Duration::from_secs(30)));
            }
        }
    }

    /// The outcome of the app's own request (the device inventory): devices
    /// the NCP knows and the engine does not are added as if they had just
    /// joined (interview, then configure). A sleepy device answers when it
    /// next polls.
    pub(super) fn own_outcome(&mut self, id: RequestId, o: Outcome, now: Millis) {
        if let Outcome::Done(t) = &o
            && self.mfr_outcome(id, t, now)
        {
            return;
        }
        let Some((_, cookie, generation)) = self.import.filter(|(r, ..)| *r == id) else { return };
        let Outcome::Done(t) = o else { return };
        self.import = None;
        match t {
            Terminal::Done(Reply::Inventory(inv)) => self.import_devices(&inv, cookie, generation, now),
            t => {
                match t {
                    Terminal::Refused(e) | Terminal::NotDelivered(e) | Terminal::Unknown(e) => {
                        warn!("app: NCP device inventory: {e}")
                    }
                    _ => warn!("app: NCP device inventory: no devices in the answer"),
                }
                self.import_retry = Some((cookie, Instant::now() + Duration::from_secs(30)));
            }
        }
        let ready = self.engine.transport.status().session == CoordSession::Ready && self.records.verified();
        self.refresh(ready, now);
    }

    /// The unknown states of restored devices are read once per NCP session
    /// (the registry keeps devices, not live states), after the import of the NCP's
    /// devices, whose interviews go first, as before.
    pub(super) fn refresh(&mut self, ready: bool, now: Millis) {
        if self.registered && !self.refreshed && ready && self.import.is_none() {
            self.refreshed = true;
            let n = self.engine.refresh_unknown(now);
            if n > 0 {
                info!("app: reading {n} unknown states of restored devices");
            }
        }
    }

    fn import_devices(&mut self, inv: &hub_coord::Inventory, cookie: u32, generation: u32, now: Millis) {
        if generation == self.import_gen {
            self.imported_in = Some(cookie);
        }
        let (mut added, mut removed, mut kept) = (0, 0, 0);
        for d in &inv.devices {
            let Some(nwk) = d.nwk.filter(|n| *n < 0xFFF8) else { continue };
            if self.engine.devices().any(|x| x.ieee() == Some(d.ieee)) {
                continue;
            }
            // Removed by the operator, or left: back only when it joins.
            if self.removed.contains(d.ieee) || self.registry.is_departed(&hub_devices::hub::zigbee_id(d.ieee)) {
                removed += 1;
                continue;
            }
            // Its stored record is not loaded: a device made now would
            // replace it (its name, its settings).
            if self.registry.unloaded_device(&hub_devices::hub::zigbee_id(d.ieee)).is_some() {
                kept += 1;
                continue;
            }
            self.engine.transport.nwk.insert(d.ieee, nwk);
            self.engine.on_device_joined(d.ieee, nwk, now);
            self.ncp_imported.insert(d.ieee);
            added += 1;
        }
        self.imported += added;
        self.removed_skipped += removed;
        if added > 0 || removed > 0 || kept > 0 || !inv.unsupported.is_empty() {
            info!(
                "app: imported {added} of {} NCP devices, {removed} removed ones and {kept} with a stored record not loaded skipped (not answered by the NCP: {:04X?})",
                inv.devices.len(),
                inv.unsupported
            );
        }
    }
}
