//! Indications: APS frames from devices, child polls, liveness, and the
//! answers that complete outstanding requests; the hub endpoint's Time
//! server and Poll Control client.

use super::*;

/// One Time cluster attribute (ZCL 3.12.2) for the hub's clock at `now`.
pub fn time_attr(c: &Clock, now: Millis, attr: u16) -> zf::ReadRecord {
    let utc = (crate::device::wall_ms(now).div_euclid(1000) - ZCL_EPOCH_UNIX).clamp(0, 0xFFFF_FFFE)
        as u32;
    let in_dst = c.dst.is_some_and(|(s, e, _)| {
        if s <= e {
            utc >= s && utc < e
        } else {
            utc >= s || utc < e
        }
    });
    let shift = c.dst.map_or(0, |d| d.2);
    let std = utc.wrapping_add_signed(c.tz_s);
    let (ty, v): (ZclType, u64) = match attr {
        0x0000 => (
            ZclType::UTC,
            if c.synced {
                u64::from(utc)
            } else {
                0xFFFF_FFFF
            },
        ),
        // Master | MasterZoneDst. Synchronized is for a non-master clock.
        0x0001 => (ZclType(0x18), if c.synced { 0x05 } else { 0 }),
        0x0002 => (ZclType(0x2B), c.tz_s as u32 as u64),
        0x0003 => (ZclType(0x23), u64::from(c.dst.map_or(0, |d| d.0))),
        0x0004 => (ZclType(0x23), u64::from(c.dst.map_or(0, |d| d.1))),
        0x0005 => (ZclType(0x2B), shift as u32 as u64),
        0x0006 | 0x0007 if !c.synced => (ZclType::U32, 0xFFFF_FFFF),
        0x0006 => (ZclType(0x23), u64::from(std)),
        0x0007 => (
            ZclType(0x23),
            u64::from(if in_dst {
                std.wrapping_add_signed(shift)
            } else {
                std
            }),
        ),
        0x0008 => (ZclType::UTC, u64::from(c.last_set.unwrap_or(0xFFFF_FFFF))),
        0x0009 => (ZclType::UTC, 0xFFFF_FFFF),
        _ => {
            return zf::ReadRecord {
                attr,
                status: Status::UNSUPPORTED_ATTRIBUTE,
                value: None,
            };
        }
    };
    let value = if matches!(ty.0, 0x2B) {
        ZclValue::Int(i64::from(v as u32 as i32))
    } else {
        ZclValue::Uint(v)
    };
    zf::ReadRecord {
        attr,
        status: Status::SUCCESS,
        value: Some(TypedValue { ty, value }),
    }
}

/// How much of a frame's payload the frame history and its subscribers
/// get: all of it, but of a Green Power command only which it is. It may
/// carry a Green Power device's key.
fn shown(i: &ApsIndication) -> usize {
    let len = i.payload.len();
    let gp = i.profile == crate::zcl::PROFILE_GP || i.cluster == cl::GREEN_POWER;
    if gp && i.payload.first().is_some_and(|fc| fc & 0x03 == 0x01) {
        len.min(3)
    } else {
        len
    }
}

impl<T: ZigbeeTransport> Hub<T> {
    /// `EVT_APS_DATA_INDICATION`.
    pub fn on_aps_indication(&mut self, ind: ApsIndication, now: Millis) {
        self.rx_n = self.rx_n.wrapping_add(1);
        // Named by its IEEE it is that device or none of the hub's: its
        // short address may be another's by now.
        let id = match ind.src_ieee.filter(|i| *i != 0) {
            Some(i) => Some(zigbee_id(i)).filter(|i| self.devices.contains_key(i)),
            None => self.id_by_nwk(ind.src_nwk),
        };
        if ind.profile == 0 && ind.cluster == zdo::cluster::DEVICE_ANNCE {
            self.handle_zdo(id.as_deref().unwrap_or(""), &ind, now);
            return;
        }
        let Some(id) = id else { return };
        // Its IEEE with another short address: it rejoined unseen.
        if ind.src_ieee.map(zigbee_id).as_ref() == Some(&id)
            && ind.src_nwk < 0xFFF8
            && self
                .devices
                .get(&id)
                .is_some_and(|d| d.nwk() != Some(ind.src_nwk))
        {
            self.renumber(&id, ind.src_nwk);
        }
        let kept = shown(&ind);
        #[cfg(feature = "advanced")]
        self.tap_rx(&id, &ind, kept, now);
        self.seen(&id, Some(ind.lqi), ind.rssi(), now);
        if let Some(d) = self.devices.get_mut(&id) {
            d.awake_until = now + AWAKE_AFTER_RX_MS;
            d.diag
                .frame(now, ind.cluster, &ind.payload, kept, self.cfg.diag_frames);
        }
        if let Some(budget) = self.cfg.diag_frames_bytes {
            self.frames_budget(budget);
        }
        // A Check-in Response has to precede the traffic that needs fast polling.
        let poll_control = ind.profile != 0 && ind.cluster == cl::POLL_CONTROL;
        if !poll_control {
            self.flush_queue(&id, now);
        }
        // Before the frame is handled: what it changes (a new SWBuildID)
        // finds the imported device verified.
        self.import_contact(&id, now);
        if ind.profile == 0 {
            self.handle_zdo(&id, &ind, now);
        } else {
            self.handle_zcl(&id, &ind, now);
            if poll_control {
                self.flush_queue(&id, now);
            }
        }
        self.pump_configure(&id, now);
        #[cfg(feature = "cold-data")]
        self.trim_if_loaded();
    }

