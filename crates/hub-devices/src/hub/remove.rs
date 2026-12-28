//! Device removal (`devices/remove`, API 1.6), as Zigbee2MQTT's
//! `device.removeFromNetwork()`: the device is asked to leave (ZDO
//! Mgmt_Leave_req, rejoin false, children kept) and stays until it
//! confirms. A sleepy device's request waits in its queue for its next
//! frame or poll, first in line. It is removed when it answers SUCCESS,
//! when the coordinator reports that it left, or when the NCP drops it
//! from its child table; then the coordinator purges it
//! ([`Request::RemoveDevice`]) and its IEEE goes to [`Hub::take_removed`].
//! Meanwhile its record says `removal: "removing"`. Without an answer by
//! the deadline ([`REMOVE_WAIT_MS`] for a mains device, at least
//! [`REMOVE_SLEEPY_MS`] for a sleepy one), a refusal or a request that
//! cannot be delivered, the device stays with `removal: "remove_failed"`
//! and the reason, until it is removed with `force` (forgotten at once,
//! the leave and the coordinator's removal sent without waiting), asked
//! again, the removal is cancelled (also by pairing the device again), or
//! it leaves after all. The outcome is
//! the event `device_removal` (topic `devices`). The API answer waits for
//! it only while the leave request is on its way, at most
//! [`REMOVE_WAIT_MS`] (clients time out); then, and at once for a sleeping
//! device, it says `removing`. Kept for this run only and beside the
//! devices, as [`super::netlog::DevNote`].

use super::*;

/// How long a mains device's removal waits for its answer.
pub const REMOVE_WAIT_MS: Millis = 15_000;
/// How long a sleepy device's removal waits at least for the device to
/// wake up and answer ...
pub const REMOVE_SLEEPY_MS: Millis = 3_600_000;
/// ... and at most (twice its check-in interval, when it has one).
pub const REMOVE_SLEEPY_MAX_MS: Millis = 24 * REMOVE_SLEEPY_MS;

/// A removal waiting for its device, or failed.
#[derive(Debug, Clone)]
pub(crate) struct Removal {
    /// Since when it waits, or since it failed.
    since: Millis,
    /// While it waits: when it gives up. `None`: failed.
    deadline: Option<Millis>,
    /// Why it failed (`no_response`, `refused`, `not_delivered`, `busy`)
    /// and the message.
    failed: Option<(&'static str, String)>,
    /// API answers waiting for the outcome, and when one answers
    /// `removing` instead (`None`: it waits for the outcome).
    answers: Vec<(u64, Option<Millis>)>,
}

/// `{"status": s}`, the answers of `devices/remove`.
#[inline(never)]
fn status(s: &str) -> J {
    let mut m = Map::new();
    m.insert("status".into(), s.into());
    J::Object(m)
}

/// How long a removal waits for the device.
fn timeout(d: &Device) -> Millis {
    if !d.sleepy() {
        return REMOVE_WAIT_MS;
    }
    let checkin = Millis::from(d.resolution.device.checkin_s.unwrap_or(0)) * 2_000;
    checkin.clamp(REMOVE_SLEEPY_MS, REMOVE_SLEEPY_MAX_MS)
}

impl<T: ZigbeeTransport> Hub<T> {
    /// `devices/remove`. `cancel`: the removal waiting or failed ends, the
    /// device stays. `force`: the device goes at once. Otherwise its
    /// removal starts (or the one waiting goes on). The answer is the
    /// outcome (`{"status": "removed"}`, the error `remove_failed`) or
    /// `{"status": "removing", "deadline"}`: with `wait` true when the
    /// outcome comes, false at once; by default it waits while the leave
    /// request is on its way, at most [`REMOVE_WAIT_MS`], and a request
    /// queued for a sleeping device answers at once. A GP device goes with
    /// its Sink Table entry.
    pub fn remove_request(
        &mut self,
        id: &str,
        force: bool,
        wait: Option<bool>,
        cancel: bool,
        now: Millis,
    ) -> Result<J, ApiError> {
        let d = self
            .devices
            .get(id)
            .ok_or_else(|| ApiError::new("not_found", format!("no device {id}")))?;
        if cancel {
            if !self.cancel_removal(id) {
                return Err(ApiError::new(
                    "invalid_value",
                    format!("{id} is not being removed"),
                ));
            }
            return Ok(status("cancelled"));
        }
        if let DeviceKind::Gp { gpd_id } = d.kind {
            return self.gp_remove(gpd_id, true, id.to_string(), now);
        }
        if force {
            self.force_remove(id, now);
            return Ok(status("removed"));
        }
        self.begin_removal(id, now);
        self.end_refused_leave(id);
        let sent = self
            .pending
            .values()
            .any(|p| p.device == id && p.purpose == Purpose::Remove);
        if wait.unwrap_or(sent) {
            let t = self.answer_ticket();
            let until = wait.is_none().then_some(now + REMOVE_WAIT_MS);
            if let Some(r) = self.removals.get_mut(id).filter(|r| r.deadline.is_some()) {
                r.answers.push((t.ticket(), until));
                return self.answer(t);
            }
        }
        self.removal_answer(id)
    }

