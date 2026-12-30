//! GP bindings (spec 13.8, D23): a GPD command bound to a ZCL command on a
//! device endpoint or a group. The hub executes them (`EVT_GP_FRAME`).
//!
//! A light with its own Green Power sink may execute the same press too
//! (a binding of an older hub, or one made at the light). A binding is
//! therefore `pending` until every target has said that it holds no pairing
//! with the GPD, or has shown in a complete interview that it has no sink;
//! the hub takes off what it finds ([`GpLink`]). Anything else is no answer.

use hub_coord::Heard;

use crate::json;
use serde_json::{Map, Value as J};

use super::types::*;
use crate::api::messages::{Fields, opt, take};
use crate::device::{DeviceKind, InterviewStep, Millis, ts};
use crate::fingerprint::{EndpointFp, Fingerprint};
use crate::hub::control::Then;
use crate::hub::zgroups::Member;
use crate::hub::{ApiError, Hub, HubEvent, Purpose, is_stub};
use crate::transport::{ApsDst, ApsRequest, Request, TxOptions, ZigbeeTransport};
use crate::zcl::frame::{ReadRecord, Status};
use crate::zcl::{
    Direction, FrameType, PROFILE_GP, PROFILE_HA, ZclFrame, ZclHeader, ZclValue, cluster as cl,
    frame as zf,
};

pub use super::MAX_BINDINGS;
/// Members of a group target.
pub const MAX_MEMBERS: usize = 128;

/// Remote request timeout (13.8: 3 s after the APS confirm; the engine
/// has no confirm hook yet, so a slightly longer budget from the send).
pub const REMOTE_TIMEOUT_MS: Millis = 5_000;
/// Retries of a remote request.
pub const REMOTE_RETRIES: u8 = 2;
/// Remote requests under way at once (a zigbee-rs NCP keeps eight).
const MAX_REMOTE: usize = 4;
/// A target that did not answer, or refused, is asked again after this
/// long; sooner when it announces itself.
const RECHECK_MS: Millis = 15 * 60 * 1000;
/// Bindings that wait for something else than an answer are looked at again
/// after this long.
const PUMP_MS: Millis = 60_000;
/// The state of a target that left the network: nothing waits for it.
const LEFT: &str = "it left the network";
/// Removals of one pairing before the target counts as refusing.
const MAX_ROUNDS: u8 = 2;

/// What triggers a binding.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BindTrigger {
    /// GPD command.
    pub command_id: u8,
    /// Contact bitmask (0x69/0x6A generic switches).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_mask: Option<u8>,
    /// Required contact bits under the mask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_value: Option<u8>,
}

/// Binding target.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum BindTarget {
    /// A device endpoint.
    Device {
        /// Device ID (`zb:…`).
        device: String,
        /// Endpoint.
        endpoint: u8,
    },
    /// A group; `members` are the group's device endpoints the hub knows
    /// (needed for on-device execution).
    Group {
        /// Group.
        group: u16,
        /// Members `(device, endpoint)`.
        #[serde(default)]
        members: Vec<(String, u8)>,
    },
}

/// Binding action (client → server ZCL command).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BindAction {
    /// Profile (0x0104).
    #[serde(default = "ha")]
    pub profile: u16,
    /// Cluster.
    pub cluster: u16,
    /// Command.
    pub command: u8,
    /// Payload: fixed (≤ 8 B), derived or copied.
    pub payload: TranslationPayload,
}

fn ha() -> u16 {
    PROFILE_HA
}

/// Executor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Executor {
    /// The target's Translation Table.
    Device,
    /// The hub.
    Hub,
}

/// Executor requested by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutorChoice {
    /// The hub decides.
    #[default]
    Auto,
    /// Force on-device (not offered: [`NOT_ON_DEVICE`]).
    Device,
    /// Force hub.
    Hub,
}

/// Binding state.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum BindState {
    /// A target may still execute the GPD's commands itself.
    Pending,
    /// Executing.
    Active,
    /// On-device, not checked since it was restored.
    Drift,
    /// Being removed from the target.
    Removing,
    /// Failed.
    Failed {
        /// ZCL status of the target, if any.
        zcl_status: Option<String>,
        /// Reason.
        reason: String,
    },
    /// On-device, never programmed.
    Unsupported,
}

/// Step of one target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetStep {
    /// Waiting for the capability probe.
    Probe,
    /// GP Pairing Configuration sent.
    Pairing,
    /// GP Translation Table Update sent.
    Translation,
    /// GP Translation Table Request sent.
    Verify,
    /// Runs nothing of the GPD itself: the hub may ([`Hub::proven`]).
    Done,
    /// Removal: Translation Table Update (remove) sent.
    RemoveTranslation,
    /// Removal: Pairing Configuration (remove pairing) sent.
    RemovePairing,
    /// The target's Sink Table is asked whether it has the GPD.
    CheckPairing,
    /// Removed.
    Removed,
}

/// Per-target state.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TargetState {
    /// Device ID.
    pub device: String,
    /// Endpoint.
    pub endpoint: u8,
    /// Step.
    pub step: TargetStep,
    /// Last verification, Unix ms.
    pub last_verified: Option<Millis>,
    /// Last error.
    pub error: Option<String>,
}

/// One binding (persisted in `hubdata`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GpBindingRecord {
    /// ID.
    pub id: u32,
    /// GPD.
    pub gpd: GpdId,
    /// Trigger.
    pub trigger: BindTrigger,
    /// Target.
    pub target: BindTarget,
    /// Action.
    pub action: BindAction,
    /// Requested executor.
    pub choice: ExecutorChoice,
    /// Chosen executor (`None` while deciding).
    pub executor: Option<Executor>,
    /// State.
    #[serde(flatten)]
    pub state: BindState,
    /// On-device targets; of the hub's, the devices the command reaches,
    /// [`TargetStep::Done`] once one is known not to run the GPD itself.
    pub targets: Vec<TargetState>,
    /// Executor to switch to once the old one is removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_choice: Option<ExecutorChoice>,
}

impl GpBindingRecord {
    /// Whether it waits for its targets.
    fn moving(&self) -> bool {
        matches!(
            (self.executor, &self.state),
            (Some(Executor::Hub), BindState::Pending)
                | (Some(Executor::Device), BindState::Removing)
        )
    }

    /// The hub runs it.
    fn active(&self) -> bool {
        self.executor == Some(Executor::Hub) && self.state == BindState::Active
    }

    /// API representation: an active binding waits for no target.
    pub fn to_json(&self) -> J {
        let mut v = self.full_json();
        if self.active() {
            v["targets"] = json!([]);
        }
        v
    }

    pub(super) fn full_json(&self) -> J {
        let mut v = serde_json::to_value(self).unwrap_or_default();
        if let Some(o) = v.as_object_mut() {
            o.insert("gpd".into(), self.gpd.device_id().into());
        }
        v
    }

