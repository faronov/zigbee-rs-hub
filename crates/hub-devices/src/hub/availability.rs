//! Availability (4.6): timeouts, probes, leaves, and devices marked
//! unavailable.

use super::*;

/// Events of one tick beyond which it finds no further device unavailable.
const UNAVAILABLE_BACKLOG: usize = 16;

impl<T: ZigbeeTransport> Hub<T> {
    /// Availability timeout of a passive device, s (4.6).
    pub fn availability_timeout_s(&self, d: &Device) -> Option<u64> {
        if let Some(t) = d.resolution.device.availability_timeout_s {
            return Some(t);
        }
        if let Some(g) = d.ident().gp() {
            if d.power() == PowerKind::EnergyHarvesting
                || crate::gp::generic::is_switch(g.device_id)
                    && d.resolution
                        .gp
                        .as_ref()
                        .and_then(|x| x.report_interval_s)
                        .is_none()
            {
                return None;
            }
            return Some(
                d.resolution
                    .gp
                    .as_ref()
                    .and_then(|x| x.report_interval_s)
                    .map_or(25 * HOUR_S, |i| 3 * u64::from(i)),
            );
        }
        if d.power() == PowerKind::Mains && !d.sleepy() {
            return None;
        }
        if d.power() == PowerKind::EnergyHarvesting {
            return None;
        }
        let max_report = d
            .entities
            .iter()
            .filter(|e| !e.orphaned)
            .flat_map(|e| {
                e.r.def
                    .values()
                    .map(|(_, v)| value_report(d, e.r.ep, v))
                    .collect::<Vec<_>>()
            })
            .filter_map(|r| match r {
                Some(ReportSpec::Config { max, .. }) => Some(u64::from(max)),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        let checkin = u64::from(d.resolution.device.checkin_s.unwrap_or(0));
        Some(
            ((max_report * 5).div_ceil(2))
                .max((checkin * 5).div_ceil(2))
                .max(25 * HOUR_S),
        )
    }

    /// `queued`: the events in the outbox when the tick began.
    pub(super) fn availability_tick(&mut self, id: &str, queued: usize, now: Millis) {
        let Some(d) = self.devices.get(id) else {
            return;
        };
        // A device that goes unavailable queues a state message for each of
        // its entities. When all go at once (the radio is gone), the rest
        // wait for the next tick, after these are sent: 64 devices' took
        // the 110 KB a hub without PSRAM had free.
        if !d.available || self.events.len() >= queued + UNAVAILABLE_BACKLOG {
            return;
        }
        let silence = now.saturating_sub(d.last_seen.get().unwrap_or(now));
        let mains_active = d.gp.is_none()
            && d.power() == PowerKind::Mains
            && !d.sleepy()
            && d.resolution.device.availability_timeout_s.is_none();
        if mains_active {
            if silence < MAINS_SILENCE_MS {
                return;
            }
            let check = d.wait.check;
            match check {
                None => {
                    self.devices.get_mut(id).unwrap().wait.check = Some((3, now));
                    self.availability_probe(id, now);
                }
                Some((left, next)) if now >= next => {
                    if left == 0 {
                        self.set_unavailable(id, "no_response", now);
                    } else {
                        self.availability_probe(id, now);
                    }
                }
                _ => {}
            }
            return;
        }
        if let Some(t) = self.availability_timeout_s(d) {
            if silence >= t * 1000 {
                self.set_unavailable(id, "timeout", now);
            }
        }
    }

    fn availability_probe(&mut self, id: &str, now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        let Some(w) = d.wait.if_set() else { return };
        let Some((left, _)) = w.check else { return };
        w.check = Some((left.saturating_sub(1), now + 10_000));
        let ep = d.ident().ep_with(Ep::BASIC).unwrap_or(1);
        self.read_attrs(id, ep, cl::BASIC, None, &[0x0000], Purpose::Check, now);
    }

    /// The coordinator reports that a device left the network (whether it
    /// rejoins is not said): it stays, unavailable with the reason `left`
    /// (`device_updated`, its entities' states), until its next frame or
    /// rejoin. Unknown devices are ignored.
    pub fn on_device_left(&mut self, ieee: u64, now: Millis) {
        let id = zigbee_id(ieee);
        let Some(d) = self.devices.get_mut(&id) else {
            return;
        };
        if d.left {
            return;
        }
        d.left = true;
        self.set_unavailable(&id, "left", now);
    }

    /// The device is unavailable, `why` (see [`netlog::DevNote::unavailable`]).
    fn set_unavailable(&mut self, id: &str, why: &'static str, now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        d.available = false;
        if let Some(w) = d.wait.if_set() {
            w.check = None;
        }
        d.wait.tidy();
        self.note(id).unavailable = Some((now, why));
        let Some(d) = self.devices.get(id) else {
            return;
        };
        let uids: Vec<String> = d.entities.iter().map(|e| e.uid(&d.id)).collect();
        self.emit(HubEvent::DeviceUpdated(id.to_string()));
        for u in uids {
            self.publish_state(&u);
        }
    }
}
