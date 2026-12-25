//! Join, rejoin, announcement and the interview: the ZDO descriptors,
//! the Basic identity reads, partial interviews and their resumption.

use super::*;

/// The endpoints of `active` whose Simple descriptors the interview reads
/// and stores, in order: all, the GP endpoint (242) last. 242 is kept for
/// matching (zigbee-herdsman-converters' fingerprints list it);
/// GP-profile endpoints get no entities, binds or reporting.
pub fn interview_endpoints(active: &[u8]) -> Vec<u8> {
    let gp = crate::gp::GP_ENDPOINT;
    let mut eps: Vec<u8> = active.iter().copied().filter(|e| *e != gp).collect();
    if active.contains(&gp) {
        eps.push(gp);
    }
    eps
}

fn interview_eps(d: &Device) -> Vec<u8> {
    interview_endpoints(&d.k().active_eps)
}

/// Where a partial interview resumes: the first answer it lacks
/// ([`lacking`]).
fn resume_step(d: &Device) -> InterviewStep {
    lacking(d, InterviewStep::NodeDesc)
}

/// The first descriptor step from `from` on whose answer the device lacks
/// (the Node descriptor, the endpoint list, a Simple descriptor), else
/// the Basic reads (which batch failed is not kept: both are read again);
/// any later step as it is.
fn lacking(d: &Device, from: InterviewStep) -> InterviewStep {
    use InterviewStep::{ActiveEp, Basic, NodeDesc, SimpleDesc};
    let i = d.ident();
    let first = match from {
        NodeDesc if !i.node_desc() => return NodeDesc,
        NodeDesc | ActiveEp if !i.active() => return ActiveEp,
        NodeDesc | ActiveEp => 0,
        SimpleDesc(i) => i,
        s => return s,
    };
    let missing = interview_eps(d)
        .iter()
        .skip(first)
        .position(|&ep| i.ep(ep).is_none_or(|e| e.has(Ep::STUB)));
    missing.map_or(Basic(0), |j| SimpleDesc(first + j))
}

/// The step asked after one, `next` in the interview's order: a resumed
/// interview ([`Hub::resume_interview`]; `interview_resumes` is 0 in a
/// new or requested one) asks only what the device lacks, from `next` on,
/// so that a failure there loses nothing it knew.
pub(super) fn next_asked(d: &Device, next: InterviewStep) -> InterviewStep {
    if d.cold.interview_resumes > 0 {
        lacking(d, next)
    } else {
        next
    }
}

/// Device ID of a stub endpoint ([`Hub::stub_endpoint`]): one frames came
/// from while the device's endpoint list is unknown.
pub const STUB_DEVICE_ID: u16 = 0xFFFF;

/// An endpoint known from frames only, not from its Simple descriptor.
pub fn is_stub(e: &EndpointFp) -> bool {
    e.device_id == STUB_DEVICE_ID
}

/// The interview step asks the GP endpoint's descriptor: optional, a
/// failure does not make the interview partial.
pub(super) fn gp_step(d: &Device, step: InterviewStep) -> bool {
    matches!(step, InterviewStep::SimpleDesc(i)
        if interview_eps(d).get(i) == Some(&crate::gp::GP_ENDPOINT))
}

/// Whether the fingerprint field Basic attribute `attr` fills is known
/// (any other attribute: nothing to fill).
#[cfg(feature = "cold-data")]
fn basic_known(i: &crate::know::Ident, attr: u16) -> bool {
    use crate::know::Ident as I;
    match attr {
        0x0000 => i.knows(I::KNOWS_ZCL_VERSION),
        0x0001 => i.knows(I::KNOWS_APP_VERSION),
        0x0002 => i.knows(I::KNOWS_STACK_VERSION),
        0x0003 => i.hw_version().is_some(),
        0x0004 => i.manufacturer_name().is_some(),
        0x0005 => i.model_id().is_some(),
        0x0006 => i.knows(I::KNOWS_DATE_CODE),
        0x0007 => i.power_source().is_some(),
        0x4000 => i.sw_build_id().is_some(),
        _ => true,
    }
}

