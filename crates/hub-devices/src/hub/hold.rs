//! Events of many devices loaded in one call (the stored devices once
//! they are adopted, a migration's): held back as the device IDs and given
//! out a few devices at a time. Queued to the end of the load they were a
//! dozen events and a state message per entity for every device, more than
//! a hub without PSRAM has free.
//!
//! The load itself stays one step: every device is in the engine before the
//! first event goes out.

use std::collections::VecDeque;

use super::*;

/// What [`Hub::hold_events`] holds back.
#[derive(Default)]
pub(super) struct Held {
    devices: VecDeque<HeldDevice>,
    /// Groups to rebuild the entities of; `true`: `group_updated` too.
    groups: VecDeque<(u16, bool)>,
    /// The queue's length when the first was held: the events behind it
    /// come after the held ones.
    at: usize,
    /// Those events, once the first held ones were given out.
    after: Vec<HubEvent>,
}

struct HeldDevice {
    id: String,
    /// The entities it had (uid, orphaned, hash of the record); `None`: a
    /// new device.
    was: Option<Vec<(String, bool, u64)>>,
    /// Resolved since.
    resolved: bool,
}

fn record_hash(e: &Entity, id: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    e.record(id).to_string().hash(&mut h);
    h.finish()
}

impl<T: ZigbeeTransport> Hub<T> {
    /// While `on`, the events of devices restored, imported or forgotten
    /// and of groups imported are held back for [`Self::release_events`]
    /// (any other event is queued, behind them). What it was before, to
    /// set again: loads nest.
    pub fn hold_events(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.hold, on)
    }

    /// Queues held events until at least `most` are queued (a device's go
    /// together), in the order of the load, then those that came after
    /// them. `true`: more are held; drain the queue and call it again
    /// before the next input.
    pub fn release_events(&mut self, most: usize) -> bool {
        let Some(mut held) = self.held.take() else {
            return false;
        };
        let at = std::mem::replace(&mut held.at, usize::MAX);
        if at < self.events.len() {
            held.after = self.events.split_off(at);
        }
        // One at least: the queue's other events do not keep them back.
        loop {
            if let Some(d) = held.devices.pop_front() {
                self.release_device(d);
            } else if let Some((id, event)) = held.groups.pop_front() {
                self.zg_sync(id);
                if event {
                    self.group_event(id);
                }
            } else {
                self.events.append(&mut held.after);
                return false;
            }
            if self.events.len() >= most {
                break;
            }
        }
        self.held = Some(held);
        true
    }

    fn held(&mut self) -> Option<&mut Held> {
        // Quiet: nobody hears them later either.
        if !self.hold || self.quiet {
            return None;
        }
        let at = self.events.len();
        Some(self.held.get_or_insert_with(|| {
            Box::new(Held {
                at,
                ..Held::default()
            })
        }))
    }

    /// Before device `id` is made, changed or removed: `true` when its
    /// events are held back. The caller's own are dropped then, until it
    /// calls [`Self::held_done`].
    pub(crate) fn hold_device(&mut self, id: &str, resolved: bool) -> bool {
        let Some(held) = self.held() else {
            return false;
        };
        if let Some(d) = held.devices.iter_mut().find(|d| d.id == id) {
            d.resolved |= resolved;
        } else {
            let was = self.devices.get(id).map(|d| {
                let e = d.entities.iter();
                e.map(|e| (e.uid(id), e.orphaned, record_hash(e, id)))
                    .collect()
            });
            if let Some(held) = &mut self.held {
                held.devices.push_back(HeldDevice {
                    id: id.to_string(),
                    was,
                    resolved,
                });
            }
        }
        self.quiet = true;
        true
    }

    pub(crate) fn held_done(&mut self, held: bool) {
        self.quiet &= !held;
    }

    /// Device `id` was removed, its events queued: none are left to give
    /// out.
    pub(super) fn unhold_device(&mut self, id: &str) {
        if let Some(h) = &mut self.held {
            h.devices.retain(|d| d.id != id);
        }
    }

    /// Group `id` was imported: its entities are rebuilt and, with
    /// `event`, `group_updated` sent; at once, or with the held events.
    pub(super) fn group_imported(&mut self, id: u16, event: bool) {
        if let Some(held) = self.held() {
            match held.groups.iter_mut().find(|g| g.0 == id) {
                Some(g) => g.1 |= event,
                None => held.groups.push_back((id, event)),
            }
            return;
        }
        self.zg_sync(id);
        if event {
            self.group_event(id);
        }
    }

    /// The events of a held device: what changed since it was held, in the
    /// order `restore_device` and `materialize` emit them.
    fn release_device(&mut self, held: HeldDevice) {
        let HeldDevice { id, was, resolved } = held;
        let new = was.is_none();
        let mut was = was.unwrap_or_default();
        let Some(d) = self.devices.get(&id) else {
            for (uid, ..) in was {
                self.emit(HubEvent::EntityRemoved(uid));
            }
            self.emit(HubEvent::DeviceRemoved(id));
            return;
        };
        let (mut added, mut updated, mut orphaned) = (Vec::new(), Vec::new(), Vec::new());
        // New or back: their states follow.
        let mut states = Vec::new();
        for e in &d.entities {
            let uid = e.uid(&id);
            let Some(i) = was.iter().position(|w| w.0 == uid) else {
                states.push(uid.clone());
                added.push(uid);
                continue;
            };
            let (_, was_orphaned, hash) = was.swap_remove(i);
            if e.orphaned && !was_orphaned {
                orphaned.push(uid);
                continue;
            }
            if was_orphaned && !e.orphaned {
                states.push(uid.clone());
            }
            if record_hash(e, &id) != hash {
                updated.push(uid);
            }
        }
        let removed: Vec<String> = was.into_iter().map(|w| w.0).collect();
        let changed = resolved && !d.resolution.layers.is_empty()
            || !(added.is_empty() && orphaned.is_empty() && removed.is_empty());
        self.emit(if new {
            HubEvent::DeviceAdded(id.clone())
        } else {
            HubEvent::DeviceUpdated(id.clone())
        });
        for u in &added {
            self.emit(HubEvent::EntityAdded(u.clone()));
        }
        for u in updated.iter().chain(&orphaned) {
            self.emit(HubEvent::EntityUpdated(u.clone()));
        }
        for u in &removed {
            self.emit(HubEvent::EntityRemoved(u.clone()));
        }
        if changed {
            self.emit(HubEvent::ResolutionChanged {
                device: id.clone(),
                added,
                orphaned,
                removed,
            });
            self.emit(HubEvent::DeviceUpdated(id));
        }
        for u in states {
            self.publish_state(&u);
        }
    }
}
