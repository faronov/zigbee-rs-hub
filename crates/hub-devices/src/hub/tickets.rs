//! Command tickets: one API command's parts, optimistic state, awaited
//! Tuya DPs, and its answer once every part is done.

use super::*;

#[derive(Debug, Clone, Default)]
pub(crate) struct Ticket {
    remaining: u32,
    error: Option<ApiError>,
    optimistic: Vec<(String, Option<String>, Value)>,
    tuya_dps: Vec<(String, u8)>,
    pub(super) deadline: Millis,
}

impl Ticket {
    pub(super) fn clear_optimistic(&mut self) {
        self.optimistic.clear();
    }
}

/// Whether a command still waits for DP `dp` of device `id`.
pub(crate) fn tuya_awaited(tickets: &crate::vecmap::VecMap<u64, Ticket>, id: &str, dp: u8) -> bool {
    tickets
        .values()
        .any(|t| t.tuya_dps.iter().any(|(d, p)| d == id && *p == dp))
}

impl<T: ZigbeeTransport> Hub<T> {
    pub(crate) fn new_ticket(&mut self) -> u64 {
        let t = self.next_ticket;
        self.next_ticket += 1;
        self.tickets.insert(t, Ticket::default());
        t
    }

    /// Removes a ticket; the last one takes the map's room with it.
    pub(super) fn take_ticket(&mut self, t: u64) -> Option<Ticket> {
        let tk = self.tickets.remove(&t);
        if self.tickets.is_empty() {
            self.tickets.shrink_to_fit();
        }
        tk
    }

    pub(crate) fn ticket_add(
        &mut self,
        t: u64,
        frames: u32,
        optimistic: Vec<(String, Option<String>, Value)>,
    ) {
        if let Some(tk) = self.tickets.get_mut(&t) {
            tk.remaining += frames;
            tk.optimistic.extend(optimistic);
        }
    }

    pub(crate) fn ticket_wait_tuya(&mut self, t: u64, device: &str, dps: &[u8], deadline: Millis) {
        if let Some(tk) = self.tickets.get_mut(&t) {
            tk.tuya_dps
                .extend(dps.iter().map(|d| (device.to_string(), *d)));
            tk.deadline = deadline;
        }
    }

    pub(crate) fn ticket_part_done(&mut self, t: u64, err: Option<ApiError>, now: Millis) {
        let Some(tk) = self.tickets.get_mut(&t) else {
            return;
        };
        tk.remaining = tk.remaining.saturating_sub(1);
        if err.is_some() && tk.error.is_none() {
            tk.error = err;
        }
        if tk.remaining == 0 && tk.tuya_dps.is_empty() {
            let tk = self.take_ticket(t).unwrap();
            self.finish_ticket(t, tk, now);
        }
    }

    /// Device `id` was forgotten: who waits for the answer to one of its
    /// requests (`dropped` with it) or for a Tuya DP of it gets an error.
    #[inline(never)]
    pub(super) fn requests_gone(&mut self, id: &str, dropped: Vec<Purpose>) {
        let gone = || ApiError::new("not_found", "the device was removed");
        for p in dropped {
            let waits = match &p {
                Purpose::Command(_) | Purpose::Reporting { .. } => true,
                #[cfg(feature = "advanced")]
                Purpose::Console { .. } => true,
                _ => false,
            };
            if waits {
                self.purpose_failed(id, &p, gone(), 0);
            }
        }
        let mut tuya = Vec::new();
        for (t, tk) in self.tickets.iter_mut() {
            let n = tk.tuya_dps.len();
            tk.tuya_dps.retain(|(d, _)| d != id);
            if tk.tuya_dps.len() != n {
                tk.remaining += 1;
                tuya.push(*t);
            }
        }
        for t in tuya {
            self.ticket_part_done(t, Some(gone()), 0);
        }
    }

    pub(super) fn clear_pending_state(&mut self, tk: &Ticket) {
        let uids: crate::vecmap::VecSet<String> =
            tk.optimistic.iter().map(|o| o.0.clone()).collect();
        for uid in uids {
            if let Some(d) = self.devices.get_mut(device_of_uid(&uid)) {
                if let Some(i) = d.entity_index(&uid) {
                    if let Some(c) = d.entities[i].state.cold_if_set() {
                        c.pending = None;
                    }
                }
            }
            self.publish_state(&uid);
        }
    }

    fn finish_ticket(&mut self, t: u64, tk: Ticket, now: Millis) {
        match tk.error.clone() {
            None => {
                let mut uids = crate::vecmap::VecSet::new();
                for (uid, part, v) in &tk.optimistic {
                    if let Some(d) = self.devices.get_mut(device_of_uid(uid)) {
                        if let Some(i) = d.entity_index(uid) {
                            if let Some(c) = d.entities[i].state.cold_if_set() {
                                c.pending = None;
                            }
                            if !v.is_null() {
                                set_value(d, i, part.as_deref(), v.clone(), now);
                            }
                            uids.insert(uid.clone());
                        }
                    }
                }
                for u in uids {
                    self.publish_state(&u);
                }
                self.emit(HubEvent::CommandResult {
                    ticket: t,
                    result: Ok("ok".into()),
                });
            }
            Some(e) => {
                self.clear_pending_state(&tk);
                self.emit(HubEvent::CommandResult {
                    ticket: t,
                    result: Err(e),
                });
            }
        }
    }

    /// A Tuya DP arrived: completes tickets waiting for it.
    pub(crate) fn tuya_confirm(&mut self, id: &str, dp: u8, now: Millis) {
        let done: Vec<u64> = self
            .tickets
            .iter_mut()
            .filter_map(|(k, t)| {
                let n = t.tuya_dps.len();
                t.tuya_dps.retain(|(d, p)| !(d == id && *p == dp));
                (n != t.tuya_dps.len() && t.tuya_dps.is_empty() && t.remaining == 0).then_some(*k)
            })
            .collect();
        for t in done {
            if let Some(mut tk) = self.take_ticket(t) {
                tk.optimistic.clear();
                self.finish_ticket(t, tk, now);
            }
        }
    }
}
