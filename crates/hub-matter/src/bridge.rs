//! The bridge's state machine, without Matter types: hub API frames in
//! (`docs/device-support.md` 14), the bridged endpoints with their
//! attribute values, what changed (for subscriptions), and the hub API
//! requests of Matter's commands out. The data model (`crate::dm`) reads
//! it under a lock; the tests drive it with the real device engine.

use hub_devices::api::{MAX_JSON_DEPTH, json_nests_within};
use hub_mqtt::model::{Device, Entity, Model, Splitter, State};
use hub_vecmap::VecMap;
use log::{info, warn};
use hub_devices::json;
use serde_json::Value as J;

use crate::convert;
use crate::epmap::EpMap;
use crate::map::{self, Elec, Func, Gas, Group, Kind, cluster};

/// Attribute IDs the bridge reports changes of.
pub mod attr {
    pub const ON_OFF: u32 = 0x0000;
    pub const CURRENT_LEVEL: u32 = 0x0000;
    pub const CURRENT_X: u32 = 0x0003;
    pub const CURRENT_Y: u32 = 0x0004;
    pub const COLOR_TEMPERATURE_MIREDS: u32 = 0x0007;
    pub const COLOR_MODE: u32 = 0x0008;
    pub const ENHANCED_COLOR_MODE: u32 = 0x4001;
    pub const MEASURED_VALUE: u32 = 0x0000;
    pub const OCCUPANCY: u32 = 0x0000;
    pub const STATE_VALUE: u32 = 0x0000;
    pub const BAT_PERCENT_REMAINING: u32 = 0x000C;
    pub const BAT_CHARGE_LEVEL: u32 = 0x000E;
    pub const NODE_LABEL: u32 = 0x0005;
    pub const VENDOR_NAME: u32 = 0x0001;
    pub const PRODUCT_NAME: u32 = 0x0003;
    pub const SOFTWARE_VERSION_STRING: u32 = 0x000A;
    pub const REACHABLE: u32 = 0x0011;
    pub const PARTS_LIST: u32 = 0x0003;
    // Window Covering.
    pub const OPERATIONAL_STATUS: u32 = 0x000A;
    pub const TARGET_LIFT_100THS: u32 = 0x000B;
    pub const TARGET_TILT_100THS: u32 = 0x000C;
    pub const CURRENT_LIFT_100THS: u32 = 0x000E;
    pub const CURRENT_TILT_100THS: u32 = 0x000F;
    // Thermostat.
    pub const LOCAL_TEMPERATURE: u32 = 0x0000;
    pub const OCCUPIED_COOLING_SETPOINT: u32 = 0x0011;
    pub const OCCUPIED_HEATING_SETPOINT: u32 = 0x0012;
    pub const SYSTEM_MODE: u32 = 0x001C;
    pub const RUNNING_STATE: u32 = 0x0029;
    // Door Lock.
    pub const LOCK_STATE: u32 = 0x0000;
    // Fan Control.
    pub const FAN_MODE: u32 = 0x0000;
    pub const PERCENT_SETTING: u32 = 0x0002;
    pub const PERCENT_CURRENT: u32 = 0x0003;
    // Valve Configuration and Control.
    pub const VALVE_CURRENT_STATE: u32 = 0x0004;
    pub const VALVE_TARGET_STATE: u32 = 0x0005;
    pub const VALVE_CURRENT_LEVEL: u32 = 0x0006;
    pub const VALVE_TARGET_LEVEL: u32 = 0x0007;
    // Electrical Power / Energy Measurement.
    pub const VOLTAGE: u32 = 0x0004;
    pub const ACTIVE_CURRENT: u32 = 0x0005;
    pub const ACTIVE_POWER: u32 = 0x0008;
    pub const CUMULATIVE_ENERGY_IMPORTED: u32 = 0x0001;
    // Air Quality, Smoke CO Alarm.
    pub const AIR_QUALITY: u32 = 0x0000;
    pub const EXPRESSED_STATE: u32 = 0x0000;
    pub const SMOKE_STATE: u32 = 0x0001;
    pub const CO_STATE: u32 = 0x0002;
}

/// Matter's ColorMode values.
pub mod color_mode {
    pub const HUE_SATURATION: u8 = 0;
    pub const XY: u8 = 1;
    pub const TEMPERATURE: u8 = 2;
}

/// The attribute values of one endpoint (those its functions have).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Vals {
    pub on: Option<bool>,
    /// 1–254.
    pub level: Option<u8>,
    pub mireds: Option<u16>,
    pub x: Option<u16>,
    pub y: Option<u16>,
    pub color_mode: u8,
    /// 0.01 °C.
    pub temperature: Option<i16>,
    /// 0.01 %.
    pub humidity: Option<u16>,
    /// 10000 × log10(lx) + 1.
    pub illuminance: Option<u16>,
    /// 0.1 kPa.
    pub pressure: Option<i16>,
    pub occupied: Option<bool>,
    /// BooleanState: closed (contact) or leak.
    pub state: Option<bool>,
    /// Half percents.
    pub battery: Option<u8>,
    /// Window Covering: lift and tilt, 0.01 % closed (Matter's 0 is open).
    pub lift: Option<u16>,
    pub tilt: Option<u16>,
    /// Where a command sent the cover.
    pub lift_target: Option<u16>,
    pub tilt_target: Option<u16>,
    /// OperationalStatus: 0x05 opening, 0x0A closing (global and lift).
    pub moving: u8,
    /// Thermostat, 0.01 °C.
    pub local_temp: Option<i16>,
    pub heat_sp: Option<i16>,
    pub cool_sp: Option<i16>,
    /// The setpoints' range (0.01 °C).
    pub sp_min: Option<i16>,
    pub sp_max: Option<i16>,
    /// SystemMode.
    pub system_mode: Option<u8>,
    /// ThermostatRunningState bits.
    pub running: u16,
    /// LockState.
    pub lock: Option<u8>,
    /// FanMode, and the percentage.
    pub fan_mode: Option<u8>,
    pub fan_pct: Option<u8>,
    /// Valve: CurrentState (0 closed, 1 open, 2 transitioning), level %.
    pub valve: Option<u8>,
    pub valve_level: Option<u8>,
    /// mW, mV, mA, mWh.
    pub power: Option<i64>,
    pub voltage: Option<i64>,
    pub current: Option<i64>,
    pub energy: Option<i64>,
    /// Per gas ([`Gas::index`]): the value (`f32` bits) and its unit
    /// (Matter's MeasurementUnitEnum).
    pub gas: [Option<(u32, u8)>; 10],
    pub smoke: Option<bool>,
    pub co_alarm: Option<bool>,
}

