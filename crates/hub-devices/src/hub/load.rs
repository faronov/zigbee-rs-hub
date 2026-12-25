//! Many devices loaded in one call (the stored devices once they are
//! adopted, a migration's): the engine is changed first, completely, with
//! the groups' entities and the kept values; what clients are told of it
//! follows from a cursor over the devices and groups the load touched, a
//! few at a time. Queued as events they were a dozen and a state message
//! per entity for every device, more than a hub without PSRAM has free.
//!
//! Until the cursor reaches a device or group, its events are not queued:
//! what it is told then compares its state of that moment with what was
//! known before the load. However often it changed, or if it is gone
//! again, that is one consistent story.

use std::collections::VecDeque;

use super::zgroups::{group_device_id, group_of};
use super::*;
use crate::vecmap::VecSet;

/// What a load touched and nobody was told of yet.
#[derive(Default)]
pub(super) struct Load {
    devices: VecDeque<Touched>,
    /// After the devices: their members.
    groups: VecDeque<Touched>,
    /// The device being told of.
    telling: Option<Telling>,
    /// Entities of devices clients know of (or no longer to be told of)
    /// whose state changed meanwhile, once each: the state is told as it is
    /// when their turn comes. A message for every report would use up the
    /// memory of a hub whose clients read slowly.
    states: VecDeque<String>,
    /// Events queued before the load: they go first.
    before: usize,
}

/// What is left to tell of one device, made event by event (a device of
/// many endpoints has hundreds, each state with a message): in the order a
/// join tells it.
struct Telling {
    id: String,
    /// It is gone: its entities, then itself.
    gone: bool,
    /// Why ([`HubEvent::DeviceRemoved`]).
    reason: Option<&'static str>,
    /// The entities clients know of it at this point.
    known: Vec<String>,
    /// `device_added` first (else `device_updated`, if either is due).
    first: Option<bool>,
    added: Vec<String>,
    updated: Vec<String>,
    orphaned: Vec<String>,
    removed: Vec<String>,
    /// Of the entities told so far.
    at: usize,
    resolved: bool,
    progress: bool,
    /// The record as the load left it, last of all but the states.
    last: bool,
    /// With their places in the device.
    states: std::vec::IntoIter<(usize, String)>,
}

struct Touched {
    id: String,
    /// The entities it had; `None`: there was no such device (a group
    /// without entities has none either).
    was: Option<Vec<Known>>,
    /// The group existed.
    listed: bool,
    /// Its record was announced as added or changed.
    updated: bool,
    /// Its definitions were resolved again.
    resolved: bool,
    /// Its interview went on.
    progress: bool,
    /// `group_updated` or `group_removed` is due.
    group: bool,
    /// Why it went last.
    reason: Option<&'static str>,
}

impl Touched {
    /// Clients were not told of `e` either (called from the latest event to
    /// the first): what they know is what was before it.
    fn untold(&mut self, e: HubEvent) {
        let known = |uid: String| Known {
            uid,
            orphaned: false,
            record: 0,
            state: 0,
        };
        match e {
            HubEvent::DeviceAdded(_) => (self.was, self.updated) = (None, true),
            HubEvent::DeviceRemoved(..) => self.was = Some(Vec::new()),
            HubEvent::DeviceUpdated(_) => self.updated = true,
            HubEvent::ResolutionChanged { .. } => self.resolved = true,
            HubEvent::InterviewProgress { .. } => self.progress = true,
            HubEvent::EntityRemoved(uid) => {
                self.was.get_or_insert_default().push(known(uid));
            }
            HubEvent::EntityAdded(uid) => {
                if let Some(was) = &mut self.was {
                    was.retain(|k| k.uid != uid);
                }
            }
            HubEvent::EntityUpdated(uid) => {
                if let Some(k) = self.entity(&uid) {
                    k.record = 0;
                }
            }
            HubEvent::EntityState(s) => {
                let uid = s.get("uid").and_then(J::as_str).unwrap_or_default();
                if let Some(k) = self.entity(uid) {
                    k.state = 0;
                }
            }
            _ => {}
        }
    }

    fn entity(&mut self, uid: &str) -> Option<&mut Known> {
        self.was.as_mut()?.iter_mut().find(|k| k.uid == uid)
    }
}

/// An entity before the load.
struct Known {
    uid: String,
    orphaned: bool,
    record: u64,
    state: u64,
}

