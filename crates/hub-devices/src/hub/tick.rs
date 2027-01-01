//! Tick: APS outcomes, response timeouts and retries, failed requests,
//! per-device timers and the polling of attributes that do not report.

use super::*;

impl<T: ZigbeeTransport> Hub<T> {
    fn send_once(&self, p: &Pending) -> bool {
        runs_once(&p.purpose, &p.req)
            || (p.req.cluster == cl::ON_OFF
                && p.req.dst_ep == 1
                && p.req.payload.first().is_some_and(|fc| fc & 7 == 1)
                && p.req.payload.get(2) == Some(&1)
                && self
                    .devices
                    .get(&p.device)
                    .and_then(|d| d.ident().model_id())
                    == Some(crate::generic::AIR_FRESHENER))
    }

    /// The final outcome of an APS request. A delivery failure: one
    /// immediate retry (the NCP already retried at APS level; a sleepy
    /// device's request waits for its next frame), then the request fails
    /// with `not_delivered` instead of waiting for the response timeout.
    /// Without a retry: one that would be done twice ([`tx::runs_once`]),
    /// unless the radio refused it.
    /// Other outcomes leave it to the response.
    pub(super) fn aps_done(&mut self, id: RequestId, t: Terminal, now: Millis) {
        if let Some(i) = self.app_sent.iter().position(|s| s.id == id) {
            let s = self.app_sent.swap_remove(i);
            self.app_outcomes.push(AppOutcome {
                device: s.device,
                cluster: s.cluster,
                id: Some(id),
                terminal: t,
            });
            return;
        }
        let Some(k) = self
            .pending
            .iter()
            .find(|(_, p)| p.rid == id)
            .map(|(k, _)| *k)
        else {
            // Answered meanwhile, or nothing waits for it but the count of
            // the startup reads.
            self.startup_query_done(id, matches!(t, Terminal::Delivered | Terminal::Sent));
            return;
        };
        let mut hopeless = false;
        let err = match &t {
            Terminal::NotDelivered(e) if !e.is_too_long() => not_delivered(e),
            Terminal::NotDelivered(e) | Terminal::Refused(e) => {
                hopeless = e.is_too_long();
                not_sent("not_delivered", e)
            }
            _ => {
                // The answer is due from the delivery on (the NCP holds a
                // sleepy device's frame until it polls).
                if let Some(p) = self.pending.get_mut(&k) {
                    p.sent_at = now;
                }
                return;
            }
        };
        let Some(mut p) = self.pending.remove(&k) else {
            return;
        };
        if !self.zg_wanted(&p.device, &p.purpose) {
            return;
        }
        let hopeless = hopeless || matches!(t, Terminal::NotDelivered(_)) && self.send_once(&p);
        let sleepy = self.devices.get(&p.device).is_some_and(Device::sleepy);
        if sleepy && !hopeless {
            self.park_or_fail(p, k.1, err, now);
            return;
        }
        if !hopeless && p.retries == 0 && p.purpose != Purpose::Check {
            p.retries = 1;
            p.sent_at = now;
            readdress(
                &mut p.req,
                self.devices.get(&p.device).and_then(Device::nwk),
            );
            if let Ok(rid) = self.transport.submit(Request::Aps(p.req.clone())) {
                p.rid = rid;
                let (dev, interview) =
                    (p.device.clone(), matches!(p.purpose, Purpose::Interview(_)));
                self.pending.insert(k, p);
                if interview {
                    self.lumi_quirk(&dev, false, now);
                }
                return;
            }
        }
        let dev = p.device.clone();
        self.fail_purpose(&dev, &p.purpose, err, now);
    }