impl Vals {
    /// The setpoint limits the thermostat advertises (its
    /// Min/MaxHeat/CoolSetpointLimit), 0.01 °C: the hub's, else Matter's
    /// defaults 5–35 °C.
    pub fn setpoint_limits(&self) -> (i16, i16) {
        (self.sp_min.unwrap_or(500), self.sp_max.unwrap_or(3500))
    }

    /// A gas concentration and its unit.
    pub fn gas(&self, g: Gas) -> Option<(f32, u8)> {
        self.gas[g.index()].map(|(b, u)| (f32::from_bits(b), u))
    }
}

/// The device facts of a bridged node (Bridged Device Basic Information).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Info {
    /// The hub's device ID (`zb:<ieee>`): UniqueID.
    pub unique_id: String,
    pub name: String,
    pub vendor: String,
    pub product: String,
    pub sw: String,
    /// The IEEE address (16 hex digits) or GP source ID.
    pub serial: String,
    pub reachable: bool,
}

/// A bridged endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ep {
    pub id: u16,
    pub device: String,
    /// The device's first endpoint (its Bridged Node); `None` on that one.
    pub parent: Option<u16>,
    /// Its child endpoints (on the first one).
    pub children: Vec<u16>,
    pub group: Group,
    pub vals: Vals,
    /// On the first endpoint.
    pub info: Option<Info>,
    /// A Generic Switch endpoint's event type (its TagList and FixedLabel
    /// name it).
    pub label: Option<String>,
}

impl Ep {
    /// Device types, Bridged Node first on the device's first endpoint.
    pub fn device_types(&self) -> Vec<(u16, u16)> {
        let mut v = Vec::new();
        if self.parent.is_none() {
            v.push(map::device_type::BRIDGED_NODE);
        }
        v.extend(self.group.device_types());
        v
    }

    /// All server clusters, ascending (Descriptor, BDBI on the first).
    pub fn clusters(&self) -> Vec<u32> {
        let mut v = self.group.clusters();
        v.push(cluster::DESCRIPTOR);
        if self.parent.is_none() {
            v.push(cluster::BRIDGED_DEVICE_BASIC_INFORMATION);
        }
        if self.label.is_some() {
            v.push(cluster::FIXED_LABEL);
        }
        map::sort_small(&mut v, |c| *c);
        v
    }

    /// The function behind `cluster`.
    pub fn func(&self, cluster: u32) -> Option<&Func> {
        self.group.func(cluster)
    }

    /// The light's abilities, if a light.
    pub fn light(&self) -> Option<map::LightCaps> {
        self.group.funcs.iter().find_map(|f| match f.kind {
            Kind::Light(c) => Some(c),
            _ => None,
        })
    }
}

/// What changed, for the data model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// An attribute value.
    Attr { ep: u16, cluster: u32, attr: u32 },
    /// A device became reachable or not (the event ReachableChanged).
    Reachable { ep: u16, reachable: bool },
    /// Endpoints came or went: the node's metadata and PartsLists.
    Structure,
    /// A button (Generic Switch) was pressed: its events.
    Press { ep: u16 },
}

/// A Matter command for a device.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cmd {
    /// On (`true`), off (`false`).
    OnOff(bool),
    Toggle,
    /// MoveToLevel; `with_on_off`: the …WithOnOff command (level 0 turns
    /// the light off; without it, a light that is off ignores it).
    Level {
        level: u8,
        transition_ds: Option<u16>,
        with_on_off: bool,
    },
    /// MoveToColorTemperature.
    ColorTemp {
        mireds: u16,
        transition_ds: Option<u16>,
    },
    /// MoveToColor.
    Xy {
        x: u16,
        y: u16,
        transition_ds: Option<u16>,
    },
    /// Window Covering: UpOrOpen, DownOrClose, StopMotion.
    CoverOpen,
    CoverClose,
    CoverStop,
    /// GoToLift/TiltPercentage, 0.01 % closed.
    CoverLift(u16),
    CoverTilt(u16),
    /// Thermostat: SystemMode written.
    SystemMode(u8),
    /// A setpoint written (0.01 °C): the hub's one target temperature.
    Setpoint {
        cool: bool,
        value: i16,
    },
    /// LockDoor (`true`), UnlockDoor.
    Lock(bool),
    /// FanMode, PercentSetting written.
    FanMode(u8),
    FanPercent(u8),
    /// Valve: Open (with a level), Close.
    Valve {
        open: bool,
        level: Option<u8>,
    },
}

impl Cmd {
    /// The cluster whose function takes the command.
    fn cluster(&self) -> u32 {
        match self {
            Self::OnOff(_)
            | Self::Toggle
            | Self::Level { .. }
            | Self::ColorTemp { .. }
            | Self::Xy { .. } => cluster::ON_OFF,
            Self::CoverOpen
            | Self::CoverClose
            | Self::CoverStop
            | Self::CoverLift(_)
            | Self::CoverTilt(_) => cluster::WINDOW_COVERING,
            Self::SystemMode(_) | Self::Setpoint { .. } => cluster::THERMOSTAT,
            Self::Lock(_) => cluster::DOOR_LOCK,
            Self::FanMode(_) | Self::FanPercent(_) => cluster::FAN_CONTROL,
            Self::Valve { .. } => cluster::VALVE,
        }
    }
}