/// A Basic character string as the fingerprint keeps it: up to a NUL,
/// trailing spaces stripped; nothing when empty.
fn basic_text(v: &ZclValue) -> Option<String> {
    match v {
        ZclValue::String(s) => {
            let t = s.split('\0').next().unwrap_or("").trim_end();
            (!t.is_empty()).then(|| t.to_string())
        }
        _ => None,
    }
}

impl<T: ZigbeeTransport> Hub<T> {
    /// `EVT_DEVICE_JOINED` with an admitted decision.
    pub fn on_device_joined(&mut self, ieee: u64, nwk: u16, now: Millis) {
        self.device_joined(ieee, nwk, None, now);
    }

    /// [`Self::on_device_joined`]; `wait`: a new device's interview waits
    /// this long for the trust center's authorization
    /// ([`Self::on_authorized`]) or its announcement. A known device that
    /// joins is on the network: available again, whatever made it
    /// unavailable.
    pub(crate) fn device_joined(&mut self, ieee: u64, nwk: u16, wait: Option<Millis>, now: Millis) {
        let id = zigbee_id(ieee);
        if let Some(n) = self.notes.get_mut(&id) {
            n.asked_to_leave = false;
        }
        if let Some(d) = self.devices.get_mut(&id) {
            d.awake_until = now + AWAKE_AFTER_JOIN_MS;
            let back = d.left || !d.available;
            // An IAS zone that left the network forgot its CIE address and
            // its enrollment (and leaves again when it is not enrolled):
            // both go out again, first.
            let reenroll = d.left && d.ident().ep_with(Ep::IAS).is_some();
            if reenroll {
                crate::configure::forget_enrollment(d);
            }
            self.renumber(&id, nwk);
            if back {
                self.seen(&id, None, None, now);
            }
            if reenroll {
                self.drop_configure_in_flight(&id);
            }
            // Joined again before its authorization: it still waits,
            // unless it rejoined secured (it holds the network key).
            if self.awaiting_auth.iter().any(|(x, _)| *x == id) {
                if wait.is_none() {
                    self.authorized(&id, now);
                }
                return;
            }
            // Queued (enrollment first) before the rejoin sends anything.
            if reenroll {
                self.redo_configure(&id, now);
            }
            self.on_rejoin(&id, now);
            // Joined again without a leave the hub saw: reset, or restored
            // by an NCP that lost it? What it holds is checked.
            #[cfg(not(feature = "no-config-recheck"))]
            self.recheck_configure(&id, true, now);
            // Awake: what waits for it goes out (to its new address).
            self.flush_queue(&id, now);
            return;
        }
        if self.full() {
            self.full_refused += 1;
            let text = format!(
                "{{\"topic\":\"device_limit\",\"device\":\"{id}\",\"nwk\":{nwk},\"limit\":{}}}",
                self.devices.len()
            );
            self.emit(HubEvent::AppText {
                topic: "network",
                text,
            });
            return;
        }
        let mut d = Device::new(id.clone(), DeviceKind::Zigbee { ieee, nwk }, now);
        d.awake_until = now + AWAKE_AFTER_JOIN_MS;
        d.k_mut().paired = crate::templates::REVISION;
        self.give_back(&mut d);
        self.made.push(ieee);
        self.devices.insert(id.clone(), d);
        self.nwk_index.insert(nwk, ieee);
        self.emit(HubEvent::DeviceAdded(id.clone()));
        match wait {
            Some(w) => self.awaiting_auth.push((id, now + w)),
            None => self.interview_step(&id, InterviewStep::NodeDesc, now),
        }
    }

    /// The configure op in flight to a device that left and joined again
    /// (sent to its previous address, or parked for it) is dropped, not
    /// waited for: [`Self::redo_configure`] queues it again.
    fn drop_configure_in_flight(&mut self, id: &str) {
        let stale = |p: &Purpose| matches!(p, Purpose::Configure(_));
        self.pending
            .retain(|_, p| !(p.device == id && stale(&p.purpose)));
        if let Some(d) = self.devices.get_mut(id) {
            if let Some(w) = d.wait.if_set() {
                w.queue.retain(|q| !stale(&q.purpose));
            }
            d.configure.in_flight = false;
        }
    }