    /// A child of the NCP polled it (ZRHP `EVT_CHILD_POLL`): as an uplink,
    /// heard from, awake, and what waits for it goes out now (the NCP holds
    /// it for the child's next poll), unless the ACK to the poll had Frame
    /// Pending set (`frame_pending`: the NCP is delivering a frame to it).
    /// A hint, rate-limited by the NCP: the queue still waits for frames
    /// when no report comes.
    pub fn on_child_poll(&mut self, ieee: Option<u64>, nwk: u16, frame_pending: bool, now: Millis) {
        let ieee = ieee.filter(|i| *i != 0);
        let id = match ieee {
            Some(i) => Some(zigbee_id(i)).filter(|i| self.devices.contains_key(i)),
            None => self.id_by_nwk(nwk),
        };
        let Some(id) = id else {
            return;
        };
        if ieee.is_some()
            && nwk < 0xFFF8
            && self.devices.get(&id).is_some_and(|d| d.nwk() != Some(nwk))
        {
            self.renumber(&id, nwk);
        }
        self.seen(&id, None, None, now);
        if let Some(d) = self.devices.get_mut(&id) {
            d.awake_until = d.awake_until.max(now + AWAKE_AFTER_RX_MS);
        }
        if !frame_pending {
            self.flush_queue(&id, now);
        }
    }

    /// Any frame from a device: last_seen, link quality, availability; a
    /// data poll (no LQI, no RSSI): last_seen and availability.
    pub(crate) fn seen(&mut self, id: &str, lqi: Option<u8>, rssi: Option<i8>, now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        let was = d.available;
        // Throttled against the last publication, not the previous frame: a
        // device sending more than once a minute would never be published.
        let minute_passed = d
            .last_seen_published
            .get()
            .is_none_or(|t| now.saturating_sub(t) >= 60_000);
        if minute_passed || !was {
            d.last_seen_published = Stamp::at(now);
        }
        d.last_seen = Stamp::at(now);
        // The first LQI since a restart replaces a kept one: published.
        let fresh = d.link_stale && lqi.is_some();
        if lqi.is_some() {
            d.link_stale = false;
            d.lqi = lqi;
        }
        if rssi.is_some() {
            d.rssi = rssi;
        }
        d.available = true;
        d.left = false;
        if let Some(w) = d.wait.if_set() {
            w.check = None;
        }
        d.wait.tidy();
        let restored = std::mem::take(&mut d.configure_restored);
        if !was && let Some(n) = self.notes.get_mut(id) {
            n.unavailable = None;
        }
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        let mut fields = Vec::new();
        // A data poll (no LQI, no RSSI) leaves the link's entities as they are.
        if lqi.is_some() || !was {
            let v = d.lqi.map_or(Value::Null, |v| Value::Int(i64::from(v)));
            fields.push((DeviceField::Linkquality, v));
        }
        if rssi.is_some() || !was {
            let v = d.rssi.map_or(Value::Null, |v| Value::Int(i64::from(v)));
            fields.push((DeviceField::Rssi, v));
        }
        if minute_passed || !was {
            fields.push((DeviceField::LastSeen, Value::Float(ts(now))));
        }
        let mut touched = Vec::new();
        for (f, v) in fields {
            for i in 0..d.entities.len() {
                if !d.entities[i].orphaned
                    && matches!(d.entities[i].r.def.value.binding, Binding::DeviceField(x) if x == f)
                {
                    set_value(d, i, None, v.clone(), now);
                    touched.push(d.uid(i));
                }
            }
        }
        if !was || minute_passed || fresh {
            self.emit(HubEvent::DeviceUpdated(id.to_string()));
        }
        // Its first frame since boot: the ops queued before the restart
        // (results missing) go again; nothing done is repeated. Its zones
        // may have lost their enrollment meanwhile (a reset, an NCP
        // restored with another IEEE address): checked.
        if restored {
            self.redo_configure(id, now);
            #[cfg(not(feature = "no-config-recheck"))]
            self.recheck_configure(id, false, now);
        }
        let Some(d) = self.devices.get(id) else {
            return;
        };
        if !was {
            let uids: Vec<String> = d.entities.iter().map(|e| e.uid(&d.id)).collect();
            for u in uids {
                self.publish_state(&u);
            }
        } else {
            for u in touched {
                self.publish_state(&u);
            }
        }
    }