    fn translation(&self, endpoint: u8) -> GpTranslation {
        GpTranslation {
            gpd_command: self.trigger.command_id,
            endpoint,
            profile: self.action.profile,
            cluster: self.action.cluster,
            zcl_command: self.action.command,
            payload: self.action.payload.clone(),
        }
    }

    /// What the parser does not check. A binding that breaks these rules is
    /// neither created nor restored.
    pub fn check(&self) -> Result<(), String> {
        let ep = |e: u8| (1..=240).contains(&e);
        if self.id == 0 {
            return Err("ID 0".into());
        }
        match &self.target {
            BindTarget::Device { endpoint, .. } if !ep(*endpoint) => {
                return Err("the target's endpoint must be 1 to 240".into());
            }
            BindTarget::Group { group, .. } if !(1..=0xFFF7).contains(group) => {
                return Err("the group must be 1 to 0xFFF7".into());
            }
            BindTarget::Group { members, .. }
                if members.len() > MAX_MEMBERS || members.iter().any(|(_, e)| !ep(*e)) =>
            {
                return Err(format!(
                    "at most {MAX_MEMBERS} group members, their endpoints 1 to 240"
                ));
            }
            _ => {}
        }
        if matches!(&self.action.payload, TranslationPayload::Fixed(b) if b.len() > 8) {
            return Err("fixed payload must be ≤ 8 bytes".into());
        }
        Ok(())
    }

    fn matches(&self, cmd: u8, payload: &[u8]) -> bool {
        if self.trigger.command_id != cmd {
            return false;
        }
        match self.trigger.contact_mask {
            Some(m) => payload
                .first()
                .is_some_and(|b| b & m == self.trigger.contact_value.unwrap_or(m) & m),
            None => true,
        }
    }
}

/// Probed capabilities of a target (`gp/targets/probe`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TargetCaps {
    /// gpsFunctionality bit 11 (CT-based commissioning) and a working
    /// sink (Sink Table Request answered SUCCESS / NOT_FOUND).
    pub sink: bool,
    /// gpsFunctionality bit 18.
    pub translation_table: bool,
    /// Accepted GPD security levels (bits 13/14/15/16).
    pub security_levels: Vec<u8>,
    /// gpsMaxSinkTableEntries.
    pub max_sink_entries: Option<u8>,
    /// Raw gpsFunctionality.
    pub functionality: Option<u32>,
    /// Probe finished.
    pub probed: bool,
}

/// What a remote GP request is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteJob {
    /// `gp/targets/probe`.
    Probe,
    /// The [`GpLink`] with this ID.
    Link(u32),
    /// The [`GpInventory`] with this ID.
    Inventory(u32),
}

/// An outstanding remote GP request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteWait {
    /// What it is for. An answer to a job that ended is dropped.
    pub job: RemoteJob,
    /// Target device ID.
    pub target: String,
    /// Target NWK.
    pub nwk: u16,
    /// Sent at.
    pub sent_at: Millis,
    /// Retries so far.
    pub retries: u8,
    /// The request (for retries).
    pub req: GpRequest,
}

/// Taking a GPD off a target: ask its Sink Table, remove the pairing (the
/// target's translations of the GPD go with it), ask again. Done only when
/// the target says that it has no pairing, or that it has no sink at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpLink {
    /// ID, never used twice.
    pub id: u32,
    /// GPD.
    pub gpd: GpdId,
    /// Target device ID.
    pub device: String,
    /// Only this binding's translation: the target executes other bindings
    /// of the GPD that stay.
    pub only: Option<u32>,
    /// `gp/targets/cleanup` asked for it: a `gp/cleanup` event tells how it
    /// ended.
    pub cleanup: bool,
    /// Pairing removals sent in this attempt.
    pub rounds: u8,
    /// A request is under way.
    pub busy: bool,
    /// Next attempt.
    pub due: Millis,
}

/// `gp/targets/cleanup`: the GPDs in a target's Sink Table, read page by
/// page before anything is removed (a removal moves the entries).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpInventory {
    /// ID, never used twice.
    pub id: u32,
    /// Target device ID.
    pub device: String,
    /// Next table index.
    pub next: u16,
    /// GPDs found.
    pub found: Vec<GpdId>,
    /// Entries the radio could not read.
    pub skipped: bool,
}

/// A page of a target's Sink Table (`EVT_GP_REMOTE_SINK_TABLE`).
pub(crate) struct SinkPage {
    pub status: u8,
    pub total: u8,
    pub incomplete: bool,
    pub records: Vec<GpSinkRecord>,
}

/// What stands between a binding and a target.
enum Standing {
    /// No Green Power sink there.
    Free,
    /// It left the network: it hears no press, until it is back.
    Left,
    /// It has a sink, or may have one: ask.
    Ask,
    /// It cannot be asked now.
    Unknown(&'static str),
}

/// `gp/bindings/create` parameters.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CreateBinding {
    /// GPD device ID (`gp:…`).
    pub gpd: String,
    /// Trigger.
    pub trigger: BindTrigger,
    /// Target.
    pub target: BindTarget,
    /// Action.
    pub action: BindAction,
    /// Executor.
    #[serde(default)]
    pub executor: ExecutorChoice,
}

// Read by hand from the request's fields, as the requests themselves
// (`api::messages`): the derived `Deserialize` of these four, with the
// buffered `Content` of the untagged and the tagged one, took ~16 KB of
// flash. The rules are the derive's (`reader_tests` compares them).

/// The fields of the structure `k`: an object, or its values in `order`,
/// `least` at least (a target: an object only). Inserted one by one: a map's
/// `collect` brings its own copy of std's sort, about 8 KB.
#[inline(never)]
fn structure(m: &mut Fields, k: &str, order: &[&str], least: usize) -> Result<Fields, String> {
    match take(m, k)? {
        J::Object(o) => Ok(o),
        J::Array(a) if (least..=order.len()).contains(&a.len()) => {
            let mut o = Fields::new();
            for (name, v) in order.iter().zip(a) {
                o.insert((*name).into(), v);
            }
            Ok(o)
        }
        _ => Err(format!("{k}: expected an object")),
    }
}

/// The error `e` of a field of the structure `k` names `k` too, after the
/// derive's own words.
#[inline(never)]
fn within(e: String, k: &str) -> String {
    format!("{e} in `{k}`")
}

fn payload(p: &mut Fields) -> Result<TranslationPayload, String> {
    let mode: String = take(p, "mode")?;
    Ok(match mode.as_str() {
        "fixed" => TranslationPayload::Fixed(take(p, "bytes")?),
        _ if p.get("bytes").is_some_and(|b| !b.is_null()) => {
            return Err("only `mode` `fixed` has `bytes`".into());
        }
        "derived" => TranslationPayload::Derived,
        "copy" => TranslationPayload::Copy,
        _ => {
            return Err(format!(
                "unknown `mode` `{mode}`, expected `fixed`, `derived` or `copy`"
            ));
        }
    })
}