/// Why a command was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmdError {
    /// No such endpoint or function.
    NotFound,
    /// The device is unreachable.
    Unreachable,
    /// A value the function cannot take (a mode it lacks).
    Invalid,
}

#[derive(Debug, Clone)]
enum Pending {
    Subscribe,
    Command { uid: String, command: &'static str },
}

/// Counters for `matter/status`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stats {
    pub commands: u32,
    pub command_errors: u32,
    pub reports: u32,
}

/// The bridge.
#[derive(Debug, Default)]
pub struct Bridge {
    m: Model,
    map: EpMap,
    /// Live endpoints by ID.
    eps: VecMap<u16, Ep>,
    /// Entity UID → its endpoint.
    by_uid: VecMap<String, u16>,
    /// Device ID → its endpoints (the first: its Bridged Node).
    by_dev: VecMap<String, Vec<u16>>,
    pending: Vec<(u64, Pending)>,
    api_out: Vec<String>,
    next_id: u64,
    ready: bool,
    changes: Vec<Change>,
    /// Devices whose endpoints are to be laid out again, and since when
    /// (ms) the last structural event came.
    relayout: Vec<String>,
    relayout_at: Option<u64>,
    now_ms: u64,
    pub stats: Stats,
}

/// Structural events wait this long for more (an interview's entities
/// come one by one): one new layout, not one per entity.
const SETTLE_MS: u64 = 2000;

/// The deepest API frame (or snapshot record) the bridge parses: a
/// client's value at the hub's limit inside the frame's own levels, as the
/// app thread's. The bound keeps the parser's recursion within the Matter
/// thread's stack (`tools/stack-recursion.txt`).
pub const MAX_FRAME_DEPTH: usize = MAX_JSON_DEPTH + 3;

fn parse_frame(text: &str) -> Option<J> {
    if !json_nests_within(text.as_bytes(), MAX_FRAME_DEPTH) {
        warn!("matter: API JSON nesting deeper than {MAX_FRAME_DEPTH} ignored");
        return None;
    }
    serde_json::from_slice(text.as_bytes()).ok()
}

impl Bridge {
    /// With the endpoint map as stored.
    pub fn new(map: EpMap) -> Self {
        Self {
            map,
            next_id: 1,
            ..Self::default()
        }
    }

    /// The snapshot came: endpoints are known.
    pub fn ready(&self) -> bool {
        self.ready
    }

    /// The live endpoints, by ID.
    pub fn endpoints(&self) -> &VecMap<u16, Ep> {
        &self.eps
    }

    /// An endpoint.
    pub fn ep(&self, id: u16) -> Option<&Ep> {
        self.eps.get(&id)
    }

    /// Bridged devices.
    pub fn devices(&self) -> usize {
        self.by_dev.len()
    }

    /// The endpoint map (to store when [`EpMap::dirty`]).
    pub fn map_mut(&mut self) -> &mut EpMap {
        &mut self.map
    }

    /// Hub API requests to send.
    pub fn take_api(&mut self) -> Vec<String> {
        std::mem::take(&mut self.api_out)
    }

    /// What changed since the last call.
    pub fn take_changes(&mut self) -> Vec<Change> {
        std::mem::take(&mut self.changes)
    }

    /// A new API session: the model is rebuilt from its snapshot.
    pub fn api_reset(&mut self) {
        self.ready = false;
        self.pending.clear();
        self.api_out.clear();
    }

    /// Forgets every endpoint (the Matter side was reset).
    pub fn reset_endpoints(&mut self) {
        self.map = EpMap::default();
        self.map_mut().saved();
        let ids: Vec<String> = self.by_dev.keys().cloned().collect();
        self.eps.clear();
        self.by_uid.clear();
        self.by_dev.clear();
        for id in ids {
            self.relayout_now(&id);
        }
        self.changes.push(Change::Structure);
    }

    fn request(&mut self, mut body: J, p: Pending) {
        let id = self.next_id;
        self.next_id += 1;
        body["id"] = id.into();
        self.api_out.push(body.to_string());
        self.pending.push((id, p));
    }

    /// One frame from the hub API session.
    pub fn on_api(&mut self, text: &str) {
        if text.contains("\"event\":{\"topic\":\"snapshot\"") {
            self.on_snapshot(text);
            return;
        }
        let Some(v) = parse_frame(text) else {
            return;
        };
        match v["type"].as_str() {
            Some("auth_ok") => self.request(
                json!({"type": "subscribe", "topics": ["devices", "entities", "events"]}),
                Pending::Subscribe,
            ),
            Some("auth_invalid") => warn!("matter: the hub API refused the bridge's session"),
            Some("result") => {
                let at = v["id"]
                    .as_u64()
                    .and_then(|id| self.pending.iter().position(|(i, _)| *i == id));
                if let Some(p) = at.map(|i| self.pending.swap_remove(i).1) {
                    self.on_result(p, &v);
                }
            }
            Some("event") => self.on_event(&v["event"]),
            _ => {}
        }
    }

    fn on_result(&mut self, p: Pending, v: &J) {
        if v["success"].as_bool() == Some(true) {
            return;
        }
        if let Pending::Command { uid, command } = p {
            self.stats.command_errors += 1;
            let why = v["error"]["message"]
                .as_str()
                .or(v["error"]["code"].as_str())
                .unwrap_or("failed");
            warn!("matter: {command} on {uid}: {why}");
            // The optimistic value is wrong: the last known one again.
            if let Some(ep) = self.by_uid.get(&uid).copied() {
                self.refresh_vals(ep);
            }
        }
    }

