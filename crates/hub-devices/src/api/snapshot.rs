//! Messages rendered piece by piece: the `snapshot` event of a subscription
//! (14.1) and the device, entity and state lists (`devices/list`,
//! `entities/list`, `entities/states`).
//!
//! A WebSocket sink sends the pieces as the fragments of one message, so the
//! client sees the same text as from [`SnapshotStream::render`]; the hub
//! makes the next piece only once the previous ones have been sent. No piece
//! is longer than the size asked for: an item that does not fit goes on in
//! the next piece, and only one item (a device record, an entity's record or
//! state, a group's) is made at a time, so neither the list nor a large
//! contiguous buffer is ever held. The device list is taken when the
//! message is asked for, the keys of the other lists (groups, bindings, a
//! device's entities) when their turn comes; each item is looked up by its
//! key when it is rendered, so an item removed or inserted between pieces
//! never makes another one left out or repeated. An item gone meanwhile is
//! left out, and the events that follow repeat whatever changed.

use std::collections::VecDeque;
use std::io::Write;

use serde::Serialize;
use serde_json::Value as J;

use crate::device::Millis;
use crate::hub::Hub;
use crate::hub::zgroups::{ZgList, group_device_id, group_of};
use crate::transport::ZigbeeTransport;

/// What a device contributes to a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PerDevice {
    Record,
    Entities,
    States,
}