fn target(t: &mut Fields) -> Result<BindTarget, String> {
    // Whichever its fields fit, the device first.
    let endpoint = t
        .get("endpoint")
        .and_then(J::as_u64)
        .and_then(|e| e.try_into().ok());
    if let (Some(device), Some(endpoint)) = (t.get("device").and_then(J::as_str), endpoint) {
        return Ok(BindTarget::Device {
            device: device.into(),
            endpoint,
        });
    }
    let group = take(t, "group").map_err(|_| "a `device` and its `endpoint`, or a `group`")?;
    let members = if t.contains_key("members") {
        take(t, "members")?
    } else {
        Vec::new()
    };
    Ok(BindTarget::Group { group, members })
}

impl BindTrigger {
    /// The `trigger` of a request's fields.
    pub(crate) fn from_fields(m: &mut Fields) -> Result<Self, String> {
        const ORDER: [&str; 3] = ["command_id", "contact_mask", "contact_value"];
        let mut t = structure(m, "trigger", &ORDER, 1)?;
        Self::read(&mut t).map_err(|e| within(e, "trigger"))
    }

    fn read(t: &mut Fields) -> Result<Self, String> {
        Ok(Self {
            command_id: take(t, "command_id")?,
            contact_mask: opt(t, "contact_mask")?,
            contact_value: opt(t, "contact_value")?,
        })
    }
}

impl BindAction {
    /// The `action` of a request's fields.
    pub(crate) fn from_fields(m: &mut Fields) -> Result<Self, String> {
        const ORDER: [&str; 4] = ["profile", "cluster", "command", "payload"];
        let mut a = structure(m, "action", &ORDER, 4)?;
        Self::read(&mut a).map_err(|e| within(e, "action"))
    }

    fn read(a: &mut Fields) -> Result<Self, String> {
        Ok(Self {
            profile: if a.contains_key("profile") {
                take(a, "profile")?
            } else {
                PROFILE_HA
            },
            cluster: take(a, "cluster")?,
            command: take(a, "command")?,
            payload: {
                let mut p = structure(a, "payload", &["mode", "bytes"], 2)?;
                payload(&mut p).map_err(|e| within(e, "payload"))?
            },
        })
    }
}

impl CreateBinding {
    /// The parameters of a request.
    pub(crate) fn from_fields(m: &mut Fields) -> Result<Self, String> {
        Ok(Self {
            gpd: take(m, "gpd")?,
            trigger: BindTrigger::from_fields(m)?,
            target: {
                let mut t = structure(m, "target", &[], 1)?;
                target(&mut t).map_err(|e| within(e, "target"))?
            },
            action: BindAction::from_fields(m)?,
            executor: if m.contains_key("executor") {
                take(m, "executor")?
            } else {
                ExecutorChoice::Auto
            },
        })
    }
}

/// Routers of zigbee-rs before its #138 may have a Green Power sink and not
/// list endpoint 242. Those without one have the same names.
fn unlisted_sink(fp: &Fingerprint) -> bool {
    fp.manufacturer_name.as_deref() == Some("Zigbee-RS")
        && (fp.model_id.as_deref())
            .is_some_and(|m| m.starts_with("ESP32-") && m.ends_with("-Router"))
}

/// Why `executor: device` is refused.
pub const NOT_ON_DEVICE: &str = "a target cannot run the binding itself in this version of the hub; leave the executor out, the hub runs it";

fn level_bit(level: u8) -> u32 {
    match level {
        0 => 13,
        1 => 14,
        2 => 15,
        _ => 16,
    }
}

/// The request that takes the pairing of `gpd` off a sink, and nothing
/// else: no key, no security data. `held` as the target has it; without it
/// the groupcast pairing the hub's own sink uses.
///
/// A groupcast pairing is removed without telling the proxies (GP Pairing):
/// they send to the group for the hub's own sink and for other targets as
/// well, and would stop. A unicast one names the target alone.
fn remove_pairing(
    gpd: GpdId,
    nwk: u16,
    held: Option<&GpSinkRecord>,
    own_group: u16,
) -> PairingConfiguration {
    let mode = held.map_or(2, |r| r.communication_mode);
    let groupcast = matches!(mode, 1 | 2);
    PairingConfiguration {
        dst: nwk,
        actions: pairing_actions::REMOVE_PAIRING
            | if groupcast {
                0
            } else {
                pairing_actions::SEND_GP_PAIRING
            },
        gpd_id: gpd,
        device_id: held.map_or(0xFE, |r| r.device_id),
        communication_mode: mode,
        flags: 0,
        assigned_alias: 0xFFFF,
        groupcast_radius: 0,
        security_level: 0,
        key_type: 0,
        key: [0; 16],
        frame_counter: 0,
        groups: if mode == 2 {
            vec![(held.map_or(own_group, |r| r.group), 0xFFFF)]
        } else {
            Vec::new()
        },
        paired: 0,
        endpoints: Vec::new(),
        app_info: 0,
        manufacturer_id: 0,
        model_id: 0,
        gpd_commands: Vec::new(),
        server_clusters: Vec::new(),
        client_clusters: Vec::new(),
    }
}

/// Statuses with which a node says that it has no GP sink.
fn no_sink(status: u8) -> bool {
    [
        Status::UNSUP_COMMAND,
        Status::UNSUP_GENERAL_COMMAND,
        Status::UNSUPPORTED_CLUSTER,
    ]
    .contains(&Status(status))
}

impl<T: ZigbeeTransport> Hub<T> {
    pub(super) fn binding_event(&mut self, id: u32) {
        self.emit(HubEvent::GpBinding(id));
    }

    fn binding(&self, id: u32) -> Option<&GpBindingRecord> {
        self.gp.bindings.iter().find(|b| b.id == id)
    }

    fn binding_mut(&mut self, id: u32) -> Option<&mut GpBindingRecord> {
        self.gp.bindings.iter_mut().find(|b| b.id == id)
    }

    fn binding_json(&self, id: u32) -> J {
        self.binding(id)
            .map(GpBindingRecord::to_json)
            .unwrap_or_default()
    }

    /// Tells that `b` is gone.
    pub(super) fn binding_gone(&mut self, b: &GpBindingRecord) {
        self.emit(HubEvent::Gp {
            kind: "gp/binding".into(),
            body: json!({"id": b.id, "state": "removed"}),
        });
    }

    /// Target device endpoints of a binding.
    fn target_endpoints(target: &BindTarget) -> Vec<(String, u8)> {
        match target {
            BindTarget::Device { device, endpoint } => vec![(device.clone(), *endpoint)],
            BindTarget::Group { members, .. } => members.clone(),
        }
    }