    fn handle_zcl(&mut self, id: &str, ind: &ApsIndication, now: Millis) {
        let Ok(frame) = ZclFrame::parse(&ind.payload) else {
            if let Some(d) = self.devices.get_mut(id) {
                d.diag.count("malformed_zcl");
            }
            return;
        };
        #[cfg(feature = "advanced")]
        self.console_answer(id, ind.cluster, &frame);
        // What fell due since the last tick goes before this frame.
        self.fire_due(id, now);
        let h = frame.header;
        let ep = ind.src_ep;
        self.stub_endpoint(id, ep, ind.profile, ind.cluster);
        let mut needs_default_rsp =
            !h.disable_default_response && ind.group.is_none() && !ind.broadcast;
        match (h.frame_type, h.cmd) {
            (FrameType::Global, global::READ_ATTRIBUTES_RSP) => {
                needs_default_rsp = false;
                let recs = zf::parse_read_attributes_rsp(&frame.payload).unwrap_or_default();
                let purpose = self
                    .take_pending(id, ind.cluster, &frame)
                    .map(|p| p.purpose);
                let mut values = Vec::new();
                let mut structural = false;
                if let Some(d) = self.devices.get_mut(id) {
                    for r in &recs {
                        match (&r.value, r.status) {
                            (Some(v), _) => {
                                let (sc, vc) = d.attr_set(
                                    ep,
                                    ind.cluster,
                                    r.attr,
                                    h.mfr,
                                    Some(v.value.clone()),
                                );
                                structural |= sc || (vc && is_structural(ind.cluster, r.attr));
                                values.push((r.attr, v.clone()));
                            }
                            (None, Status::UNSUPPORTED_ATTRIBUTE) => {
                                structural |= d.attr_set(ep, ind.cluster, r.attr, h.mfr, None).0;
                            }
                            _ => {}
                        }
                    }
                }
                // Identity strings and versions from any answer (an
                // interview read stores them, others only fill gaps).
                if ind.cluster == cl::BASIC && !matches!(purpose, Some(Purpose::Identity)) {
                    let solicited =
                        matches!(purpose, Some(Purpose::Interview(InterviewStep::Basic(_))));
                    structural |= self.learn_basic(id, &values, solicited, now);
                }
                match purpose {
                    Some(Purpose::Interview(step)) => {
                        self.interview_read(id, step, ind.cluster, &recs, now)
                    }
                    Some(Purpose::Configure(key)) => {
                        self.configure_done(id, &key, true, "SUCCESS".into(), now)
                    }
                    Some(Purpose::GpProbe(nwk)) => self.gp_probe_result(nwk, &recs, now),
                    Some(Purpose::Identity) => self.identity_read(id, &recs, now),
                    #[cfg(not(feature = "no-config-recheck"))]
                    Some(Purpose::Recheck) => self.recheck_ias(id, &recs, now),
                    _ => {}
                }
                self.dispatch_attrs(id, ep, ind.cluster, h.mfr, &values, false, now);
                if structural {
                    self.maybe_reresolve(id, now);
                }
            }
            (FrameType::Global, global::REPORT_ATTRIBUTES) => {
                let mut recs = zf::parse_report_lenient(ind.cluster, &frame.payload);
                if ind.cluster == cl::BASIC {
                    lumi::ff02_as_ff01(&mut recs);
                }
                let mfr = lumi::report_mfr(ind.cluster, h.mfr, &recs);
                let mut structural = false;
                if let Some(d) = self.devices.get_mut(id) {
                    // What it reports, the template's poll leaves out.
                    let polled = d.resolution.electrical_poll != 0
                        && ep == 1
                        && matches!(ind.cluster, cl::ELECTRICAL | cl::METERING);
                    for (a, v) in &recs {
                        let (sc, vc) = d.attr_set(ep, ind.cluster, *a, mfr, Some(v.value.clone()));
                        structural |= sc || (vc && is_structural(ind.cluster, *a));
                        if polled {
                            d.configure.poll_at.insert((1, ind.cluster, *a), now);
                        }
                    }
                }
                if ind.cluster == cl::BASIC {
                    structural |= self.learn_basic(id, &recs, false, now);
                }
                // Before the values: an entity the report makes (a Xiaomi
                // sensor's undescribed cluster) gets this report's value.
                if structural {
                    self.maybe_reresolve(id, now);
                }
                self.dispatch_attrs(id, ep, ind.cluster, mfr, &recs, true, now);
                // Triggers on reports (6.7, 17.4).
                self.dispatch_command(id, ep, ind.cluster, &frame, &recs, now);
                if ind.cluster == cl::ON_OFF {
                    self.client_on_off(id, ep, h.tsn, &recs, now);
                }
                self.lumi_report(id, ep, ind.cluster, &recs, now);
            }
            (FrameType::Global, global::WRITE_ATTRIBUTES_RSP) => {
                needs_default_rsp = false;
                let recs = zf::parse_write_attributes_rsp(&frame.payload).unwrap_or_default();
                let st = recs
                    .iter()
                    .map(|r| r.0)
                    .find(|s| *s != Status::SUCCESS)
                    .unwrap_or(Status::SUCCESS);
                self.complete_tsn(id, ind.cluster, &frame, st, now);
            }
            (FrameType::Global, global::CONFIGURE_REPORTING_RSP) => {
                needs_default_rsp = false;
                let recs = zf::parse_configure_reporting_rsp(&frame.payload).unwrap_or_default();
                let mut refused = false;
                if let Some(d) = self.devices.get_mut(id) {
                    for (st, a) in &recs {
                        if let (Some(a), true) = (a, *st != Status::SUCCESS) {
                            if !d.configure.unreportable.contains(&(ep, ind.cluster, *a)) {
                                d.configure.unreportable.push((ep, ind.cluster, *a));
                                d.configure.poll_at.insert((ep, ind.cluster, *a), now);
                                refused = true;
                            }
                            d.diag.configure.insert(
                                format!("report:{ep}:0x{:04x}:0x{a:04x}", ind.cluster).into(),
                                st.name().into(),
                            );
                        }
                    }
                    // The record's `support_gaps` (while it is interviewed,
                    // its end updates the record).
                    refused &= d.interview == InterviewStep::Done
                        && d.resolution
                            .layers
                            .iter()
                            .all(|l| l.source == LayerSource::Generic);
                }
                if refused {
                    self.emit(HubEvent::DeviceUpdated(id.to_string()));
                }
                self.complete_tsn(id, ind.cluster, &frame, Status::SUCCESS, now);
            }
            (FrameType::Global, global::READ_REPORTING_CONFIG_RSP) => {
                needs_default_rsp = false;
                self.reporting_rsp(id, ep, ind.cluster, &frame, now);
            }
            (FrameType::Global, global::DEFAULT_RSP) => {
                needs_default_rsp = false;
                if let Ok((_, st)) = zf::parse_default_rsp(&frame.payload) {
                    self.complete_tsn(id, ind.cluster, &frame, st, now);
                }
            }
            (FrameType::Global, global::READ_ATTRIBUTES) => {
                needs_default_rsp = false;
                if ind.dst_ep == self.cfg.hub_endpoint
                    && ind.group.is_none()
                    && !ind.broadcast
                    && !frame.payload.is_empty()
                    && let Ok(attrs) = zf::parse_read_attributes(&frame.payload)
                {
                    self.serve_read(id, ind, h, &attrs, now);
                }
            }
            (FrameType::Global, _) => needs_default_rsp = false,
            (FrameType::Cluster, _)
                if h.direction == Direction::ClientToServer
                    && self.app_clusters.contains(&ind.cluster) =>
            {
                self.app_frames.push(AppFrame {
                    device: id.to_string(),
                    ep,
                    cluster: ind.cluster,
                    header: ZclHeader {
                        disable_default_response: !needs_default_rsp,
                        ..h
                    },
                    payload: frame.payload,
                });
                return;
            }
            (FrameType::Cluster, cmd) => {
                if h.direction == Direction::ServerToClient {
                    self.cluster_response(id, ind.cluster, &frame, now);
                }
                let handled = match ind.cluster {
                    cl::TUYA => {
                        // Its own answer (time, gateway status) instead.
                        needs_default_rsp &= !self.handle_tuya(id, ep, &h, &frame.payload, now);
                        true
                    }
                    cl::IAS_ZONE if h.direction == Direction::ServerToClient && cmd == 0x00 => {
                        // A notification sent again (same TSN) is no new alarm.
                        if frame.payload.len() >= 2
                            && !self.duplicate(id, ep, ind.cluster, &h, 0, now)
                        {
                            let zs = u16::from_le_bytes([frame.payload[0], frame.payload[1]]);
                            let tv = TypedValue::uint(ZclType::MAP16, u64::from(zs));
                            if let Some(d) = self.devices.get_mut(id) {
                                d.attr_set(ep, cl::IAS_ZONE, 0x0002, None, Some(tv.value.clone()));
                            }
                            let recs = [(0x0002, tv)];
                            self.dispatch_attrs(id, ep, cl::IAS_ZONE, None, &recs, true, now);
                            self.dispatch_command(id, ep, cl::IAS_ZONE, &frame, &recs, now);
                        }
                        true
                    }
                    // A keypad: the panel answers (its events fire too).
                    #[cfg(not(feature = "no-ias-ace"))]
                    cl::IAS_ACE
                        if h.direction == Direction::ClientToServer
                            && ind.group.is_none()
                            && !ind.broadcast =>
                    {
                        needs_default_rsp &= !self.handle_ace(id, ep, &h, &frame.payload, now);
                        false
                    }
                    cl::IAS_ZONE if h.direction == Direction::ServerToClient && cmd == 0x01 => {
                        needs_default_rsp = false;
                        let zone = self.zone_id(id, ep);
                        let f = Self::enroll_rsp(h.tsn, zone);
                        self.send_zcl(id, ep, cl::IAS_ZONE, f, Purpose::None, now);
                        true
                    }
                    cl::GROUPS | cl::SCENES
                        if h.direction == Direction::ServerToClient
                            && self.zg_zcl(id, ind.cluster, &frame) =>
                    {
                        self.zg_next(now);
                        needs_default_rsp = false;
                        true
                    }
                    cl::POLL_CONTROL
                        if cmd == 0x00
                            && h.direction == Direction::ServerToClient
                            && h.mfr.is_none()
                            && frame.payload.is_empty()
                            && ind.dst_ep == self.cfg.hub_endpoint
                            && !ind.broadcast
                            && ind.group.is_none() =>
                    {
                        needs_default_rsp = false;
                        self.check_in(id, ep, h.tsn, now);
                        true
                    }
                    _ => false,
                };
                if !handled {
                    self.dispatch_command(id, ep, ind.cluster, &frame, &[], now);
                }
            }
        }
        if needs_default_rsp && self.default_rsp_wanted(id, ep, ind.cluster, &h, now) {
            let tsn = h.tsn;
            let f = ZclFrame {
                header: ZclHeader {
                    frame_type: FrameType::Global,
                    mfr: h.mfr,
                    direction: if h.direction == Direction::ClientToServer {
                        Direction::ServerToClient
                    } else {
                        Direction::ClientToServer
                    },
                    disable_default_response: true,
                    tsn,
                    cmd: global::DEFAULT_RSP,
                },
                payload: zf::default_rsp(h.cmd, Status::SUCCESS),
            };
            self.send_default_rsp(id, ep, ind.cluster, &f, now);
        }
    }