/// Lists of the groups and bindings, item by item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Items {
    Zg(ZgList),
    GroupBindings,
    GpBindings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    GpCommissioning,
    Network,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// `,"key":[`
    Open(&'static str),
    /// The devices of [`SnapshotStream::ids`], from [`SnapshotStream::pos`].
    Devices(PerDevice),
    /// From [`SnapshotStream::pos`].
    Items(Items),
    /// `]`
    Close,
    /// `,"key":value`
    Field(&'static str, Field),
    /// `,"topic":text` of a service outside the engine ([`Hub::app_snapshots`]).
    App(&'static str),
    /// The message's last text.
    End(&'static str),
}

/// What a list result takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum List {
    /// `devices/list`.
    Devices,
    /// `entities/list`, of one device or all.
    Entities(Option<String>),
    /// `entities/states`, of these uids or all.
    States(Option<Vec<String>>),
    /// Everything of this subscription's topics (a snapshot).
    Subscribed(u64),
}

fn group_ids<T: ZigbeeTransport>(hub: &Hub<T>) -> impl Iterator<Item = String> {
    hub.zg_group_ids().into_iter().map(group_device_id)
}

/// A message still being rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotStream {
    head: Option<String>,
    /// The devices, then the groups (`grp:`), there were when it began: a
    /// later one's events follow, it is not told twice.
    ids: Vec<String>,
    steps: VecDeque<Step>,
    /// No item in the open list yet.
    first: bool,
    /// Where the front step is: the device (group, binding) and the entity.
    pos: (usize, usize),
    /// The front step's keys were taken ([`nums`](Self::nums),
    /// [`names`](Self::names)): a list that changes between pieces is
    /// walked by key, not by position, so an item removed or inserted
    /// meanwhile never makes another one skipped or repeated.
    keyed: bool,
    /// Group IDs, Green Power binding IDs.
    nums: Vec<u32>,
    /// Source devices of ZDO bindings, or the entity uids of the device at
    /// [`pos`](Self::pos).
    names: Vec<String>,
    /// The items a list result takes, or whose snapshot it is.
    list: List,
    /// Text made and not taken yet (an item past a piece's end), from
    /// [`taken`](Self::taken).
    pending: Vec<u8>,
    taken: usize,
}

impl SnapshotStream {
    pub(crate) fn new<T: ZigbeeTransport>(
        hub: &Hub<T>,
        topics: &[String],
        id: u64,
        seq: u64,
    ) -> Self {
        let has = |t: &str| topics.iter().any(|x| x == t);
        fn list(
            steps: &mut VecDeque<Step>,
            key: &'static str,
            per: Option<PerDevice>,
            items: Items,
        ) {
            steps.push_back(Step::Open(key));
            if let Some(per) = per {
                steps.push_back(Step::Devices(per));
            }
            steps.push_back(Step::Items(items));
            steps.push_back(Step::Close);
        }
        let mut steps = VecDeque::new();
        if has("devices") {
            list(
                &mut steps,
                "devices",
                Some(PerDevice::Record),
                Items::Zg(ZgList::Devices),
            );
        }
        if has("entities") {
            list(
                &mut steps,
                "entities",
                Some(PerDevice::Entities),
                Items::Zg(ZgList::Entities),
            );
            list(
                &mut steps,
                "states",
                Some(PerDevice::States),
                Items::Zg(ZgList::States),
            );
        }
        if has("groups") {
            list(&mut steps, "groups", None, Items::Zg(ZgList::Groups));
            list(&mut steps, "bindings", None, Items::GroupBindings);
        }
        if has("gp") {
            // Not `bindings`: the `groups` topic's key (ZDO binding records).
            list(&mut steps, "gp_bindings", None, Items::GpBindings);
            steps.push_back(Step::Field("gp_commissioning", Field::GpCommissioning));
        }
        if has("network") {
            steps.push_back(Step::Field("network", Field::Network));
        }
        for &t in hub.app_snapshots.keys() {
            if has(t) {
                steps.push_back(Step::App(t));
            }
        }
        steps.push_back(Step::End("}}"));
        let per_device = has("devices") || has("entities");
        Self::with(
            format!(
                "{{\"type\":\"event\",\"id\":{id},\"seq\":{seq},\"event\":{{\"topic\":\"snapshot\""
            ),
            hub.devices()
                .filter(|_| per_device)
                .map(|d| d.id.clone())
                .chain(group_ids(hub))
                .collect(),
            steps,
            List::Subscribed(id),
        )
    }

    /// The subscription this snapshot opens; `None` for a list result.
    pub fn subscription(&self) -> Option<u64> {
        match self.list {
            List::Subscribed(id) => Some(id),
            _ => None,
        }
    }

    /// The result of list request `id`: the same text as its
    /// `ServerMessage::ok` with the whole list.
    pub(crate) fn result<T: ZigbeeTransport>(hub: &Hub<T>, id: u64, list: List) -> Self {
        let (per, zg) = match list {
            List::Devices | List::Subscribed(_) => (PerDevice::Record, ZgList::Devices),
            List::Entities(_) => (PerDevice::Entities, ZgList::Entities),
            List::States(_) => (PerDevice::States, ZgList::States),
        };
        let ids = match &list {
            List::Entities(Some(dev)) => {
                let d = hub.device(dev).map(|d| d.id.clone());
                d.into_iter().chain(group_ids(hub)).collect()
            }
            _ => hub
                .devices()
                .map(|d| d.id.clone())
                .chain(group_ids(hub))
                .collect(),
        };
        let steps = [
            Step::Devices(per),
            Step::Items(Items::Zg(zg)),
            Step::Close,
            Step::End("}"),
        ];
        Self::with(
            format!("{{\"type\":\"result\",\"id\":{id},\"success\":true,\"result\":["),
            ids,
            steps.into(),
            list,
        )
    }

    fn with(head: String, ids: Vec<String>, steps: VecDeque<Step>, list: List) -> Self {
        Self {
            head: Some(head),
            ids,
            steps,
            first: true,
            pos: (0, 0),
            keyed: false,
            nums: Vec::new(),
            names: Vec::new(),
            list,
            pending: Vec::new(),
            taken: 0,
        }
    }

    /// Bytes it holds while it waits to be sent (the device list): a sink
    /// that queues snapshots counts them in its budget.
    pub fn held_bytes(&self) -> usize {
        let strings = |v: &[String]| v.iter().map(String::capacity).sum::<usize>();
        size_of::<Self>()
            + self.head.as_ref().map_or(0, String::capacity)
            + self.ids.capacity() * size_of::<String>()
            + strings(&self.ids)
            + self.steps.capacity() * size_of::<Step>()
            + self.pending.capacity()
            + self.nums.capacity() * size_of::<u32>()
            + self.names.capacity() * size_of::<String>()
            + strings(&self.names)
            + match &self.list {
                List::Entities(Some(d)) => d.capacity(),
                List::States(Some(u)) => u.capacity() * size_of::<String>() + strings(u),
                _ => 0,
            }
    }

    /// The next piece, at most `size` bytes (at least one character), and
    /// whether it is the last; `None` once the last was taken.
    pub fn next_piece<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        now: Millis,
        size: usize,
    ) -> Option<(String, bool)> {
        if self.steps.is_empty() && self.taken == self.pending.len() {
            return None;
        }
        let size = size.max(4);
        let mut out = Vec::with_capacity(size.min(16 * 1024));
        if let Some(head) = self.head.take() {
            Spill::new(&mut out, size, &mut self.pending).put(head.as_bytes());
        }
        while out.len() < size {
            if self.taken < self.pending.len() {
                let rest = &self.pending[self.taken..];
                let n = boundary(rest, size - out.len());
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&rest[..n]);
                self.taken += n;
                if self.taken == self.pending.len() {
                    // Its block goes back to the heap.
                    (self.pending, self.taken) = (Vec::new(), 0);
                }
                continue;
            }
            if self.steps.is_empty() {
                break;
            }
            let mut pending = std::mem::take(&mut self.pending);
            self.step(hub, now, &mut Spill::new(&mut out, size, &mut pending));
            self.pending = pending;
        }
        let last = self.steps.is_empty() && self.taken == self.pending.len();
        // Pieces are cut between characters: valid UTF-8.
        let piece = String::from_utf8(out).unwrap_or_default();
        Some((piece, last))
    }

    /// Writes the front step's next item (or its text) into `w`.
    fn step<T: ZigbeeTransport>(&mut self, hub: &mut Hub<T>, now: Millis, w: &mut Spill) {
        let Some(&step) = self.steps.front() else {
            return;
        };
        let (n, k) = self.pos;
        let mut done = false;
        match step {
            Step::Open(key) => {
                w.put(b",\"");
                w.put(key.as_bytes());
                w.put(b"\":[");
                self.first = true;
                done = true;
            }
            Step::Devices(per) => {
                let Some(id) = self.ids.get(n) else {
                    self.next();
                    return;
                };
                // A device removed meanwhile (perhaps with its uids taken):
                // its `device_removed` event follows.
                let Some(d) = hub.device(id) else {
                    self.next_device(n);
                    return;
                };
                if per == PerDevice::Record {
                    item(&mut self.first, w, &hub.device_record(d));
                    self.next_device(n);
                    return;
                }
                if !self.keyed {
                    self.names = d.entities.iter().map(|e| e.uid(&d.id)).collect();
                    self.keyed = true;
                }
                let Some(uid) = self.names.get(k) else {
                    self.next_device(n);
                    return;
                };
                self.pos = (n, k + 1);
                // An entity gone meanwhile: the events that follow say so.
                let Some(e) = d.entities.iter().find(|e| e.is(&d.id, uid)) else {
                    return;
                };
                match &self.list {
                    List::States(Some(uids)) if !uids.iter().any(|u| e.is(&d.id, u)) => {}
                    _ if per == PerDevice::Entities => item(&mut self.first, w, &e.record(&d.id)),
                    _ => item(&mut self.first, w, &e.state_msg(&d.id, d.available)),
                }
            }
            Step::Items(kind) => {
                if !self.keyed {
                    match kind {
                        Items::Zg(_) => {
                            let groups = self.ids.iter().filter_map(|id| group_of(id));
                            self.nums = groups.map(u32::from).collect()
                        }
                        Items::GroupBindings => self.names = hub.zg_binding_devices(),
                        Items::GpBindings => {
                            self.nums = hub.gp.bindings.iter().map(|b| b.id).collect()
                        }
                    }
                    self.keyed = true;
                }
                let len = match kind {
                    Items::GroupBindings => self.names.len(),
                    _ => self.nums.len(),
                };
                if n >= len {
                    self.next();
                    return;
                }
                self.pos = (n + 1, 0);
                // An item gone meanwhile is left out: the events that follow say so.
                let values = match kind {
                    Items::Zg(z) => hub.zg_items(z, self.nums[n] as u16),
                    Items::GroupBindings => hub.zg_binding_item(&self.names[n]).map(|v| vec![v]),
                    Items::GpBindings => {
                        let id = self.nums[n];
                        let b = hub.gp.bindings.iter().find(|b| b.id == id);
                        b.map(|b| vec![b.to_json()])
                    }
                };
                for v in values.iter().flatten() {
                    let wanted = match &self.list {
                        List::Entities(Some(dev)) => v["device"] == **dev,
                        List::States(Some(uids)) => uids.iter().any(|u| v["uid"] == **u),
                        _ => true,
                    };
                    if wanted {
                        item(&mut self.first, w, v);
                    }
                }
            }
            Step::Close => {
                w.put(b"]");
                done = true;
            }
            Step::Field(key, field) => {
                let v = match field {
                    Field::GpCommissioning => hub.gp_commissioning_status(now),
                    Field::Network => super::network_info(hub, now).unwrap_or(J::Null),
                };
                w.put(b",\"");
                w.put(key.as_bytes());
                w.put(b"\":");
                w.json(&v);
                done = true;
            }
            Step::App(key) => {
                // Kept current by the application; gone meanwhile: left out.
                if let Some(text) = hub.app_snapshots.get(key) {
                    w.put(b",\"");
                    w.put(key.as_bytes());
                    w.put(b"\":");
                    w.put(text.as_bytes());
                }
                done = true;
            }
            Step::End(text) => {
                w.put(text.as_bytes());
                done = true;
            }
        }
        if done {
            self.next();
        }
    }

    /// On to the device after `n`: the uids taken of `n` go.
    fn next_device(&mut self, n: usize) {
        self.pos = (n + 1, 0);
        (self.names, self.keyed) = (Vec::new(), false);
    }

    fn next(&mut self) {
        self.steps.pop_front();
        self.pos = (0, 0);
        self.keyed = false;
        self.nums = Vec::new();
        self.names = Vec::new();
    }

    /// The whole text (sinks that take whole messages only).
    pub fn render<T: ZigbeeTransport>(mut self, hub: &mut Hub<T>, now: Millis) -> String {
        let mut out = String::new();
        while let Some((piece, _)) = self.next_piece(hub, now, usize::MAX) {
            out.push_str(&piece);
        }
        out
    }
}