    /// The device endpoints a command of the hub reaches: a group's
    /// members as the hub knows them, else as the binding names them. One
    /// the binding names whose device the hub does not know now (its record
    /// cannot be read, so it is out of the hub's group too) may hear the
    /// group all the same.
    fn reached(&self, target: &BindTarget) -> Vec<(String, u8)> {
        let mut l = Self::target_endpoints(target);
        let BindTarget::Group { group, .. } = target else {
            return l;
        };
        let known = self.zg.groups.iter().find(|g| g.id == *group);
        if let Some(g) = known.filter(|g| !g.members.is_empty()) {
            let is = |m: &Member, d: &str, e: u8| m.device == d && m.endpoint == e;
            l.retain(|(d, e)| {
                g.members.iter().any(|m| is(m, d, *e)) || !self.devices.contains_key(d)
            });
            for m in &g.members {
                if !l.iter().any(|(d, e)| is(m, d, *e)) {
                    l.push((m.device.clone(), m.endpoint));
                }
            }
        }
        l
    }

    /// The hub may run `b`: each device it reaches is known not to run the
    /// GPD itself, or has left the network. The one rule for every press.
    fn proven(&self, b: &GpBindingRecord) -> bool {
        let done =
            |d: &str| (b.targets.iter()).any(|t| t.device == d && t.step == TargetStep::Done);
        let left = |d: &str| self.devices.get(d).is_some_and(|d| d.left);
        self.reached(&b.target)
            .iter()
            .all(|(d, _)| done(d) || left(d))
    }

    /// Whether a press runs `b`. A target runs its own until its removal is
    /// confirmed.
    fn in_effect(&self, b: &GpBindingRecord) -> bool {
        match b.executor {
            Some(Executor::Hub) => b.state == BindState::Active && self.proven(b),
            Some(Executor::Device) => matches!(
                b.state,
                BindState::Active | BindState::Drift | BindState::Removing
            ),
            None => false,
        }
    }

    fn nwk_of(&self, device: &str) -> Option<u16> {
        self.devices.get(device).and_then(|d| d.nwk())
    }

    /// `gp/bindings/create`.
    pub fn create_binding(&mut self, req: CreateBinding, now: Millis) -> Result<J, ApiError> {
        let gpd = match self.devices.get(&req.gpd).map(|d| &d.kind) {
            Some(DeviceKind::Gp { gpd_id }) => *gpd_id,
            _ => return Err(ApiError::new("not_found", format!("no GPD {}", req.gpd))),
        };
        if req.executor == ExecutorChoice::Device {
            return Err(ApiError::new("unsupported", NOT_ON_DEVICE));
        }
        for (dev, _) in Self::target_endpoints(&req.target) {
            if self.nwk_of(&dev).is_none() {
                return Err(ApiError::new(
                    "not_found",
                    format!("no Zigbee device {dev}"),
                ));
            }
        }
        if self.gp.bindings.len() >= MAX_BINDINGS {
            return Err(ApiError::new(
                "failed",
                format!("the hub holds its limit of {MAX_BINDINGS} Green Power bindings"),
            ));
        }
        let id = self.gp.next_id.checked_add(1).ok_or_else(|| {
            ApiError::new("failed", "no binding ID is left: clear the hub's records")
        })?;
        let rec = GpBindingRecord {
            id,
            gpd,
            trigger: req.trigger,
            target: req.target,
            action: req.action,
            choice: req.executor,
            executor: Some(Executor::Hub),
            state: BindState::Pending,
            targets: Vec::new(),
            next_choice: None,
        };
        rec.check().map_err(|e| ApiError::new("invalid_value", e))?;
        self.gp.next_id = id;
        self.gp.bindings.push(rec);
        self.gp.ready = true;
        self.gp_pump(now);
        Ok(self.binding_json(id))
    }

    /// Starts a capability probe of a target (`gp/targets/probe`).
    pub fn probe_target(&mut self, device: &str, now: Millis) {
        let Some(nwk) = self.nwk_of(device) else {
            return;
        };
        if self.gp.caps.get(device).is_some_and(|c| !c.probed) {
            return; // already probing
        }
        self.gp
            .caps
            .insert(device.to_string(), TargetCaps::default());
        let tsn = self.next_zcl_tsn();
        let f = ZclFrame::command(
            FrameType::Global,
            tsn,
            crate::zcl::frame::global::READ_ATTRIBUTES,
            None,
            zf::read_attributes(&[0x0000, 0x0006]),
        );
        // The GP cluster lives on endpoint 242 with the GP profile.
        let req = ApsRequest {
            dst: ApsDst::Nwk(nwk),
            dst_ep: super::GP_ENDPOINT,
            src_ep: self.cfg.hub_endpoint,
            profile: PROFILE_GP,
            cluster: cl::GREEN_POWER,
            payload: f.encode(),
            options: TxOptions {
                ack: true,
                ..TxOptions::default()
            },
        };
        self.send_tracked(device, req, Purpose::GpProbe(nwk), tsn, false, now);
    }

    /// Probe answers (Read Attributes Response or a timeout with `recs`
    /// empty).
    pub(crate) fn gp_probe_result(&mut self, nwk: u16, recs: &[ReadRecord], now: Millis) {
        let Some(device) = self
            .devices
            .values()
            .find(|d| d.nwk() == Some(nwk))
            .map(|d| d.id.clone())
        else {
            return;
        };
        let get = |a: u16| {
            recs.iter()
                .find(|r| r.attr == a && r.status == Status::SUCCESS)
                .and_then(|r| r.value.as_ref())
                .and_then(|v| v.value.as_i64())
        };
        let func = get(0x0006).map(|v| v as u32);
        let mut caps = TargetCaps {
            functionality: func,
            max_sink_entries: get(0x0000).map(|v| v as u8),
            ..Default::default()
        };
        let f = func.unwrap_or(0);
        caps.translation_table = f & (1 << 18) != 0;
        caps.security_levels = (0..=3u8)
            .filter(|l| f & (1 << level_bit(*l)) != 0)
            .collect();
        self.gp.caps.insert(device.clone(), caps);
        if f & (1 << 11) == 0 {
            return self.probe_finished(&device, false);
        }
        // Confirm a working sink with a Sink Table Request by GPD ID.
        let req = GpRequest::RemoteSinkTableRequest {
            dst: nwk,
            index: 0xFF,
            gpd_id: GpdId::SrcId(0xFFFF_FFFE),
        };
        self.remote_send(RemoteJob::Probe, &device, nwk, req, now);
    }

    fn probe_finished(&mut self, device: &str, sink: bool) {
        let Some(c) = self.gp.caps.get_mut(device) else {
            return;
        };
        (c.sink, c.probed) = (sink, true);
        let caps = c.clone();
        self.emit(HubEvent::Gp {
            kind: "gp/target".into(),
            body: json!({"device": device, "capabilities": caps}),
        });
    }

    fn remote_send(&mut self, job: RemoteJob, target: &str, nwk: u16, req: GpRequest, now: Millis) {
        let w = RemoteWait {
            job,
            target: target.to_string(),
            nwk,
            sent_at: now,
            retries: 0,
            req: req.clone(),
        };
        // Keyed by the ZCL TSN once the NCP accepts it (`Hub::on_outcome`).
        self.control(Request::Gp(req), Then::GpRemote(Box::new(w)), None, now);
    }