    /// `EVT_DEVICE_AUTHORIZED`: the trust center saw the device use its
    /// network key (or verified its link key); a new device's interview
    /// starts.
    pub fn on_authorized(&mut self, ieee: u64, nwk: u16, now: Millis) {
        let id = zigbee_id(ieee);
        let Some(d) = self.devices.get(&id) else {
            return;
        };
        if nwk < 0xFFF8 && d.nwk().is_some_and(|n| n != nwk) {
            self.renumber(&id, nwk);
        }
        self.authorized(&id, now);
    }

    /// The interview of a new device that waited for its authorization
    /// starts: whether it waited.
    pub(crate) fn authorized(&mut self, id: &str, now: Millis) -> bool {
        let Some(i) = self.awaiting_auth.iter().position(|(x, _)| x == id) else {
            return false;
        };
        self.awaiting_auth.swap_remove(i);
        if let Some(d) = self.devices.get_mut(id) {
            d.awake_until = d.awake_until.max(now + AWAKE_AFTER_RX_MS);
        }
        self.interview_step(id, InterviewStep::NodeDesc, now);
        true
    }

    /// Restarts the interview (`devices/reinterview`).
    pub fn reinterview(&mut self, id: &str, now: Millis) -> Result<(), ApiError> {
        // Knowledge out of RAM, or what a record that could not be read
        // left, while the store hides the network's records: interviewed
        // now (the device unreachable too), the record would be replaced by
        // what that interview learnt.
        #[cfg(feature = "cold-data")]
        if self
            .devices
            .get(id)
            .is_some_and(|d| !d.know.resident() || d.know.degraded())
            && self.devices.source().is_some_and(|s| !s.readable())
        {
            return Err(ApiError::new(
                "busy",
                "the device's stored record cannot be read now (the network's records are not adopted)",
            ));
        }
        let d = self
            .devices
            .get_mut(id)
            .ok_or_else(|| ApiError::new("not_found", format!("no device {id}")))?;
        if d.gp.is_some() {
            return Err(ApiError::new(
                "unsupported",
                "GP devices are not interviewed",
            ));
        }
        d.interview_partial = false;
        // Asked for: the automatic resumptions start over.
        if d.cold.is_set() {
            d.cold.interview_resumes = 0;
            d.cold.interview_resume_at = 0;
        }
        let mut k = d.k_mut();
        k.fp.endpoints.clear();
        // What a record that could not be read lost is learnt again; the
        // record is not written until then (`know::rebuilding`).
        #[cfg(feature = "cold-data")]
        let lost = std::mem::take(&mut k.degraded);
        drop(k);
        #[cfg(feature = "cold-data")]
        if lost
            && !d
                .cold
                .warnings
                .iter()
                .any(|w| w == crate::know::RECORD_UNREADABLE)
        {
            d.cold.warnings.push(crate::know::RECORD_UNREADABLE.into());
        }
        d.awake_until = d.awake_until.max(now + AWAKE_AFTER_RX_MS);
        self.interview_quirks.retain(|x| x != id);
        self.note_interview_start(id, true);
        self.interview_step(id, InterviewStep::NodeDesc, now);
        // The record says `in_progress` from now on.
        self.updated(id);
        Ok(())
    }