    fn on_snapshot(&mut self, text: &str) {
        let mut m = Model::default();
        // The devices come first, then the entities, then their states.
        Splitter::default().feed(text, |key, item| {
            let Some(v) = std::str::from_utf8(item).ok().and_then(parse_frame) else {
                return;
            };
            match key {
                "devices" => {
                    if let Some(d) = Device::from_record(&v) {
                        m.devices.insert(d.id.clone(), Box::new(d));
                    }
                }
                "entities" => {
                    if let Some(e) = Entity::from_record(&v) {
                        m.entities.insert(e.uid.clone(), Box::new(e));
                    }
                }
                "states" => {
                    if let Some((uid, st, _)) = State::from_msg(&v)
                        && let Some(e) = m.entities.get_mut(&uid)
                    {
                        e.st = Some(st);
                    }
                }
                _ => {}
            }
        });
        self.m = m;
        // Devices removed while the bridge was away give their endpoints up.
        let devices = &self.m.devices;
        self.map.retain(|d| devices.contains_key(d));
        let gone: Vec<String> = self
            .by_dev
            .keys()
            .filter(|d| !self.m.devices.contains_key(*d))
            .cloned()
            .collect();
        for d in gone {
            self.drop_device(&d);
        }
        let ids: Vec<String> = self.m.devices.keys().cloned().collect();
        for id in ids {
            self.relayout_now(&id);
        }
        self.relayout.clear();
        self.relayout_at = None;
        self.ready = true;
        self.changes.push(Change::Structure);
        info!(
            "matter: {} of {} devices bridged on {} endpoints",
            self.by_dev.len(),
            self.m.devices.len(),
            self.eps.len()
        );
    }

    fn on_event(&mut self, ev: &J) {
        match ev["topic"].as_str().unwrap_or("") {
            "device_added" | "device_updated" => {
                let Some(d) = Device::from_record(&ev["device"]) else {
                    return;
                };
                let id = d.id.clone();
                let old = self.m.devices.insert(id.clone(), Box::new(d.clone()));
                match old {
                    None => self.later(&id),
                    Some(o) => {
                        if map::eligible(&o) != map::eligible(&d) {
                            self.later(&id);
                        }
                        if o.available != d.available
                            || o.name != d.name
                            || o.manufacturer != d.manufacturer
                            || o.model != d.model
                            || o.sw_version != d.sw_version
                        {
                            self.refresh_info(&id);
                        }
                    }
                }
            }
            "device_removed" => {
                if let Some(id) = ev["id"].as_str() {
                    self.m.remove_device(id);
                    self.map.forget(id);
                    if self.drop_device(id) {
                        self.changes.push(Change::Structure);
                    }
                }
            }
            "entity_added" | "entity_updated" => {
                let Some(mut e) = Entity::from_record(&ev["entity"]) else {
                    return;
                };
                let dev = e.device().to_string();
                let old = self.m.entities.remove(&e.uid);
                e.st = old.as_ref().and_then(|o| o.st.clone());
                let changed = old.as_deref() != Some(&e);
                self.m.entities.insert(e.uid.clone(), Box::new(e));
                if changed {
                    self.later(&dev);
                }
            }
            "entity_removed" => {
                if let Some(uid) = ev["uid"].as_str()
                    && let Some(e) = self.m.entities.remove(uid)
                {
                    let dev = e.device().to_string();
                    self.later(&dev);
                }
            }
            "entity_event" => {
                let (Some(uid), Some(t)) = (ev["uid"].as_str(), ev["event_type"].as_str()) else {
                    return;
                };
                let Some(e) = self.m.entities.get(uid) else {
                    return;
                };
                let Some(i) = e.cap_list("event_types").iter().position(|x| x == t) else {
                    return;
                };
                let ep = self.by_dev.get(e.device()).and_then(|eps| {
                    eps.iter().copied().find(|ep| {
                        self.eps.get(ep).is_some_and(|x| {
                            x.group
                                .funcs
                                .iter()
                                .any(|f| f.uid == uid && f.kind == Kind::Button(i as u8))
                        })
                    })
                });
                if let Some(ep) = ep {
                    self.stats.reports += 1;
                    self.changes.push(Change::Press { ep });
                }
            }
            "entity_state" => {
                let Some((uid, st, _)) = State::from_msg(ev) else {
                    return;
                };
                let Some(e) = self.m.entities.get_mut(&uid) else {
                    return;
                };
                e.st = Some(st);
                if let Some(ep) = self.by_uid.get(&uid).copied() {
                    self.stats.reports += 1;
                    self.refresh_vals(ep);
                }
            }
            _ => {}
        }
    }

    /// A device's layout is due once things settle.
    fn later(&mut self, id: &str) {
        if !self.relayout.iter().any(|d| d == id) {
            self.relayout.push(id.to_string());
        }
        self.relayout_at = Some(self.now_ms);
    }

    /// The clock (ms): settled layouts are made.
    pub fn tick(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
        if self
            .relayout_at
            .is_some_and(|t| now_ms.saturating_sub(t) >= SETTLE_MS)
        {
            self.relayout_at = None;
            let mut any = false;
            for id in std::mem::take(&mut self.relayout) {
                any |= self.relayout_now(&id);
            }
            if any {
                self.changes.push(Change::Structure);
            }
        }
    }

    /// The event type of the button on endpoint group `g`, if it has one.
    fn button_label(&self, g: &Group) -> Option<String> {
        g.funcs.iter().find_map(|f| match f.kind {
            Kind::Button(i) => self
                .m
                .entities
                .get(&f.uid)
                .and_then(|e| e.cap_list("event_types").into_iter().nth(usize::from(i))),
            _ => None,
        })
    }