    /// Sends the Default Response `f`, unless [`DEFAULT_RSPS`] earlier ones
    /// to the device have not got through yet.
    #[inline(never)]
    fn send_default_rsp(&mut self, id: &str, ep: u8, cluster: u16, f: &ZclFrame, now: Millis) {
        let transport = &self.transport;
        self.default_rsps.retain(|(r, _)| transport.in_flight(*r));
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        let ieee = d.ieee().unwrap_or_default();
        let waiting = self.default_rsps.iter().filter(|(_, i)| *i == ieee);
        if waiting.count() >= DEFAULT_RSPS {
            d.diag.count("default_response_skipped");
            return;
        }
        let d = &self.devices[id];
        let req = self.zcl_request(d, ep, cluster, f);
        let sent = self.send_or_queue(id, req, Purpose::None, f.header.tsn, false, now);
        if let Ok(Some(r)) = sent {
            self.default_rsps.push((r, ieee));
        }
    }

    /// Whether the Default Response the frame asks for goes out: not where
    /// the device's definition says it gets none (`x-no-default-response`),
    /// nor a second time for the same frame (`ep`, cluster, TSN, command)
    /// within [`DEDUP_MS`]: a frame received twice (zigbee-herdsman
    /// answers a TSN once). A retry after that is answered again.
    #[inline(never)]
    fn default_rsp_wanted(
        &mut self,
        id: &str,
        ep: u8,
        cluster: u16,
        h: &ZclHeader,
        now: Millis,
    ) -> bool {
        let specific = h.frame_type == FrameType::Cluster;
        let silenced = self.devices.get(id).is_none_or(|d| {
            zdef::defrsp::silences(&d.resolution.no_default_rsp, cluster, h.cmd, specific)
        });
        // Apart from the commands' own keys: bit 56.
        !silenced && !self.duplicate(id, ep, cluster, h, 1 << 56 | u64::from(specific) << 48, now)
    }