    /// The request answered with `tsn`, unless another node answers.
    fn remote_take(&mut self, src_nwk: u16, tsn: u8) -> Option<RemoteWait> {
        let w = self.gp.remote.get(&tsn)?;
        if w.nwk != src_nwk && src_nwk != 0xFFFF {
            return None;
        }
        self.gp.remote.remove(&tsn)
    }

    /// What is known of `device`. Only a complete interview shows that there
    /// is no sink; a listed one is asked in any case.
    fn standing(&self, device: &str) -> Standing {
        let Some(d) = self.devices.get(device) else {
            return Standing::Unknown("not known to the hub now");
        };
        if d.left {
            return Standing::Left;
        }
        let k = d.k();
        if k.is_degraded() {
            return Standing::Unknown("its record cannot be read now");
        }
        let gp = super::GP_ENDPOINT;
        let listed = k.active_eps.contains(&gp);
        let ep = k.fp.endpoints.iter().find(|e| e.ep == gp);
        let sink = |e: &EndpointFp| is_stub(e) || e.in_clusters.contains(&cl::GREEN_POWER);
        if ep.map_or(listed, sink) {
            return Standing::Ask;
        }
        if d.interview != InterviewStep::Done || d.interview_partial || d.imported != 0 {
            return Standing::Unknown("its interview is not complete");
        }
        if !listed && unlisted_sink(&k.fp) {
            return Standing::Ask;
        }
        Standing::Free
    }

    /// Brings every binding under way forward: finds the targets still to
    /// be asked, starts the requests there is room for, puts bindings into
    /// effect whose targets are free and drops removed ones.
    pub(crate) fn gp_pump(&mut self, now: Millis) {
        // An answer that is already there comes while a request is sent: no
        // deeper than this.
        self.gp.again = true;
        if !self.gp.ready || std::mem::replace(&mut self.gp.pumping, true) {
            return;
        }
        while std::mem::take(&mut self.gp.again) {
            self.pump_once(now);
        }
        self.gp.pumping = false;
        self.gp.pump_at = now + PUMP_MS;
    }

    fn pump_once(&mut self, now: Millis) {
        // Another device in its group, or one that is back: they wait again.
        let is = |b: &&GpBindingRecord| b.moving() || (b.active() && !self.proven(b));
        let ids: Vec<u32> = self.gp.bindings.iter().filter(is).map(|b| b.id).collect();
        let mut want: Vec<(GpdId, String, Option<u32>)> = Vec::new();
        for id in ids {
            self.binding_advance(id, &mut want);
        }
        let wanted = |l: &GpLink| {
            let mut w = want.iter();
            w.any(|(g, d, o)| *g == l.gpd && *d == l.device && *o == l.only)
        };
        self.gp.links.retain(|l| l.cleanup || wanted(l));
        for (gpd, device, only) in want {
            self.link(gpd, device, only, false, now);
        }
        loop {
            let busy = self.gp.links.iter().filter(|l| l.busy).count();
            let next = self.gp.links.iter_mut().find(|l| !l.busy && l.due <= now);
            let Some(l) = next.filter(|_| busy < MAX_REMOTE) else {
                break;
            };
            (l.busy, l.rounds) = (true, 0);
            let l = l.clone();
            self.link_ask(&l, now);
        }
    }

    /// The link for this work, new or as it is under way.
    fn link(&mut self, gpd: GpdId, device: String, only: Option<u32>, cleanup: bool, now: Millis) {
        let mut l = self.gp.links.iter_mut();
        if let Some(l) = l.find(|l| l.gpd == gpd && l.device == device && l.only == only) {
            if cleanup {
                (l.cleanup, l.due) = (true, l.due.min(now));
            }
            return;
        }
        let id = self.gp.job_id();
        self.gp.links.push(GpLink {
            id,
            gpd,
            device,
            only,
            cleanup,
            rounds: 0,
            busy: false,
            due: now,
        });
    }

    /// Binding `id` with what is known of its targets now; what still has
    /// to be asked goes to `want`.
    fn binding_advance(&mut self, id: u32, want: &mut Vec<(GpdId, String, Option<u32>)>) {
        let Some(b) = self.binding(id) else { return };
        let (gpd, removing) = (b.gpd, b.state == BindState::Removing);
        let reached = if removing {
            Vec::new()
        } else {
            self.reached(&b.target)
        };
        let end = if removing {
            TargetStep::Removed
        } else {
            TargetStep::Done
        };
        let mut targets = if removing {
            b.targets.clone()
        } else {
            let mut l: Vec<TargetState> = Vec::new();
            for (device, endpoint) in reached.iter().cloned() {
                if l.iter().any(|t| t.device == device) {
                    continue;
                }
                let had = b.targets.iter().find(|t| t.device == device);
                l.push(had.cloned().unwrap_or(TargetState {
                    device,
                    endpoint,
                    step: TargetStep::CheckPairing,
                    last_verified: None,
                    error: None,
                }));
            }
            l
        };
        for t in targets.iter_mut().filter(|t| t.step != end) {
            // Bindings the target goes on executing itself.
            let others = self.gp.bindings.iter().any(|o| {
                let on_it = |x: &TargetState| x.device == t.device;
                o.id != id
                    && o.gpd == gpd
                    && o.executor == Some(Executor::Device)
                    && matches!(o.state, BindState::Active | BindState::Drift)
                    && o.targets.iter().any(on_it)
            });
            match self.standing(&t.device) {
                Standing::Left if !removing => t.error = Some(LEFT.into()),
                Standing::Free | Standing::Left => (t.step, t.error) = (end, None),
                Standing::Unknown(why) => t.error = Some(why.into()),
                Standing::Ask if others && !removing => {
                    t.error = Some(
                        "it runs other bindings of this device itself: delete those first".into(),
                    );
                }
                Standing::Ask => want.push((gpd, t.device.clone(), others.then_some(id))),
            }
        }
        let Some(b) = self.binding_mut(id) else {
            return;
        };
        let mut changed = b.targets != targets;
        b.targets = targets;
        if !removing {
            // What the group's members are is kept with the binding: one the
            // hub does not know at its next start is waited for.
            if let BindTarget::Group { members, .. } = &mut b.target {
                let mut l = reached;
                l.truncate(MAX_MEMBERS);
                changed |= *members != l;
                *members = l;
            }
            changed |= b.active();
            b.state = BindState::Pending;
        }
        let Some(b) = self.binding(id) else { return };
        let finished = match removing {
            true => b.targets.iter().all(|t| t.step == end),
            false => self.proven(b),
        };
        if !finished {
            if changed {
                self.binding_event(id);
            }
            return;
        }
        let Some(b) = self.binding_mut(id) else {
            return;
        };
        if !removing {
            b.state = BindState::Active;
            return self.binding_event(id);
        }
        match b.next_choice.take() {
            // Taken over by the hub, once the targets are free for it.
            Some(choice) => {
                (b.choice, b.executor) = (choice, Some(Executor::Hub));
                b.state = BindState::Pending;
                b.targets.clear();
                self.binding_event(id);
                // Looked at once more as the hub's (`gp_pump`).
                self.gp.again = true;
            }
            None => self.binding_drop(id),
        }
    }