    /// Lays a device's endpoints out again; `true` when they changed.
    fn relayout_now(&mut self, id: &str) -> bool {
        let groups = match self.m.devices.get(id) {
            Some(d) if map::eligible(d) => map::layout(self.m.entities_of(id)),
            _ => Vec::new(),
        };
        let ids: Vec<u16> = groups
            .iter()
            .enumerate()
            .map(|(i, g)| self.map.assign(id, i, &g.sig()))
            .collect();
        if !groups.is_empty() {
            self.map.truncate(id, groups.len());
        }
        let labels: Vec<Option<String>> = groups.iter().map(|g| self.button_label(g)).collect();
        let old = self.by_dev.get(id).cloned().unwrap_or_default();
        if old == ids
            && ids
                .iter()
                .zip(groups.iter().zip(&labels))
                .all(|(e, (g, l))| {
                    self.eps
                        .get(e)
                        .is_some_and(|x| x.group == *g && x.label == *l)
                })
        {
            return false;
        }
        self.drop_device(id);
        if ids.is_empty() {
            return !old.is_empty();
        }
        let first = ids[0];
        for (i, ((ep, g), label)) in ids.iter().zip(groups).zip(labels).enumerate() {
            for f in &g.funcs {
                self.by_uid.insert(f.uid.clone(), *ep);
            }
            self.eps.insert(
                *ep,
                Ep {
                    id: *ep,
                    device: id.to_string(),
                    parent: (i > 0).then_some(first),
                    children: if i == 0 {
                        ids[1..].to_vec()
                    } else {
                        Vec::new()
                    },
                    group: g,
                    label,
                    vals: Vals::default(),
                    info: None,
                },
            );
            self.eps.get_mut(ep).unwrap().vals = self.vals_of(*ep);
        }
        self.by_dev.insert(id.to_string(), ids);
        let info = self.info_of(id);
        if let Some(e) = self.eps.get_mut(&first) {
            e.info = info;
        }
        true
    }

    /// Removes a device's endpoints; `true` when it had some.
    fn drop_device(&mut self, id: &str) -> bool {
        let Some(eps) = self.by_dev.remove(id) else {
            return false;
        };
        for ep in eps {
            if let Some(e) = self.eps.remove(&ep) {
                for f in e.group.funcs {
                    self.by_uid.remove(&f.uid);
                }
            }
        }
        true
    }

    fn info_of(&self, id: &str) -> Option<Info> {
        let d = self.m.devices.get(id)?;
        let serial = d
            .ieee
            .clone()
            .or_else(|| d.src_id.clone())
            .unwrap_or_default();
        Some(Info {
            unique_id: d.id.clone(),
            name: d.name.clone(),
            vendor: d.manufacturer.clone().unwrap_or_default(),
            product: d
                .model
                .clone()
                .or_else(|| d.model_id.clone())
                .unwrap_or_default(),
            sw: d.sw_version.clone().unwrap_or_default(),
            serial,
            reachable: d.available,
        })
    }

    fn refresh_info(&mut self, id: &str) {
        let Some(first) = self.by_dev.get(id).and_then(|v| v.first().copied()) else {
            return;
        };
        let new = self.info_of(id);
        let Some(e) = self.eps.get_mut(&first) else {
            return;
        };
        let old = std::mem::replace(&mut e.info, new.clone());
        let (Some(o), Some(n)) = (old, new) else {
            return;
        };
        let bdbi = cluster::BRIDGED_DEVICE_BASIC_INFORMATION;
        for (changed, a) in [
            (o.name != n.name, attr::NODE_LABEL),
            (o.vendor != n.vendor, attr::VENDOR_NAME),
            (o.product != n.product, attr::PRODUCT_NAME),
            (o.sw != n.sw, attr::SOFTWARE_VERSION_STRING),
            (o.reachable != n.reachable, attr::REACHABLE),
        ] {
            if changed {
                self.changes.push(Change::Attr {
                    ep: first,
                    cluster: bdbi,
                    attr: a,
                });
            }
        }
        if o.reachable != n.reachable {
            self.changes.push(Change::Reachable {
                ep: first,
                reachable: n.reachable,
            });
        }
    }