    fn on_rejoin(&mut self, id: &str, now: Millis) {
        let Some(d) = self.devices.get(id) else {
            return;
        };
        let interview = d.interview;
        let tuya_announce = d
            .resolution
            .tuya
            .as_ref()
            .is_some_and(|t| t.query_on_announce);
        let schema_ep = schema_endpoint(d);
        if interview != InterviewStep::Done && interview != InterviewStep::Configure {
            self.continue_interview(id, interview, now);
            return;
        }
        if self.devices.get(id).is_some_and(|d| d.imported != 0) {
            self.import_contact(id, now);
            if self.devices.get(id).is_some_and(|d| {
                d.interview != InterviewStep::Done && d.interview != InterviewStep::Configure
            }) {
                return;
            }
        }
        if tuya_announce {
            let _ = self.tuya_query(id, now);
        }
        if self.resume_interview(id, now) {
            // Basic, the self-description and configure follow in it.
            self.gp_target_announced(id, now);
            return;
        }
        // New firmware (an OTA upgrade, a reflash) shows in these first.
        self.refresh_identity(id, false, now);
        if let Some(ep) = schema_ep {
            self.read_attrs(
                id,
                ep,
                cl::ZRS_SCHEMA,
                Some(0x6D6B),
                &[0x0000, 0x0001, 0x0002, 0x0003],
                Purpose::Interview(InterviewStep::SchemaHeader),
                now,
            );
        }

        self.gp_target_announced(id, now);
        self.pump_configure(id, now);
    }

    /// A rejoin in the middle of the interview: its current step again.
    /// A request of it in flight to the device's current address is waited
    /// for instead (a join and the Device_annce of one rejoin both come
    /// here: one chain of requests, not two); one parked for the sleeping
    /// device or sent to its previous address is dropped and the step sent
    /// now.
    fn continue_interview(&mut self, id: &str, step: InterviewStep, now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        if let Some(w) = d.wait.if_set() {
            w.queue
                .retain(|q| !matches!(q.purpose, Purpose::Interview(_)));
        }
        let dst = ApsDst::Nwk(d.nwk().unwrap_or(0xFFFE));
        let mut in_flight = false;
        let mut stale = Vec::new();
        for (k, p) in &self.pending {
            if p.device == id && matches!(p.purpose, Purpose::Interview(_)) {
                if p.req.dst == dst {
                    in_flight = true;
                } else {
                    stale.push(*k);
                }
            }
        }
        for k in stale {
            self.pending.remove(&k);
        }
        if !in_flight {
            self.interview_step(id, step, now);
        }
    }

    /// Resumes a partial interview when the device rejoins or announces
    /// itself ([`INTERVIEW_RESUMES`]): only the answers it lacks are asked
    /// ([`resume_step`], [`next_asked`]), so what is known stays, and so do
    /// the user's names and settings. Once the interview is done (a device
    /// still being configured finishes first), not for imported devices
    /// (their verification comes first). `true`: resumed.
    fn resume_interview(&mut self, id: &str, now: Millis) -> bool {
        let Some(d) = self.devices.get_mut(id) else {
            return false;
        };
        if !d.interview_partial
            || d.interview != InterviewStep::Done
            || d.gp.is_some()
            || d.imported != 0
            || d.cold.interview_resumes >= INTERVIEW_RESUMES
            || now < d.cold.interview_resume_at
        {
            return false;
        }
        d.cold.interview_resume_at = now + (INTERVIEW_RESUME_MS << d.cold.interview_resumes);
        d.cold.interview_resumes += 1;
        d.interview_partial = false;
        let step = resume_step(d);
        self.interview_quirks.retain(|x| x != id);
        self.note_interview_start(id, false);
        self.interview_step(id, step, now);
        true
    }

    fn progress(&mut self, id: &str, step: InterviewStep) {
        if let Some(d) = self.devices.get_mut(id) {
            d.interview = step;
        }
        let name = netlog::step_name(step);
        self.emit(HubEvent::InterviewProgress {
            device: id.to_string(),
            step: name,
        });
    }

    /// Basic attributes the interview reads, one per request as
    /// zigbee-herdsman does (some devices, old Xiaomi ones among them, do
    /// not answer a read of several): the identity first
    /// ([`BASIC_IDENTITY`] of them), then the rest, which are optional (a
    /// failure does not make the interview partial).
    const BASIC_ATTRS: [u16; 9] = [
        0x0005, 0x0004, 0x0007, 0x0000, 0x0001, 0x0002, 0x0003, 0x0006, 0x4000,
    ];