/// A list's item, after a comma unless it is the `first`.
fn item(first: &mut bool, w: &mut Spill, v: &impl Serialize) {
    if !std::mem::take(first) {
        w.put(b",");
    }
    w.json(v);
}

/// How many bytes of `text` fit in `room`, cut between characters.
fn boundary(text: &[u8], room: usize) -> usize {
    if text.len() <= room {
        return text.len();
    }
    let mut n = room;
    // UTF-8 continuation bytes are 0b10xx_xxxx.
    while n > 0 && text[n] & 0xC0 == 0x80 {
        n -= 1;
    }
    n
}

/// A piece being made: text goes into it up to its size, the rest into the
/// stream's pending text (the next pieces).
struct Spill<'a> {
    out: &'a mut Vec<u8>,
    size: usize,
    pending: &'a mut Vec<u8>,
}

impl<'a> Spill<'a> {
    fn new(out: &'a mut Vec<u8>, size: usize, pending: &'a mut Vec<u8>) -> Self {
        Self { out, size, pending }
    }

    fn put(&mut self, b: &[u8]) {
        if !self.pending.is_empty() {
            self.pending.extend_from_slice(b);
            return;
        }
        let n = boundary(b, self.size.saturating_sub(self.out.len()));
        self.out.extend_from_slice(&b[..n]);
        self.pending.extend_from_slice(&b[n..]);
    }

    /// A value's JSON text, written as it is serialized (no copy of it).
    fn json(&mut self, v: &impl Serialize) {
        let _ = serde_json::to_writer(&mut *self, v);
    }
}

impl Write for Spill<'_> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.put(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