    /// The values of an endpoint from its entities' states.
    fn vals_of(&self, ep: u16) -> Vals {
        let mut v = Vals::default();
        let Some(e) = self.eps.get(&ep) else { return v };
        for f in &e.group.funcs {
            let Some(ent) = self.m.entities.get(&f.uid) else {
                continue;
            };
            // A restored state (kept over the hub's restart) counts: the
            // last known value beats none in a controller's UI.
            let Some(st) = ent.st.as_ref() else {
                continue;
            };
            let num = st.state.as_f64();
            let unit = ent.unit.as_deref();
            match f.kind {
                Kind::Light(caps) => {
                    v.on = convert::on_off(&st.state);
                    v.level = st
                        .attr("brightness")
                        .and_then(J::as_f64)
                        .map(convert::level_of_brightness);
                    v.mireds = st
                        .attr("color_temp_kelvin")
                        .and_then(J::as_f64)
                        .and_then(convert::mireds);
                    if let Some([x, y]) =
                        st.attr("xy_color").and_then(J::as_array).map(Vec::as_slice)
                    {
                        v.x = x.as_f64().map(convert::xy_u16);
                        v.y = y.as_f64().map(convert::xy_u16);
                    }
                    v.color_mode = match st.attr("color_mode").and_then(J::as_str) {
                        Some("xy") => color_mode::XY,
                        Some("hs") if caps.xy => color_mode::XY,
                        Some("color_temp") => color_mode::TEMPERATURE,
                        _ if caps.ct.is_some() => color_mode::TEMPERATURE,
                        _ if caps.xy => color_mode::XY,
                        _ => color_mode::HUE_SATURATION,
                    };
                }
                Kind::Plug => v.on = convert::on_off(&st.state),
                Kind::Temperature => {
                    v.temperature = num.and_then(|t| convert::temperature(t, unit))
                }
                Kind::Humidity => v.humidity = num.and_then(convert::humidity),
                Kind::Illuminance => v.illuminance = num.and_then(convert::illuminance),
                Kind::Pressure => v.pressure = num.and_then(|p| convert::pressure(p, unit)),
                Kind::Occupancy => v.occupied = st.state.as_bool(),
                // HA: `on` is open; Matter: `true` is contact (closed).
                Kind::Contact => v.state = st.state.as_bool().map(|open| !open),
                Kind::Leak => v.state = st.state.as_bool(),
                Kind::Battery => v.battery = num.and_then(convert::battery),
                Kind::Cover { .. } => {
                    let a = |k: &str| st.attr(k).and_then(J::as_f64);
                    v.lift = a("current_position").and_then(convert::cover_100ths);
                    v.tilt = a("current_tilt_position").and_then(convert::cover_100ths);
                    if v.lift.is_none() {
                        // Open/closed only: all or nothing.
                        v.lift = match st.state.as_str() {
                            Some("open") => Some(0),
                            Some("closed") => Some(10000),
                            _ => None,
                        };
                    }
                    v.moving = match st.state.as_str() {
                        Some("opening") => 0x05,
                        Some("closing") => 0x0A,
                        _ => 0,
                    };
                }
                Kind::Thermostat { .. } => {
                    let t = |k: &str| {
                        st.attr(k)
                            .and_then(J::as_f64)
                            .and_then(|t| convert::temperature(t, Some("°C")))
                    };
                    v.local_temp = t("current_temperature");
                    let target = t("target_temperature").or_else(|| t("temperature"));
                    v.heat_sp = target;
                    v.cool_sp = target;
                    let lim = |k: &str| {
                        ent.cap_f64(k)
                            .and_then(|t| convert::temperature(t, Some("°C")))
                    };
                    v.sp_min = lim("min_temp");
                    v.sp_max = lim("max_temp");
                    v.system_mode = st.state.as_str().and_then(convert::system_mode);
                    v.running = st
                        .attr("hvac_action")
                        .and_then(J::as_str)
                        .map_or(0, convert::running_state);
                }
                Kind::Lock => v.lock = st.state.as_str().and_then(convert::lock_state),
                Kind::Fan => {
                    let pct = st
                        .attr("percentage")
                        .and_then(J::as_f64)
                        .map(|p| p.clamp(0.0, 100.0).round() as u8);
                    let preset = st.attr("preset_mode").and_then(J::as_str);
                    let on = convert::on_off(&st.state);
                    v.fan_pct = match on {
                        Some(false) => Some(0),
                        _ => pct,
                    };
                    v.fan_mode = match (on, preset, pct) {
                        (Some(false), _, _) => Some(0),
                        (_, Some("auto" | "smart"), _) => Some(5),
                        (_, _, Some(p)) => Some(convert::fan_mode_of(p)),
                        (Some(true), _, None) => Some(4),
                        _ => None,
                    };
                }
                Kind::Valve { .. } => {
                    v.valve = match st.state.as_str() {
                        Some("open") => Some(1),
                        Some("closed") => Some(0),
                        Some("opening" | "closing") => Some(2),
                        _ => None,
                    };
                    v.valve_level = st
                        .attr("current_position")
                        .and_then(J::as_f64)
                        .map(|p| p.clamp(0.0, 100.0).round() as u8);
                }
                Kind::Electrical(m) => {
                    let x = num.and_then(|n| convert::milli(n, unit));
                    match m {
                        Elec::Power => v.power = x,
                        Elec::Voltage => v.voltage = x,
                        Elec::Current => v.current = x,
                        Elec::Energy => v.energy = x,
                    }
                }
                Kind::Concentration(g) => {
                    let u = convert::conc_unit(unit).unwrap_or(match g {
                        Gas::Pm1 | Gas::Pm25 | Gas::Pm10 => 4,
                        Gas::Radon => 7,
                        _ => 0,
                    });
                    v.gas[g.index()] = num.map(|n| ((n as f32).to_bits(), u));
                }
                Kind::Smoke => v.smoke = st.state.as_bool(),
                Kind::CoAlarm => v.co_alarm = st.state.as_bool(),
                Kind::Button(_) => {}
            }
        }
        v
    }

    /// Recomputes an endpoint's values and records what changed.
    fn refresh_vals(&mut self, ep: u16) {
        let new = self.vals_of(ep);
        self.set_vals(ep, new);
    }