    /// Advances timers.
    pub fn tick(&mut self, now: Millis) {
        #[cfg(not(feature = "no-ias-ace"))]
        self.alarm_tick(now);
        // The application's frames whose outcome never came.
        while let Some(s) = self
            .app_sent
            .iter()
            .find(|s| now.saturating_sub(s.at) > APP_OUTCOME_MS)
        {
            self.aps_done(s.id, Terminal::Unknown(CoordError::Timeout), now);
        }
        // Request timeouts; a request the transport still holds has none:
        // the NCP keeps a sleepy device's frame for its next poll, and the
        // backend sends a device's requests one at a time. Its outcome
        // decides, then the answer has TX_TIMEOUT_MS (TX_TIMEOUT_SLEEPY_MS):
        // sent again, it would arrive twice.
        let expired: Vec<(bool, u8)> = self
            .pending
            .iter()
            .filter(|(_, p)| {
                if self.transport.in_flight(p.rid) {
                    return false;
                }
                let sleepy = self.devices.get(&p.device).is_some_and(Device::sleepy);
                now.saturating_sub(p.sent_at)
                    > if sleepy {
                        TX_TIMEOUT_SLEEPY_MS
                    } else {
                        TX_TIMEOUT_MS
                    }
            })
            .map(|(k, _)| *k)
            .collect();
        for k in expired {
            let Some(mut p) = self.pending.remove(&k) else {
                continue;
            };
            if !self.zg_wanted(&p.device, &p.purpose) {
                continue;
            }
            let timeout = ApiError::new("timeout", "no response from the device");
            if self.send_once(&p) {
                self.fail_purpose(&p.device, &p.purpose, timeout, now);
                continue;
            }
            if self.devices.get(&p.device).is_some_and(Device::sleepy) {
                self.park_or_fail(p, k.1, timeout, now);
                continue;
            }
            if p.retries + 1 < max_tries(&p.purpose, false) {
                p.retries += 1;
                p.sent_at = now;
                readdress(
                    &mut p.req,
                    self.devices.get(&p.device).and_then(Device::nwk),
                );
                // Refused (a full queue, no radio): this try is over, its
                // timeout decides again.
                let sent = self.transport.submit(Request::Aps(p.req.clone()));
                p.rid = *sent.as_ref().unwrap_or(&p.rid);
                let (dev, interview) =
                    (p.device.clone(), matches!(p.purpose, Purpose::Interview(_)));
                self.pending.insert(k, p);
                if interview && sent.is_ok() {
                    self.lumi_quirk(&dev, false, now);
                }
                continue;
            }
            let dev = p.device.clone();
            self.fail_purpose(&dev, &p.purpose, timeout, now);
        }
        // Tickets waiting for Tuya dataResponse.
        let late: Vec<u64> = self
            .tickets
            .iter()
            .filter(|(_, t)| t.deadline > 0 && now > t.deadline)
            .map(|(k, _)| *k)
            .collect();
        for t in late {
            if let Some(tk) = self.take_ticket(t) {
                self.clear_pending_state(&tk);
                self.emit(HubEvent::CommandResult {
                    ticket: t,
                    result: Err(ApiError::new("timeout", "no dataResponse from the device")),
                });
            }
        }
        let ids: Vec<String> = self.devices.keys().cloned().collect();
        let mut unavailable = self.unavailable_a_tick();
        for id in ids {
            self.tick_device(&id, &mut unavailable, now);
            self.finish_fast_poll(&id, now);
        }
        // What the devices' rarely used parts no longer hold goes, and
        // (`cold-data`) the room their tables grew beyond what they hold
        // (they grow by doubling while a device is interviewed and
        // configured).
        for d in self.devices.values_mut() {
            #[cfg(feature = "cold-data")]
            {
                if let Some(c) = d.cold.if_set() {
                    // Duplicates are looked for within DEDUP_MS (Tuya DPs too).
                    c.dedup.retain(|(t, _)| now.saturating_sub(*t) < DEDUP_MS);
                }
            }
            d.cold.tidy();
            d.diag.more.tidy();
            d.wait.tidy();
            d.configure.tidy();
            #[cfg(feature = "cold-data")]
            {
                d.attrs.shrink();
                d.diag.configure.shrink_to_fit();
                d.diag.counters.shrink_to_fit();
                if let Some(c) = d.configure.if_set() {
                    c.unreportable.shrink_to_fit();
                }
            }
            for e in &mut d.entities {
                e.state.tidy(cfg!(feature = "cold-data"));
            }
        }
        self.removal_tick(now);
        // Interviews that waited long enough for the trust center.
        let due: Vec<String> = self
            .awaiting_auth
            .iter()
            .filter(|(_, t)| now >= *t)
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            self.authorized(&id, now);
        }
        self.gp_tick(now);
        self.gp_window_tick(now);
        self.zg_tick(now);
        self.import_tick(now);
        self.startup_tick(now);
        #[cfg(feature = "cold-data")]
        self.cold_tick(now);
    }

    /// A request for `purpose` refused or failed: its follow-up, at once
    /// or after the end being handled ([`Self::end_request`]).
    pub(super) fn fail_purpose(&mut self, id: &str, purpose: &Purpose, err: ApiError, now: Millis) {
        self.end_request(control::Ended::Failed {
            device: id.to_string(),
            purpose: purpose.clone(),
            err,
            now,
        });
    }

    /// Out of line, as [`Self::control_ended`]: [`Self::end_request`]'s
    /// frame stays small on the paths through one of them.
    #[inline(never)]
    pub(crate) fn purpose_failed(
        &mut self,
        id: &str,
        purpose: &Purpose,
        err: ApiError,
        now: Millis,
    ) {
        match purpose {
            Purpose::Interview(step) => {
                let optional = matches!(*step, InterviewStep::Basic(i) if i >= BASIC_IDENTITY);
                let descriptor = matches!(
                    *step,
                    InterviewStep::NodeDesc
                        | InterviewStep::ActiveEp
                        | InterviewStep::SimpleDesc(_)
                        | InterviewStep::Basic(_)
                );
                if descriptor
                    && !optional
                    && !self.devices.get(id).is_some_and(|d| gp_step(d, *step))
                    && self.lumi_quirk(id, true, now)
                {
                    return;
                }
                if let Some(d) = self.devices.get_mut(id) {
                    let failed = !gp_step(d, *step) && !optional;
                    d.interview_partial |= failed;
                    if failed {
                        self.note_interview_failed(id, *step, now);
                    }
                }
                let next = match *step {
                    InterviewStep::NodeDesc => InterviewStep::ActiveEp,
                    InterviewStep::ActiveEp => InterviewStep::Basic(0),
                    InterviewStep::SimpleDesc(i) => InterviewStep::SimpleDesc(i + 1),
                    InterviewStep::Basic(i) => InterviewStep::Basic(i + 1),
                    InterviewStep::SchemaHeader | InterviewStep::SchemaChunk(_) => {
                        if let Some(d) = self.devices.get_mut(id) {
                            d.cold.schema.error = Some("schema read timed out".into());
                            d.cold.schema.drop_blob();
                        }
                        InterviewStep::Configure
                    }
                    s => s,
                };
                let next = self.devices.get(id).map_or(next, |d| next_asked(d, next));
                self.interview_step(id, next, now);
            }
            Purpose::Configure(key) => self.configure_done(id, key, false, err.code.clone(), now),
            Purpose::Command(t) => self.ticket_part_done(*t, Some(err), now),
            #[cfg(feature = "advanced")]
            Purpose::Console { ticket, .. } => self.emit(HubEvent::ConsoleResult {
                ticket: *ticket,
                result: Err(err),
            }),
            Purpose::GpProbe(nwk) => self.gp_probe_result(*nwk, &[], now),
            Purpose::Group(op) => self.zg_failed(id, op.clone(), err),
            Purpose::Reporting { .. } => self.reporting_failed(id, purpose, Err(err), now),
            Purpose::Remove => self.removal_request_failed(id, &err, now),
            _ => {}
        }
    }

    /// Held zero readings (template tuya_metering_zero_debounce) and timed
    /// events (family templates) that are due: from the tick, and before
    /// a frame of the device (the tick is 1 s apart).
    pub(super) fn fire_due(&mut self, id: &str, now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        let mut touched = Vec::new();
        let mut events = Vec::new();
        for (i, v, at) in crate::templates::due(d, now) {
            match v {
                Value::Str(et) if d.entities[i].r.def.platform == Platform::Event => {
                    events.push((i, et, at));
                }
                v => {
                    set_value(d, i, None, v, now);
                    touched.push(d.uid(i));
                }
            }
        }
        for u in touched {
            self.publish_state(&u);
        }
        // At their time: a release's duration counts from its hold.
        for (i, et, at) in events {
            self.fire_event(id, i, et, Map::new(), at);
        }
    }

    fn tick_device(&mut self, id: &str, unavailable: &mut usize, now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        // Auto-reset timers.
        let mut touched = Vec::new();
        for i in 0..d.entities.len() {
            if d.entities[i]
                .state
                .cold()
                .reset_at
                .is_some_and(|t| now >= t)
            {
                d.entities[i].state.cold_mut().reset_at = None;
                set_value(d, i, None, Value::Bool(false), now);
                touched.push(d.uid(i));
            }
        }
        for u in touched {
            self.publish_state(&u);
        }
        self.fire_due(id, now);
        // Availability.
        self.availability_tick(id, unavailable, now);
        // The interview's configure: a wait for the definition that ends
        // (it came, the shards had none, time is up), and the deadline.
        let (held, started, configuring) = self.devices.get(id).map_or((false, None, false), |d| {
            (
                d.configure.held,
                d.configure.started,
                d.interview == InterviewStep::Configure,
            )
        });
        if held {
            self.redo_configure(id, now);
        } else if configuring
            && started.is_some_and(|s| now >= s + crate::hub::CONFIGURE_DEADLINE_MS)
        {
            self.finish_interview(id, now);
        }
        // Configure retries, once the interview's configure is over (a
        // failed IAS enrollment also during it).
        let retry = self
            .devices
            .get(id)
            .filter(|d| {
                d.interview != InterviewStep::Configure
                    || d.k()
                        .configure_done
                        .iter()
                        .any(|(k, ok)| !*ok && crate::configure::ias_enroll_key(k))
            })
            .and_then(|d| d.configure.retry_at.get())
            .is_some_and(|t| now >= t);
        if retry {
            if let Some(d) = self.devices.get_mut(id) {
                d.configure.retry_at = Stamp::NONE;
            }
            self.redo_configure(id, now);
        }
        // Unreportable primary measurements on mains devices are polled
        // every `max` seconds (5.2), template `tuya`'s polled metering
        // every 60 s; sleepy, unavailable and departed devices are not.
        self.poll_unreportable(id, now);
        // Periodic Tuya query.
        let q = self
            .devices
            .get(id)
            .and_then(|d| d.cold.tuya_query_at)
            .is_some_and(|t| now >= t);
        if q {
            let _ = self.tuya_query(id, now);
            if let Some(d) = self.devices.get_mut(id) {
                let iv = d
                    .resolution
                    .tuya
                    .as_ref()
                    .and_then(|t| t.query_interval_s)
                    .unwrap_or(0);
                d.cold.tuya_query_at = (iv > 0).then(|| now + u64::from(iv) * 1000);
            }
        }
    }

    fn poll_unreportable(&mut self, id: &str, now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        // Nor while it is unavailable or has left: its next frame
        // (`seen`) resumes them.
        if d.sleepy() || d.power() != PowerKind::Mains || d.gp.is_some() || !d.available || d.left {
            return;
        }
        let mut due = Vec::new();
        // Template `tuya` electricityMeasurementPoll: endpoint 1 every 60 s,
        // the attributes not reported meanwhile.
        let mut polls: Vec<(u16, Vec<u16>)> = Vec::new();
        for (bit, c, attrs) in [
            (1, cl::ELECTRICAL, &[0x0505, 0x0508, 0x050B][..]),
            (2, cl::METERING, &[0x0000][..]),
        ] {
            if d.resolution.electrical_poll & bit == 0 {
                continue;
            }
            let last = *d.configure.poll_at.entry((1, c, 0xFFFF)).or_insert(now);
            if now >= last + 60_000 {
                d.configure.poll_at.insert((1, c, 0xFFFF), now);
                let pa = &d.configure.poll_at;
                let stale = |a: &&u16| pa.get(&(1, c, **a)).is_none_or(|t| now >= t + 60_000);
                let attrs: Vec<u16> = attrs.iter().filter(stale).copied().collect();
                if !attrs.is_empty() {
                    polls.push((c, attrs));
                }
            }
        }
        for &(ep, c, a) in &d.configure.unreportable.clone() {
            let primary = d
                .entities
                .iter()
                .filter(|e| !e.orphaned && e.r.ep == ep && e.r.def.category.is_none())
                .find_map(|e| {
                    e.r.def.values().find_map(|(_, v)| {
                        match (&v.binding, value_report(d, e.r.ep, v)) {
                            (Binding::Zcl(z), Some(ReportSpec::Config { max, .. }))
                                if z.cluster == c && z.attr == a =>
                            {
                                Some((u64::from(max.max(10)), z.mfr))
                            }
                            _ => None,
                        }
                    })
                });
            let Some((max, mfr)) = primary else { continue };
            // `poll_at` holds the time of the last poll (or of the failure).
            let last = *d.configure.poll_at.entry((ep, c, a)).or_insert(now);
            if now >= last + max * 1000 {
                d.configure.poll_at.insert((ep, c, a), now);
                due.push((ep, c, a, mfr));
            }
        }
        for (ep, c, a, mfr) in due {
            self.read_attrs(id, ep, c, mfr, &[a], Purpose::Refresh, now);
        }
        for (c, attrs) in polls {
            self.read_attrs(id, 1, c, None, &attrs, Purpose::Refresh, now);
        }
    }
}