    /// The leave request of `id`'s removal the transport refused at once,
    /// whose end it defers ([`ZigbeeTransport::DEFER_REFUSALS`]): ended
    /// now, so that the request's answer is its failure, as with a
    /// transport that does not defer. Nothing else follows such an end.
    fn end_refused_leave(&mut self, id: &str) {
        let refused = self.refused.iter().position(|e| {
            matches!(e, control::Ended::Failed { device, purpose: Purpose::Remove, .. } if device == id)
        });
        if let Some(control::Ended::Failed { err, now, .. }) =
            refused.and_then(|i| self.refused.remove(i))
        {
            self.removal_request_failed(id, &err, now);
        }
    }

    /// The answer of a removal now: its outcome, else `removing`.
    fn removal_answer(&self, id: &str) -> Result<J, ApiError> {
        match self.removals.get(id) {
            Some(Removal {
                failed: Some((_, m)),
                ..
            }) => Err(ApiError::new("remove_failed", m.clone())),
            Some(r) => {
                let mut v = status("removing");
                v["deadline"] = r.deadline.map(ts).into();
                Ok(v)
            }
            None => Ok(status("removed")),
        }
    }

    /// Asks the device to leave, unless its removal already waits for it.
    fn begin_removal(&mut self, id: &str, now: Millis) {
        let Some(d) = self.devices.get(id) else {
            return;
        };
        let (Some(ieee), wait) = (d.ieee(), timeout(d)) else {
            return;
        };
        if self.removals.get(id).is_some_and(|r| r.deadline.is_some()) {
            return;
        }
        self.drop_leave(id);
        self.removals.insert(
            id.to_string(),
            Removal {
                since: now,
                deadline: Some(now + wait),
                failed: None,
                answers: Vec::new(),
            },
        );
        self.updated(id);
        let tsn = self.next_zdo_tsn();
        let payload = zdo::mgmt_leave_req(tsn, ieee);
        self.send_zdo(
            id,
            zdo::cluster::MGMT_LEAVE_REQ,
            payload,
            Purpose::Remove,
            now,
        );
        // First when a sleeping device wakes up: its other requests can
        // wait, it may not stay awake for all of them.
        if let Some(w) = self.devices.get_mut(id).and_then(|d| d.wait.if_set()) {
            if let Some(i) = w.queue.iter().position(|q| q.purpose == Purpose::Remove) {
                let q = w.queue.remove(i).unwrap();
                w.queue.push_front(q);
            }
        }
    }

    /// A forced removal: the leave request and the coordinator's removal
    /// go out, nothing waits for them, the device goes now.
    fn force_remove(&mut self, id: &str, now: Millis) {
        let Some(d) = self.devices.get(id) else {
            return;
        };
        let extended = d.sleepy() || !d.ident().node_desc();
        if let Some((ieee, nwk)) = d.ieee().zip(d.nwk()) {
            self.send_mgmt_leave(ieee, nwk, extended);
        }
        self.purge(id, now);
    }

    /// The device confirmed or left: removed.
    pub(crate) fn finish_removal(&mut self, id: &str, now: Millis) {
        if self.removals.contains_key(id) {
            self.purge(id, now);
        }
    }

    /// The coordinator removes the device (its keys and records), the hub
    /// forgets it and remembers its IEEE ([`Self::take_removed`]).
    fn purge(&mut self, id: &str, now: Millis) {
        let Some(DeviceKind::Zigbee { ieee, nwk }) = self.devices.get(id).map(|d| d.kind.clone())
        else {
            return;
        };
        let req = Request::RemoveDevice {
            ieee,
            nwk: Some(nwk).filter(|n| *n < 0xFFF8),
        };
        self.control(req, control::Then::Nothing, None, now);
        if self.nwk_finds(nwk, id) {
            self.nwk_index.remove(&nwk);
        }
        self.removed.push(ieee);
        self.forget_device(id);
    }

    /// The removal failed: the device stays, its record says why.
    pub(crate) fn removal_failed(
        &mut self,
        id: &str,
        reason: &'static str,
        message: String,
        now: Millis,
    ) {
        let Some(r) = self.removals.get_mut(id).filter(|r| r.deadline.is_some()) else {
            return;
        };
        r.deadline = None;
        r.since = now;
        r.failed = Some((reason, message.clone()));
        let answers = std::mem::take(&mut r.answers);
        self.outcome(id, "remove_failed", Some((reason, &message)));
        self.answer_all(answers, Err(ApiError::new("remove_failed", message)));
        self.drop_leave(id);
        self.updated(id);
    }

    /// The request of a removal failed ([`Self::fail_purpose`]).
    pub(crate) fn removal_request_failed(&mut self, id: &str, err: &ApiError, now: Millis) {
        let (reason, message) = match err.code.as_str() {
            "timeout" => ("no_response", "no answer from the device".to_string()),
            "not_delivered" => ("not_delivered", err.message.clone()),
            _ => ("busy", err.message.clone()),
        };
        self.removal_failed(id, reason, message, now);
    }