    /// Sends the interview's `step`. A step with nothing to ask goes on
    /// to the next one here, in a loop (not a call of its own: no frame
    /// per step skipped on the app thread's stack).
    pub(super) fn interview_step(&mut self, id: &str, mut step: InterviewStep, now: Millis) {
        loop {
            self.progress(id, step);
            let Some(d) = self.devices.get(id) else {
                return;
            };
            let nwk = d.nwk().unwrap_or(0);
            match step {
                InterviewStep::NodeDesc => {
                    let tsn = self.next_zdo_tsn();
                    self.send_zdo(
                        id,
                        zdo::cluster::NODE_DESC_REQ,
                        zdo::nwk_req(tsn, nwk),
                        Purpose::Interview(step),
                        now,
                    );
                }
                InterviewStep::ActiveEp => {
                    let tsn = self.next_zdo_tsn();
                    self.send_zdo(
                        id,
                        zdo::cluster::ACTIVE_EP_REQ,
                        zdo::nwk_req(tsn, nwk),
                        Purpose::Interview(step),
                        now,
                    );
                }
                InterviewStep::SimpleDesc(i) => match interview_eps(d).get(i) {
                    Some(&ep) => {
                        let tsn = self.next_zdo_tsn();
                        self.send_zdo(
                            id,
                            zdo::cluster::SIMPLE_DESC_REQ,
                            zdo::simple_desc_req(tsn, nwk, ep),
                            Purpose::Interview(step),
                            now,
                        );
                    }
                    None => {
                        step = InterviewStep::Basic(0);
                        continue;
                    }
                },
                InterviewStep::Basic(i) => {
                    let ep = d.ident().ep_with(Ep::BASIC);
                    match (ep, Self::BASIC_ATTRS.get(i)) {
                        (Some(ep), Some(attr)) => self.read_attrs(
                            id,
                            ep,
                            cl::BASIC,
                            None,
                            &[*attr],
                            Purpose::Interview(step),
                            now,
                        ),
                        _ => {
                            self.resolve_device(id, now);
                            // `after_basic`, the schema's step in this loop.
                            let has_schema = self
                                .devices
                                .get(id)
                                .is_some_and(|d| schema_endpoint(d).is_some());
                            if has_schema {
                                step = InterviewStep::SchemaHeader;
                                continue;
                            }
                            self.start_configure(id, now);
                        }
                    }
                }
                InterviewStep::SchemaHeader => match schema_endpoint(d) {
                    Some(ep) => self.read_attrs(
                        id,
                        ep,
                        cl::ZRS_SCHEMA,
                        Some(0x6D6B),
                        &[0x0000, 0x0001, 0x0002, 0x0003],
                        Purpose::Interview(step),
                        now,
                    ),
                    None => self.start_configure(id, now),
                },
                InterviewStep::SchemaChunk(i) => {
                    if let Some(ep) = schema_endpoint(d) {
                        self.read_attrs(
                            id,
                            ep,
                            cl::ZRS_SCHEMA,
                            Some(0x6D6B),
                            &[0x0100 + i],
                            Purpose::Interview(step),
                            now,
                        );
                    }
                }
                InterviewStep::Configure => self.start_configure(id, now),
                InterviewStep::Done => {}
            }
            return;
        }
    }

