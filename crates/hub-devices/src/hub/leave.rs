//! A device that left the network by itself (API 1.17): its own Leave was
//! heard and said that it does not rejoin. It goes as one removed with
//! `devices/remove` ([`Hub::leave_for_good`], the event's `reason` is
//! `left`). The application keeps what the user typed about it
//! ([`crate::record::encode_departed`]) for when it joins again
//! ([`Hub::kept`]).
//!
//! A wrong removal costs more than a device shown as gone, so
//! [`Hub::leaves_for_good`] takes only a report that cannot mean anything
//! else; every other leave marks the device unavailable
//! ([`Hub::on_leave`]).

use super::*;
use crate::persist::DeviceSnapshot;

/// What is kept of a device (its ID) that left by itself ([`Hub::kept`]).
pub type KeptSettings = Box<dyn Fn(&str) -> Option<DeviceSnapshot> + Send>;

impl<T: ZigbeeTransport> Hub<T> {
    /// Whether the report of a leave means that the device left by itself
    /// and stays away: its own Leave without rejoin (`rejoin` is known), of
    /// a device named by its IEEE, under the address it has now (a late
    /// report about the one before says nothing), that no `devices/remove`
    /// asked to leave.
    pub fn leaves_for_good(&self, ieee: u64, nwk: u16, rejoin: Option<bool>) -> bool {
        let id = zigbee_id(ieee);
        rejoin == Some(false)
            && ieee != 0
            && ieee != self.cfg.coordinator_ieee
            && !self.removals.contains_key(&id)
            && !self.notes.get(&id).is_some_and(|n| n.asked_to_leave)
            && self
                .devices
                .get(&id)
                .is_some_and(|d| nwk != 0 && d.nwk() == Some(nwk))
    }

    /// The device that [left](Self::leaves_for_good) is removed as one that
    /// confirmed its `devices/remove`; the coordinator is asked nothing: the
    /// radio dropped it on its own Leave, and a purge could hit the device
    /// joining again already.
    #[inline(never)]
    pub fn leave_for_good(&mut self, ieee: u64, nwk: u16, now: Millis) {
        let id = zigbee_id(ieee);
        self.net_log(netlog::NetEntry {
            at: now,
            ieee,
            nwk,
            prev: None,
            event: netlog::NetEvent::Left,
            denied: false,
            how: "",
            reason: "self",
            rejoin: Some(false),
        });
        if self.nwk_finds(nwk, &id) {
            self.nwk_index.remove(&nwk);
        }
        self.forget_because(&id, Some("left"));
    }

    /// The new device `d` left by itself before: it has what the user typed
    /// about it from the start, its entities once they appear.
    pub(super) fn give_back(&self, d: &mut Device) {
        let Some(s) = self.kept.as_ref().and_then(|k| k(&d.id)) else {
            return;
        };
        d.user_name = s.user_name;
        d.disabled = s.disabled;
        for (k, v) in s.options {
            d.cold.options.insert(k, Value::from_json(&v));
        }
        if !s.entities.is_empty() {
            d.cold.later = s.entities;
        }
    }
}