    /// The IAS zone ID of zone endpoint `ep` of `id` (ZCL 8.2, Zone
    /// Enroll Response): the one assigned before, else the lowest one
    /// (0x00–0xFE) no other zone of the hub has, kept with the device (its
    /// record; freed when it is removed). `None`: every ID is taken.
    #[inline(never)]
    pub(crate) fn zone_id(&mut self, id: &str, ep: u8) -> Option<u8> {
        let mut used = [false; 0xFF];
        for d in self.devices.values() {
            for (e, z) in d.zones() {
                if e == ep && d.id == id {
                    return Some(z);
                }
                if let Some(u) = used.get_mut(usize::from(z)) {
                    *u = true;
                }
            }
        }
        let z = used.iter().position(|u| !u)? as u8;
        let d = self.devices.get_mut(id)?;
        let mut zones: Vec<(u8, u8)> = d.zones().collect();
        zones.push((ep, z));
        d.set_zones(&zones);
        self.updated(id);
        Some(z)
    }

    /// After the records are loaded: a zone ID two zones have (records of
    /// another hub) stays with the first, the other zone gets another one
    /// and is enrolled again; zone endpoints without an ID (paired before
    /// IDs were kept) get one, so that no stored ID is handed out again.
    #[inline(never)]
    pub fn assign_zones(&mut self) {
        let mut used = [false; 0xFF];
        let mut missing: Vec<(String, u8)> = Vec::new();
        for d in self.devices.values_mut() {
            if d.zone == 0 && d.ident().ep_with(Ep::IAS).is_none() {
                continue;
            }
            let mut zones: Vec<(u8, u8)> = d.zones().collect();
            let n = zones.len();
            zones.retain(|&(_, z)| match used.get_mut(usize::from(z)) {
                Some(u) if !*u => {
                    *u = true;
                    true
                }
                _ => false,
            });
            if zones.len() != n {
                d.set_zones(&zones);
                crate::configure::forget_enrollment(d);
            }
            for e in d.ident().eps() {
                if e.has(Ep::IAS) && !zones.iter().any(|z| z.0 == e.ep) {
                    missing.push((d.id.clone(), e.ep));
                }
            }
        }
        for (id, ep) in missing {
            self.zone_id(&id, ep);
        }
    }