    pub(super) fn handle_zdo(&mut self, id: &str, ind: &ApsIndication, now: Millis) {
        let Ok(msg) = ZdoMessage::parse(ind.cluster, &ind.payload) else {
            return;
        };
        if let ZdoMessage::DeviceAnnce {
            nwk,
            ieee,
            capability,
            ..
        } = msg
        {
            let did = zigbee_id(ieee);
            let prev = self.devices.get_mut(&did).map(|d| {
                d.diag.count("announces");
                d.nwk().filter(|p| *p != nwk)
            });
            self.net_log(netlog::NetEntry {
                at: now,
                ieee,
                nwk,
                prev: prev.flatten(),
                event: netlog::NetEvent::Announced,
                denied: false,
                how: "",
                reason: "",
                rejoin: None,
            });
            if prev.is_some() {
                self.renumber(&did, nwk);
                if let Some(d) = self.devices.get_mut(&did) {
                    d.awake_until = now + AWAKE_AFTER_RX_MS;
                    if capability & 0x08 == 0 && d.ident().rx_on_when_idle() != Some(false) {
                        d.k_mut().fp.rx_on_when_idle = Some(false);
                    }
                }
                // An uplink like any other: heard from, awake, what waits
                // for it goes out (after the interview's own resumption).
                // A new device's announcement is its authorization too.
                self.seen(&did, Some(ind.lqi), ind.rssi(), now);
                self.updated(&did);
                if !self.authorized(&did, now) {
                    self.on_rejoin(&did, now);
                    #[cfg(not(feature = "no-config-recheck"))]
                    self.recheck_configure(&did, true, now);
                }
                self.flush_queue(&did, now);
            } else {
                self.on_device_joined(ieee, nwk, now);
            }
            return;
        }
        // Only the device's response to the request (its cluster | 0x8000)
        // answers it: the device's own request with the same TSN (a
        // freshly joined end device asks the coordinator's Node
        // descriptor while the hub, its TSNs restarted, asks the device's)
        // leaves the hub's request waiting.
        let k = (true, msg.tsn());
        let rx = self.rx_n;
        let answers =
            |p: &Pending| p.device == id && ind.cluster == p.req.cluster | 0x8000 && p.rx != rx;
        if !self.pending.get(&k).is_some_and(answers) {
            return;
        }
        let Some(p) = self.pending.remove(&k) else {
            return;
        };
        if p.purpose == Purpose::Remove {
            if let ZdoMessage::Status { status, .. } = msg {
                self.removal_answered(id, status, now);
            }
            return;
        }
        if let Purpose::Group(op) = p.purpose {
            self.zg_zdo(id, op, ind, now);
            self.zg_next(now);
            return;
        }
        let Purpose::Interview(step) = p.purpose else {
            if let Purpose::Configure(key) = p.purpose {
                let ok = matches!(msg, ZdoMessage::Status { status: 0, .. });
                self.configure_done(
                    id,
                    &key,
                    ok,
                    if ok {
                        "SUCCESS".into()
                    } else {
                        "bind failed".into()
                    },
                    now,
                );
            }
            return;
        };
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        match (step, msg) {
            (InterviewStep::NodeDesc, ZdoMessage::NodeDesc { desc: Some(nd), .. }) => {
                let mut k = d.k_mut();
                k.fp.mfr_code = Some(nd.manufacturer_code);
                k.fp.logical_type = Some(nd.logical_type);
                k.fp.rx_on_when_idle = Some(nd.rx_on_when_idle());
                k.fp.mac_mains = Some(nd.mains_powered());
                k.node_desc = Some(nd);
                drop(k);
                let next = next_asked(d, InterviewStep::ActiveEp);
                self.interview_step(id, next, now);
            }
            (
                InterviewStep::ActiveEp,
                ZdoMessage::ActiveEp {
                    status: 0,
                    endpoints,
                    ..
                },
            ) => {
                // Descriptors of the endpoints it still has stay until
                // read again (`reinterview` clears them all).
                let mut k = d.k_mut();
                k.fp.endpoints.retain(|e| endpoints.contains(&e.ep));
                k.active_eps = endpoints;
                drop(k);
                let next = next_asked(d, InterviewStep::SimpleDesc(0));
                self.interview_step(id, next, now);
            }
            (InterviewStep::SimpleDesc(i), ZdoMessage::SimpleDesc { desc, .. }) => {
                let proxy = desc
                    .as_ref()
                    .is_some_and(|sd| sd.endpoint == crate::gp::GP_ENDPOINT);
                if let Some(sd) = desc {
                    let e = EndpointFp {
                        ep: sd.endpoint,
                        profile: sd.profile,
                        device_id: sd.device_id,
                        in_clusters: sd.in_clusters,
                        out_clusters: sd.out_clusters,
                    };
                    // Replaced in place, else added in the interview's
                    // order (as a full interview stores them); a failed
                    // read keeps what was known.
                    let order = interview_eps(d);
                    let at = |ep: u8| order.iter().position(|x| *x == ep).unwrap_or(usize::MAX);
                    let mut k = d.k_mut();
                    let eps = &mut k.fp.endpoints;
                    match eps.iter().position(|x| x.ep == e.ep) {
                        Some(j) => eps[j] = e,
                        None => {
                            let j = eps
                                .iter()
                                .position(|x| at(x.ep) > at(e.ep))
                                .unwrap_or(eps.len());
                            eps.insert(j, e);
                        }
                    }
                } else if !gp_step(d, step) {
                    d.interview_partial = true;
                    self.note_interview_failed(id, step, now);
                }
                let Some(d) = self.devices.get(id) else {
                    return;
                };
                let next = next_asked(d, InterviewStep::SimpleDesc(i + 1));
                if proxy {
                    self.gp_proxy_seen(id);
                }
                self.interview_step(id, next, now);
            }
            (step, _) => {
                // Failed status: continue with what is known (a lumi
                // device: its quirk, hub::lumi).
                if !gp_step(d, step) && self.lumi_quirk(id, true, now) {
                    return;
                }
                let Some(d) = self.devices.get_mut(id) else {
                    return;
                };
                let failed = !gp_step(d, step);
                d.interview_partial |= failed;
                if failed {
                    self.note_interview_failed(id, step, now);
                }
                let Some(d) = self.devices.get(id) else {
                    return;
                };
                let next = match step {
                    InterviewStep::NodeDesc => InterviewStep::ActiveEp,
                    InterviewStep::ActiveEp => InterviewStep::Basic(0),
                    InterviewStep::SimpleDesc(i) => InterviewStep::SimpleDesc(i + 1),
                    s => s,
                };
                let next = next_asked(d, next);
                self.interview_step(id, next, now);
            }
        }
    }