pub(super) fn hash(v: &impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

fn known(d: &Device, e: &Entity) -> Known {
    Known {
        uid: e.uid(&d.id),
        orphaned: e.orphaned,
        record: hash(&e.record(&d.id).to_string()),
        state: hash(&e.state_msg(&d.id, d.available).to_string()),
    }
}

/// The device (or group device) an event that a load withholds is about.
fn subject(e: &HubEvent) -> Option<&str> {
    Some(match e {
        HubEvent::DeviceAdded(id)
        | HubEvent::DeviceUpdated(id)
        | HubEvent::DeviceRemoved(id, _) => id,
        HubEvent::InterviewProgress { device, .. } | HubEvent::ResolutionChanged { device, .. } => {
            device
        }
        HubEvent::EntityAdded(uid)
        | HubEvent::EntityUpdated(uid)
        | HubEvent::EntityRemoved(uid) => device_of_uid(uid),
        HubEvent::EntityState(s) => device_of_uid(s.get("uid")?.as_str()?),
        _ => return None,
    })
}

impl Load {
    /// Only the states of [`Self::states`] are left.
    fn told(&self) -> bool {
        self.telling.is_none() && self.devices.is_empty() && self.groups.is_empty()
    }

    /// Whether `e` need not wait for the load: the result of a request, or
    /// about a device that is not (or no longer) to be told of.
    fn lets(&self, e: &HubEvent) -> bool {
        let id = match e {
            HubEvent::CommandResult { .. } | HubEvent::Answer { .. } => return true,
            #[cfg(feature = "advanced")]
            HubEvent::ConsoleResult { .. } | HubEvent::Frame(_) => return true,
            HubEvent::EntityEvent { uid, .. } => Some(device_of_uid(uid)),
            HubEvent::EntityReporting(b) => b.get("device").and_then(J::as_str),
            _ => subject(e),
        };
        id.is_some_and(|id| {
            let telling = self.telling.as_ref().is_some_and(|t| t.id == id);
            let mut left = self.devices.iter().chain(&self.groups);
            !telling && !left.any(|t| t.id == id)
        })
    }

    /// What is to be told of `id`. A device being told of begins again, with
    /// what clients know of it by now.
    fn find(&mut self, id: &str) -> Option<&mut Touched> {
        if let Some(t) = self.telling.take_if(|t| t.id == id) {
            let known = |uid| Known {
                uid,
                orphaned: false,
                record: 0,
                state: 0,
            };
            self.devices.push_front(Touched {
                id: t.id,
                was: (t.first != Some(true)).then(|| t.known.into_iter().map(known).collect()),
                listed: false,
                updated: true,
                resolved: t.resolved,
                progress: t.progress,
                group: false,
                reason: None,
            });
        }
        // The latest first: the device being loaded.
        let list = if group_of(id).is_some() {
            &mut self.groups
        } else {
            &mut self.devices
        };
        list.iter_mut().rev().find(|t| t.id == id)
    }
}

impl<T: ZigbeeTransport> Hub<T> {
    /// Devices and groups restored, imported or forgotten until
    /// [`Self::end_load`] are one load: [`Self::loaded_events`] tells of
    /// them. Loads nest.
    pub fn begin_load(&mut self) {
        self.loading += 1;
    }

    /// The load is complete: the groups' entities and states follow from
    /// the devices as they are now.
    pub fn end_load(&mut self) {
        for id in self.zg_group_ids() {
            self.zg_sync(id);
        }
        self.loading = self.loading.saturating_sub(1);
    }

    /// The next events of a load: `most` (more only for what was queued
    /// before it, and a group), fewer at its end, none once all is told.
    /// The hub goes on meanwhile: what a device clients know of does, and
    /// the results of requests, come first. Other events stay queued, for
    /// [`Self::drain_events`] after it.
    pub fn loaded_events(&mut self, most: usize) -> Vec<HubEvent> {
        let mut out = Vec::new();
        let Some(mut load) = self.load.take() else {
            return out;
        };
        let before = std::mem::take(&mut load.before).min(self.events.len());
        if before > 0 {
            let after = self.events.split_off(before);
            out = std::mem::replace(&mut self.events, after);
            self.drains += 1;
        }
        let mut i = 0;
        while out.len() < most && i < self.events.len() {
            if load.lets(&self.events[i]) {
                out.push(self.events.remove(i));
            } else {
                i += 1;
            }
        }
        // The states and the rest of the load take turns.
        let mut states = most.div_ceil(2);
        while out.len() < most {
            if (states > 0 || load.told())
                && let Some(uid) = load.states.pop_front()
            {
                states = states.saturating_sub(1);
                out.extend(self.state_now(&uid));
            } else if let Some(t) = &mut load.telling {
                match self.next_told(t) {
                    Some(e) => out.push(e),
                    None => load.telling = None,
                }
            } else if let Some(t) = load.devices.pop_front() {
                load.telling = self.telling(t);
            } else if let Some(t) = load.groups.pop_front() {
                self.tell_group(t, &mut out);
            } else {
                self.peak(out.len());
                return out;
            }
        }
        self.load = Some(load);
        self.peak(out.len());
        out
    }

    /// What devices did since a load began and nobody was shown yet, for
    /// the automations, which cannot wait for the clients: every state and
    /// event of an entity, also those that clients are told only the
    /// outcome of. They come again in [`Self::loaded_events`] or
    /// [`Self::drain_events`], if at all, marked as seen.
    pub fn live_events(&mut self) -> Vec<HubEvent> {
        let later = std::mem::take(&mut self.live);
        // What was queued before the load comes first.
        let before = self.load.as_ref().map_or(0, |l| l.before);
        let mut events = std::mem::take(&mut self.events);
        for e in events.iter_mut().take(before) {
            self.show(e);
        }
        self.events = events;
        self.live.extend(later);
        std::mem::take(&mut self.live)
    }

    /// Event `e` while a load is pending: shown at once, and what is to be
    /// queued of it for the clients.
    pub(super) fn during_load(&mut self, mut e: HubEvent) -> Option<HubEvent> {
        if let HubEvent::GroupState(g) = e {
            e = HubEvent::EntityState(g.message());
        }
        let withheld = self.withheld(&e);
        if self.loading > 0 {
            return (!withheld).then_some(e);
        }
        if let HubEvent::EntityState(s) = &e {
            if !withheld
                && let (Some(uid), Some(load)) = (s["uid"].as_str(), &mut self.load)
                && !load.states.iter().any(|u| u == uid)
            {
                load.states.push_back(uid.to_string());
            }
            self.live.push(e);
            return None;
        }
        self.show(&mut e);
        // Its record is made when it is told.
        let again = matches!(&e, HubEvent::DeviceUpdated(id)
            if self.events.iter().any(|q| matches!(q, HubEvent::DeviceUpdated(i) if i == id)));
        (!withheld && !again).then_some(e)
    }

    /// The state of an entity or a group for the clients; automations saw
    /// it. `None`: it is gone.
    pub(crate) fn state_now(&self, uid: &str) -> Option<HubEvent> {
        let mut s = match group_of(device_of_uid(uid)) {
            Some(g) => self.zg_main_state(g).filter(|s| s["uid"] == *uid)?,
            None => {
                let (d, e) = self.entity(uid)?;
                e.state_msg(&d.id, d.available)
            }
        };
        s["seen"] = true.into();
        Some(HubEvent::EntityState(s))
    }

    /// `e` is shown with [`Self::live_events`], unless it was.
    pub(super) fn show(&mut self, e: &mut HubEvent) {
        if let HubEvent::GroupState(g) = e {
            *e = HubEvent::EntityState(g.message());
        }
        match e {
            HubEvent::EntityState(s) if s["seen"].is_null() => {
                self.live.push(HubEvent::EntityState(s.clone()));
                s["seen"] = true.into();
            }
            HubEvent::EntityEvent { seen: false, .. } => {
                self.live.push(e.clone());
                if let HubEvent::EntityEvent { seen, .. } = e {
                    *seen = true;
                }
            }
            _ => {}
        }
    }

    /// Events queued, and states to be told of.
    #[cfg(test)]
    pub(crate) fn events_queued(&self) -> usize {
        self.events.len() + self.load.as_ref().map_or(0, |l| l.states.len())
    }

    /// A load is not told to its end ([`Self::loaded_events`]).
    pub fn load_pending(&self) -> bool {
        self.load.is_some()
    }

    /// The devices whose events a load withheld since the last call, to
    /// store them whatever clients were told; also groups (`grp:`) whose
    /// record changed.
    pub fn take_touched(&mut self) -> VecSet<String> {
        std::mem::take(&mut self.touched)
    }

    /// Before a load makes, changes or removes device or group `id`.
    pub(crate) fn touch(&mut self, id: &str) {
        if self.loading == 0 || self.quiet {
            return;
        }
        if self.load.as_mut().is_some_and(|l| l.find(id).is_some()) {
            return;
        }
        // Still queued (an earlier input's): folded into what is told later.
        let first = self.load.as_ref().map_or(usize::MAX, |l| l.before);
        let (mut queued, mut ahead) = (Vec::new(), 0);
        let mut i = 0;
        while i < self.events.len() {
            if subject(&self.events[i]) == Some(id) {
                ahead += usize::from(i + queued.len() < first);
                let mut e = self.events.remove(i);
                self.show(&mut e);
                queued.push(e);
            } else {
                i += 1;
            }
        }
        let group = group_of(id);
        let mut t = Touched {
            id: id.to_string(),
            was: match group {
                Some(g) => self.zg_known(g).map(|(uids, record, state)| {
                    let one = |uid| Known {
                        uid,
                        orphaned: false,
                        record,
                        state,
                    };
                    uids.into_iter().map(one).collect()
                }),
                None => self
                    .devices
                    .get(id)
                    .map(|d| d.entities.iter().map(|e| known(d, e)).collect()),
            },
            listed: group.is_some_and(|g| self.zg_group_ids().contains(&g)),
            updated: false,
            resolved: false,
            progress: false,
            group: false,
            reason: None,
        };
        for e in queued.into_iter().rev() {
            t.untold(e);
        }
        // So are the states that changed and were not told.
        if let Some(load) = &mut self.load {
            load.states.retain(|uid| {
                let own = device_of_uid(uid) == id;
                if own && let Some(k) = t.entity(uid) {
                    k.state = 0;
                }
                !own
            });
        }
        let before = self.events.len();
        let load = match &mut self.load {
            Some(load) => {
                load.before -= ahead;
                load
            }
            none => none.insert(Box::new(Load {
                before,
                ..Load::default()
            })),
        };
        if group.is_some() {
            load.groups.push_back(t);
        } else {
            load.devices.push_back(t);
        }
    }

    /// Whether event `e` is not queued: a load touched its device, and the
    /// cursor tells of it later.
    pub(super) fn withheld(&mut self, e: &HubEvent) -> bool {
        let Some(id) = subject(e) else {
            return false;
        };
        let Some(t) = self.load.as_mut().and_then(|l| l.find(id)) else {
            return false;
        };
        match e {
            HubEvent::ResolutionChanged { .. } => t.resolved = true,
            HubEvent::InterviewProgress { .. } => t.progress = true,
            HubEvent::DeviceAdded(_) | HubEvent::DeviceUpdated(_) => t.updated = true,
            _ => {}
        }
        if let HubEvent::DeviceRemoved(_, reason) = e {
            t.reason = *reason;
            // What it reported before is about a device nobody knows.
            self.events.retain(|e| match e {
                HubEvent::EntityEvent { uid, .. } => device_of_uid(uid) != id,
                HubEvent::EntityReporting(b) => b["device"] != *id,
                _ => true,
            });
        }
        if group_of(id).is_none() && !self.touched.contains(id) {
            self.touched.insert(id.to_string());
        }
        true
    }

    /// The same for `group_updated` or `group_removed` of group `id`.
    pub(super) fn group_withheld(&mut self, id: u16) -> bool {
        let id = group_device_id(id);
        let Some(t) = self.load.as_mut().and_then(|l| l.find(&id)) else {
            return false;
        };
        t.group = true;
        self.touched.insert(id);
        true
    }

    /// What changed of a device; `None`: made and gone again, nobody knew
    /// it.
    fn telling(&self, t: Touched) -> Option<Telling> {
        let id = t.id;
        let new = t.was.is_none();
        let mut was = t.was.unwrap_or_default();
        let known = was.iter().map(|k| k.uid.clone()).collect();
        let gone = !self.devices.contains_key(&id);
        if gone && new {
            return None;
        }
        let (mut added, mut updated, mut orphaned) = (Vec::new(), Vec::new(), Vec::new());
        let mut states = Vec::new();
        let d = self.devices.get(&id);
        for (i, e) in d.iter().flat_map(|d| d.entities.iter().enumerate()) {
            let now = self::known(d?, e);
            let old = was.iter().position(|k| k.uid == now.uid);
            let old = old.map(|i| was.swap_remove(i));
            if old.as_ref().is_none_or(|k| k.state != now.state) {
                states.push((i, now.uid.clone()));
            }
            match old {
                None => added.push(now.uid),
                Some(k) if now.orphaned && !k.orphaned => orphaned.push(now.uid),
                Some(k) if k.record != now.record => updated.push(now.uid),
                Some(_) => {}
            }
        }
        let removed: Vec<String> = was.into_iter().map(|k| k.uid).collect();
        let resolved =
            t.resolved || !(added.is_empty() && orphaned.is_empty() && removed.is_empty());
        Some(Telling {
            id,
            gone,
            reason: t.reason,
            known,
            first: (new || gone || t.updated || resolved).then_some(new),
            added,
            updated,
            orphaned,
            removed,
            at: 0,
            resolved,
            // Of an interview a load ended (or began again): clients that
            // saw it run take the step for the interview's state until the
            // next record.
            progress: t.progress,
            last: resolved || t.progress,
            states: states.into_iter(),
        })
    }

    /// The next event of `t`; `None`: all is told, or the device is gone
    /// (its removal is queued).
    fn next_told(&self, t: &mut Telling) -> Option<HubEvent> {
        if t.gone {
            if let Some(uid) = t.removed.pop() {
                t.known.retain(|k| *k != uid);
                return Some(HubEvent::EntityRemoved(uid));
            }
            let first = t.first.take()?;
            debug_assert!(!first, "nobody knew it");
            return Some(HubEvent::DeviceRemoved(std::mem::take(&mut t.id), t.reason));
        }
        let d = self.devices.get(&t.id)?;
        if let Some(new) = t.first.take() {
            let id = t.id.clone();
            return Some(match new {
                true => HubEvent::DeviceAdded(id),
                false => HubEvent::DeviceUpdated(id),
            });
        }
        let kinds: [(&[String], fn(String) -> HubEvent); 4] = [
            (&t.added, HubEvent::EntityAdded),
            (&t.updated, HubEvent::EntityUpdated),
            (&t.orphaned, HubEvent::EntityUpdated),
            (&t.removed, HubEvent::EntityRemoved),
        ];
        let mut at = t.at;
        for (i, (uids, event)) in kinds.into_iter().enumerate() {
            if let Some(uid) = uids.get(at) {
                t.at += 1;
                match i {
                    0 => t.known.push(uid.clone()),
                    3 => t.known.retain(|k| k != uid),
                    _ => {}
                }
                return Some(event(uid.clone()));
            }
            at -= uids.len();
        }
        if std::mem::take(&mut t.resolved) {
            t.at = 0;
            t.updated = Vec::new();
            return Some(HubEvent::ResolutionChanged {
                device: t.id.clone(),
                added: std::mem::take(&mut t.added),
                orphaned: std::mem::take(&mut t.orphaned),
                removed: std::mem::take(&mut t.removed),
            });
        }
        if std::mem::take(&mut t.progress) {
            return Some(HubEvent::InterviewProgress {
                step: netlog::step_name(d.interview),
                device: t.id.clone(),
            });
        }
        if std::mem::take(&mut t.last) {
            return Some(HubEvent::DeviceUpdated(t.id.clone()));
        }
        let state = |(i, uid): (usize, String)| {
            let is = |e: &&Entity| e.uid(&d.id) == uid;
            let e = d.entities.get(i).filter(is);
            let e = e.or_else(|| d.entities.iter().find(is))?;
            Some(HubEvent::EntityState(e.state_msg(&d.id, d.available)))
        };
        t.states.by_ref().find_map(state)
    }

    /// What changed of a group: its device and entities, then its record.
    fn tell_group(&self, t: Touched, out: &mut Vec<HubEvent>) {
        let Some(id) = group_of(&t.id) else { return };
        let new = t.was.is_none();
        let was = t.was.unwrap_or_default();
        let now = self.zg_known(id);
        // Its record names its entity, and a group read from the store has
        // no event of its own.
        let entity = now.as_ref().and_then(|n| n.0.first()) != was.first().map(|k| &k.uid);
        let made = !t.listed && self.zg_group_ids().contains(&id);
        if let Some((uids, record, state)) = now {
            let changed = was.first().is_none_or(|k| k.record != record);
            if new {
                out.push(HubEvent::DeviceAdded(t.id.clone()));
            } else if changed {
                out.push(HubEvent::DeviceUpdated(t.id.clone()));
            }
            let gone = was.iter().filter(|k| !uids.contains(&k.uid));
            out.extend(gone.map(|k| HubEvent::EntityRemoved(k.uid.clone())));
            for uid in uids {
                if !was.iter().any(|k| k.uid == uid) {
                    out.push(HubEvent::EntityAdded(uid));
                } else if changed {
                    out.push(HubEvent::EntityUpdated(uid));
                }
            }
            if changed || was.first().is_none_or(|k| k.state != state) {
                out.extend(self.zg_main_state(id).map(HubEvent::EntityState));
            }
        } else if !new {
            out.extend(was.into_iter().map(|k| HubEvent::EntityRemoved(k.uid)));
            out.push(HubEvent::DeviceRemoved(t.id, None));
        }
        if t.group || made || entity && self.zg_group_ids().contains(&id) {
            out.extend(self.zg_record_event(id, t.listed));
        }
    }
}