    pub(super) fn binding_drop(&mut self, id: u32) {
        if let Some(i) = self.gp.bindings.iter().position(|b| b.id == id) {
            let b = self.gp.bindings.remove(i);
            self.binding_gone(&b);
        }
    }

    /// The target states of the bindings that wait for `l`.
    fn link_targets(&mut self, l: &GpLink, mut f: impl FnMut(&mut TargetState, bool)) -> Vec<u32> {
        let mut ids = Vec::new();
        for b in self.gp.bindings.iter_mut().filter(|b| b.gpd == l.gpd) {
            if !b.moving() {
                continue;
            }
            let removing = b.state == BindState::Removing;
            if l.only.is_some_and(|o| o != b.id) {
                continue;
            }
            if let Some(t) = b.targets.iter_mut().find(|t| t.device == l.device) {
                f(t, removing);
                ids.push(b.id);
            }
        }
        ids
    }

    fn link_step(&mut self, l: &GpLink, step: TargetStep, req: GpRequest, now: Millis) {
        let Some(nwk) = self.nwk_of(&l.device) else {
            return self.link_failed(l.id, "not in the network".into(), now);
        };
        self.link_targets(l, |t, _| t.step = step);
        self.remote_send(RemoteJob::Link(l.id), &l.device, nwk, req, now);
    }

    /// Asks the target whether it has the GPD, or takes off one binding's
    /// translation.
    fn link_ask(&mut self, l: &GpLink, now: Millis) {
        let dst = self.nwk_of(&l.device).unwrap_or(0xFFFF);
        let one = l.only.and_then(|id| self.binding(id)).map(|b| {
            let mine = b.targets.iter().filter(|t| t.device == l.device);
            mine.map(|t| b.translation(t.endpoint)).collect()
        });
        match one {
            Some(translations) => {
                let req = GpRequest::TranslationUpdate {
                    dst,
                    action: translation_action::REMOVE,
                    gpd_id: l.gpd,
                    translations,
                };
                self.link_step(l, TargetStep::RemoveTranslation, req, now);
            }
            None => {
                let req = GpRequest::RemoteSinkTableRequest {
                    dst,
                    index: 0xFF,
                    gpd_id: l.gpd,
                };
                self.link_step(l, TargetStep::CheckPairing, req, now);
            }
        }
    }

    /// The target confirmed that nothing of the link is left.
    fn link_done(&mut self, l: &GpLink, now: Millis) {
        self.link_targets(l, |t, removing| {
            t.step = if removing {
                TargetStep::Removed
            } else {
                TargetStep::Done
            };
            t.error = None;
        });
        self.gp.links.retain(|x| x.id != l.id);
        if l.cleanup {
            self.cleanup_event(&l.device, Some(l.gpd), None);
        }
        self.gp_pump(now);
    }

    /// The target did not answer or refused: asked again later.
    fn link_failed(&mut self, id: u32, why: String, now: Millis) {
        let Some(l) = self.gp.links.iter_mut().find(|l| l.id == id) else {
            return;
        };
        (l.busy, l.due) = (false, now + RECHECK_MS);
        let cleanup = std::mem::take(&mut l.cleanup);
        let l = l.clone();
        if cleanup {
            self.cleanup_event(&l.device, Some(l.gpd), Some(why.clone()));
        }
        for id in self.link_targets(&l, |t, _| t.error = Some(why.clone())) {
            self.binding_event(id);
        }
    }

    fn link_by_id(&self, id: u32) -> Option<GpLink> {
        self.gp.links.iter().find(|l| l.id == id).cloned()
    }

    fn cleanup_event(&mut self, device: &str, gpd: Option<GpdId>, error: Option<String>) {
        self.emit(HubEvent::Gp {
            kind: "gp/cleanup".into(),
            body: json!({"device": device, "gpd": gpd.map(|g| g.device_id()), "cleaned": error.is_none(), "error": error}),
        });
    }

    /// `gp/targets/cleanup`: reads the target's whole Sink Table and takes
    /// off the GPDs the hub knows and has no on-device binding for
    /// (bindings a hub lost or never stored). A `gp/cleanup` event tells
    /// each, and one without `gpd` that there was nothing or that the table
    /// could not be read.
    pub fn cleanup_target(&mut self, device: &str, now: Millis) {
        if self.gp.inventories.iter().any(|i| i.device == device) {
            return;
        }
        let i = GpInventory {
            id: self.gp.job_id(),
            device: device.to_string(),
            next: 0,
            found: Vec::new(),
            skipped: false,
        };
        self.gp.inventories.push(i.clone());
        self.inventory_ask(&i, now);
    }

    fn inventory_ask(&mut self, i: &GpInventory, now: Millis) {
        let Some(nwk) = self.nwk_of(&i.device) else {
            return self.inventory_end(i.id, Some("not in the network".into()), now);
        };
        let req = GpRequest::RemoteSinkTableRequest {
            dst: nwk,
            index: i.next as u8,
            gpd_id: GpdId::SrcId(0),
        };
        self.remote_send(RemoteJob::Inventory(i.id), &i.device, nwk, req, now);
    }

    fn inventory_page(&mut self, id: u32, p: &SinkPage, now: Millis) {
        let Some(i) = self.gp.inventories.iter_mut().find(|i| i.id == id) else {
            return;
        };
        if p.status != 0 {
            let end = p.status == Status::NOT_FOUND.0;
            let why = (!end).then(|| Status(p.status).name().to_string());
            return self.inventory_end(id, why, now);
        }
        for r in &p.records {
            if !i.found.contains(&r.gpd_id) {
                i.found.push(r.gpd_id);
            }
        }
        // The records before the first one the radio could not read: on
        // after that one.
        let read = p.records.len() as u16 + u16::from(p.incomplete);
        i.skipped |= p.incomplete;
        i.next += read;
        if read == 0 || i.next >= u16::from(p.total).min(0xFF) {
            return self.inventory_end(id, None, now);
        }
        let i = i.clone();
        self.inventory_ask(&i, now);
    }

    fn inventory_end(&mut self, id: u32, why: Option<String>, now: Millis) {
        let Some(at) = self.gp.inventories.iter().position(|i| i.id == id) else {
            return;
        };
        let i = self.gp.inventories.remove(at);
        let left: Vec<GpdId> = i
            .found
            .into_iter()
            .filter(|g| {
                self.devices.contains_key(&g.device_id())
                    && !self.gp.bindings.iter().any(|b| {
                        b.gpd == *g
                            && b.executor == Some(Executor::Device)
                            && b.targets.iter().any(|t| t.device == i.device)
                    })
            })
            .collect();
        let why = why.or(i
            .skipped
            .then(|| "some entries of its table could not be read".into()));
        if why.is_some() || left.is_empty() {
            self.cleanup_event(&i.device, None, why);
        }
        for gpd in left {
            self.link(gpd, i.device.clone(), None, true, now);
        }
        self.gp.ready = true;
        self.gp_pump(now);
    }

