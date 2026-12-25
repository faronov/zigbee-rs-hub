//! Zigbee groups, scenes and bindings (device-support 14.9).
//!
//! - Groups: IDs the hub allocates (0x0001–0xFFF7, not the GP group),
//!   membership of device endpoints through the ZCL Groups cluster
//!   (0x0004: Add/View/Get Group Membership/Remove Group) and of the hub's
//!   own endpoint through ZRHP `NWK_GROUP_MEMBERSHIP` (so the hub hears
//!   what remotes send to the group). A group with on/off members gets a
//!   group device (`grp:<hex id>`) with a `light` or `switch` entity whose
//!   state is aggregated from the members; its commands are encoded like
//!   the representative member's and sent as one APS groupcast.
//! - Scenes (ZCL Scenes 0x0005): per group, stored on every member
//!   (unicast Store Scene, so each answer is seen), recalled with one
//!   groupcast; scene entities (platform `scene`, command `activate`).
//! - Bindings: ZDO Bind_req/Unbind_req on the source device, Mgmt_Bind_req
//!   pages to read its table.
//!
//! Membership changes and binding requests are desired state: a pending
//! one is (re)sent until the device answers, also after a restart. A
//! sleepy device's request waits in its send queue until it is next heard
//! from (`queued` in the records). Records are JSON values throughout
//! (API, store, backup): no serde derives, which keeps the flash small.

use super::control::{AnswerTo, GroupTail, Then};
use super::*;
use crate::api::{Each, text_of};
use crate::commands::{Action, CommandAck};
use crate::device::StateMore;
use crate::intern::Sym;
use crate::transport::{CoordError, Request};
use crate::zcl::types::Reader;
use crate::zdo::BindDst;

/// Highest group ID (0xFFF8–0xFFFF are reserved).
pub const GROUP_MAX: u16 = 0xFFF7;
/// Store key prefix of groups (`grp/<4 hex>`).
pub const GROUP_KEY: &str = "grp/";
/// Store key prefix of binding records (`bnd/<device id>`).
pub const BIND_KEY: &str = "bnd/";
const MGMT_BIND_REQ: u16 = 0x0033;
const MGMT_BIND_RSP: u16 = 0x8033;
/// Endpoint part of group entity uids.
const GROUP_EP: u8 = 0;

/// Membership of one device endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberState {
    /// Add Group not confirmed yet.
    Pending,
    /// Confirmed.
    Ok,
    /// Remove Group not confirmed yet.
    Removing,
    /// The device refused or did not answer.
    Failed,
}

/// A scene's result of a member that has not answered yet.
const PENDING: &str = "pending";

const STATES: [(MemberState, &str); 4] = [
    (MemberState::Pending, "pending"),
    (MemberState::Ok, "ok"),
    (MemberState::Removing, "removing"),
    (MemberState::Failed, "failed"),
];

impl MemberState {
    fn name(self) -> &'static str {
        STATES
            .iter()
            .find(|s| s.0 == self)
            .map_or("pending", |s| s.1)
    }
}

/// A member endpoint.
#[derive(Debug, Clone)]
pub struct Member {
    /// Device id.
    pub device: String,
    /// Endpoint.
    pub endpoint: u8,
    /// State.
    pub state: MemberState,
    /// Why it failed.
    pub error: Option<String>,
    /// When its request was asked for ([`ZgState::ask`]; runtime only).
    asked: u16,
}

/// A scene of a group.
#[derive(Debug, Clone)]
pub struct Scene {
    /// Scene ID.
    pub id: u8,
    /// Name (kept by the hub).
    pub name: String,
    /// Last store per member `<device>/<ep>`: `pending`, `ok` or the
    /// status (runtime only; with [`HubConfig::groups_bytes`] the `ok` ones
    /// go once all have answered).
    ///
    /// [`HubConfig::groups_bytes`]: crate::hub::HubConfig::groups_bytes
    pub results: Vec<(String, String)>,
    /// When it was stored last ([`ZgState::ask`]; runtime only).
    asked: u16,
}

/// A group.
#[derive(Debug, Clone)]
pub struct Group {
    /// Group ID.
    pub id: u16,
    /// Name.
    pub name: String,
    /// The hub's endpoint is a member (it hears groupcasts to the group).
    pub hub_member: bool,
    /// Members.
    pub members: Vec<Member>,
    /// Scenes.
    pub scenes: Vec<Scene>,
    /// Being deleted: gone once every member has left.
    pub deleting: bool,
    /// `NWK_GROUP_MEMBERSHIP` failure (runtime only).
    pub hub_error: Option<String>,
    ents: Option<GroupEntities>,
}

/// One binding table entry of a source device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BindEntry {
    /// Source endpoint.
    pub ep: u8,
    /// Cluster.
    pub cluster: u16,
    /// Destination.
    pub dst: BindDst,
}

/// A Bind_req or Unbind_req to send.
#[derive(Debug, Clone)]
pub struct BindOp {
    /// Entry.
    pub entry: BindEntry,
    /// Unbind.
    pub unbind: bool,
    /// Why it failed (then it is not resent).
    pub failed: Option<String>,
    /// When it was asked for ([`ZgState::ask`]; runtime only).
    asked: u16,
}

/// What the hub knows about a device's binding table.
#[derive(Debug, Clone, Default)]
pub struct DeviceBindings {
    /// Source device.
    pub device: String,
    /// Entries as last read (and changed by confirmed requests since).
    pub table: Vec<BindEntry>,
    /// Time of the last complete read, s.
    pub read_at: Option<f64>,
    /// Entries the device reported.
    pub total: Option<u64>,
    /// Requests not confirmed yet.
    pub ops: Vec<BindOp>,
    reading: bool,
    read_error: Option<String>,
    pages: Vec<BindEntry>,
}

/// An outstanding groups/scenes/bindings request (the purpose of a sent
/// frame); endpoints last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZgOp {
    /// Add Group.
    AddGroup(u16, u8),
    /// Remove Group.
    RemoveGroup(u16, u8),
    /// View Group.
    ViewGroup(u16, u8),
    /// Get Group Membership (all groups).
    Membership(u8),
    /// Store Scene.
    StoreScene(u16, u8, u8),
    /// Remove Scene.
    RemoveScene(u16, u8, u8),
    /// View Scene.
    ViewScene(u16, u8, u8),
    /// Bind_req (false) / Unbind_req (true).
    Bind(BindEntry, bool),
    /// Mgmt_Bind_req from this index.
    MgmtBind(u8),
}

/// Runtime group entities. Their records are built when asked for (from
/// the representative member's definition), so a group costs no copy of
/// an entity definition in RAM.
#[derive(Debug, Clone, Default)]
struct GroupEntities {
    /// Hash of what the records are made of.
    sig: u64,
    /// The on/off entity's platform and the representative member entity.
    main: Option<(Platform, String)>,
    /// Entity uids (main first, then scenes).
    uids: Vec<String>,
    /// Aggregated state of the on/off entity.
    state: EntityState,
    /// Hash of the last published state message.
    last: u64,
}

/// Groups, scenes and bindings of the hub.
#[derive(Debug, Default)]
pub struct ZgState {
    /// Groups, by ID.
    pub groups: Vec<Group>,
    /// Binding records.
    pub bindings: Vec<DeviceBindings>,
    /// Requests sent, or queued for a sleepy device, and not ended.
    inflight: Vec<(String, ZgOp)>,
    refresh_at: Vec<(Millis, String)>,
    dirty: bool,
    asked: u16,
}

impl ZgState {
    fn get(&self, id: u16) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }
    fn get_mut(&mut self, id: u16) -> Option<&mut Group> {
        self.groups.iter_mut().find(|g| g.id == id)
    }
    fn busy(&self, dev: &str, op: &ZgOp) -> bool {
        self.inflight.iter().any(|(d, o)| d == dev && o == op)
    }
    fn done(&mut self, dev: &str, op: &ZgOp) {
        self.inflight.retain(|(d, o)| !(d == dev && o == op));
    }
    /// The place of a new request behind those asked for before.
    fn ask(&mut self) -> u16 {
        self.asked = self.asked.wrapping_add(1);
        self.asked
    }
    /// What the devices still have to be asked: the device, the request and
    /// its place, sent or not.
    fn open(&self) -> impl Iterator<Item = (&str, ZgOp, u16)> {
        let members = self.groups.iter().flat_map(|g| {
            g.members.iter().filter_map(|m| {
                let op = match m.state {
                    MemberState::Pending => ZgOp::AddGroup(g.id, m.endpoint),
                    MemberState::Removing => ZgOp::RemoveGroup(g.id, m.endpoint),
                    _ => return None,
                };
                Some((&*m.device, op, m.asked))
            })
        });
        let scenes = self.groups.iter().filter(|g| !g.deleting).flat_map(|g| {
            g.scenes.iter().flat_map(|s| {
                s.results
                    .iter()
                    .filter(|r| r.1 == PENDING)
                    .filter_map(|(k, _)| {
                        let (dev, ep) = k.rsplit_once('/')?;
                        Some((dev, ZgOp::StoreScene(g.id, s.id, ep.parse().ok()?), s.asked))
                    })
            })
        });
        let binds = self.bindings.iter().flat_map(|b| {
            b.ops
                .iter()
                .filter(|o| o.failed.is_none())
                .map(|o| (&*b.device, ZgOp::Bind(o.entry, o.unbind), o.asked))
        });
        members.chain(scenes).chain(binds)
    }
    fn binds(&mut self, dev: &str) -> &mut DeviceBindings {
        let i = match self.bindings.iter().position(|b| b.device == dev) {
            Some(i) => i,
            None => {
                self.bindings.reserve_exact(1);
                self.bindings.push(DeviceBindings {
                    device: dev.to_string(),
                    ..Default::default()
                });
                self.bindings.len() - 1
            }
        };
        &mut self.bindings[i]
    }
    fn insert(&mut self, g: Group) {
        self.groups.retain(|x| x.id != g.id);
        let i = self.groups.partition_point(|x| x.id < g.id);
        self.groups.reserve_exact(1);
        self.groups.insert(i, g);
    }
}

/// What a block of `n` bytes takes of the ESP32's heap: whole words, 12 B at
/// least, and the allocator's word.
const fn block(n: usize) -> usize {
    match n.next_multiple_of(4) {
        0 => 0,
        n if n < 12 => 16,
        n => n + 4,
    }
}

const fn items<T>(n: usize) -> usize {
    block(n * size_of::<T>())
}

fn vec_ram<T>(v: &Vec<T>, each: impl Fn(&T) -> usize) -> usize {
    items::<T>(v.capacity()) + v.iter().map(each).sum::<usize>()
}

fn text_ram(s: &String) -> usize {
    block(s.capacity())
}

fn opt_ram(s: &Option<String>) -> usize {
    s.as_ref().map_or(0, text_ram)
}

/// What a group's entities take once it has a member ([`GroupEntities`]:
/// representative, IDs, the state of a light with four parts).
const GROUP_ENTITIES: usize =
    block(size_of::<StateMore>()) + items::<(Sym, Value)>(4) + 3 * block(28) + items::<String>(1);

/// Requests that wait for one sleeping device, at most, with
/// [`HubConfig::group_requests`](crate::hub::HubConfig::group_requests).
const ASLEEP: usize = 4;

/// One more member (its device's ID of 19 bytes).
const MEMBER: usize = size_of::<Member>() + block(19);

impl Group {
    /// What it takes of the heap besides its place in the list.
    fn ram(&self) -> usize {
        let ents = self.ents.as_ref().map_or(0, |e| {
            e.main.as_ref().map_or(0, |m| text_ram(&m.1))
                + vec_ram(&e.uids, text_ram)
                + e.state.blocks().map(block).iter().sum::<usize>()
        });
        text_ram(&self.name)
            + vec_ram(&self.members, |m| text_ram(&m.device) + opt_ram(&m.error))
            + vec_ram(&self.scenes, |s| {
                text_ram(&s.name) + vec_ram(&s.results, |r| text_ram(&r.0) + text_ram(&r.1))
            })
            + opt_ram(&self.hub_error)
            + ents
    }