    /// Zone Enroll Response (client → server, no Default Response): `zone`
    /// with success, or Too Many Zones (0x03) with the invalid ID 0xFF.
    pub(crate) fn enroll_rsp(tsn: u8, zone: Option<u8>) -> ZclFrame {
        ZclFrame {
            header: ZclHeader {
                frame_type: FrameType::Cluster,
                mfr: None,
                direction: Direction::ClientToServer,
                disable_default_response: true,
                tsn,
                cmd: 0x00,
            },
            payload: match zone {
                Some(z) => vec![0x00, z],
                None => vec![0x03, 0xFF],
            },
        }
    }

    /// A frame from an endpoint of a device whose endpoint list the
    /// interview has not got: kept as a stub endpoint (zigbee-herdsman
    /// creates endpoints the same way), with Basic as a server cluster
    /// once Basic frames came from it, so that the interview's Basic reads
    /// find it. Stubs ([`STUB_DEVICE_ID`]) give no entities; a Simple
    /// descriptor replaces them.
    fn stub_endpoint(&mut self, id: &str, ep: u8, profile: u16, cluster: u16) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        let i = d.ident();
        if i.active()
            || !i.eps().all(|e| e.has(Ep::STUB))
            || d.gp.is_some()
            || !(1..=240).contains(&ep)
        {
            return;
        }
        let basic = cluster == cl::BASIC;
        match i.ep(ep) {
            Some(e) if e.has(Ep::STUB) && basic && !e.has(Ep::BASIC) => {
                if let Some(e) = d.k_mut().fp.endpoints.iter_mut().find(|e| e.ep == ep) {
                    e.in_clusters.push(cl::BASIC);
                }
            }
            Some(_) => {}
            None => d.k_mut().fp.endpoints.push(EndpointFp {
                ep,
                profile,
                device_id: STUB_DEVICE_ID,
                in_clusters: if basic { vec![cl::BASIC] } else { Vec::new() },
                out_clusters: Vec::new(),
            }),
        }
    }

    fn poll_work(&self, id: &str, d: &Device) -> bool {
        !d.wait.queue.is_empty()
            || d.reads_due()
            || !d.configure.queue.is_empty()
            || d.configure.in_flight
            || self.pending.values().any(|p| p.device == id)
            || self.app_sent.iter().any(|p| p.device == id)
    }

    fn check_in(&mut self, id: &str, ep: u8, tsn: u8, now: Millis) {
        const TIMEOUT_QS: u8 = 40;
        let fast = self.devices.get(id).is_some_and(|d| self.poll_work(id, d));
        let f = ZclFrame {
            header: ZclHeader {
                frame_type: FrameType::Cluster,
                mfr: None,
                direction: Direction::ClientToServer,
                disable_default_response: true,
                tsn,
                cmd: 0x00,
            },
            payload: vec![u8::from(fast), if fast { TIMEOUT_QS } else { 0 }, 0],
        };
        self.send_zcl(id, ep, cl::POLL_CONTROL, f, Purpose::None, now);
        if let Some(d) = self.devices.get_mut(id) {
            if fast {
                d.wait.fast_poll = Some((ep, now + Millis::from(TIMEOUT_QS) * 250));
            } else if let Some(w) = d.wait.if_set() {
                w.fast_poll = None;
            }
        }
    }

    pub(super) fn finish_fast_poll(&mut self, id: &str, now: Millis) {
        let Some(d) = self.devices.get(id) else {
            return;
        };
        let Some((ep, until)) = d.wait.fast_poll else {
            return;
        };
        let active = d.available && now < until && now <= d.awake_until;
        if active && self.poll_work(id, d) {
            return;
        }
        // Never queue a stale Stop for a later wake. The device has its own timeout.
        self.devices.get_mut(id).unwrap().wait.fast_poll = None;
        if active {
            let tsn = self.next_zcl_tsn();
            let mut stop = ZclFrame::command(FrameType::Cluster, tsn, 0x01, None, Vec::new());
            stop.header.disable_default_response = true;
            self.send_zcl(id, ep, cl::POLL_CONTROL, stop, Purpose::None, now);
        }
    }

    fn serve_read(
        &mut self,
        id: &str,
        ind: &ApsIndication,
        h: ZclHeader,
        attrs: &[u16],
        now: Millis,
    ) {
        let standard_server = h.mfr.is_none() && h.direction == Direction::ClientToServer;
        let model = self.devices.get(id).and_then(|d| d.ident().model_id());
        let app_version = super::ikea::app_version_for(model);
        let recs: Vec<_> = attrs
            .iter()
            .map(|&attr| {
                let value = match (standard_server, ind.cluster, attr) {
                    (true, cl::TIME, _) => return time_attr(&self.cfg.clock, now, attr),
                    (true, cl::BASIC, 0) => Some(TypedValue::uint(ZclType::U8, 8)),
                    (true, cl::BASIC, 1) => {
                        app_version.map(|v| TypedValue::uint(ZclType::U8, v.into()))
                    }
                    // PowerSource varies by host and board: Unknown.
                    (true, cl::BASIC, 7) => Some(TypedValue::uint(ZclType::ENUM8, 0)),
                    _ => None,
                };
                zf::ReadRecord {
                    attr,
                    status: if value.is_some() {
                        Status::SUCCESS
                    } else {
                        Status::UNSUPPORTED_ATTRIBUTE
                    },
                    value,
                }
            })
            .collect();
        let Ok(payload) = zf::read_attributes_rsp(&recs) else {
            return;
        };
        let f = ZclFrame {
            header: ZclHeader {
                direction: match h.direction {
                    Direction::ClientToServer => Direction::ServerToClient,
                    Direction::ServerToClient => Direction::ClientToServer,
                },
                disable_default_response: true,
                cmd: global::READ_ATTRIBUTES_RSP,
                ..h
            },
            payload,
        };
        self.send_zcl(id, ind.src_ep, ind.cluster, f, Purpose::None, now);
    }

    /// Whether ZCL frame `f` of device `id` can be the answer to `p`, which
    /// has its sequence number: a device counts its own frames with the same
    /// numbers. It comes after the request, on its cluster, the other way,
    /// and answers its command. Its endpoint is not asked for, some devices
    /// answer from another one; and of a Default Response, the way or the
    /// command it names is enough.
    pub(crate) fn answers(&self, p: &Pending, id: &str, cluster: u16, f: &ZclFrame) -> bool {
        if p.device != id || p.req.cluster != cluster || p.rx == self.rx_n {
            return false;
        }
        let Some(&fc) = p.req.payload.first() else {
            return false;
        };
        // After the manufacturer code, if any, and the sequence number.
        let Some(&cmd) = p.req.payload.get(if fc & 0x04 == 0 { 2 } else { 4 }) else {
            return false;
        };
        let global = fc & 0x03 == 0;
        let back = (fc & 0x08 == 0) == (f.header.direction == Direction::ServerToClient);
        match (f.header.frame_type, f.header.cmd) {
            (FrameType::Global, global::DEFAULT_RSP) => back || f.payload.first() == Some(&cmd),
            (FrameType::Global, c) => {
                let answer = match cmd {
                    global::WRITE_ATTRIBUTES_UNDIVIDED => global::WRITE_ATTRIBUTES_RSP,
                    global::WRITE_ATTRIBUTES => global::WRITE_ATTRIBUTES_RSP,
                    // Read Attributes Structured.
                    0x0E => global::READ_ATTRIBUTES_RSP,
                    c => c.wrapping_add(1),
                };
                back && global && c == answer
            }
            (FrameType::Cluster, _) => back && !global,
        }
    }

    /// The hub's request that ZCL frame `f` answers ([`Self::answers`]).
    pub(crate) fn take_pending(&mut self, id: &str, cluster: u16, f: &ZclFrame) -> Option<Pending> {
        let k = (false, f.header.tsn);
        let p = self.pending.get(&k)?;
        if !self.answers(p, id, cluster, f) {
            return None;
        }
        self.pending.remove(&k)
    }

    /// A cluster-specific response to one of the hub's commands ends it as
    /// a Default Response would. Only the responses the hub knows count:
    /// a door lock answers Lock Door, Unlock Door, Toggle and Unlock with
    /// Timeout (0x00–0x03) with the response of the same ID, a status, and
    /// no Default Response. Any other frame of the device with a TSN that
    /// happens to match (a lock's Operation Event Notification) is not an
    /// answer.
    fn cluster_response(&mut self, id: &str, cluster: u16, f: &ZclFrame, now: Millis) {
        let (tsn, cmd) = (f.header.tsn, f.header.cmd);
        let known = matches!((cluster, cmd), (cl::DOOR_LOCK, 0x00..=0x03));
        let answers = known
            && self.pending.get(&(false, tsn)).is_some_and(|q| {
                matches!(q.purpose, Purpose::Command(_))
                    && self.answers(q, id, cluster, f)
                    && ZclFrame::parse(&q.req.payload).is_ok_and(|q| q.header.cmd == cmd)
            });
        if !answers {
            return;
        }
        let st = f.payload.first();
        let st = st.map_or(Status::SUCCESS, |s| Status(*s));
        self.complete_tsn(id, cluster, f, st, now);
    }

    fn complete_tsn(&mut self, id: &str, cluster: u16, f: &ZclFrame, st: Status, now: Millis) {
        let Some(p) = self.take_pending(id, cluster, f) else {
            return;
        };
        match p.purpose {
            Purpose::Command(t) => self.ticket_part_done(
                t,
                if st == Status::SUCCESS {
                    None
                } else {
                    Some(ApiError::zcl(st))
                },
                now,
            ),
            Purpose::Configure(key) => self.configure_done(id, &key, true, st.name().into(), now),
            Purpose::Group(op) => {
                self.zg_status(id, op, st);
                self.zg_next(now);
            }
            r @ Purpose::Reporting { .. } => self.reporting_failed(id, &r, Ok(st), now),
            // A Default Response instead of the answer of an interview
            // read (UNSUP_GENERAL_COMMAND …): the step failed, the
            // interview goes on.
            i @ Purpose::Interview(_) => self.fail_purpose(id, &i, ApiError::zcl(st), now),
            _ => {}
        }
    }
}