    pub(crate) fn gp_remote_status(&mut self, src_nwk: u16, tsn: u8, status: u8, now: Millis) {
        let Some(w) = self.remote_take(src_nwk, tsn) else {
            return;
        };
        let absent = status == Status::NOT_FOUND.0;
        let l = match w.job {
            RemoteJob::Probe => return self.probe_finished(&w.target, false),
            // A Default Response: no Sink Table there.
            RemoteJob::Inventory(id) => {
                let why = (!no_sink(status) && !absent).then(|| Status(status).name().to_string());
                return self.inventory_end(id, why, now);
            }
            RemoteJob::Link(id) => match self.link_by_id(id) {
                Some(l) => l,
                None => return,
            },
        };
        match w.req {
            GpRequest::RemoteSinkTableRequest { .. } if absent || no_sink(status) => {
                self.link_done(&l, now);
            }
            // Whatever it says, the table decides.
            GpRequest::PairingConfiguration(_) if status == 0 || absent => self.link_ask(&l, now),
            GpRequest::TranslationUpdate { .. } if status == 0 || absent => self.link_done(&l, now),
            _ => self.link_failed(l.id, format!("it refused: {}", Status(status).name()), now),
        }
    }

    pub(crate) fn gp_remote_sink_table(
        &mut self,
        src_nwk: u16,
        tsn: u8,
        p: &SinkPage,
        now: Millis,
    ) {
        let Some(w) = self.remote_take(src_nwk, tsn) else {
            return;
        };
        let absent = p.status == Status::NOT_FOUND.0;
        let id = match w.job {
            RemoteJob::Probe => return self.probe_finished(&w.target, p.status == 0 || absent),
            RemoteJob::Inventory(id) => return self.inventory_page(id, p, now),
            RemoteJob::Link(id) => id,
        };
        let Some(l) = self.link_by_id(id) else { return };
        if absent || (p.status == 0 && p.records.is_empty() && !p.incomplete) {
            return self.link_done(&l, now);
        }
        if p.status != 0 {
            let why = format!("it refused: {}", Status(p.status).name());
            return self.link_failed(id, why, now);
        }
        // An entry the radio could not read: the pairing the hub would have
        // made is tried, and the table asked again.
        let held = p.records.iter().find(|r| r.gpd_id == l.gpd);
        if l.rounds >= MAX_ROUNDS {
            let why = match held {
                Some(_) => "it keeps the device in its Sink Table",
                None => "its Sink Table entry could not be read",
            };
            return self.link_failed(id, why.into(), now);
        }
        if let Some(l) = self.gp.links.iter_mut().find(|l| l.id == id) {
            l.rounds += 1;
        }
        let pc = remove_pairing(l.gpd, w.nwk, held, self.cfg.gp_group);
        let req = GpRequest::PairingConfiguration(pc);
        self.link_step(&l, TargetStep::RemovePairing, req, now);
    }

    /// The request of `w` will not be answered (`why`).
    pub(crate) fn remote_lost(&mut self, w: &RemoteWait, why: &str, now: Millis) {
        match w.job {
            RemoteJob::Probe => self.probe_finished(&w.target, false),
            RemoteJob::Link(id) => self.link_failed(id, why.into(), now),
            RemoteJob::Inventory(id) => self.inventory_end(id, Some(why.into()), now),
        }
    }

    /// Remote request timeouts and links that are due (called from `tick`).
    pub(crate) fn gp_tick(&mut self, now: Millis) {
        let late: Vec<u8> = self
            .gp
            .remote
            .iter()
            .filter(|(_, w)| now.saturating_sub(w.sent_at) > REMOTE_TIMEOUT_MS)
            .map(|(k, _)| *k)
            .collect();
        for tsn in late {
            let Some(mut w) = self.gp.remote.remove(&tsn) else {
                continue;
            };
            // Its binding was deleted meanwhile.
            if matches!(w.job, RemoteJob::Link(id) if self.link_by_id(id).is_none()) {
                continue;
            }
            if w.retries < REMOTE_RETRIES {
                w.retries += 1;
                w.sent_at = now;
                let req = Request::Gp(w.req.clone());
                self.control(req, Then::GpRemote(Box::new(w)), None, now);
                continue;
            }
            self.remote_lost(&w, "it does not answer", now);
        }
        // Also what no request waits for: an interview that ended.
        let due = self.gp.links.iter().any(|l| !l.busy && l.due <= now);
        if due || (now >= self.gp.pump_at && !self.gp.bindings.is_empty()) {
            self.gp_pump(now);
        }
    }

    /// `gp/bindings/delete`.
    pub fn delete_binding(&mut self, id: u32, now: Millis) -> Result<(), ApiError> {
        let b = self
            .binding_mut(id)
            .ok_or_else(|| ApiError::new("not_found", format!("no binding {id}")))?;
        // Also one that was about to move to the hub.
        b.next_choice = None;
        if b.executor == Some(Executor::Device) && b.state != BindState::Unsupported {
            b.state = BindState::Removing;
            self.binding_event(id);
        } else {
            self.binding_drop(id);
        }
        self.gp.ready = true;
        self.gp_pump(now);
        Ok(())
    }

    /// `gp/bindings/update`: a new action or trigger, or an on-device
    /// binding moved to the hub: it is removed from its targets first, so a
    /// press never runs twice.
    pub fn update_binding(
        &mut self,
        id: u32,
        executor: Option<ExecutorChoice>,
        action: Option<BindAction>,
        trigger: Option<BindTrigger>,
        now: Millis,
    ) -> Result<J, ApiError> {
        let b = self
            .binding(id)
            .ok_or_else(|| ApiError::new("not_found", format!("no binding {id}")))?;
        let mut new = b.clone();
        new.action = action.unwrap_or(new.action);
        new.trigger = trigger.unwrap_or(new.trigger);
        new.check().map_err(|e| ApiError::new("invalid_value", e))?;
        let edited = new != *b;
        if executor == Some(ExecutorChoice::Device) && b.choice != ExecutorChoice::Device {
            return Err(ApiError::new("unsupported", NOT_ON_DEVICE));
        }
        if b.executor == Some(Executor::Device) {
            // Its targets hold the old one.
            if edited || executor.is_none_or(|e| e == ExecutorChoice::Device) {
                return Err(ApiError::new(
                    "unsupported",
                    "the target runs this binding itself and cannot be changed: move it to the hub (executor \"hub\") or delete it",
                ));
            }
            (new.state, new.next_choice) = (BindState::Removing, executor);
        } else {
            new.choice = executor
                .or(b.executor.map(|_| new.choice))
                .unwrap_or_default();
            if b.executor.is_none() {
                (new.executor, new.state) = (Some(Executor::Hub), BindState::Pending);
            }
        }
        if let Some(b) = self.binding_mut(id) {
            *b = new;
        }
        self.binding_event(id);
        self.gp.ready = true;
        self.gp_pump(now);
        Ok(self.binding_json(id))
    }