    /// What adding it takes at most.
    fn cost(&self) -> usize {
        size_of::<Self>() + self.ram() + GROUP_ENTITIES + block(self.name.len())
    }

    /// What it is called in a message.
    fn label(&self) -> String {
        if self.name.is_empty() {
            format!("group 0x{:04X}", self.id)
        } else {
            self.name.clone()
        }
    }
}

impl ZgState {
    /// What groups, scenes and bindings take of the heap.
    pub fn ram(&self) -> usize {
        vec_ram(&self.groups, Group::ram) + self.bindings_ram()
    }

    fn bindings_ram(&self) -> usize {
        vec_ram(&self.bindings, |b| {
            text_ram(&b.device)
                + vec_ram(&b.table, |_| 0)
                + vec_ram(&b.ops, |o| opt_ram(&o.failed))
                + opt_ram(&b.read_error)
        })
    }
}

/// What became of a list of groups given at once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupsTaken {
    /// Added or changed; of a restored list, the hub endpoint's
    /// memberships asked for.
    pub taken: usize,
    /// Those with no room ([`HubConfig::groups_bytes`]), by name.
    ///
    /// [`HubConfig::groups_bytes`]: crate::hub::HubConfig::groups_bytes
    pub left_out: Vec<String>,
}

/// What a group contributes to a list ([`Hub::zg_items`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ZgList {
    Devices,
    Entities,
    States,
}

/// `grp:<4 hex>`.
pub fn group_device_id(id: u16) -> String {
    format!("grp:{id:04x}")
}

pub(crate) fn group_of(id: &str) -> Option<u16> {
    u16::from_str_radix(id.strip_prefix("grp:")?.get(..4)?, 16).ok()
}

fn bad(m: impl Into<String>) -> ApiError {
    ApiError::new("invalid_value", m)
}

fn no_group(id: u16) -> ApiError {
    ApiError::new("not_found", format!("no group 0x{id:04X}"))
}

/// A number, or a hex string `0x…`.
fn num_of(v: &J) -> Option<u64> {
    match v {
        J::String(s) => u64::from_str_radix(s.strip_prefix("0x")?, 16).ok(),
        v => v.as_u64(),
    }
}

fn num(v: &J, k: &str) -> Option<u64> {
    num_of(&v[k])
}

fn req_num(v: &J, k: &str, max: u64) -> Result<u64, ApiError> {
    match num(v, k) {
        Some(n) if n <= max => Ok(n),
        Some(n) => Err(bad(format!("{k} {n} out of range"))),
        None => Err(bad(format!("missing {k}"))),
    }
}

fn opt_num(v: &J, k: &str, max: u64) -> Result<Option<u64>, ApiError> {
    match num(v, k) {
        None => Ok(None),
        Some(_) => req_num(v, k, max).map(Some),
    }
}

fn text<'a>(v: &'a J, k: &str) -> Result<&'a str, ApiError> {
    v[k].as_str().ok_or_else(|| bad(format!("missing {k}")))
}

fn ostr(v: &J) -> Option<String> {
    v.as_str().map(str::to_string)
}

/// ZDP status names (R22 Table 2-138).
fn zdp_status(s: u8) -> String {
    match s {
        0x82 => "INVALID_EP".into(),
        0x84 => "NOT_SUPPORTED".into(),
        0x88 => "NO_ENTRY".into(),
        0x8C => "TABLE_FULL".into(),
        0x8D => "NOT_AUTHORIZED".into(),
        s => format!("ZDP status 0x{s:02X}"),
    }
}

/// A ZCL status that completes `op`: SUCCESS, an Add Group of a group the
/// device has (ZCL 7 DUPLICATE_EXISTS 0x8A), a removal of what it does not
/// have (NOT_FOUND).
fn zcl_result(op: &ZgOp, st: u8) -> Result<(), String> {
    match (op, st) {
        (_, 0x00) | (ZgOp::AddGroup(..), 0x8A) => Ok(()),
        (ZgOp::RemoveGroup(..) | ZgOp::RemoveScene(..), 0x8B) => Ok(()),
        (_, 0x89) => Err("INSUFFICIENT_SPACE (table full)".into()),
        (_, s) => Err(match Status(s).name() {
            "UNKNOWN_STATUS" => format!("ZCL status 0x{s:02X}"),
            n => n.into(),
        }),
    }
}

fn zcl_string(r: &mut Reader<'_>) -> Option<String> {
    let n = r.u8().ok()?;
    r.take(usize::from(n))
        .ok()
        .map(|b| String::from_utf8_lossy(b).into_owned())
}

fn mkey(device: &str, ep: u8) -> String {
    format!("{device}/{ep}")
}

/// A group entity: its uid is `<group device id>:<GROUP_EP>:<def key>`.
/// The state of a group's on/off entity when a member changed it.
#[derive(Debug, Clone)]
pub struct GroupState {
    group: u16,
    platform: Platform,
    state: EntityState,
    available: bool,
}

impl PartialEq for GroupState {
    fn eq(&self, o: &Self) -> bool {
        self.message() == o.message()
    }
}

impl GroupState {
    /// The entity's uid.
    pub fn uid(&self) -> String {
        let dev = group_device_id(self.group);
        format!("{dev}:{GROUP_EP}:{}", self.platform.as_str())
    }

    /// Its state message, as [`HubEvent::EntityState`] has it.
    pub fn message(&self) -> J {
        let mut e = group_entity(EntityDef::new(self.platform.as_str(), self.platform));
        e.state = self.state.clone();
        e.state_msg(&group_device_id(self.group), self.available)
    }
}

fn group_entity(def: EntityDef) -> Entity {
    Entity {
        r: crate::resolve::ResolvedEntity {
            def: std::sync::Arc::new(def),
            ep: GROUP_EP,
            source: LayerSource::Generic,
        },
        state: Default::default(),
        orphaned: false,
        read: Default::default(),
        cold: Default::default(),
    }
}

/// The stored form of a group: JSON text, its members in the order of a
/// tree's (a record of an earlier release is the same text).
fn group_text(g: &Group) -> Vec<u8> {
    #[derive(serde::Serialize)]
    struct Stored<'a, M, S> {
        deleting: bool,
        hub_member: bool,
        id: u16,
        members: M,
        name: &'a str,
        scenes: S,
    }
    #[derive(serde::Serialize)]
    struct StoredMember<'a> {
        device: &'a str,
        endpoint: u8,
        error: Option<&'a str>,
        state: &'static str,
    }
    text_of(&Stored {
        deleting: g.deleting,
        hub_member: g.hub_member,
        id: g.id,
        members: Each(|| {
            g.members.iter().map(|m| StoredMember {
                device: &m.device,
                endpoint: m.endpoint,
                error: m.error.as_deref(),
                state: m.state.name(),
            })
        }),
        name: &g.name,
        scenes: Each(|| g.scenes.iter().map(|s| json!({"id": s.id, "name": s.name}))),
    })
}

/// A group from its stored form.
fn group_from(v: &J) -> Option<Group> {
    let id = num(v, "id").filter(|i| (1..=u64::from(GROUP_MAX)).contains(i))? as u16;
    let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
    let members = list("members")
        .iter()
        .filter_map(|m| {
            let st = m["state"].as_str().unwrap_or("pending");
            Some(Member {
                device: ostr(&m["device"])?,
                endpoint: num(m, "endpoint")? as u8,
                state: STATES
                    .iter()
                    .find(|s| s.1 == st)
                    .map_or(MemberState::Pending, |s| s.0),
                error: ostr(&m["error"]),
                asked: 0,
            })
        })
        .collect();
    let scenes = list("scenes")
        .iter()
        .filter_map(|s| {
            Some(Scene {
                id: num(s, "id").filter(|i| *i <= 255)? as u8,
                name: ostr(&s["name"]).unwrap_or_default(),
                results: Vec::new(),
                asked: 0,
            })
        })
        .collect();
    Some(Group {
        id,
        name: ostr(&v["name"]).unwrap_or_default(),
        hub_member: v["hub_member"] != false,
        members,
        scenes,
        deleting: v["deleting"] == true,
        hub_error: None,
        ents: None,
    })
}

/// Members in the order of a tree's (`serde_json::Value`): the API's text
/// is the same however a record is made.
#[derive(serde::Serialize)]
struct GroupRecord<'a, M, S> {
    deleting: bool,
    device: String,
    entity: Option<&'a str>,
    hub_error: Option<&'a str>,
    hub_member: bool,
    id: u16,
    members: M,
    name: &'a str,
    scenes: S,
}

#[derive(serde::Serialize)]
struct MemberRecord<'a> {
    device: &'a str,
    endpoint: u8,
    error: Option<&'a str>,
    queued: bool,
    state: &'static str,
}

#[derive(serde::Serialize)]
struct BindingsRecord<'a, P, R, E, N> {
    device: &'a str,
    error: Option<&'a str>,
    pending: P,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    queued: bool,
    read_at: R,
    reading: bool,
    table: E,
    total: N,
}

impl<T: ZigbeeTransport> Hub<T> {
    // ------------------------------------------------------------------
    // Records.

    fn zg_queued(&self, dev: &str) -> bool {
        self.devices.get(dev).is_some_and(|d| {
            d.wait
                .queue
                .iter()
                .any(|q| matches!(q.purpose, Purpose::Group(_)))
        })
    }

    /// The API's record of a group, made as it is written: as a tree one
    /// with many members takes several times its text.
    fn group_view<'a>(&'a self, g: &'a Group) -> impl serde::Serialize + 'a {
        let main = g.ents.as_ref().filter(|e| e.main.is_some());
        GroupRecord {
            deleting: g.deleting,
            device: group_device_id(g.id),
            entity: main.map(|e| &*e.uids[0]),
            hub_error: g.hub_error.as_deref(),
            hub_member: g.hub_member,
            id: g.id,
            members: Each(move || {
                g.members.iter().map(move |m| MemberRecord {
                    device: &m.device,
                    endpoint: m.endpoint,
                    error: m.error.as_deref(),
                    queued: matches!(m.state, MemberState::Pending | MemberState::Removing)
                        && self.zg_queued(&m.device),
                    state: m.state.name(),
                })
            }),
            name: &g.name,
            scenes: Each(move || {
                g.scenes.iter().map(move |s| {
                    let mut results = json!({});
                    for (k, v) in &s.results {
                        results[k] = v.clone().into();
                    }
                    let uid = format!("{}:{GROUP_EP}:scene_{}", group_device_id(g.id), s.id);
                    json!({"id": s.id, "name": s.name, "uid": uid, "results": results})
                })
            }),
        }
    }

    fn group_record(&self, g: &Group) -> J {
        serde_json::to_value(self.group_view(g)).unwrap_or_default()
    }

    fn target_json(&self, dst: &BindDst) -> J {
        match *dst {
            BindDst::Group(g) => json!({"group": g}),
            BindDst::Ieee(ieee, ep) if ieee == self.cfg.coordinator_ieee => {
                json!({"hub": true, "endpoint": ep})
            }
            BindDst::Ieee(ieee, ep) => json!({"device": zigbee_id(ieee), "endpoint": ep}),
        }
    }

    /// A destination: `{group}`, `{hub: true}` (or device `hub`), or
    /// `{device: "zb:<ieee>", endpoint}`.
    fn target_from(&self, t: &J) -> Option<BindDst> {
        if let Some(g) = num(t, "group") {
            return (1..=u64::from(GROUP_MAX))
                .contains(&g)
                .then_some(BindDst::Group(g as u16));
        }
        if t["hub"] == true || t["device"] == "hub" {
            return Some(BindDst::Ieee(
                self.cfg.coordinator_ieee,
                self.cfg.hub_endpoint,
            ));
        }
        let ieee = u64::from_str_radix(t["device"].as_str()?.strip_prefix("zb:")?, 16).ok()?;
        Some(BindDst::Ieee(ieee, num(t, "endpoint")? as u8))
    }

    fn entry_json(&self, e: &BindEntry) -> J {
        json!({"endpoint": e.ep, "cluster": e.cluster, "target": self.target_json(&e.dst)})
    }

    fn entry_from(&self, v: &J) -> Option<BindEntry> {
        Some(BindEntry {
            ep: num(v, "endpoint")? as u8,
            cluster: num(v, "cluster").filter(|c| *c <= 0xFFFF)? as u16,
            dst: self.target_from(&v["target"])?,
        })
    }