    /// The device answered the leave request with `status`.
    pub(crate) fn removal_answered(&mut self, id: &str, status: u8, now: Millis) {
        if status == zdo::ZDP_SUCCESS {
            self.finish_removal(id, now);
            return;
        }
        let name = match status {
            zdo::ZDP_NOT_SUPPORTED => " NOT_SUPPORTED",
            0x8D => " NOT_AUTHORIZED",
            _ => "",
        };
        let m = format!("the device refused to leave (status 0x{status:02X}{name})");
        self.removal_failed(id, "refused", m, now);
    }

    /// The coordinator reports that the device left or aged out of the
    /// NCP's child table: a removal waiting or failed ends with it.
    pub(crate) fn removal_left(&mut self, id: &str, now: Millis) -> bool {
        if !self.removals.contains_key(id) {
            return false;
        }
        self.finish_removal(id, now);
        true
    }

    /// Ends the removal of `id` (`devices/remove` with `cancel`): whether
    /// there was one.
    pub(super) fn cancel_removal(&mut self, id: &str) -> bool {
        let Some(r) = self.removals.remove(id) else {
            return false;
        };
        // Sent already: a leave that follows is the hub's doing.
        let unsent = self.devices.get(id).is_some_and(|d| {
            let mut q = d.wait.queue.iter();
            q.any(|q| q.purpose == Purpose::Remove)
        });
        self.note(id).asked_to_leave |= !unsent;
        self.drop_leave(id);
        self.outcome(id, "cancelled", None);
        let e = ApiError::new("cancelled", "the removal was cancelled");
        self.answer_all(r.answers, Err(e));
        self.updated(id);
        true
    }

    /// The device is forgotten: what waited for its removal is answered.
    pub(crate) fn removal_gone(&mut self, id: &str) {
        if let Some(r) = self.removals.remove(id) {
            self.outcome(id, "removed", None);
            self.answer_all(r.answers, Ok(status("removed")));
        }
    }

    /// Removals whose device did not answer in time fail; answers that
    /// waited long enough say `removing`.
    pub(crate) fn removal_tick(&mut self, now: Millis) {
        let due: Vec<String> = self
            .removals
            .iter()
            .filter(|(_, r)| r.deadline.is_some_and(|t| now >= t))
            .map(|(k, _)| k.clone())
            .collect();
        for id in due {
            let m = if self.devices.get(&id).is_some_and(Device::sleepy) {
                "the device did not answer: it did not wake up, or ignored the leave request"
            } else {
                "no answer from the device"
            };
            self.removal_failed(&id, "no_response", m.into(), now);
        }
        let mut late = Vec::new();
        for (_, r) in self.removals.iter_mut() {
            let Some(deadline) = r.deadline else {
                continue;
            };
            r.answers.retain(|&(t, until)| {
                let due = until.is_some_and(|u| now >= u);
                if due {
                    late.push((t, deadline));
                }
                !due
            });
        }
        for (ticket, deadline) in late {
            let mut v = status("removing");
            v["deadline"] = ts(deadline).into();
            self.events.push(HubEvent::Answer {
                ticket,
                result: Ok(v),
            });
        }
    }

    /// The event `device_removal` (topic `devices`): how the removal of
    /// `id` ended, `removed`, `remove_failed` (with the reason and the
    /// message) or `cancelled`.
    fn outcome(&mut self, id: &str, how: &str, failed: Option<(&str, &str)>) {
        let mut body = json!({"topic": "device_removal", "device": id, "status": how});
        if let Some((reason, m)) = failed {
            body["reason"] = reason.into();
            body["message"] = m.into();
        }
        self.emit(HubEvent::App {
            topic: "devices",
            body,
        });
    }

    /// The leave request of a removal, queued or waiting for its answer,
    /// is dropped.
    fn drop_leave(&mut self, id: &str) {
        if let Some(w) = self.devices.get_mut(id).and_then(|d| d.wait.if_set()) {
            w.queue.retain(|q| q.purpose != Purpose::Remove);
        }
        self.pending
            .retain(|_, p| !(p.device == id && p.purpose == Purpose::Remove));
    }

    fn answer_all(&mut self, answers: Vec<(u64, Option<Millis>)>, result: Result<J, ApiError>) {
        for (ticket, _) in answers {
            let result = result.clone();
            self.events.push(HubEvent::Answer { ticket, result });
        }
    }

    /// The removal fields of a device record (API 1.6): `removal`
    /// (`removing`, `remove_failed`), `removal_since`; while it waits
    /// `removal_deadline`; once failed `removal_reason` and
    /// `removal_message`.
    pub(crate) fn removal_fields(&self, id: &str, v: &mut J) {
        let Some(r) = self.removals.get(id) else {
            return;
        };
        v["removal"] = if r.failed.is_some() {
            "remove_failed"
        } else {
            "removing"
        }
        .into();
        v["removal_since"] = ts(r.since).into();
        if let Some(t) = r.deadline {
            v["removal_deadline"] = ts(t).into();
        }
        if let Some((reason, m)) = &r.failed {
            v["removal_reason"] = (*reason).into();
            v["removal_message"] = m.clone().into();
        }
    }
}