    /// Basic attributes into the fingerprint, from any Read Attributes
    /// Response or Report Attributes: an interview read (`solicited`)
    /// stores what it got, any other frame only fills what is unknown
    /// (lumi devices report their ModelIdentifier unasked, and may never
    /// answer a read). `true`: the identity changed; outside the interview
    /// the device record follows.
    pub(super) fn learn_basic(
        &mut self,
        id: &str,
        recs: &[(u16, TypedValue)],
        solicited: bool,
        now: Millis,
    ) -> bool {
        let Some(d) = self.devices.get_mut(id) else {
            return false;
        };
        // Unasked, only what is unknown is filled: known from the identity
        // in RAM, nothing to read.
        #[cfg(feature = "cold-data")]
        if !solicited && recs.iter().all(|(a, _)| basic_known(d.ident(), *a)) {
            return false;
        }
        let mut k = d.k_mut();
        let fp = &mut k.fp;
        let mut changed = false;
        for (attr, v) in recs {
            let n = v.value.as_i64().map(|x| x as u32);
            let mut text = |slot: &mut Option<String>| {
                if let Some(t) = basic_text(&v.value)
                    && (solicited || slot.is_none())
                    && slot.as_deref() != Some(t.as_str())
                {
                    *slot = Some(t);
                    changed = true;
                }
            };
            match attr {
                0x0004 => text(&mut fp.manufacturer_name),
                0x0005 => text(&mut fp.model_id),
                0x0006 => text(&mut fp.date_code),
                0x4000 => text(&mut fp.sw_build_id),
                _ => {
                    let slot = match attr {
                        0x0000 => &mut fp.zcl_version,
                        0x0001 => &mut fp.app_version,
                        0x0002 => &mut fp.stack_version,
                        0x0003 => &mut fp.hw_version,
                        0x0007 => {
                            let p = n.map(|x| x as u8);
                            if p.is_some() && (solicited || fp.power_source.is_none()) {
                                changed |= fp.power_source != p;
                                fp.power_source = p;
                            }
                            continue;
                        }
                        _ => continue,
                    };
                    if n.is_some() && (solicited || slot.is_none()) {
                        changed |= *slot != n;
                        *slot = n;
                    }
                }
            }
        }
        drop(k);
        if !changed {
            return false;
        }
        let interviewing = matches!(
            d.interview,
            InterviewStep::NodeDesc
                | InterviewStep::ActiveEp
                | InterviewStep::SimpleDesc(_)
                | InterviewStep::Basic(_)
        );
        if interviewing {
            // A lumi device stuck in its interview: now known.
            if !solicited && self.interview_stuck(id) {
                self.lumi_quirk(id, false, now);
            }
        } else {
            self.emit(HubEvent::DeviceUpdated(id.to_string()));
        }
        true
    }