    /// `gp/bindings/verify`: targets that wait for their next attempt are
    /// asked now.
    pub fn verify_bindings(&mut self, id: Option<u32>, now: Millis) {
        let gpd = id.and_then(|i| self.binding(i)).map(|b| b.gpd);
        for l in &mut self.gp.links {
            if id.is_none() || gpd == Some(l.gpd) {
                l.due = now;
            }
        }
        self.gp_pump(now);
    }

    /// One binding, as `gp/bindings/list` has it.
    pub(crate) fn gp_binding_item(&self, id: u32) -> Option<J> {
        self.binding(id).map(GpBindingRecord::to_json)
    }

    /// The bindings `gp/bindings/list` takes: of this source, to this device.
    pub(crate) fn gp_binding_ids(&self, gpd: Option<&str>, target: Option<&str>) -> Vec<u32> {
        self.gp
            .bindings
            .iter()
            .filter(|b| gpd.is_none_or(|g| b.gpd.device_id() == g))
            .filter(|b| {
                target.is_none_or(|t| {
                    Self::target_endpoints(&b.target)
                        .iter()
                        .any(|(d, _)| d == t)
                })
            })
            .map(|b| b.id)
            .collect()
    }

    /// A target announced itself (Device_annce, rejoin) or was interviewed:
    /// it is asked now, and its proxy may have lost the pairings.
    pub(crate) fn gp_target_announced(&mut self, device: &str, now: Millis) {
        self.gp_proxy_seen(device);
        for l in self.gp.links.iter_mut().filter(|l| l.device == device) {
            l.due = now;
        }
        self.gp_pump(now);
    }

    /// A group's members changed: looked at with the next tick. A press
    /// before it runs only what [`Self::proven`] allows.
    pub(crate) fn gp_group_changed(&mut self) {
        self.gp.pump_at = 0;
    }

    /// The operator forgot `device`: nobody waits for it any more.
    pub(crate) fn gp_target_forgotten(&mut self, device: &str) {
        let mut ids = Vec::new();
        for b in &mut self.gp.bindings {
            let mut hit = false;
            if let BindTarget::Group { members, .. } = &mut b.target {
                let n = members.len();
                members.retain(|(d, _)| d != device);
                hit = n != members.len();
            }
            if b.executor == Some(Executor::Hub) {
                b.targets.retain(|t| t.device != device);
            } else if let Some(t) = b.targets.iter_mut().find(|t| t.device == device) {
                (t.step, t.error) = (TargetStep::Removed, None);
                hit = true;
            }
            let gone = b.targets.iter().all(|t| t.step == TargetStep::Removed);
            if hit
                && gone
                && b.executor == Some(Executor::Device)
                && matches!(b.state, BindState::Active | BindState::Drift)
            {
                b.state = BindState::Failed {
                    zcl_status: None,
                    reason: "the hub no longer has its target".into(),
                };
            }
            if hit {
                ids.push(b.id);
            }
        }
        self.gp.links.retain(|l| l.device != device);
        for id in ids {
            self.binding_event(id);
        }
    }

    /// Hub-side execution (13.8 b).
    pub(crate) fn gp_execute_bindings(&mut self, f: &GpFrame) {
        let list: Vec<GpBindingRecord> = self
            .gp
            .bindings
            .iter()
            .filter(|b| {
                b.gpd == f.gpd_id
                    && b.executor == Some(Executor::Hub)
                    && b.matches(f.command_id, &f.payload)
                    && self.in_effect(b)
            })
            .cloned()
            .collect();
        for b in list {
            let payload = match &b.action.payload {
                TranslationPayload::Fixed(p) => p.clone(),
                TranslationPayload::Copy => f.payload.clone(),
                TranslationPayload::Derived => {
                    zigbee_gp::translation::translate(f.command_id, &f.payload)
                        .map(|t| t.payload.to_vec())
                        .unwrap_or_default()
                }
            };
            let group = matches!(b.target, BindTarget::Group { .. });
            let tsn = self.next_zcl_tsn();
            let frame = ZclFrame {
                header: ZclHeader {
                    frame_type: FrameType::Cluster,
                    mfr: None,
                    direction: Direction::ClientToServer,
                    disable_default_response: group,
                    tsn,
                    cmd: b.action.command,
                },
                payload,
            };
            let (dst, dst_ep) = match &b.target {
                BindTarget::Device { device, endpoint } => match self.nwk_of(device) {
                    Some(n) => (ApsDst::Nwk(n), *endpoint),
                    None => continue,
                },
                BindTarget::Group { group, .. } => (ApsDst::Group(*group), 0xFF),
            };
            let req = ApsRequest {
                dst,
                dst_ep,
                src_ep: self.cfg.hub_endpoint,
                profile: b.action.profile,
                cluster: b.action.cluster,
                payload: frame.encode(),
                options: TxOptions {
                    ack: !group,
                    heard: Some(self.gp.heard.unwrap_or(Heard::now(0))),
                    ..TxOptions::default()
                },
            };
            // Now or never: it is not kept, and not sent again.
            let _ = self.transport.submit(Request::Aps(req));
        }
    }

    /// Event attributes for a GP event entity: the bindings of the frame
    /// being processed and their executor (13.8).
    pub(crate) fn gp_binding_attrs(&self, device: &str, _entity: usize) -> Option<Map<String, J>> {
        let d = self.devices.get(device)?;
        let DeviceKind::Gp { gpd_id } = d.kind else {
            return None;
        };
        let (cmd, payload) = self
            .gp_last_frame
            .as_ref()
            .filter(|(g, _, _)| *g == gpd_id)
            .map(|(_, c, p)| (*c, p.clone()))?;
        let bs: Vec<&GpBindingRecord> = self
            .gp
            .bindings
            .iter()
            .filter(|b| b.gpd == gpd_id && b.matches(cmd, &payload) && self.in_effect(b))
            .collect();
        if bs.is_empty() {
            return None;
        }
        let mut m = Map::new();
        m.insert(
            "bindings".into(),
            json!(bs.iter().map(|b| b.id).collect::<Vec<_>>()),
        );
        let ex = bs.iter().find_map(|b| b.executor).map_or("pending", |e| {
            if e == Executor::Device {
                "device"
            } else {
                "hub"
            }
        });
        m.insert("executor".into(), ex.into());
        Some(m)
    }

    /// Last verified time of an on-device target, s.
    pub fn binding_last_verified(&self, id: u32) -> Option<f64> {
        self.gp
            .bindings
            .iter()
            .find(|b| b.id == id)?
            .targets
            .iter()
            .filter_map(|t| t.last_verified)
            .max()
            .map(ts)
    }
}

/// `true` for a ZCL Read value that is a map24 functionality.
pub fn functionality_of(v: &ZclValue) -> Option<u32> {
    v.as_i64().map(|x| x as u32)
}