    fn set_vals(&mut self, ep: u16, new: Vals) {
        let Some(e) = self.eps.get_mut(&ep) else {
            return;
        };
        let old = std::mem::replace(&mut e.vals, new.clone());
        let c = &mut self.changes;
        let mut ch = |changed: bool, cluster: u32, attr: u32| {
            if changed {
                c.push(Change::Attr { ep, cluster, attr });
            }
        };
        ch(old.on != new.on, cluster::ON_OFF, attr::ON_OFF);
        ch(
            old.level != new.level,
            cluster::LEVEL_CONTROL,
            attr::CURRENT_LEVEL,
        );
        ch(
            old.mireds != new.mireds,
            cluster::COLOR_CONTROL,
            attr::COLOR_TEMPERATURE_MIREDS,
        );
        ch(old.x != new.x, cluster::COLOR_CONTROL, attr::CURRENT_X);
        ch(old.y != new.y, cluster::COLOR_CONTROL, attr::CURRENT_Y);
        ch(
            old.color_mode != new.color_mode,
            cluster::COLOR_CONTROL,
            attr::COLOR_MODE,
        );
        ch(
            old.color_mode != new.color_mode,
            cluster::COLOR_CONTROL,
            attr::ENHANCED_COLOR_MODE,
        );
        ch(
            old.temperature != new.temperature,
            cluster::TEMPERATURE,
            attr::MEASURED_VALUE,
        );
        ch(
            old.humidity != new.humidity,
            cluster::HUMIDITY,
            attr::MEASURED_VALUE,
        );
        ch(
            old.illuminance != new.illuminance,
            cluster::ILLUMINANCE,
            attr::MEASURED_VALUE,
        );
        ch(
            old.pressure != new.pressure,
            cluster::PRESSURE,
            attr::MEASURED_VALUE,
        );
        ch(
            old.occupied != new.occupied,
            cluster::OCCUPANCY,
            attr::OCCUPANCY,
        );
        ch(
            old.state != new.state,
            cluster::BOOLEAN_STATE,
            attr::STATE_VALUE,
        );
        ch(
            old.battery != new.battery,
            cluster::POWER_SOURCE,
            attr::BAT_PERCENT_REMAINING,
        );
        ch(
            old.battery != new.battery,
            cluster::POWER_SOURCE,
            attr::BAT_CHARGE_LEVEL,
        );
        let wc = cluster::WINDOW_COVERING;
        ch(old.lift != new.lift, wc, attr::CURRENT_LIFT_100THS);
        ch(old.tilt != new.tilt, wc, attr::CURRENT_TILT_100THS);
        ch(
            old.lift_target != new.lift_target,
            wc,
            attr::TARGET_LIFT_100THS,
        );
        ch(
            old.tilt_target != new.tilt_target,
            wc,
            attr::TARGET_TILT_100THS,
        );
        ch(old.moving != new.moving, wc, attr::OPERATIONAL_STATUS);
        let th = cluster::THERMOSTAT;
        ch(
            old.local_temp != new.local_temp,
            th,
            attr::LOCAL_TEMPERATURE,
        );
        ch(
            old.heat_sp != new.heat_sp,
            th,
            attr::OCCUPIED_HEATING_SETPOINT,
        );
        ch(
            old.cool_sp != new.cool_sp,
            th,
            attr::OCCUPIED_COOLING_SETPOINT,
        );
        ch(old.system_mode != new.system_mode, th, attr::SYSTEM_MODE);
        ch(old.running != new.running, th, attr::RUNNING_STATE);
        ch(old.lock != new.lock, cluster::DOOR_LOCK, attr::LOCK_STATE);
        let fan = cluster::FAN_CONTROL;
        ch(old.fan_mode != new.fan_mode, fan, attr::FAN_MODE);
        ch(old.fan_pct != new.fan_pct, fan, attr::PERCENT_SETTING);
        ch(old.fan_pct != new.fan_pct, fan, attr::PERCENT_CURRENT);
        let va = cluster::VALVE;
        ch(old.valve != new.valve, va, attr::VALVE_CURRENT_STATE);
        ch(old.valve != new.valve, va, attr::VALVE_TARGET_STATE);
        ch(
            old.valve_level != new.valve_level,
            va,
            attr::VALVE_CURRENT_LEVEL,
        );
        ch(
            old.valve_level != new.valve_level,
            va,
            attr::VALVE_TARGET_LEVEL,
        );
        let epm = cluster::ELECTRICAL_POWER;
        ch(old.power != new.power, epm, attr::ACTIVE_POWER);
        ch(old.voltage != new.voltage, epm, attr::VOLTAGE);
        ch(old.current != new.current, epm, attr::ACTIVE_CURRENT);
        ch(
            old.energy != new.energy,
            cluster::ELECTRICAL_ENERGY,
            attr::CUMULATIVE_ENERGY_IMPORTED,
        );
        let mut aq = false;
        for g in Gas::ALL {
            if old.gas[g.index()] != new.gas[g.index()] {
                aq = true;
                ch(true, g.cluster(), attr::MEASURED_VALUE);
            }
        }
        ch(aq, cluster::AIR_QUALITY, attr::AIR_QUALITY);
        let sc = cluster::SMOKE_CO_ALARM;
        ch(old.smoke != new.smoke, sc, attr::SMOKE_STATE);
        ch(old.co_alarm != new.co_alarm, sc, attr::CO_STATE);
        ch(
            old.smoke != new.smoke || old.co_alarm != new.co_alarm,
            sc,
            attr::EXPRESSED_STATE,
        );
    }