    /// The stored form of a binding record, as [`group_text`].
    fn bindings_text(&self, b: &DeviceBindings) -> Vec<u8> {
        #[derive(serde::Serialize)]
        struct Stored<'a, P, R, E, N> {
            device: &'a str,
            pending: P,
            read_at: R,
            table: E,
            total: N,
        }
        text_of(&Stored {
            device: &b.device,
            pending: Each(|| b.ops.iter().map(|o| self.op_json(o))),
            read_at: b.read_at,
            table: Each(|| b.table.iter().map(|e| self.entry_json(e))),
            total: b.total,
        })
    }

    fn op_json(&self, o: &BindOp) -> J {
        let mut j = self.entry_json(&o.entry);
        j["op"] = (if o.unbind { "unbind" } else { "bind" }).into();
        j["error"] = o.failed.clone().into();
        j
    }

    /// The API's record of a device's bindings, made as it is written.
    fn bindings_view<'a>(&'a self, b: &'a DeviceBindings) -> impl serde::Serialize + 'a {
        let queued = self.zg_queued(&b.device);
        BindingsRecord {
            device: &b.device,
            error: b.read_error.as_deref(),
            pending: Each(move || {
                b.ops.iter().map(move |o| {
                    let mut j = self.op_json(o);
                    j["state"] = match (&o.failed, queued) {
                        (Some(_), _) => "failed",
                        (None, true) => "queued",
                        _ => "pending",
                    }
                    .into();
                    j
                })
            }),
            // The read waits for a sleepy device to wake up (API 1.4).
            queued: b.reading && queued,
            read_at: b.read_at,
            reading: b.reading,
            table: Each(move || b.table.iter().map(move |e| self.entry_json(e))),
            total: b.total,
        }
    }

    fn bindings_record(&self, b: &DeviceBindings) -> J {
        serde_json::to_value(self.bindings_view(b)).unwrap_or_default()
    }

    /// Every group's record (`groups/list` makes one at a time).
    #[cfg(test)]
    pub fn groups_list(&self) -> Vec<J> {
        self.zg
            .groups
            .iter()
            .map(|g| self.group_record(g))
            .collect()
    }

    /// What a device contributes to `groups/endpoints` (the web UI's
    /// pickers): every Zigbee endpoint's clusters.
    pub(crate) fn zg_endpoints(&self, d: &Device) -> Vec<J> {
        if d.ieee().is_none() {
            return Vec::new();
        }
        let k = d.k();
        k.fp.endpoints
            .iter()
            .filter(|e| e.profile != crate::zcl::PROFILE_GP)
            .map(|e| json!({"device": d.id, "endpoint": e.ep, "in": e.in_clusters, "out": e.out_clusters}))
            .collect()
    }

    /// `bindings/list`.
    pub fn bindings_list(&self, device: Option<&str>) -> Vec<J> {
        self.zg
            .bindings
            .iter()
            .filter(|b| device.is_none_or(|x| x == b.device))
            .map(|b| self.bindings_record(b))
            .collect()
    }

    fn zg_event(&mut self, kind: &str, body: J) {
        self.emit(HubEvent::Groups {
            kind: kind.into(),
            body,
        });
    }

    fn group_event(&mut self, id: u16) {
        self.zg.dirty = true;
        self.gp_group_changed();
        if self.group_withheld(id) {
            return;
        }
        if let Some(e) = self.zg_record_event(id, true) {
            self.emit(e);
        }
    }

    /// `group_updated`, or `group_removed` when clients knew it (`listed`).
    pub(super) fn zg_record_event(&self, id: u16, listed: bool) -> Option<HubEvent> {
        match self.zg.get(id) {
            Some(_) => Some(HubEvent::GroupUpdated(id)),
            None => listed.then(|| HubEvent::Groups {
                kind: "group_removed".into(),
                body: json!({"group": id}),
            }),
        }
    }

    /// Group `id`'s entities as a load compares them: their uids, a hash of
    /// their records' signature, and of the state published last.
    pub(super) fn zg_known(&self, id: u16) -> Option<(Vec<String>, u64, u64)> {
        let ge = self.zg.get(id)?.ents.as_ref()?;
        Some((ge.uids.clone(), ge.sig, ge.last))
    }

    /// The state message of group `id`'s on/off entity.
    pub(super) fn zg_main_state(&self, id: u16) -> Option<J> {
        let ge = self.zg.get(id)?.ents.as_ref()?;
        ge.main.as_ref()?;
        self.zg_state_of(&ge.uids[0])
    }

    /// The state message of group entity `uid`.
    pub(crate) fn zg_state_of(&self, uid: &str) -> Option<J> {
        let g = self.zg.get(group_of(uid)?)?;
        let dev = group_device_id(g.id);
        let e = self
            .zg_build(g, false)
            .into_iter()
            .find(|e| e.is(&dev, uid))?;
        Some(e.state_msg(&dev, self.group_available(g)))
    }

    fn bindings_event(&mut self, dev: &str) {
        self.zg.dirty = true;
        self.emit(HubEvent::BindingsUpdated(dev.to_string()));
    }

    /// A sleepy device's groups or bindings requests left its send queue
    /// (it woke up) or went back into it: the records whose `queued`
    /// changed are published again.
    pub(crate) fn zg_queue_changed(&mut self, dev: &str) {
        if self
            .zg
            .bindings
            .iter()
            .any(|b| b.device == dev && (b.reading || !b.ops.is_empty()))
        {
            self.bindings_event(dev);
        }
        let groups: Vec<u16> = self
            .zg
            .groups
            .iter()
            .filter(|g| {
                g.members.iter().any(|m| {
                    m.device == dev
                        && matches!(m.state, MemberState::Pending | MemberState::Removing)
                })
            })
            .map(|g| g.id)
            .collect();
        for g in groups {
            self.group_event(g);
        }
    }

    // ------------------------------------------------------------------
    // Group devices and entities (in `devices/*` and `entities/*`).

    /// Device record of a group device (4.1 fields; `group` = its ID).
    #[inline(never)]
    pub fn zg_device_record(&self, id: &str) -> Option<J> {
        let g = self.zg.get(group_of(id)?)?;
        g.ents.as_ref()?;
        Some(json!({
            "id": group_device_id(g.id),
            "group": g.id,
            "manufacturer": "zigbee-rs",
            "model": "Zigbee group",
            "model_id": format!("0x{:04X}", g.id),
            "name": g.name,
            "via": "hub",
            "power": "mains",
            "available": self.group_available(g),
            "interview": "complete",
            "warnings": [],
            "definition": [],
        }))
    }

    /// The groups' IDs, in list order: the keys a list rendered piece by
    /// piece (`api::SnapshotStream`) takes the groups by.
    pub(crate) fn zg_group_ids(&self) -> Vec<u16> {
        self.zg.groups.iter().map(|g| g.id).collect()
    }

    /// What group `id` contributes to a list (`kind`): its device record,
    /// entity records, state messages or group record; `None` once it is
    /// gone.
    pub(crate) fn zg_items(&self, kind: ZgList, id: u16) -> Option<Vec<J>> {
        let g = self.zg.groups.iter().find(|g| g.id == id)?;
        let dev = group_device_id(g.id);
        Some(match kind {
            ZgList::Devices => self.zg_device_record(&dev).into_iter().collect(),
            ZgList::Entities => self
                .zg_build(g, true)
                .iter()
                .map(|e| e.record(&dev))
                .collect(),
            ZgList::States => {
                let av = self.group_available(g);
                self.zg_build(g, false)
                    .iter()
                    .map(|e| e.state_msg(&dev, av))
                    .collect()
            }
        })
    }

    /// The devices with ZDO bindings, in list order (`bindings/list`).
    pub(crate) fn zg_binding_devices(&self) -> Vec<String> {
        self.zg.bindings.iter().map(|b| b.device.clone()).collect()
    }

    /// Group `id`'s record, `None` once it is gone.
    pub(crate) fn zg_group_item(&self, id: u16) -> Option<impl serde::Serialize + '_> {
        self.zg.get(id).map(|g| self.group_view(g))
    }

    /// Device `device`'s ZDO bindings record, `None` once it is gone.
    pub(crate) fn zg_binding_item(&self, device: &str) -> Option<impl serde::Serialize + '_> {
        let b = self.zg.bindings.iter().find(|b| b.device == device)?;
        Some(self.bindings_view(b))
    }

    /// Group `g`'s entities, built from the representative member's
    /// definition (`full`; otherwise only what state messages need).
    fn zg_build(&self, g: &Group, full: bool) -> Vec<Entity> {
        let Some(ge) = &g.ents else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some((platform, rep)) = &ge.main {
            let mut def = match self.entity(rep) {
                Some((_, e)) if full => (*e.r.def).clone(),
                _ => EntityDef::new("", *platform),
            };
            def.key = platform.as_str().to_string();
            (def.name, def.translation_key, def.category) = (None, None, None);
            def.enabled = true;
            // Its uid, `ge.uids[0]`, ends in the platform.
            let mut e = group_entity(def);
            e.state = ge.state.clone();
            out.push(e);
        }
        for s in &g.scenes {
            let mut def = EntityDef::new(format!("scene_{}", s.id), Platform::Scene);
            def.name = Some(s.name.clone());
            out.push(group_entity(def));
        }
        out
    }

    /// The entity record of group entity `uid`.
    #[inline(never)]
    pub fn zg_entity_record(&self, uid: &str) -> Option<J> {
        let g = self.zg.get(group_of(uid)?)?;
        let dev = group_device_id(g.id);
        let e = self
            .zg_build(g, true)
            .into_iter()
            .find(|e| e.is(&dev, uid))?;
        Some(e.record(&dev))
    }

    /// State messages of the group entities.
    pub fn zg_states(&self) -> Vec<J> {
        let mut out = Vec::new();
        for g in &self.zg.groups {
            let av = self.group_available(g);
            let dev = group_device_id(g.id);
            out.extend(
                self.zg_build(g, false)
                    .iter()
                    .map(|e| e.state_msg(&dev, av)),
            );
        }
        out
    }

    fn group_available(&self, g: &Group) -> bool {
        g.members.iter().any(|m| {
            m.state == MemberState::Ok && self.devices.get(&m.device).is_some_and(|d| d.available)
        })
    }

    /// Member entities of group `g` on `platform`, `(device, index)`.
    fn member_entities(&self, g: &Group, platform: Platform) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        for m in g.members.iter().filter(|m| m.state == MemberState::Ok) {
            if let Some(d) = self.devices.get(&m.device) {
                for (i, e) in d.entities.iter().enumerate() {
                    if !e.orphaned && e.r.ep == m.endpoint && e.r.def.platform == platform {
                        out.push((m.device.clone(), i));
                    }
                }
            }
        }
        out
    }

    fn zg_entities_removed(&mut self, id: u16, old: Option<GroupEntities>) {
        if let Some(old) = old {
            for u in old.uids {
                self.emit(HubEvent::EntityRemoved(u));
            }
            self.emit(HubEvent::DeviceRemoved(group_device_id(id), None));
        }
    }

    /// Rebuilds group `id`'s entities when members, scenes or the members'
    /// entities changed; emits the device and entity events.
    pub(super) fn zg_sync(&mut self, id: u16) {
        if self.loading > 0 {
            self.touch(&group_device_id(id));
        }
        let Some(g) = self.zg.get(id).filter(|g| !g.deleting) else {
            let old = self.zg.get_mut(id).and_then(|g| g.ents.take());
            self.zg_entities_removed(id, old);
            return;
        };
        let dev = group_device_id(id);
        // Lights first, then On/Off switches: the representative is the
        // member entity with the most parts (colour capabilities).
        let main = [Platform::Light, Platform::Switch].iter().find_map(|p| {
            self.member_entities(g, *p)
                .into_iter()
                .map(|(d, i)| {
                    let d = &self.devices[&d];
                    (d, &d.entities[i])
                })
                .filter(|(_, e)| {
                    *p == Platform::Light
                        || matches!(&e.r.def.value.binding, Binding::Zcl(z) if z.write == ZclWrite::OnOffCommands)
                })
                .max_by_key(|(_, e)| e.r.def.parts.len())
                .map(|(d, e)| (*p, e.uid(&d.id), e.r.def.parts.len()))
        });
        let mut sig = format!("{}|", g.name);
        let mut uids = Vec::new();
        if let Some((p, rep, n)) = &main {
            sig += &format!("{rep}:{n}");
            uids.push(format!("{dev}:{GROUP_EP}:{}", p.as_str()));
        }
        for s in &g.scenes {
            sig += &format!("|{}={}", s.id, s.name);
            uids.push(format!("{dev}:{GROUP_EP}:scene_{}", s.id));
        }
        let sig = super::load::hash(&sig);
        let Some(g) = self.zg.get_mut(id) else {
            return;
        };
        let old = g.ents.take();
        if uids.is_empty() {
            self.zg_entities_removed(id, old);
            return;
        }
        let changed = old.as_ref().is_none_or(|o| o.sig != sig);
        let (old_uids, last) = old
            .as_ref()
            .map_or((Vec::new(), 0), |o| (o.uids.clone(), o.last));
        g.ents = Some(GroupEntities {
            sig,
            main: main.map(|(p, r, _)| (p, r)),
            uids: uids.clone(),
            state: EntityState::default(),
            last,
        });
        if old.is_none() {
            self.emit(HubEvent::DeviceAdded(dev));
        } else if changed {
            self.emit(HubEvent::DeviceUpdated(dev));
        }
        for u in old_uids.iter().filter(|u| !uids.contains(u)) {
            self.emit(HubEvent::EntityRemoved(u.clone()));
        }
        for u in uids {
            if !old_uids.contains(&u) {
                self.emit(HubEvent::EntityAdded(u));
            } else if changed {
                self.emit(HubEvent::EntityUpdated(u));
            }
        }
        self.zg_aggregate(id, !changed);
    }

    /// Recomputes group `id`'s on/off state from its members and publishes
    /// it (always, or only when it changed).
    fn zg_aggregate(&mut self, id: u16, only_changed: bool) {
        if self.loading > 0 {
            self.touch(&group_device_id(id));
        }
        let Some(g) = self.zg.get(id) else {
            return;
        };
        let Some(platform) = g.ents.as_ref().and_then(|e| e.main.as_ref()).map(|m| m.0) else {
            return;
        };
        let members = self.member_entities(g, platform);
        let states: Vec<&EntityState> = members
            .iter()
            .map(|(d, i)| &self.devices[d].entities[*i].state)
            .collect();
        let on = |s: &EntityState| match platform {
            Platform::Light => s.parts().get("on_off").and_then(Value::truthy),
            _ => s.value().truthy(),
        };
        let any_on = states.iter().any(|s| on(s) == Some(true));
        let all_known = !states.is_empty() && states.iter().all(|s| on(s).is_some());
        let onoff = if any_on || all_known {
            Value::Bool(any_on)
        } else {
            Value::Null
        };
        let mut st = EntityState::default();
        st.set_changed(
            states
                .iter()
                .filter_map(|s| s.last_changed().get())
                .max()
                .into(),
        );
        st.set_reported(
            states
                .iter()
                .filter_map(|s| s.last_reported().get())
                .max()
                .into(),
        );
        if platform == Platform::Light {
            // Brightness: the mean over the lit members (all when none is).
            let lit: Vec<&EntityState> = states
                .iter()
                .copied()
                .filter(|s| !any_on || on(s) == Some(true))
                .collect();
            let b: Vec<f64> = lit
                .iter()
                .filter_map(|s| s.parts().get("brightness").and_then(Value::as_f64))
                .collect();
            if !b.is_empty() {
                let mean = b.iter().sum::<f64>() / b.len() as f64;
                st.parts_mut()
                    .insert("brightness".into(), Value::Int(mean.round() as i64));
            }
            for k in [
                "color_temp",
                "color_x",
                "color_y",
                "hue",
                "saturation",
                "color_mode",
            ] {
                if let Some(v) = lit
                    .iter()
                    .find_map(|s| s.parts().get(k).filter(|v| !v.is_null()))
                {
                    st.parts_mut().insert(k.into(), v.clone());
                }
            }
            st.parts_mut().insert("on_off".into(), onoff);
        } else {
            st.set_value(onoff);
        }
        st.tidy(true);
        let available = self.group_available(g);
        let Some(ge) = self.zg.get_mut(id).and_then(|g| g.ents.as_mut()) else {
            return;
        };
        ge.state = st;
        let now = Box::new(GroupState {
            group: id,
            platform,
            state: ge.state.clone(),
            available,
        });
        let msg = now.message();
        let key = format!("{}{}{}", msg["state"], msg["attributes"], available);
        let hash = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            key.hash(&mut h);
            h.finish()
        };
        if only_changed && ge.last == hash {
            return;
        }
        ge.last = hash;
        drop(msg);
        self.emit(HubEvent::GroupState(now));
    }

    /// A member entity's state was published: the groups it is in follow.
    #[inline(never)]
    pub(crate) fn zg_member_changed(&mut self, uid: &str) {
        if self.zg.groups.is_empty() {
            return;
        }
        let dev = device_of_uid(uid);
        let Some(ep) = self
            .devices
            .get(dev)
            .and_then(|d| d.entities.iter().find(|e| e.is(&d.id, uid)))
            .map(|e| e.r.ep)
        else {
            return;
        };
        let ids: Vec<u16> = self
            .zg
            .groups
            .iter()
            .filter(|g| {
                g.members
                    .iter()
                    .any(|m| m.device == dev && m.endpoint == ep)
            })
            .map(|g| g.id)
            .collect();
        for id in ids {
            self.zg_aggregate(id, true);
        }
    }

    // ------------------------------------------------------------------
    // Sending.

    /// Sends op `op` to `dev` (tracked; queued for a sleepy device).
    fn zg_send(&mut self, dev: &str, op: ZgOp, now: Millis) {
        self.zg.inflight.push((dev.to_string(), op.clone()));
        let le = |g: &u16, x: &[u8]| [&g.to_le_bytes()[..], x].concat();
        let (ep, cluster, cmd, payload) = match &op {
            ZgOp::Bind(e, unbind) => {
                let Some(ieee) = self.devices.get(dev).and_then(Device::ieee) else {
                    let e = ApiError::new("failed", "no IEEE address");
                    return self.zg_failed(dev, op, e);
                };
                let p = zdo::bind_req(self.next_zdo_tsn(), ieee, e.ep, e.cluster, e.dst);
                let c = if *unbind {
                    zdo::cluster::UNBIND_REQ
                } else {
                    zdo::cluster::BIND_REQ
                };
                self.send_zdo(dev, c, p, Purpose::Group(op), now);
                return;
            }
            ZgOp::MgmtBind(start) => {
                let p = vec![self.next_zdo_tsn(), *start];
                self.send_zdo(dev, MGMT_BIND_REQ, p, Purpose::Group(op), now);
                return;
            }
            // Add Group with an empty name (names are the hub's).
            ZgOp::AddGroup(g, ep) => (*ep, cl::GROUPS, 0x00, le(g, &[0])),
            ZgOp::ViewGroup(g, ep) => (*ep, cl::GROUPS, 0x01, le(g, &[])),
            ZgOp::Membership(ep) => (*ep, cl::GROUPS, 0x02, vec![0]),
            ZgOp::RemoveGroup(g, ep) => (*ep, cl::GROUPS, 0x03, le(g, &[])),
            ZgOp::ViewScene(g, s, ep) => (*ep, cl::SCENES, 0x01, le(g, &[*s])),
            ZgOp::RemoveScene(g, s, ep) => (*ep, cl::SCENES, 0x02, le(g, &[*s])),
            ZgOp::StoreScene(g, s, ep) => (*ep, cl::SCENES, 0x04, le(g, &[*s])),
        };
        let f = ZclFrame::command(FrameType::Cluster, self.next_zcl_tsn(), cmd, None, payload);
        self.send_zcl(dev, ep, cluster, f, Purpose::Group(op), now);
    }

    /// One ZCL command to the group as an APS groupcast (no response).
    fn groupcast(
        &mut self,
        group: u16,
        cluster: u16,
        cmd: u8,
        payload: Vec<u8>,
    ) -> Result<(), ApiError> {
        let mut f = ZclFrame::command(FrameType::Cluster, self.next_zcl_tsn(), cmd, None, payload);
        f.header.disable_default_response = true;
        let req = ApsRequest {
            dst: ApsDst::Group(group),
            dst_ep: 0xFF,
            src_ep: self.cfg.hub_endpoint,
            profile: crate::zcl::PROFILE_HA,
            cluster,
            payload: f.encode(),
            options: TxOptions::default(),
        };
        self.transport
            .submit(Request::Aps(req))
            .map(drop)
            .map_err(|e| ApiError::new("busy", e.to_string()))
    }

    /// Drops what waited for an answer of device `id`, forgotten, and the
    /// members and records of devices that are gone.
    pub(crate) fn zg_forget(&mut self, id: &str) {
        self.zg.inflight.retain(|(d, _)| d != id);
        self.zg_drop_gone();
    }

    fn zg_drop_gone(&mut self) {
        let mut changed = Vec::new();
        let devices = &self.devices;
        let z = &mut self.zg;
        for g in &mut z.groups {
            let n = g.members.len();
            g.members.retain(|m| devices.contains_key(&m.device));
            for s in &mut g.scenes {
                s.results.retain(|(k, _)| {
                    k.rsplit_once('/')
                        .is_some_and(|(d, _)| devices.contains_key(d))
                });
            }
            if g.members.len() != n {
                changed.push(g.id);
            }
        }
        let n = z.bindings.len();
        z.bindings.retain(|b| devices.contains_key(&b.device));
        z.dirty |= z.bindings.len() != n;
        for id in changed {
            self.zg_finish_delete(id);
            self.group_event(id);
            self.zg_sync(id);
        }
    }

    /// (Re)sends what is not confirmed: memberships, removals, scenes,
    /// bindings, first what was asked for first; drops members and records
    /// of devices that are gone. Devices that are awake get at most
    /// [`HubConfig::group_requests`] at a time, the rest waits; for a sleepy
    /// one at most [`ASLEEP`] wait in its queue, and hold up nobody else.
    ///
    /// [`HubConfig::group_requests`]: crate::hub::HubConfig::group_requests
    fn zg_pump(&mut self, now: Millis) {
        self.zg_drop_gone();
        let sleepy = |d: &str| self.devices.get(d).is_some_and(Device::sleepy);
        let room = self.cfg.group_requests.map_or(usize::MAX, |max| {
            let sent = self.zg.inflight.iter().filter(|(d, _)| !sleepy(d));
            max.saturating_sub(sent.count())
        });
        let (mut awake, mut asleep) = (Vec::new(), Vec::new());
        let limit = self.cfg.group_requests;
        let waits = |d: &str| {
            let for_it = self.zg.inflight.iter().filter(|(x, _)| x == d).count();
            limit.is_some() && for_it >= ASLEEP
        };
        for (dev, op, asked) in self.zg.open() {
            if self.zg.busy(dev, &op) {
                continue;
            }
            let age = self.zg.asked.wrapping_sub(asked);
            let (todo, room) = if sleepy(dev) {
                if waits(dev) {
                    continue;
                }
                (&mut asleep, limit.unwrap_or(usize::MAX))
            } else {
                (&mut awake, room)
            };
            let at = todo.partition_point(|t: &(u16, String, ZgOp)| t.0 >= age);
            if at < room {
                todo.truncate(room - 1);
                todo.insert(at, (age, dev.to_string(), op));
            }
        }
        for (_, d, op) in awake {
            self.zg_send(&d, op, now);
        }
        for (_, d, op) in asleep {
            let for_it = self.zg.inflight.iter().filter(|(x, _)| *x == d).count();
            if limit.is_none() || for_it < ASLEEP {
                self.zg_send(&d, op, now);
            }
        }
    }

    /// A device answered a request of this module: the next one that waits
    /// goes out ([`Self::zg_tick`] sends what a failure made room for).
    pub(crate) fn zg_next(&mut self, now: Millis) {
        if self.cfg.group_requests.is_some() {
            self.zg_pump(now);
        }
    }

    /// Drops a deleting group once no member is left.
    fn zg_finish_delete(&mut self, id: u16) {
        self.zg
            .groups
            .retain(|g| g.id != id || !g.deleting || !g.members.is_empty());
    }

    // ------------------------------------------------------------------
    // Answers.

    /// A Groups or Scenes cluster response (server to client); `false`
    /// when it answers nothing of this module.
    #[inline(never)]
    pub(crate) fn zg_zcl(
        &mut self,
        id: &str,
        cluster: u16,
        tsn: u8,
        cmd: u8,
        payload: &[u8],
    ) -> bool {
        let Some(p) = self.take_pending(id, tsn) else {
            return false;
        };
        let Purpose::Group(op) = p.purpose.clone() else {
            self.pending.insert((false, tsn), p);
            return false;
        };
        let mut r = Reader::new(payload);
        let status = r.u8().unwrap_or(0xFF);
        let (kind, mut body) = match (cluster, cmd, &op) {
            (cl::GROUPS, 0x00, ZgOp::AddGroup(..))
            | (cl::GROUPS, 0x03, ZgOp::RemoveGroup(..))
            | (cl::SCENES, 0x02, ZgOp::RemoveScene(..))
            | (cl::SCENES, 0x04, ZgOp::StoreScene(..)) => {
                self.zg_done(id, op.clone(), zcl_result(&op, status));
                return true;
            }
            (cl::GROUPS, 0x01, ZgOp::ViewGroup(g, ep)) => {
                let _ = r.u16();
                let name = zcl_string(&mut r);
                (
                    "group_view",
                    json!({"device": id, "endpoint": ep, "group": g, "name": name}),
                )
            }
            (cl::GROUPS, 0x02, ZgOp::Membership(ep)) => {
                // Capacity (0xFE: at least one more, 0xFF: unknown), count, list.
                let n = r.u8().unwrap_or(0);
                let groups: Vec<u16> = (0..n).map_while(|_| r.u16().ok()).collect();
                self.zg_reconcile(id, *ep, &groups);
                (
                    "group_membership",
                    json!({"device": id, "endpoint": ep, "capacity": status, "groups": groups}),
                )
            }
            (cl::SCENES, 0x01, ZgOp::ViewScene(g, s, ep)) => {
                let mut body = json!({"device": id, "endpoint": ep, "group": g, "scene": s});
                if status == 0 {
                    let _ = (r.u16(), r.u8());
                    body["transition_s"] = r.u16().ok().map(|t| f64::from(t) / 10.0).into();
                    body["name"] = zcl_string(&mut r).into();
                    // Extension field sets: cluster, length, attribute values.
                    let mut sets = Vec::new();
                    while let (Ok(c), Ok(n)) = (r.u16(), r.u8()) {
                        let Ok(b) = r.take(usize::from(n)) else {
                            break;
                        };
                        sets.push(json!({"cluster": c, "data": crate::expr::hex(b)}));
                    }
                    body["extension_fields"] = sets.into();
                }
                ("scene_view", body)
            }
            _ => {
                self.pending.insert((false, tsn), p);
                return false;
            }
        };
        self.zg.done(id, &op);
        if kind != "group_membership" {
            body["status"] = zcl_result(&op, status)
                .err()
                .unwrap_or_else(|| "SUCCESS".into())
                .into();
        }
        self.zg_event(kind, body);
        true
    }

    /// Get Group Membership answered: confirms pending members, notes
    /// members the device no longer has.
    fn zg_reconcile(&mut self, dev: &str, ep: u8, groups: &[u16]) {
        let mut changed = Vec::new();
        let asked = self.zg.ask();
        for g in &mut self.zg.groups {
            for m in g
                .members
                .iter_mut()
                .filter(|m| m.device == dev && m.endpoint == ep)
            {
                let new = match (m.state, groups.contains(&g.id)) {
                    (MemberState::Pending | MemberState::Failed, true) => MemberState::Ok,
                    (MemberState::Ok, false) => MemberState::Pending,
                    (s, _) => s,
                };
                if new != m.state {
                    m.state = new;
                    m.error = None;
                    m.asked = asked;
                    changed.push(g.id);
                }
            }
        }
        for id in changed {
            self.group_event(id);
            self.zg_sync(id);
        }
    }

    /// A ZDO response to a request of this module.
    #[inline(never)]
    pub(crate) fn zg_zdo(&mut self, id: &str, op: ZgOp, ind: &ApsIndication, now: Millis) {
        let p = &ind.payload;
        let status = p.get(1).copied().unwrap_or(0xFF);
        match &op {
            ZgOp::MgmtBind(_) if ind.cluster == MGMT_BIND_RSP => self.zg_mgmt_bind(id, op, p, now),
            ZgOp::MgmtBind(_) => {
                self.zg_failed(id, op, ApiError::new("failed", zdp_status(status)))
            }
            // Unbinding an entry the device does not have is done too.
            ZgOp::Bind(_, unbind) if status == 0 || (*unbind && status == 0x88) => {
                self.zg_done(id, op, Ok(()))
            }
            _ => self.zg_done(id, op, Err(zdp_status(status))),
        }
    }

    fn zg_mgmt_bind(&mut self, id: &str, op: ZgOp, p: &[u8], now: Millis) {
        self.zg.done(id, &op);
        let ieee = self.devices.get(id).and_then(Device::ieee);
        let mut r = Reader::new(p.get(1..).unwrap_or_default());
        let status = r.u8().unwrap_or(0xFF);
        if status != 0 {
            return self.zg_failed(id, op, ApiError::new("failed", zdp_status(status)));
        }
        let (total, start, count) = (
            r.u8().unwrap_or(0),
            r.u8().unwrap_or(0),
            r.u8().unwrap_or(0),
        );
        let b = self.zg.binds(id);
        if start == 0 {
            b.pages.clear();
        }
        let mut got = 0u8;
        for _ in 0..count {
            let (Ok(src), Ok(ep), Ok(cluster), Ok(mode)) = (r.u64(), r.u8(), r.u16(), r.u8())
            else {
                break;
            };
            let dst = match (mode, r.u16()) {
                (0x01, Ok(g)) => BindDst::Group(g),
                // IEEE: the u16 read was its low half.
                (0x03, Ok(lo)) => match (r.take(6), r.u8()) {
                    (Ok(hi), Ok(e)) => {
                        let mut b8 = [0u8; 8];
                        b8[..2].copy_from_slice(&lo.to_le_bytes());
                        b8[2..].copy_from_slice(hi);
                        BindDst::Ieee(u64::from_le_bytes(b8), e)
                    }
                    _ => break,
                },
                _ => break,
            };
            got += 1;
            if ieee.is_none_or(|i| i == src) {
                b.pages.push(BindEntry { ep, cluster, dst });
            }
        }
        let next = start.saturating_add(got);
        if got > 0 && next < total {
            return self.zg_send(id, ZgOp::MgmtBind(next), now);
        }
        let mut table = std::mem::take(&mut b.pages);
        let (had, read) = (b.table.len(), table.len());
        let mut kept = read;
        if let Some(max) = self.cfg.groups_bytes {
            let room = max.saturating_sub(self.zg.ram()) / size_of::<BindEntry>();
            kept = read.min(had + room);
            // Those the hub knows first: made over it, or read before.
            let b = self.zg.binds(id);
            let mut known = 0;
            for i in 0..table.len() {
                if b.table.contains(&table[i]) {
                    table[known..=i].rotate_right(1);
                    known += 1;
                }
            }
            table.truncate(kept);
        }
        table.shrink_to_fit();
        let b = self.zg.binds(id);
        b.table = table;
        b.total = Some(u64::from(total));
        b.read_at = Some(ts(now));
        b.reading = false;
        b.read_error = (kept < read).then(|| {
            format!("{kept} of {read} bindings kept: no room for more (this hub has no PSRAM)")
        });
        self.bindings_event(id);
    }

    /// A Default Response to a request of this module.
    pub(crate) fn zg_status(&mut self, id: &str, op: ZgOp, st: Status) {
        match zcl_result(&op, st.0) {
            Err(e)
                if matches!(
                    op,
                    ZgOp::ViewGroup(..) | ZgOp::ViewScene(..) | ZgOp::Membership(_)
                ) =>
            {
                self.zg_failed(id, op, ApiError::new("failed", e))
            }
            r => self.zg_done(id, op, r),
        }
    }

    /// A request of this module was not delivered or not answered.
    pub(crate) fn zg_failed(&mut self, id: &str, op: ZgOp, err: ApiError) {
        self.zg.done(id, &op);
        match op {
            // Refused by the transport: the next pump tries again.
            _ if err.code == "busy" => {}
            ZgOp::MgmtBind(_) => {
                let b = self.zg.binds(id);
                b.reading = false;
                b.read_error = Some(err.message);
                self.bindings_event(id);
            }
            ZgOp::ViewGroup(..) | ZgOp::ViewScene(..) | ZgOp::Membership(_) => {
                self.zg_event("group_error", json!({"device": id, "error": err.message}))
            }
            op => self.zg_done(id, op, Err(err.message)),
        }
    }

    fn zg_done(&mut self, id: &str, op: ZgOp, r: Result<(), String>) {
        self.zg.done(id, &op);
        match op {
            ZgOp::AddGroup(gid, ep) | ZgOp::RemoveGroup(gid, ep) => {
                let adding = matches!(op, ZgOp::AddGroup(..));
                let Some(g) = self.zg.get_mut(gid) else {
                    return;
                };
                let Some(i) = g
                    .members
                    .iter()
                    .position(|m| m.device == id && m.endpoint == ep)
                else {
                    return;
                };
                let m = &mut g.members[i];
                match (adding, m.state, r) {
                    (true, MemberState::Pending, Ok(())) => {
                        m.state = MemberState::Ok;
                        m.error = None;
                    }
                    (false, MemberState::Removing, Ok(())) => {
                        g.members.remove(i);
                    }
                    (true, MemberState::Pending, Err(e))
                    | (false, MemberState::Removing, Err(e)) => {
                        m.state = MemberState::Failed;
                        m.error = Some(e);
                    }
                    // Superseded (removed while the add was in flight).
                    _ => return,
                }
                self.zg_finish_delete(gid);
                self.group_event(gid);
                self.zg_sync(gid);
            }
            ZgOp::StoreScene(gid, sid, ep) => {
                let limited = self.cfg.groups_bytes.is_some();
                if let Some(s) = self
                    .zg
                    .get_mut(gid)
                    .and_then(|g| g.scenes.iter_mut().find(|s| s.id == sid))
                {
                    let k = mkey(id, ep);
                    s.results.retain(|(x, _)| *x != k);
                    s.results.push((k, r.err().unwrap_or_else(|| "ok".into())));
                    // Without PSRAM only the failures stay once all have
                    // answered: 90 B a member that say nothing.
                    if limited && s.results.iter().all(|r| r.1 != PENDING) {
                        s.results.retain(|r| r.1 != "ok");
                        s.results.shrink_to_fit();
                    }
                    self.group_event(gid);
                }
            }
            ZgOp::Bind(entry, unbind) => {
                let b = self.zg.binds(id);
                let Some(i) = b
                    .ops
                    .iter()
                    .position(|o| o.entry == entry && o.unbind == unbind)
                else {
                    return;
                };
                match r {
                    Ok(()) => {
                        b.ops.remove(i);
                        b.table.retain(|e| *e != entry);
                        b.ops.shrink_to_fit();
                        if !unbind {
                            b.table.reserve_exact(1);
                            b.table.push(entry);
                        }
                    }
                    Err(e) => b.ops[i].failed = Some(e),
                }
                self.bindings_event(id);
            }
            _ => {}
        }
    }

    /// A binding a configure step made (a remote's, `configure_done`):
    /// in the device's binding record like a confirmed Bind_req.
    pub(crate) fn zg_bound(&mut self, id: &str, entry: BindEntry) {
        let b = self.zg.binds(id);
        if !b.table.contains(&entry) {
            b.table.push(entry);
            self.bindings_event(id);
        }
    }

    /// Timers: re-sends, scheduled reads after a recall, entity upkeep.
    #[inline(never)]
    pub(crate) fn zg_tick(&mut self, now: Millis) {
        if self.zg.groups.is_empty() && self.zg.bindings.is_empty() {
            return;
        }
        self.zg_pump(now);
        let due: Vec<String> = self
            .zg
            .refresh_at
            .iter()
            .filter(|(t, _)| *t <= now)
            .map(|(_, u)| u.clone())
            .collect();
        self.zg.refresh_at.retain(|(t, _)| *t > now);
        for uid in due {
            let _ = self.refresh(&uid, now);
        }
        // Members' entities change with re-resolution: a signature check.
        let ids: Vec<u16> = self.zg.groups.iter().map(|g| g.id).collect();
        for id in ids {
            self.zg_sync(id);
        }
    }

    // ------------------------------------------------------------------
    // Requests.

    fn group_mut(&mut self, id: u16) -> Result<&mut Group, ApiError> {
        self.zg
            .get_mut(id)
            .filter(|g| !g.deleting)
            .ok_or_else(|| no_group(id))
    }

    /// `NWK_GROUP_MEMBERSHIP` of the hub endpoint; `tail` and `answer`
    /// follow its outcome ([`Self::membership_done`]).
    fn hub_membership(
        &mut self,
        id: u16,
        add: bool,
        tail: GroupTail,
        answer: Option<AnswerTo>,
        now: Millis,
    ) {
        // A device's configure needs the hub in the group: it stays.
        let add = add || self.configure_groups().contains(&id);
        if !add {
            self.group_table_freed(now);
        }
        let req = Request::Group {
            endpoint: self.cfg.hub_endpoint,
            group: id,
            add,
        };
        let then = Then::Membership { group: id, tail };
        self.control(req, then, answer, now);
    }

    /// The hub endpoint's membership changed (or not: `error`), then the
    /// rest of the group request.
    pub(crate) fn membership_done(
        &mut self,
        id: u16,
        tail: GroupTail,
        error: Option<CoordError>,
        now: Millis,
    ) -> Option<Result<J, ApiError>> {
        if let Some(g) = self.zg.get_mut(id) {
            g.hub_error = error.map(|e| e.to_string());
        }
        match tail {
            GroupTail::None => None,
            GroupTail::Create => {
                self.group_event(id);
                Some(self.group_result(id))
            }
            GroupTail::Update => {
                self.group_event(id);
                self.zg_sync(id);
                Some(self.group_result(id))
            }
            GroupTail::Delete => {
                self.zg_pump(now);
                self.zg_finish_delete(id);
                self.group_event(id);
                self.zg_sync(id);
                None
            }
        }
    }

    /// `NWK_GROUP_MEMBERSHIP` add of the hub endpoint for every group that
    /// has it, and for the groups devices' configure joined it to
    /// ([`Self::configure_groups`]): at the start of an NCP session (the
    /// NCP keeps its APS group table across reboots, not across a reset or
    /// for another NCP).
    pub fn groups_resync(&mut self, now: Millis) -> usize {
        self.group_table_freed(now);
        let ids = self.hub_groups();
        for id in &ids {
            self.hub_membership(*id, true, GroupTail::None, None, now);
        }
        ids.len()
    }

    /// Groups the hub endpoint is in for devices' configure steps: those of
    /// definitions' `group` ops and of IKEA remotes on group-only firmware
    /// ([`super::ikea`]).
    pub(crate) fn configure_groups(&self) -> Vec<u16> {
        let mut v: Vec<u16> = Vec::new();
        for d in self.devices.values() {
            for g in self.device_groups(d) {
                if !v.contains(&g) {
                    v.push(g);
                }
            }
        }
        v
    }

    /// The groups `d`'s configure joins the hub endpoint to.
    fn device_groups(&self, d: &Device) -> Vec<u16> {
        if d.gp.is_some() {
            return Vec::new();
        }
        let i = d.ident();
        let ikea = super::ikea::group_only_of(i.model_id(), i.sw_build_id())
            .then_some(super::ikea::HUB_GROUPS);
        let defs = d.resolution.configure.iter().filter_map(|op| match op {
            ConfigureOp::Group { ep, group } => ep
                .is_none_or(|e| e == self.cfg.hub_endpoint)
                .then_some(*group),
            _ => None,
        });
        ikea.into_iter().flatten().chain(defs).collect()
    }

    /// The hub endpoint joins the groups an imported device's configure
    /// needs at once: a verified import takes its configure as done, and
    /// a remote another coordinator bound to a group is heard only through
    /// it.
    pub(crate) fn join_device_groups(&mut self, id: &str, now: Millis) {
        let groups = self
            .devices
            .get(id)
            .map(|d| self.device_groups(d))
            .unwrap_or_default();
        for g in groups {
            self.hub_membership(g, true, GroupTail::None, None, now);
        }
    }

    /// The coordinator's group table may have room again: configure's
    /// group joins that it refused are tried at once.
    fn group_table_freed(&mut self, now: Millis) {
        if !std::mem::take(&mut self.group_table_full) {
            return;
        }
        for d in self.devices.values_mut() {
            if d.k()
                .configure_done
                .iter()
                .any(|(k, ok)| !ok && k.starts_with("group:"))
            {
                d.configure.retry_at = crate::device::Stamp::at(now);
            }
        }
    }

    /// Every group the hub endpoint is a member of.
    fn hub_groups(&self) -> Vec<u16> {
        let mut v = self.configure_groups();
        for g in self
            .zg
            .groups
            .iter()
            .filter(|g| g.hub_member && !g.deleting)
        {
            if !v.contains(&g.id) {
                v.push(g.id);
            }
        }
        v
    }

    /// Refuses one more group with the hub endpoint as a member when the
    /// coordinator's group table is full ([`HubConfig::hub_groups_max`]).
    ///
    /// [`HubConfig::hub_groups_max`]: crate::hub::HubConfig::hub_groups_max
    fn hub_group_room(&self) -> Result<(), ApiError> {
        let Some(max) = self.cfg.hub_groups_max else {
            return Ok(());
        };
        if self.hub_groups().len() >= usize::from(max) {
            return Err(ApiError::new(
                "no_space",
                format!(
                    "the coordinator's group table holds {max} groups with the hub as a member: \
                     use \"hub_member\": false, or take the hub out of another group"
                ),
            ));
        }
        Ok(())
    }

    /// Refuses `what`, which takes `more` bytes, when groups, scenes and
    /// bindings would take more than [`HubConfig::groups_bytes`] with it.
    ///
    /// [`HubConfig::groups_bytes`]: crate::hub::HubConfig::groups_bytes
    fn zg_room(&self, what: &str, more: usize) -> Result<(), ApiError> {
        let Some(max) = self.cfg.groups_bytes else {
            return Ok(());
        };
        // The entities of a new group are made with the next tick.
        let bare = self.zg.groups.iter().filter(|g| g.ents.is_none());
        let used = self.zg.ram() + bare.count() * GROUP_ENTITIES;
        if more == 0 || used + more <= max {
            return Ok(());
        }
        let kb = |n: usize| format!("{}.{}", n / 1024, n % 1024 * 10 / 1024);
        let fits = match max.saturating_sub(used) / MEMBER {
            0 => "no more group member fits".to_string(),
            n => format!("about {n} more group members fit"),
        };
        Err(ApiError::new(
            "no_space",
            format!(
                "no room for {what}: this hub has no PSRAM and keeps {} KB for groups, scenes and \
                 bindings, {} KB are used ({fits}); delete a group, a scene or a binding first",
                kb(max),
                kb(used),
            ),
        ))
    }

    /// `groups/create`.
    pub fn group_create(
        &mut self,
        name: &str,
        id: Option<u16>,
        hub_member: bool,
        now: Millis,
    ) -> Result<J, ApiError> {
        let free = |i: &u16| self.zg.get(*i).is_none() && *i != self.cfg.gp_group;
        let id = match id {
            Some(i) if i == 0 || i > GROUP_MAX => {
                return Err(bad("group IDs are 0x0001–0xFFF7"));
            }
            Some(i) if self.zg.get(i).is_some() => {
                return Err(bad(format!("group 0x{i:04X} exists")));
            }
            Some(i) => i,
            None => (1..=GROUP_MAX)
                .find(free)
                .ok_or_else(|| ApiError::new("no_space", "no free group ID"))?,
        };
        if hub_member {
            self.hub_group_room()?;
        }
        let g = Group {
            id,
            name: name.to_string(),
            hub_member,
            members: Vec::new(),
            scenes: Vec::new(),
            deleting: false,
            hub_error: None,
            ents: None,
        };
        self.zg_room("one more group", g.cost())?;
        self.zg.insert(g);
        if hub_member {
            let ticket = self.answer_ticket();
            self.hub_membership(id, true, GroupTail::Create, Some(ticket), now);
            return self.answer(ticket);
        }
        self.group_event(id);
        self.group_result(id)
    }

    fn group_result(&self, id: u16) -> Result<J, ApiError> {
        self.zg
            .get(id)
            .map(|g| self.group_record(g))
            .ok_or_else(|| no_group(id))
    }

    /// `groups/update`.
    pub fn group_update(
        &mut self,
        id: u16,
        name: Option<&str>,
        hub_member: Option<bool>,
        now: Millis,
    ) -> Result<J, ApiError> {
        let joins = hub_member == Some(true) && self.group_mut(id).is_ok_and(|g| !g.hub_member);
        if joins {
            self.hub_group_room()?;
        }
        let old = self.group_mut(id)?.name.len();
        if let Some(n) = name {
            self.zg_room(
                "a longer name",
                2 * block(n.len()).saturating_sub(block(old)),
            )?;
        }
        let g = self.group_mut(id)?;
        if let Some(n) = name {
            g.name = n.to_string();
        }
        if let Some(h) = hub_member.filter(|h| *h != g.hub_member) {
            g.hub_member = h;
            let ticket = self.answer_ticket();
            self.hub_membership(id, h, GroupTail::Update, Some(ticket), now);
            return self.answer(ticket);
        }
        self.group_event(id);
        self.zg_sync(id);
        self.group_result(id)
    }

    /// `groups/delete`: every member leaves the group (Remove Group, which
    /// also removes its scenes there, ZCL 3.6.2.3.5), then the group is
    /// gone; `force` drops it at once without asking the devices.
    pub fn group_delete(&mut self, id: u16, force: bool, now: Millis) -> Result<(), ApiError> {
        let asked = self.zg.ask();
        let g = self.zg.get_mut(id).ok_or_else(|| no_group(id))?;
        let hub = g.hub_member && !g.deleting;
        g.deleting = true;
        g.members
            .retain(|m| !force && m.state != MemberState::Failed);
        for m in &mut g.members {
            m.state = MemberState::Removing;
            m.error = None;
            m.asked = asked;
        }
        if hub {
            self.hub_membership(id, false, GroupTail::Delete, None, now);
            return Ok(());
        }
        self.zg_pump(now);
        self.zg_finish_delete(id);
        self.group_event(id);
        self.zg_sync(id);
        Ok(())
    }

    /// `groups/add_member`.
    pub fn group_add_member(
        &mut self,
        id: u16,
        device: &str,
        ep: u8,
        now: Millis,
    ) -> Result<J, ApiError> {
        if self.eps_with(device, Some(ep), cl::GROUPS).is_empty() {
            return Err(ApiError::new(
                "unsupported",
                format!("{device} endpoint {ep} has no Groups cluster (0x0004)"),
            ));
        }
        let new = !self
            .group_mut(id)?
            .members
            .iter()
            .any(|m| m.device == device && m.endpoint == ep);
        if new {
            self.zg_room("one more group member", MEMBER)?;
        }
        let asked = self.zg.ask();
        let g = self.group_mut(id)?;
        g.members.reserve_exact(usize::from(new));
        match g
            .members
            .iter_mut()
            .find(|m| m.device == device && m.endpoint == ep)
        {
            Some(m) if m.state == MemberState::Ok => {}
            // Asked for already: it keeps its place.
            Some(m) if m.state == MemberState::Pending => {}
            Some(m) => {
                m.state = MemberState::Pending;
                m.error = None;
                m.asked = asked;
            }
            None => g.members.push(Member {
                device: device.to_string(),
                endpoint: ep,
                state: MemberState::Pending,
                error: None,
                asked,
            }),
        }
        self.zg.done(device, &ZgOp::AddGroup(id, ep));
        self.zg_pump(now);
        self.group_event(id);
        self.group_result(id)
    }

    /// `groups/remove_member`; `force` forgets it without asking.
    pub fn group_remove_member(
        &mut self,
        id: u16,
        device: &str,
        ep: u8,
        force: bool,
        now: Millis,
    ) -> Result<J, ApiError> {
        let asked = self.zg.ask();
        let g = self.group_mut(id)?;
        let i = g
            .members
            .iter()
            .position(|m| m.device == device && m.endpoint == ep)
            .ok_or_else(|| {
                ApiError::new("not_found", format!("{device} ep {ep} is not a member"))
            })?;
        if force || g.members[i].state == MemberState::Failed {
            g.members.remove(i);
        } else {
            g.members[i].state = MemberState::Removing;
            g.members[i].error = None;
            g.members[i].asked = asked;
        }
        self.zg.done(device, &ZgOp::RemoveGroup(id, ep));
        self.zg_pump(now);
        self.group_event(id);
        self.zg_sync(id);
        self.group_result(id)
    }

    fn zg_device_ep(&self, v: &J) -> Result<(String, Option<u8>), ApiError> {
        let dev = text(v, "device")?.to_string();
        let d = self
            .devices
            .get(&dev)
            .filter(|d| d.ieee().is_some())
            .ok_or_else(|| ApiError::new("not_found", format!("no Zigbee device {dev}")))?;
        let ep = num(v, "endpoint").map(|e| e as u8);
        if let Some(e) = ep.filter(|e| d.ident().ep(*e).is_none()) {
            return Err(bad(format!("{dev} has no endpoint {e}")));
        }
        Ok((dev, ep))
    }

    /// Endpoints of `dev` (or only `ep`) with server cluster `cluster`.
    fn eps_with(&self, dev: &str, ep: Option<u8>, cluster: u16) -> Vec<u8> {
        self.devices
            .get(dev)
            .filter(|d| d.ieee().is_some())
            .map_or(Vec::new(), |d| {
                // Groups and Scenes: known from the identity in RAM (no
                // record read).
                #[cfg(feature = "cold-data")]
                {
                    let flag = match cluster {
                        cl::GROUPS => Some(crate::know::Ep::GROUPS),
                        cl::SCENES => Some(crate::know::Ep::SCENES),
                        _ => None,
                    };
                    if let Some(f) = flag {
                        return d
                            .ident()
                            .eps()
                            .filter(|e| ep.is_none_or(|x| x == e.ep) && e.has(f))
                            .map(|e| e.ep)
                            .collect();
                    }
                }
                d.k()
                    .fp
                    .endpoints
                    .iter()
                    .filter(|e| ep.is_none_or(|x| x == e.ep) && e.in_clusters.contains(&cluster))
                    .map(|e| e.ep)
                    .collect()
            })
    }

    /// Confirmed members of group `id` with server cluster `cluster`.
    fn members_with(&self, id: u16, cluster: u16) -> Vec<(String, u8)> {
        self.zg.get(id).map_or(Vec::new(), |g| {
            g.members
                .iter()
                .filter(|m| {
                    m.state == MemberState::Ok
                        && !self
                            .eps_with(&m.device, Some(m.endpoint), cluster)
                            .is_empty()
                })
                .map(|m| (m.device.clone(), m.endpoint))
                .collect()
        })
    }

    /// `scenes/store`: the members' current state becomes scene `scene`
    /// (a new ID when absent) of the group.
    pub fn scene_store(
        &mut self,
        id: u16,
        scene: Option<u8>,
        name: Option<&str>,
        now: Millis,
    ) -> Result<J, ApiError> {
        let members = self.members_with(id, cl::SCENES);
        let asked = self.zg.ask();
        let g = self.group_mut(id)?;
        if members.is_empty() {
            return Err(ApiError::new(
                "unsupported",
                "no confirmed member has the Scenes cluster (0x0005)",
            ));
        }
        let sid = match scene {
            Some(s) => s,
            None => (1..=255u8)
                .find(|s| !g.scenes.iter().any(|x| x.id == *s))
                .ok_or_else(|| ApiError::new("no_space", "no free scene ID"))?,
        };
        // Its name (in the entity's records too), its ID, its results.
        let results = items::<(String, String)>(members.len())
            + members
                .iter()
                .map(|(d, _)| block(d.len() + 4) + block(PENDING.len()))
                .sum::<usize>();
        let named = name.map_or(12, str::len);
        let more = match g.scenes.iter().find(|s| s.id == sid) {
            Some(s) => {
                results.saturating_sub(vec_ram(&s.results, |r| text_ram(&r.0) + text_ram(&r.1)))
            }
            None => size_of::<Scene>() + 2 * block(named) + 2 * block(20) + results,
        };
        self.zg_room("the scene", more)?;
        let g = self.group_mut(id)?;
        g.scenes.reserve_exact(1);
        let i = match g.scenes.iter().position(|s| s.id == sid) {
            Some(i) => i,
            None => {
                let i = g.scenes.partition_point(|s| s.id < sid);
                g.scenes.insert(
                    i,
                    Scene {
                        id: sid,
                        name: format!("Scene {sid}"),
                        results: Vec::new(),
                        asked: 0,
                    },
                );
                i
            }
        };
        let s = &mut g.scenes[i];
        if let Some(n) = name {
            s.name = n.to_string();
        }
        s.asked = asked;
        s.results = members
            .iter()
            .map(|(d, e)| (mkey(d, *e), PENDING.to_string()))
            .collect();
        for (d, e) in members {
            self.zg.done(&d, &ZgOp::StoreScene(id, sid, e));
        }
        self.zg_pump(now);
        self.group_event(id);
        self.zg_sync(id);
        self.group_result(id)
    }

    /// `scenes/recall`: one groupcast; the members' states are read again
    /// shortly after (for those that do not report).
    pub fn scene_recall(
        &mut self,
        id: u16,
        scene: u8,
        transition_s: Option<f64>,
        now: Millis,
    ) -> Result<(), ApiError> {
        let g = self
            .zg
            .get(id)
            .filter(|g| !g.deleting && g.scenes.iter().any(|s| s.id == scene))
            .ok_or_else(|| {
                ApiError::new("not_found", format!("no scene {scene} in group 0x{id:04X}"))
            })?;
        let mut uids = Vec::new();
        for p in [Platform::Light, Platform::Switch] {
            for (d, i) in self.member_entities(g, p) {
                if !self.devices[&d].sleepy() {
                    uids.push(self.devices[&d].uid(i));
                }
            }
        }
        let mut pl = id.to_le_bytes().to_vec();
        pl.push(scene);
        let tr = transition_s.map(|t| t.clamp(0.0, 6553.4));
        if let Some(t) = tr {
            pl.extend_from_slice(&((t * 10.0).round() as u16).to_le_bytes());
        }
        self.groupcast(id, cl::SCENES, 0x05, pl)?;
        let at = now + 1500 + tr.map_or(0, |t| (t * 1000.0) as Millis);
        self.zg.refresh_at.extend(uids.into_iter().map(|u| (at, u)));
        Ok(())
    }

    /// `scenes/remove` (also from every member).
    pub fn scene_remove(&mut self, id: u16, scene: u8, now: Millis) -> Result<(), ApiError> {
        let members = self.members_with(id, cl::SCENES);
        let g = self.group_mut(id)?;
        let n = g.scenes.len();
        g.scenes.retain(|s| s.id != scene);
        if g.scenes.len() == n {
            return Err(ApiError::new("not_found", format!("no scene {scene}")));
        }
        for (d, e) in members {
            self.zg_send(&d, ZgOp::RemoveScene(id, scene, e), now);
        }
        self.group_event(id);
        self.zg_sync(id);
        Ok(())
    }

    /// `bindings/create` and `bindings/delete`: Bind_req/Unbind_req for each
    /// cluster on the source device (queued while a sleepy one sleeps).
    pub fn binding_change(&mut self, v: &J, unbind: bool, now: Millis) -> Result<J, ApiError> {
        let (dev, ep) = self.zg_device_ep(v)?;
        let ep = ep.ok_or_else(|| bad("missing endpoint"))?;
        let one = [v["cluster"].clone()];
        let clusters: Vec<u16> = v["clusters"]
            .as_array()
            .map_or(&one[..], Vec::as_slice)
            .iter()
            .map(|c| num_of(c).filter(|c| *c <= 0xFFFF).map(|c| c as u16))
            .collect::<Option<_>>()
            .filter(|c: &Vec<u16>| !c.is_empty())
            .ok_or_else(|| bad("missing or bad clusters"))?;
        let t = &v["target"];
        let dst = self.target_from(t).ok_or_else(|| bad("bad target"))?;
        if !unbind {
            if let BindDst::Ieee(i, _) = dst {
                if i != self.cfg.coordinator_ieee && !self.devices.contains_key(&zigbee_id(i)) {
                    return Err(ApiError::new(
                        "not_found",
                        format!("no device {}", t["device"]),
                    ));
                }
            }
            let k = self.devices[&dev].k();
            let e = k.fp.endpoint(ep).ok_or_else(|| bad("missing endpoint"))?;
            if let Some(c) = clusters
                .iter()
                .find(|c| !e.in_clusters.contains(c) && !e.out_clusters.contains(c))
            {
                return Err(bad(format!("endpoint {ep} has no cluster 0x{c:04X}")));
            }
        }
        if !unbind {
            let have = self.zg.bindings.iter().find(|b| b.device == dev);
            let new = clusters.iter().filter(|c| {
                let entry = BindEntry {
                    ep,
                    cluster: **c,
                    dst,
                };
                !have.is_some_and(|b| {
                    b.table.contains(&entry) || b.ops.iter().any(|o| o.entry == entry)
                })
            });
            let new = new.count();
            let record = match have {
                Some(_) => 0,
                None => size_of::<DeviceBindings>() + block(dev.len()) + 2 * block(1),
            };
            // An entry and, until the device has it, its request.
            let each = size_of::<BindEntry>() + size_of::<BindOp>();
            self.zg_room(
                "the binding",
                if new == 0 { 0 } else { new * each + record },
            )?;
        }
        let asked = self.zg.ask();
        let b = self.zg.binds(&dev);
        let mut new = Vec::new();
        for cluster in clusters {
            let entry = BindEntry { ep, cluster, dst };
            // A newer request replaces an unconfirmed one for the entry.
            let had = b.ops.len();
            b.ops.retain(|o| o.entry != entry);
            let cancelled = b.ops.len() != had;
            let known = b.table.contains(&entry);
            if (!unbind && known) || (unbind && cancelled && !known) {
                continue;
            }
            b.ops.reserve_exact(1);
            b.ops.push(BindOp {
                entry,
                unbind,
                failed: None,
                asked,
            });
            new.push(ZgOp::Bind(entry, unbind));
        }
        for op in new {
            self.zg.done(&dev, &op);
        }
        self.zg_pump(now);
        self.bindings_event(&dev);
        Ok(self.bindings_list(Some(&dev)).swap_remove(0))
    }

    /// `bindings/read`: Mgmt_Bind_req pages.
    pub fn bindings_read(&mut self, dev: &str, now: Millis) -> Result<J, ApiError> {
        let b = self.zg.binds(dev);
        b.reading = true;
        b.read_error = None;
        b.pages.clear();
        self.zg
            .inflight
            .retain(|(d, o)| !(d == dev && matches!(o, ZgOp::MgmtBind(_))));
        self.zg_send(dev, ZgOp::MgmtBind(0), now);
        self.bindings_event(dev);
        Ok(self.bindings_list(Some(dev)).swap_remove(0))
    }

    /// `entities/command` on a group entity: the representative member's
    /// encoding, sent as groupcasts; the members' states follow
    /// optimistically (and with their next reports).
    #[inline(never)]
    pub(crate) fn group_command(
        &mut self,
        uid: &str,
        command: &str,
        params: &J,
        now: Millis,
    ) -> Result<CommandAck, ApiError> {
        let missing = || ApiError::new("not_found", format!("no entity {uid}"));
        let id = group_of(uid).ok_or_else(missing)?;
        let g = self.zg.get(id).ok_or_else(missing)?;
        let ok = CommandAck {
            ticket: 0,
            status: "ok",
        };
        let ent = self
            .zg_build(g, true)
            .into_iter()
            .find(|e| e.is(&group_device_id(g.id), uid))
            .ok_or_else(missing)?;
        if ent.r.def.platform == Platform::Scene {
            if command != "activate" {
                return Err(ApiError::new("unsupported", "scenes take activate"));
            }
            let sid = ent.r.def.key["scene_".len()..]
                .parse()
                .map_err(|_| missing())?;
            let tr = params.get("transition").and_then(J::as_f64);
            self.scene_recall(id, sid, tr, now)?;
            return Ok(ok);
        }
        let rep = g
            .ents
            .as_ref()
            .and_then(|e| e.main.as_ref())
            .map(|m| m.1.clone())
            .ok_or_else(missing)?;
        let d = self.devices.get(device_of_uid(&rep)).ok_or_else(missing)?;
        let plan = self.plan(d, &ent, command, params, now)?;
        let mut sent = false;
        for a in plan.actions {
            if let Action::Cmd {
                cluster,
                mfr: None,
                id: cmd,
                payload,
                ..
            } = a
            {
                self.groupcast(id, cluster, cmd, payload)?;
                sent = true;
            }
        }
        if !sent {
            return Err(ApiError::new(
                "unsupported",
                format!("{command} cannot be sent to a group"),
            ));
        }
        let members = match self.zg.get(id) {
            Some(g) => self.member_entities(g, ent.r.def.platform),
            None => Vec::new(),
        };
        let mut uids = Vec::new();
        for (dev, i) in members {
            let Some(d) = self.devices.get_mut(&dev) else {
                continue;
            };
            for (part, v) in &plan.optimistic {
                let has = part
                    .as_ref()
                    .is_none_or(|p| d.entities[i].r.def.parts.iter().any(|(k, _)| k == p));
                if has {
                    set_value(d, i, part.as_deref(), v.clone(), now);
                }
            }
            uids.push(d.uid(i));
        }
        for u in uids {
            self.publish_state(&u);
        }
        Ok(ok)
    }

    /// Requests `groups/*`, `scenes/*`, `bindings/*`.
    #[inline(never)]
    pub fn zg_request(&mut self, kind: &str, v: &J, now: Millis) -> Result<J, ApiError> {
        let gid = || req_num(v, "group", u64::from(GROUP_MAX)).map(|g| g as u16);
        let sid = || req_num(v, "scene", 255).map(|s| s as u8);
        let ep_of = |x: Option<u8>| x.ok_or_else(|| bad("missing endpoint"));
        Ok(match kind {
            "groups/create" => {
                let id = opt_num(v, "group", 0xFFFF)?.map(|g| g as u16);
                let hub = v["hub_member"] != false;
                self.group_create(text(v, "name")?, id, hub, now)?
            }
            "groups/update" => {
                self.group_update(gid()?, v["name"].as_str(), v["hub_member"].as_bool(), now)?
            }
            "groups/delete" => {
                self.group_delete(gid()?, v["force"] == true, now)?;
                J::Null
            }
            "groups/add_member" => {
                let (dev, ep) = self.zg_device_ep(v)?;
                self.group_add_member(gid()?, &dev, ep_of(ep)?, now)?
            }
            "groups/remove_member" => {
                let (dev, ep) = self.zg_device_ep(v)?;
                let force = v["force"] == true;
                self.group_remove_member(gid()?, &dev, ep_of(ep)?, force, now)?
            }
            "groups/membership" => {
                let (dev, ep) = self.zg_device_ep(v)?;
                let eps = self.eps_with(&dev, ep, cl::GROUPS);
                if eps.is_empty() {
                    return Err(ApiError::new("unsupported", "no Groups cluster"));
                }
                for e in &eps {
                    self.zg_send(&dev, ZgOp::Membership(*e), now);
                }
                json!({"endpoints": eps})
            }
            "groups/view" => {
                let (dev, ep) = self.zg_device_ep(v)?;
                self.zg_send(&dev, ZgOp::ViewGroup(gid()?, ep_of(ep)?), now);
                J::Null
            }
            "groups/identify" => {
                let t = opt_num(v, "time_s", 0xFFFF)?.unwrap_or(10) as u16;
                self.groupcast(gid()?, cl::IDENTIFY, 0x00, t.to_le_bytes().to_vec())?;
                J::Null
            }
            "scenes/store" => {
                let s = opt_num(v, "scene", 255)?.map(|s| s as u8);
                self.scene_store(gid()?, s, v["name"].as_str(), now)?
            }
            "scenes/recall" => {
                self.scene_recall(gid()?, sid()?, v["transition"].as_f64(), now)?;
                J::Null
            }
            "scenes/remove" => {
                self.scene_remove(gid()?, sid()?, now)?;
                J::Null
            }
            "scenes/update" => {
                let (g, s) = (gid()?, sid()?);
                let n = text(v, "name")?.to_string();
                self.group_mut(g)?
                    .scenes
                    .iter_mut()
                    .find(|x| x.id == s)
                    .ok_or_else(|| ApiError::new("not_found", format!("no scene {s}")))?
                    .name = n;
                self.group_event(g);
                self.zg_sync(g);
                self.group_result(g)?
            }
            "scenes/view" => {
                let (dev, ep) = self.zg_device_ep(v)?;
                self.zg_send(&dev, ZgOp::ViewScene(gid()?, sid()?, ep_of(ep)?), now);
                J::Null
            }
            "bindings/read" => {
                let (dev, _) = self.zg_device_ep(v)?;
                self.bindings_read(&dev, now)?
            }
            "bindings/create" => self.binding_change(v, false, now)?,
            "bindings/delete" => self.binding_change(v, true, now)?,
            _ => {
                return Err(ApiError::new(
                    "invalid_format",
                    format!("unknown request {kind}"),
                ));
            }
        })
    }

    // ------------------------------------------------------------------
    // Persistence (`grp/`, `bnd/` in the host store).

    /// Takes the "changed since the last save" flag.
    pub fn zg_take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.zg.dirty)
    }

    /// Records to store: `grp/<4 hex>` → group JSON, `bnd/<device>` →
    /// binding record JSON. Each is made when it is asked for.
    pub fn zg_export(&self) -> impl Iterator<Item = (String, Vec<u8>)> + '_ {
        let groups = self
            .zg
            .groups
            .iter()
            .map(|g| (format!("{GROUP_KEY}{:04x}", g.id), group_text(g)));
        let binds = self
            .zg
            .bindings
            .iter()
            .filter(|b| !b.table.is_empty() || !b.ops.is_empty() || b.read_at.is_some())
            .map(|b| (format!("{BIND_KEY}{}", b.device), self.bindings_text(b)));
        groups.chain(binds)
    }

    /// Restores one stored record (after the devices); unconfirmed
    /// requests are sent again with the next tick.
    #[inline(never)]
    pub fn zg_import(&mut self, key: &str, bytes: &[u8]) -> Result<(), String> {
        let v: J = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if key.starts_with(GROUP_KEY) {
            let g = group_from(&v).ok_or("not a group")?;
            let id = g.id;
            self.touch(&group_device_id(id));
            // The stored group replaces one made meanwhile.
            let other = self
                .zg
                .get(id)
                .is_some_and(|o| group_text(o) != group_text(&g));
            self.zg.insert(g);
            self.zg_sync(id);
            if other {
                self.group_withheld(id);
            }
        } else if let Some(d) = key.strip_prefix(BIND_KEY) {
            let entries = |k: &str| -> Vec<(BindEntry, &J)> {
                v[k].as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|e| Some((self.entry_from(e)?, e)))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let table = entries("table").into_iter().map(|(e, _)| e).collect();
            let ops = entries("pending")
                .into_iter()
                .map(|(entry, j)| BindOp {
                    entry,
                    unbind: j["op"] == "unbind",
                    failed: ostr(&j["error"]),
                    asked: 0,
                })
                .collect();
            let (read_at, total) = (v["read_at"].as_f64(), v["total"].as_u64());
            let b = self.zg.binds(d);
            (b.table, b.ops, b.read_at, b.total) = (table, ops, read_at, total);
        }
        Ok(())
    }

    /// Replaces all groups (a restored backup's, in their stored form), and
    /// the hub endpoint's memberships with them.
    ///
    /// With a limit ([`HubConfig::groups_bytes`]) they may take what the hub
    /// holds now, if that is more; the others are left out, whole.
    ///
    /// [`HubConfig::groups_bytes`]: crate::hub::HubConfig::groups_bytes
    #[inline(never)]
    pub fn zg_replace_groups(&mut self, groups: &[J], now: Millis) -> GroupsTaken {
        // Both by what adding a group takes: the hub's own backup fits.
        let mut used = self.zg.bindings_ram();
        let held = used + self.zg.groups.iter().map(Group::cost).sum::<usize>();
        let max = self.cfg.groups_bytes.map(|m| m.max(held));
        let mut left_out = Vec::new();
        let old: Vec<u16> = self.zg.groups.iter().map(|g| g.id).collect();
        for id in old {
            self.touch(&group_device_id(id));
            if let Some(g) = self.zg.get_mut(id) {
                g.deleting = true;
            }
            self.zg_sync(id);
            self.zg.groups.retain(|g| g.id != id);
            self.group_event(id);
        }
        self.zg.groups.shrink_to_fit();
        for g in groups.iter().filter_map(group_from) {
            let cost = g.cost();
            if max.is_some_and(|m| used + cost > m) {
                left_out.push(g.label());
                continue;
            }
            used += cost;
            let id = g.id;
            self.touch(&group_device_id(id));
            self.zg.insert(g);
            self.zg_sync(id);
            self.group_event(id);
        }
        GroupsTaken {
            taken: self.groups_resync(now),
            left_out,
        }
    }

    /// Adds imported groups (in their stored form) to the hub's: a group
    /// the hub has gets the members and, if it has none, the name; the
    /// members already hold the group (it is device-side), so nothing is
    /// sent to them. The hub endpoint joins the new groups while the
    /// coordinator's group table has room. A group with no room
    /// ([`HubConfig::groups_bytes`]) is left out, or as it was.
    ///
    /// [`HubConfig::groups_bytes`]: crate::hub::HubConfig::groups_bytes
    #[inline(never)]
    pub fn zg_merge_groups(&mut self, groups: &[J], now: Millis) -> GroupsTaken {
        let (mut taken, mut left_out) = (0, Vec::new());
        for g in groups.iter().filter_map(group_from) {
            let id = g.id;
            let more = match self.zg.get(id).filter(|have| !have.deleting) {
                None => g.cost(),
                Some(have) => {
                    let new = g.members.iter().filter(|m| {
                        !have
                            .members
                            .iter()
                            .any(|x| x.device == m.device && x.endpoint == m.endpoint)
                    });
                    MEMBER * new.count()
                }
            };
            if self.zg_room("the group", more).is_err() {
                left_out.push(g.label());
                continue;
            }
            self.touch(&group_device_id(id));
            let join = match self.zg.get_mut(id) {
                Some(have) if !have.deleting => {
                    let before = (have.name.clone(), have.members.len());
                    have.members.reserve_exact(more / MEMBER);
                    if have.name.is_empty() {
                        have.name = g.name;
                    }
                    for m in g.members {
                        if !have
                            .members
                            .iter()
                            .any(|x| x.device == m.device && x.endpoint == m.endpoint)
                        {
                            have.members.push(m);
                        }
                    }
                    if (have.name.clone(), have.members.len()) == before {
                        continue;
                    }
                    false
                }
                _ => {
                    let mut g = g;
                    g.hub_member = g.hub_member && self.hub_group_room().is_ok();
                    let join = g.hub_member;
                    self.zg.insert(g);
                    join
                }
            };
            taken += 1;
            self.zg_sync(id);
            self.group_event(id);
            if join {
                self.hub_membership(id, true, GroupTail::None, None, now);
            }
        }
        GroupsTaken { taken, left_out }
    }
}