    /// An interview request of the device failed at least once (it waits
    /// parked for the device, or was sent again).
    pub(crate) fn interview_stuck(&self, id: &str) -> bool {
        self.devices.get(id).is_some_and(|d| {
            d.wait
                .queue
                .iter()
                .any(|q| matches!(q.purpose, Purpose::Interview(_)) && q.tries > 0)
        }) || self
            .pending
            .values()
            .any(|p| p.device == id && matches!(p.purpose, Purpose::Interview(_)) && p.retries > 0)
    }

    pub(super) fn interview_read(
        &mut self,
        id: &str,
        step: InterviewStep,
        cluster: u16,
        recs: &[zf::ReadRecord],
        now: Millis,
    ) {
        match step {
            // What it answered is stored already (`learn_basic`).
            InterviewStep::Basic(i) if cluster == cl::BASIC => {
                if let Some(d) = self.devices.get_mut(id) {
                    d.identity_read_at = Stamp::at(now);
                }
                self.interview_step(id, InterviewStep::Basic(i + 1), now);
            }
            InterviewStep::SchemaHeader => self.schema_header(id, recs, now),
            InterviewStep::SchemaChunk(i) => self.schema_chunk(id, i, recs, now),
            _ => {}
        }
    }

    /// Reads Basic DateCode and SWBuildID again and re-resolves the device
    /// when they changed (zigbee-herdsman-converters selects definitions
    /// and white labels by them; Zigbee2MQTT reads them after an OTA
    /// upgrade). `force`: after an upgrade; otherwise (a rejoin) at most
    /// once an hour, and never for lumi devices (they answer few reads;
    /// `hub::lumi`), which are read only when forced (an upgrade, an
    /// imported device's probe). Interviewed Zigbee devices with Basic
    /// only.
    pub fn refresh_identity(&mut self, id: &str, force: bool, now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        if !matches!(d.kind, DeviceKind::Zigbee { .. })
            || (!force && d.ident().is_lumi())
            || !matches!(d.interview, InterviewStep::Done | InterviewStep::Configure)
            || (!force
                && d.identity_read_at
                    .get()
                    .is_some_and(|t| now.saturating_sub(t) < IDENTITY_REREAD_MS))
        {
            return;
        }
        let Some(ep) = d.ident().ep_with(Ep::BASIC) else {
            return;
        };
        d.identity_read_at = Stamp::at(now);
        self.read_attrs(
            id,
            ep,
            cl::BASIC,
            None,
            &[0x0006, 0x4000],
            Purpose::Identity,
            now,
        );
    }

    pub(super) fn identity_read(&mut self, id: &str, recs: &[zf::ReadRecord], now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        let mut changed = false;
        let mut k = d.k_mut();
        for r in recs {
            let Some(v) = r.value.as_ref().and_then(|v| basic_text(&v.value)) else {
                continue;
            };
            let slot = match r.attr {
                0x0006 => &mut k.fp.date_code,
                0x4000 => &mut k.fp.sw_build_id,
                _ => continue,
            };
            if slot.as_deref() != Some(v.as_str()) {
                *slot = Some(v);
                changed = true;
            }
        }
        drop(k);
        if changed {
            self.reresolve(Some(&[id.to_string()]), now);
            self.emit(HubEvent::DeviceUpdated(id.to_string()));
        }
    }
}