    /// A Matter command on endpoint `ep`: the hub API request, and the
    /// value it sets at once (corrected by the device's report, or put
    /// back when the hub refuses the command).
    pub fn command(&mut self, ep: u16, cmd: Cmd) -> Result<(), CmdError> {
        let e = self.eps.get(&ep).ok_or(CmdError::NotFound)?;
        let reachable = self
            .by_dev
            .get(&e.device)
            .and_then(|v| v.first())
            .and_then(|f| self.eps.get(f))
            .and_then(|f| f.info.as_ref())
            .is_none_or(|i| i.reachable);
        if !reachable {
            return Err(CmdError::Unreachable);
        }
        let f = e.func(cmd.cluster()).ok_or(CmdError::NotFound)?;
        let uid = f.uid.clone();
        let fkind = f.kind;
        let is_light = matches!(f.kind, Kind::Light(_));
        let mut vals = e.vals.clone();
        let mut params = serde_json::Map::new();
        let t = |p: &mut serde_json::Map<String, J>, ds: Option<u16>| {
            if let Some(s) = convert::transition_s(ds) {
                p.insert("transition".into(), s.into());
            }
        };
        let command = match cmd {
            Cmd::OnOff(on) => {
                vals.on = Some(on);
                if on { "turn_on" } else { "turn_off" }
            }
            Cmd::Toggle => {
                let on = !vals.on.unwrap_or(false);
                vals.on = Some(on);
                if on { "turn_on" } else { "turn_off" }
            }
            Cmd::Level {
                level,
                transition_ds,
                with_on_off,
            } => {
                if !is_light {
                    return Err(CmdError::NotFound);
                }
                if !with_on_off && vals.on == Some(false) {
                    // Matter: a light that is off ignores MoveToLevel
                    // (without ExecuteIfOff).
                    return Ok(());
                }
                t(&mut params, transition_ds);
                if level == 0 && with_on_off {
                    vals.on = Some(false);
                    "turn_off"
                } else {
                    let level = level.clamp(1, 254);
                    vals.level = Some(level);
                    vals.on = Some(true);
                    params.insert(
                        "brightness".into(),
                        convert::brightness_of_level(level).into(),
                    );
                    "turn_on"
                }
            }
            Cmd::ColorTemp {
                mireds,
                transition_ds,
            } => {
                let ct = self
                    .eps
                    .get(&ep)
                    .and_then(Ep::light)
                    .and_then(|c| c.ct)
                    .ok_or(CmdError::NotFound)?;
                let mireds = mireds.clamp(ct.0, ct.1);
                if vals.on == Some(false) {
                    return Ok(());
                }
                t(&mut params, transition_ds);
                vals.mireds = Some(mireds);
                vals.color_mode = color_mode::TEMPERATURE;
                params.insert("color_temp_kelvin".into(), convert::kelvin(mireds).into());
                "turn_on"
            }
            Cmd::Xy {
                x,
                y,
                transition_ds,
            } => {
                if !self.eps.get(&ep).and_then(Ep::light).is_some_and(|c| c.xy) {
                    return Err(CmdError::NotFound);
                }
                if vals.on == Some(false) {
                    return Ok(());
                }
                t(&mut params, transition_ds);
                vals.x = Some(x);
                vals.y = Some(y);
                vals.color_mode = color_mode::XY;
                params.insert(
                    "xy_color".into(),
                    json!([convert::xy_f64(x), convert::xy_f64(y)]),
                );
                "turn_on"
            }
            Cmd::CoverOpen => {
                vals.lift_target = Some(0);
                "open_cover"
            }
            Cmd::CoverClose => {
                vals.lift_target = Some(10000);
                "close_cover"
            }
            Cmd::CoverStop => {
                vals.lift_target = vals.lift;
                vals.tilt_target = vals.tilt;
                "stop_cover"
            }
            Cmd::CoverLift(p) => {
                if !matches!(fkind, Kind::Cover { lift: true, .. }) {
                    return Err(CmdError::NotFound);
                }
                let p = p.min(10000);
                vals.lift_target = Some(p);
                params.insert("position".into(), convert::cover_position(p).into());
                "set_cover_position"
            }
            Cmd::CoverTilt(p) => {
                if !matches!(fkind, Kind::Cover { tilt: true, .. }) {
                    return Err(CmdError::NotFound);
                }
                let p = p.min(10000);
                vals.tilt_target = Some(p);
                params.insert("tilt_position".into(), convert::cover_position(p).into());
                "set_cover_tilt_position"
            }
            Cmd::SystemMode(m) => {
                let modes = self
                    .m
                    .entities
                    .get(&uid)
                    .map(|e| e.cap_list("hvac_modes"))
                    .unwrap_or_default();
                let hm = convert::hvac_mode(m, &modes).ok_or(CmdError::Invalid)?;
                vals.system_mode = convert::system_mode(hm);
                params.insert("hvac_mode".into(), hm.into());
                "set_hvac_mode"
            }
            Cmd::Setpoint { cool, value } => {
                // Within the limits the endpoint advertises (Matter's
                // defaults without the hub's).
                let (lo, hi) = vals.setpoint_limits();
                if !(lo..=hi).contains(&value) {
                    return Err(CmdError::Invalid);
                }
                if cool {
                    vals.cool_sp = Some(value);
                } else {
                    vals.heat_sp = Some(value);
                }
                params.insert("temperature".into(), (f64::from(value) / 100.0).into());
                "set_temperature"
            }
            Cmd::Lock(lock) => {
                if lock {
                    "lock"
                } else {
                    "unlock"
                }
            }
            Cmd::FanMode(m) => {
                vals.fan_mode = Some(m);
                match m {
                    0 => {
                        vals.fan_pct = Some(0);
                        "turn_off"
                    }
                    1..=3 => {
                        let p = [33u8, 66, 100][usize::from(m - 1)];
                        vals.fan_pct = Some(p);
                        params.insert("percentage".into(), p.into());
                        "set_percentage"
                    }
                    4 => "turn_on",
                    5 | 6 => {
                        params.insert("preset_mode".into(), "auto".into());
                        "set_preset_mode"
                    }
                    _ => return Err(CmdError::Invalid),
                }
            }
            Cmd::FanPercent(p) => {
                let p = p.min(100);
                vals.fan_pct = Some(p);
                vals.fan_mode = Some(convert::fan_mode_of(p));
                if p == 0 {
                    "turn_off"
                } else {
                    params.insert("percentage".into(), p.into());
                    "set_percentage"
                }
            }
            Cmd::Valve { open, level } => match (open, level, fkind) {
                (true, Some(l), Kind::Valve { level: true }) => {
                    let l = l.min(100);
                    vals.valve_level = Some(l);
                    params.insert("position".into(), l.into());
                    "set_valve_position"
                }
                (true, _, _) => "open_valve",
                (false, _, _) => "close_valve",
            },
        };
        self.stats.commands += 1;
        self.request(
            json!({"type": "entities/command", "uid": uid, "command": command, "params": params}),
            Pending::Command {
                uid: uid.clone(),
                command,
            },
        );
        self.set_vals(ep, vals);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
