//! Which Matter functions a hub device has, and how they are laid out on
//! the bridge's endpoints (`docs/matter-bridge.md`).
//!
//! An entity (`docs/device-support.md` 4.2) becomes a [`Func`]: a Matter
//! device type with its application clusters. A device's functions go on
//! one bridged endpoint (Bridged Node, Bridged Device Basic Information)
//! as long as their clusters differ; a function whose clusters are taken
//! already (a second relay, a second temperature) goes on a child endpoint
//! of the first, listed in its Descriptor's PartsList (a composed bridged
//! device, Matter Core 9.12).

use hub_mqtt::model::{Device, Entity, Platform};

/// Matter cluster IDs the bridge serves.
pub mod cluster {
    pub const DESCRIPTOR: u32 = 0x001D;
    pub const BRIDGED_DEVICE_BASIC_INFORMATION: u32 = 0x0039;
    pub const POWER_SOURCE: u32 = 0x002F;
    pub const ON_OFF: u32 = 0x0006;
    pub const LEVEL_CONTROL: u32 = 0x0008;
    pub const COLOR_CONTROL: u32 = 0x0300;
    pub const BOOLEAN_STATE: u32 = 0x0045;
    pub const ILLUMINANCE: u32 = 0x0400;
    pub const TEMPERATURE: u32 = 0x0402;
    pub const PRESSURE: u32 = 0x0403;
    pub const HUMIDITY: u32 = 0x0405;
    pub const OCCUPANCY: u32 = 0x0406;
    pub const SWITCH: u32 = 0x003B;
    pub const FIXED_LABEL: u32 = 0x0040;
    pub const AIR_QUALITY: u32 = 0x005B;
    pub const SMOKE_CO_ALARM: u32 = 0x005C;
    pub const VALVE: u32 = 0x0081;
    pub const ELECTRICAL_POWER: u32 = 0x0090;
    pub const ELECTRICAL_ENERGY: u32 = 0x0091;
    pub const POWER_TOPOLOGY: u32 = 0x009C;
    pub const DOOR_LOCK: u32 = 0x0101;
    pub const WINDOW_COVERING: u32 = 0x0102;
    pub const THERMOSTAT: u32 = 0x0201;
    pub const FAN_CONTROL: u32 = 0x0202;
    pub const CO: u32 = 0x040C;
    pub const CO2: u32 = 0x040D;
    pub const NO2: u32 = 0x0413;
    pub const OZONE: u32 = 0x0415;
    pub const PM25: u32 = 0x042A;
    pub const FORMALDEHYDE: u32 = 0x042B;
    pub const PM1: u32 = 0x042C;
    pub const PM10: u32 = 0x042D;
    pub const TVOC: u32 = 0x042E;
    pub const RADON: u32 = 0x042F;

    /// Clusters several functions of an endpoint share: the electrical
    /// measurements, the alarm, the air quality.
    pub fn shared(c: u32) -> bool {
        matches!(
            c,
            ELECTRICAL_POWER | POWER_TOPOLOGY | SMOKE_CO_ALARM | AIR_QUALITY
        )
    }
}

/// Matter device type IDs (Device Library) and the revisions served.
pub mod device_type {
    pub const AGGREGATOR: (u16, u16) = (0x000E, 1);
    pub const BRIDGED_NODE: (u16, u16) = (0x0013, 3);
    pub const ON_OFF_LIGHT: (u16, u16) = (0x0100, 3);
    pub const DIMMABLE_LIGHT: (u16, u16) = (0x0101, 3);
    pub const COLOR_TEMPERATURE_LIGHT: (u16, u16) = (0x010C, 4);
    pub const EXTENDED_COLOR_LIGHT: (u16, u16) = (0x010D, 4);
    pub const ON_OFF_PLUG_IN_UNIT: (u16, u16) = (0x010A, 3);
    pub const CONTACT_SENSOR: (u16, u16) = (0x0015, 2);
    pub const WATER_LEAK_DETECTOR: (u16, u16) = (0x0043, 1);
    pub const LIGHT_SENSOR: (u16, u16) = (0x0106, 3);
    pub const OCCUPANCY_SENSOR: (u16, u16) = (0x0107, 4);
    pub const TEMPERATURE_SENSOR: (u16, u16) = (0x0302, 2);
    pub const PRESSURE_SENSOR: (u16, u16) = (0x0305, 2);
    pub const HUMIDITY_SENSOR: (u16, u16) = (0x0307, 2);
    pub const GENERIC_SWITCH: (u16, u16) = (0x000F, 3);
    pub const DOOR_LOCK: (u16, u16) = (0x000A, 3);
    pub const FAN: (u16, u16) = (0x002B, 3);
    pub const AIR_QUALITY_SENSOR: (u16, u16) = (0x002C, 1);
    pub const WATER_VALVE: (u16, u16) = (0x0042, 1);
    pub const SMOKE_CO_ALARM: (u16, u16) = (0x0076, 1);
    pub const WINDOW_COVERING: (u16, u16) = (0x0202, 4);
    pub const THERMOSTAT: (u16, u16) = (0x0301, 4);
    pub const ELECTRICAL_SENSOR: (u16, u16) = (0x0510, 1);
}

/// A gas or particle concentration (Concentration Measurement clusters:
/// their IDs are ZCL's).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Gas {
    Co2,
    Co,
    No2,
    Ozone,
    Pm1,
    Pm25,
    Pm10,
    Tvoc,
    Formaldehyde,
    Radon,
}

impl Gas {
    pub const ALL: [Gas; 10] = [
        Gas::Co2,
        Gas::Co,
        Gas::No2,
        Gas::Ozone,
        Gas::Pm1,
        Gas::Pm25,
        Gas::Pm10,
        Gas::Tvoc,
        Gas::Formaldehyde,
        Gas::Radon,
    ];

    pub fn cluster(self) -> u32 {
        use cluster as c;
        match self {
            Self::Co2 => c::CO2,
            Self::Co => c::CO,
            Self::No2 => c::NO2,
            Self::Ozone => c::OZONE,
            Self::Pm1 => c::PM1,
            Self::Pm25 => c::PM25,
            Self::Pm10 => c::PM10,
            Self::Tvoc => c::TVOC,
            Self::Formaldehyde => c::FORMALDEHYDE,
            Self::Radon => c::RADON,
        }
    }

    /// Its index in [`Self::ALL`].
    pub fn index(self) -> usize {
        self as usize
    }

    pub fn of_cluster(c: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|g| g.cluster() == c)
    }

    /// The gas of an HA sensor: by device class, else by the generic
    /// tier's key (formaldehyde, radon: HA has no class for them).
    fn of(e: &Entity) -> Option<Self> {
        Some(match (e.device_class.as_deref(), e.key.as_str()) {
            (Some("carbon_dioxide"), _) => Self::Co2,
            (Some("carbon_monoxide"), _) => Self::Co,
            (Some("nitrogen_dioxide"), _) => Self::No2,
            (Some("ozone"), _) => Self::Ozone,
            (Some("pm1"), _) => Self::Pm1,
            (Some("pm25"), _) => Self::Pm25,
            (Some("pm10"), _) => Self::Pm10,
            (Some("volatile_organic_compounds" | "volatile_organic_compounds_parts"), _) => {
                Self::Tvoc
            }
            (_, "formaldehyde" | "hcho") => Self::Formaldehyde,
            (_, "radon") => Self::Radon,
            _ => return None,
        })
    }

    fn sig(self) -> &'static str {
        match self {
            Self::Co2 => "co2",
            Self::Co => "co",
            Self::No2 => "no2",
            Self::Ozone => "o3",
            Self::Pm1 => "pm1",
            Self::Pm25 => "pm25",
            Self::Pm10 => "pm10",
            Self::Tvoc => "voc",
            Self::Formaldehyde => "hcho",
            Self::Radon => "rn",
        }
    }
}

/// Electrical measurements (Electrical Power / Energy Measurement).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Elec {
    /// Active power, W.
    Power,
    Voltage,
    Current,
    /// Energy imported, total.
    Energy,
}

/// A light's abilities (from `supported_color_modes`, 4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LightCaps {
    /// Brightness (Level Control).
    pub dim: bool,
    /// Colour temperature: the physical range in mireds (warmest, coolest
    /// as max, min).
    pub ct: Option<(u16, u16)>,
    /// CIE xy colour.
    pub xy: bool,
}

/// What a function is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Light(LightCaps),
    /// A `switch` that is the device's main control (relay, plug).
    Plug,
    Temperature,
    Humidity,
    Illuminance,
    Pressure,
    Occupancy,
    /// A door/window contact (BooleanState: `true` = closed).
    Contact,
    /// A water leak (BooleanState: `true` = leak).
    Leak,
    /// The device's battery (Power Source on its first endpoint).
    Battery,
    /// A cover: lift and tilt positions it can go to.
    Cover {
        lift: bool,
        tilt: bool,
    },
    /// A thermostat: the setpoints it has.
    Thermostat {
        heat: bool,
        cool: bool,
    },
    Lock,
    Fan,
    /// A valve: whether it reports and takes a position.
    Valve {
        level: bool,
    },
    Electrical(Elec),
    Concentration(Gas),
    /// A smoke alarm (Smoke CO Alarm cluster).
    Smoke,
    /// A carbon monoxide alarm.
    CoAlarm,
    /// One event type of an `event` entity: a momentary button (Generic
    /// Switch) on an endpoint of its own; its index in `event_types`.
    Button(u8),
}

impl Kind {
    /// Matter device type (none: a cluster on the first endpoint).
    pub fn device_type(&self) -> Option<(u16, u16)> {
        use device_type as d;
        Some(match self {
            Self::Light(c) if c.xy => d::EXTENDED_COLOR_LIGHT,
            Self::Light(c) if c.ct.is_some() => d::COLOR_TEMPERATURE_LIGHT,
            Self::Light(c) if c.dim => d::DIMMABLE_LIGHT,
            Self::Light(_) => d::ON_OFF_LIGHT,
            Self::Plug => d::ON_OFF_PLUG_IN_UNIT,
            Self::Temperature => d::TEMPERATURE_SENSOR,
            Self::Humidity => d::HUMIDITY_SENSOR,
            Self::Illuminance => d::LIGHT_SENSOR,
            Self::Pressure => d::PRESSURE_SENSOR,
            Self::Occupancy => d::OCCUPANCY_SENSOR,
            Self::Contact => d::CONTACT_SENSOR,
            Self::Leak => d::WATER_LEAK_DETECTOR,
            Self::Battery => return None,
            Self::Cover { .. } => d::WINDOW_COVERING,
            Self::Thermostat { .. } => d::THERMOSTAT,
            Self::Lock => d::DOOR_LOCK,
            Self::Fan => d::FAN,
            Self::Valve { .. } => d::WATER_VALVE,
            Self::Electrical(_) => d::ELECTRICAL_SENSOR,
            Self::Concentration(_) => d::AIR_QUALITY_SENSOR,
            Self::Smoke | Self::CoAlarm => d::SMOKE_CO_ALARM,
            Self::Button(_) => d::GENERIC_SWITCH,
        })
    }

    /// Application clusters (server).
    pub fn clusters(&self) -> &'static [u32] {
        use cluster as c;
        match self {
            Self::Light(l) if l.xy || l.ct.is_some() => {
                &[c::ON_OFF, c::LEVEL_CONTROL, c::COLOR_CONTROL]
            }
            Self::Light(l) if l.dim => &[c::ON_OFF, c::LEVEL_CONTROL],
            Self::Light(_) | Self::Plug => &[c::ON_OFF],
            Self::Temperature => &[c::TEMPERATURE],
            Self::Humidity => &[c::HUMIDITY],
            Self::Illuminance => &[c::ILLUMINANCE],
            Self::Pressure => &[c::PRESSURE],
            Self::Occupancy => &[c::OCCUPANCY],
            Self::Contact | Self::Leak => &[c::BOOLEAN_STATE],
            Self::Battery => &[c::POWER_SOURCE],
            Self::Cover { .. } => &[c::WINDOW_COVERING],
            Self::Thermostat { .. } => &[c::THERMOSTAT],
            Self::Lock => &[c::DOOR_LOCK],
            Self::Fan => &[c::FAN_CONTROL],
            Self::Valve { .. } => &[c::VALVE],
            Self::Electrical(Elec::Energy) => &[c::ELECTRICAL_ENERGY, c::POWER_TOPOLOGY],
            Self::Electrical(_) => &[c::ELECTRICAL_POWER, c::POWER_TOPOLOGY],
            Self::Concentration(g) => match g {
                Gas::Co2 => &[c::AIR_QUALITY, c::CO2],
                Gas::Co => &[c::AIR_QUALITY, c::CO],
                Gas::No2 => &[c::AIR_QUALITY, c::NO2],
                Gas::Ozone => &[c::AIR_QUALITY, c::OZONE],
                Gas::Pm1 => &[c::AIR_QUALITY, c::PM1],
                Gas::Pm25 => &[c::AIR_QUALITY, c::PM25],
                Gas::Pm10 => &[c::AIR_QUALITY, c::PM10],
                Gas::Tvoc => &[c::AIR_QUALITY, c::TVOC],
                Gas::Formaldehyde => &[c::AIR_QUALITY, c::FORMALDEHYDE],
                Gas::Radon => &[c::AIR_QUALITY, c::RADON],
            },
            Self::Smoke | Self::CoAlarm => &[c::SMOKE_CO_ALARM],
            Self::Button(_) => &[c::SWITCH],
        }
    }

    /// A control: one per endpoint (two device types of one family on one
    /// endpoint confuse controllers: a light and a plug).
    fn control(&self) -> bool {
        matches!(
            self,
            Self::Light(_)
                | Self::Plug
                | Self::Cover { .. }
                | Self::Thermostat { .. }
                | Self::Lock
                | Self::Fan
                | Self::Valve { .. }
        )
    }

    /// The order functions are laid out in: controls first.
    fn rank(&self) -> u8 {
        match self {
            Self::Light(_) => 0,
            Self::Plug
            | Self::Cover { .. }
            | Self::Thermostat { .. }
            | Self::Lock
            | Self::Fan
            | Self::Valve { .. } => 1,
            Self::Contact | Self::Leak | Self::Occupancy | Self::Smoke | Self::CoAlarm => 2,
            Self::Temperature
            | Self::Humidity
            | Self::Pressure
            | Self::Illuminance
            | Self::Electrical(_)
            | Self::Concentration(_) => 3,
            Self::Button(_) => 4,
            Self::Battery => 5,
        }
    }

    /// A short stable name of the shape (the endpoint map's signature).
    fn sig(&self, out: &mut String) {
        use std::fmt::Write as _;
        match self {
            Self::Light(c) => {
                out.push('L');
                if c.dim {
                    out.push('d');
                }
                if let Some((lo, hi)) = c.ct {
                    let _ = write!(out, "c{lo}-{hi}");
                }
                if c.xy {
                    out.push('x');
                }
            }
            Self::Plug => out.push('P'),
            Self::Temperature => out.push('T'),
            Self::Humidity => out.push('H'),
            Self::Illuminance => out.push('I'),
            Self::Pressure => out.push('R'),
            Self::Occupancy => out.push('O'),
            Self::Contact => out.push('C'),
            Self::Leak => out.push('W'),
            Self::Battery => out.push('B'),
            Self::Cover { lift, tilt } => {
                out.push('V');
                if *lift {
                    out.push('l');
                }
                if *tilt {
                    out.push('t');
                }
            }
            Self::Thermostat { heat, cool } => {
                out.push('S');
                if *heat {
                    out.push('h');
                }
                if *cool {
                    out.push('c');
                }
            }
            Self::Lock => out.push('K'),
            Self::Fan => out.push('F'),
            Self::Valve { level } => {
                out.push('Q');
                if *level {
                    out.push('l');
                }
            }
            Self::Electrical(e) => out.push_str(match e {
                Elec::Power => "Ep",
                Elec::Voltage => "Ev",
                Elec::Current => "Ei",
                Elec::Energy => "Ee",
            }),
            Self::Concentration(g) => {
                out.push('G');
                out.push_str(g.sig());
            }
            Self::Smoke => out.push_str("Xs"),
            Self::CoAlarm => out.push_str("Xc"),
            Self::Button(i) => {
                let _ = write!(out, "N{i}");
            }
        }
    }
}

/// Event types of an `event` entity bridged (one Generic Switch each).
pub const MAX_BUTTONS: usize = 8;

/// The semantic tag namespace Switches (Matter 1.3 Standard Namespaces).
pub const NS_SWITCHES: u8 = 0x43;

/// A button's tag in [`NS_SWITCHES`] from the hub's event type: On, Off,
/// Toggle, Up, Down, Next, Previous, Enter, else Custom (its label then
/// tells it apart).
pub fn button_tag(event_type: &str) -> u8 {
    let t = event_type.to_ascii_lowercase();
    match t.as_str() {
        "on" => 0x00,
        "off" => 0x01,
        "toggle" => 0x02,
        "enter" | "ok" | "select" => 0x07,
        _ if t == "up" || t.ends_with("_up") => 0x03,
        _ if t == "down" || t.ends_with("_down") => 0x04,
        _ if t.contains("next") => 0x05,
        _ if t.contains("prev") => 0x06,
        _ => 0x08,
    }
}

/// A button's name from the hub's event type, at most 16 characters (a
/// FixedLabel value): `brightness_step_up` → "Step up".
pub fn button_label(event_type: &str) -> String {
    let t = event_type.strip_prefix("brightness_").unwrap_or(event_type);
    let mut out: String = t
        .chars()
        .map(|c| if c == '_' { ' ' } else { c })
        .take(16)
        .collect();
    if let Some(first) = out.chars().next() {
        let up: String = first.to_uppercase().collect();
        if up.chars().count() == 1 {
            out.replace_range(..first.len_utf8(), &up);
        }
    }
    out.trim_end().to_string()
}

/// One function: its kind and the entity behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Func {
    pub kind: Kind,
    /// The entity's UID.
    pub uid: String,
}

/// The functions of an entity in Matter (none, one; a button's `event`
/// entity one per event type: a remote's commands, not a lock's events).
pub fn funcs_of(e: &Entity) -> Vec<Func> {
    if e.platform == Platform::Event
        && matches!(e.device_class.as_deref(), Some("button" | "doorbell"))
        && e.category.is_none()
        && !e.orphaned
    {
        return (0..e.cap_list("event_types").len().min(MAX_BUTTONS))
            .map(|i| Func {
                kind: Kind::Button(i as u8),
                uid: e.uid.clone(),
            })
            .collect();
    }
    func_of(e).into_iter().collect()
}

/// The function of an entity, if it has one in Matter (an `event`
/// entity's: [`funcs_of`]).
pub fn func_of(e: &Entity) -> Option<Func> {
    let dc = e.device_class.as_deref();
    let category = e.category.as_deref();
    let numeric = e.state_class.is_some() || e.unit.is_some();
    let kind = match (e.platform, dc) {
        // The battery level is a diagnostic in HA terms, the Power Source
        // cluster in Matter's.
        (Platform::Sensor, Some("battery")) if e.unit.as_deref() == Some("%") => Kind::Battery,
        // Settings and diagnostics stay out: Matter has no place for them.
        _ if category.is_some() || e.orphaned => return None,
        (Platform::Light, _) => Kind::Light(light_caps(e)),
        (Platform::Switch, None | Some("outlet") | Some("switch")) => Kind::Plug,
        (Platform::Sensor, Some("temperature")) => Kind::Temperature,
        (Platform::Sensor, Some("humidity")) => Kind::Humidity,
        (Platform::Sensor, Some("illuminance")) => Kind::Illuminance,
        (Platform::Sensor, Some("pressure" | "atmospheric_pressure")) => Kind::Pressure,
        (Platform::BinarySensor, Some("occupancy" | "motion" | "presence")) => Kind::Occupancy,
        (Platform::BinarySensor, Some("door" | "window" | "opening" | "garage_door")) => {
            Kind::Contact
        }
        (Platform::BinarySensor, Some("moisture")) => Kind::Leak,
        (Platform::BinarySensor, Some("smoke")) => Kind::Smoke,
        (Platform::BinarySensor, Some("carbon_monoxide")) => Kind::CoAlarm,
        (Platform::Sensor, Some("power")) if numeric => Kind::Electrical(Elec::Power),
        (Platform::Sensor, Some("voltage")) if numeric => Kind::Electrical(Elec::Voltage),
        (Platform::Sensor, Some("current")) if numeric => Kind::Electrical(Elec::Current),
        (Platform::Sensor, Some("energy"))
            if e.state_class.as_deref() == Some("total_increasing") =>
        {
            Kind::Electrical(Elec::Energy)
        }
        (Platform::Sensor, _) if numeric && Gas::of(e).is_some() => {
            Kind::Concentration(Gas::of(e)?)
        }
        (Platform::Cover, _) => {
            let f = e.cap_list("supported_features");
            Kind::Cover {
                lift: f.iter().any(|x| x == "set_position"),
                tilt: f.iter().any(|x| x == "set_tilt_position"),
            }
        }
        (Platform::Climate, _) => {
            let m = e.cap_list("hvac_modes");
            let has = |x: &str| m.iter().any(|y| y == x);
            let cool = has("cool") || has("heat_cool");
            Kind::Thermostat {
                // Matter's thermostat heats or cools: one of the two.
                heat: has("heat") || has("heat_cool") || has("auto") || !cool,
                cool,
            }
        }
        (Platform::Lock, _) => Kind::Lock,
        (Platform::Fan, _) => Kind::Fan,
        (Platform::Valve, _) => Kind::Valve {
            level: e.cap("reports_position").and_then(|v| v.as_bool()) == Some(true),
        },
        _ => return None,
    };
    Some(Func {
        kind,
        uid: e.uid.clone(),
    })
}

fn light_caps(e: &Entity) -> LightCaps {
    let modes = e.cap_list("supported_color_modes");
    let has = |m: &str| modes.iter().any(|x| x == m);
    let ct = has("color_temp").then(|| {
        // Warmest (min kelvin) is the most mireds.
        let warm = e
            .cap_f64("min_color_temp_kelvin")
            .and_then(crate::convert::mireds)
            .unwrap_or(454);
        let cool = e
            .cap_f64("max_color_temp_kelvin")
            .and_then(crate::convert::mireds)
            .unwrap_or(153);
        (cool.min(warm), warm.max(cool))
    });
    let xy = has("xy") || has("hs");
    LightCaps {
        // Every mode but `onoff` has brightness (HA's colour modes).
        dim: ct.is_some() || xy || has("brightness") || has("white"),
        ct,
        xy,
    }
}

/// One endpoint of a device: its functions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub funcs: Vec<Func>,
}

impl Group {
    fn has_button(&self) -> bool {
        self.funcs.iter().any(|f| matches!(f.kind, Kind::Button(_)))
    }

    /// The device types of the endpoint (without Bridged Node).
    pub fn device_types(&self) -> Vec<(u16, u16)> {
        let mut v: Vec<(u16, u16)> = Vec::new();
        for d in self.funcs.iter().filter_map(|f| f.kind.device_type()) {
            if !v.contains(&d) {
                v.push(d);
            }
        }
        v
    }

    /// Its application clusters, ascending.
    pub fn clusters(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self
            .funcs
            .iter()
            .flat_map(|f| f.kind.clusters().iter().copied())
            .collect();
        sort_small(&mut v, |c| *c);
        v.dedup();
        v
    }

    /// The shape's signature: an endpoint keeps its ID while it holds.
    pub fn sig(&self) -> String {
        let mut s = String::new();
        for f in &self.funcs {
            if !s.is_empty() {
                s.push('+');
            }
            f.kind.sig(&mut s);
        }
        s
    }

    /// The function of `kind`'s first cluster.
    pub fn func(&self, cluster: u32) -> Option<&Func> {
        self.funcs
            .iter()
            .find(|f| f.kind.clusters().contains(&cluster))
    }

    /// The features a cluster has on this endpoint, as a small code (the
    /// data model picks its cluster metadata by it): colour (bit 0
    /// temperature, bit 1 xy), cover (bit 0 lift, bit 1 tilt), thermostat
    /// (bit 0 heat, bit 1 cool), valve (bit 0 level), alarm (bit 0 smoke,
    /// bit 1 CO); 0 for the others.
    pub fn variant(&self, cluster: u32) -> u8 {
        let mut v = 0u8;
        for f in &self.funcs {
            v |= match (cluster, f.kind) {
                (cluster::COLOR_CONTROL, Kind::Light(c)) => {
                    u8::from(c.ct.is_some()) | (u8::from(c.xy) << 1)
                }
                (cluster::WINDOW_COVERING, Kind::Cover { lift, tilt }) => {
                    u8::from(lift) | (u8::from(tilt) << 1)
                }
                (cluster::THERMOSTAT, Kind::Thermostat { heat, cool }) => {
                    u8::from(heat) | (u8::from(cool) << 1)
                }
                (cluster::VALVE, Kind::Valve { level }) => u8::from(level),
                (cluster::SMOKE_CO_ALARM, Kind::Smoke) => 1,
                (cluster::SMOKE_CO_ALARM, Kind::CoAlarm) => 2,
                _ => 0,
            };
        }
        v
    }

    /// The gases measured here.
    pub fn gases(&self) -> impl Iterator<Item = Gas> + '_ {
        self.funcs.iter().filter_map(|f| match f.kind {
            Kind::Concentration(g) => Some(g),
            _ => None,
        })
    }
}

/// Whether a device is bridged at all.
/// A stable insertion sort for the short lists here (a device's functions,
/// an endpoint's clusters): core's sorts recurse, which the Matter
/// thread's stack gate (tools/stack-check.py) would have to bound.
pub(crate) fn sort_small<T, K: Ord>(v: &mut [T], key: impl Fn(&T) -> K) {
    for i in 1..v.len() {
        let mut j = i;
        while j > 0 && key(&v[j - 1]) > key(&v[j]) {
            v.swap(j - 1, j);
            j -= 1;
        }
    }
}

pub fn eligible(d: &Device) -> bool {
    !d.disabled && d.interview != "in_progress"
}

/// An entity UID's device and endpoint (`zb:<ieee>:<ep>`).
fn source(uid: &str) -> &str {
    uid.rsplit_once(':').map_or(uid, |(s, _)| s)
}

/// The endpoints of a device: the first holds its Bridged Node, the rest
/// are its children. Empty: nothing to bridge.
pub fn layout<'a>(entities: impl Iterator<Item = &'a Entity>) -> Vec<Group> {
    let mut funcs: Vec<Func> = entities.flat_map(funcs_of).collect();
    // Stable: entities come in UID order (endpoint, key).
    sort_small(&mut funcs, |f| f.kind.rank());
    let mut groups: Vec<Group> = Vec::new();
    for f in funcs {
        // The battery powers the device: its first endpoint, once; not a
        // button's (its name would name the battery too).
        if f.kind == Kind::Battery {
            if groups
                .iter()
                .any(|g| g.funcs.iter().any(|x| x.kind == Kind::Battery))
            {
                continue;
            }
            match groups.first_mut() {
                Some(g) if !g.has_button() => g.funcs.push(f),
                _ => groups.insert(0, Group { funcs: vec![f] }),
            }
            continue;
        }
        // A button has an endpoint of its own: Home Assistant names every
        // entity of an endpoint by the button's label (FixedLabel).
        if matches!(f.kind, Kind::Button(_)) {
            groups.push(Group { funcs: vec![f] });
            continue;
        }
        let fits = |g: &Group| {
            // A cluster is taken by another function that has it, unless
            // functions of different kinds share it (power and voltage in
            // Electrical Power Measurement, smoke and CO in the alarm).
            let taken = f.kind.clusters().iter().any(|c| {
                g.funcs.iter().any(|x| {
                    x.kind.clusters().contains(c) && (!cluster::shared(*c) || x.kind == f.kind)
                })
            });
            let second_control = f.kind.control() && g.funcs.iter().any(|x| x.kind.control());
            !taken && !second_control
        };
        // A measurement stays with the control of its own Zigbee endpoint
        // (a plug's meter with the plug), else the first endpoint free.
        let own = |g: &Group| {
            g.funcs
                .iter()
                .any(|x| x.kind.control() && source(&x.uid) == source(&f.uid))
        };
        let at = groups
            .iter()
            .position(|g| !f.kind.control() && own(g) && fits(g))
            .or_else(|| groups.iter().position(fits));
        match at {
            Some(i) => groups[i].funcs.push(f),
            None => groups.push(Group { funcs: vec![f] }),
        }
    }
    // A battery alone is not a device Matter can show.
    if groups.len() == 1 && groups[0].funcs.iter().all(|f| f.kind == Kind::Battery) {
        groups.clear();
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_devices::json;

    fn ent(
        uid: &str,
        platform: &str,
        dc: Option<&str>,
        unit: Option<&str>,
        caps: serde_json::Value,
    ) -> Entity {
        let dev = uid.rsplitn(3, ':').nth(2).unwrap().to_string();
        Entity::from_record(&json!({
            "uid": uid, "device": dev, "key": uid.rsplit(':').next().unwrap(),
            "platform": platform, "device_class": dc, "unit": unit, "capabilities": caps,
        }))
        .unwrap()
    }

    #[test]
    fn a_weather_sensor_is_one_endpoint() {
        let es = [
            ent(
                "zb:1:1:battery",
                "sensor",
                Some("battery"),
                Some("%"),
                json!({}),
            ),
            ent(
                "zb:1:1:humidity",
                "sensor",
                Some("humidity"),
                Some("%"),
                json!({}),
            ),
            ent(
                "zb:1:1:temperature",
                "sensor",
                Some("temperature"),
                Some("°C"),
                json!({}),
            ),
        ];
        let g = layout(es.iter());
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].sig(), "H+T+B");
        assert_eq!(
            g[0].device_types(),
            vec![
                device_type::HUMIDITY_SENSOR,
                device_type::TEMPERATURE_SENSOR
            ]
        );
        assert_eq!(
            g[0].clusters(),
            vec![
                cluster::POWER_SOURCE,
                cluster::TEMPERATURE,
                cluster::HUMIDITY
            ]
        );
    }

    #[test]
    fn lights_by_colour_modes() {
        let ct = ent(
            "zb:2:1:light",
            "light",
            None,
            None,
            json!({"supported_color_modes": ["color_temp"], "min_color_temp_kelvin": 2202, "max_color_temp_kelvin": 4000}),
        );
        let g = layout([&ct].into_iter());
        assert_eq!(
            g[0].device_types(),
            vec![device_type::COLOR_TEMPERATURE_LIGHT]
        );
        assert_eq!(g[0].sig(), "Ldc250-454");
        let dim = ent(
            "zb:2:1:light",
            "light",
            None,
            None,
            json!({"supported_color_modes": ["brightness"]}),
        );
        assert_eq!(
            layout([&dim].into_iter())[0].clusters(),
            vec![cluster::ON_OFF, cluster::LEVEL_CONTROL]
        );
        let onoff = ent(
            "zb:2:1:light",
            "light",
            None,
            None,
            json!({"supported_color_modes": ["onoff"]}),
        );
        assert_eq!(
            layout([&onoff].into_iter())[0].device_types(),
            vec![device_type::ON_OFF_LIGHT]
        );
        let xy = ent(
            "zb:2:1:light",
            "light",
            None,
            None,
            json!({"supported_color_modes": ["xy", "color_temp"]}),
        );
        assert_eq!(
            layout([&xy].into_iter())[0].device_types(),
            vec![device_type::EXTENDED_COLOR_LIGHT]
        );
    }

    #[test]
    fn a_second_relay_is_a_child_endpoint_settings_stay_out() {
        let es = [
            ent("zb:3:1:switch", "switch", None, None, json!({})),
            ent("zb:3:2:switch", "switch", None, None, json!({})),
            ent(
                "zb:3:1:power",
                "sensor",
                Some("power"),
                Some("W"),
                json!({}),
            ),
        ];
        let mut lock = ent("zb:3:1:child_lock", "switch", None, None, json!({}));
        lock.category = Some("config".into());
        let g = layout(es.iter().chain([&lock]));
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].funcs[0].uid, "zb:3:1:switch");
        assert_eq!(g[1].funcs[0].uid, "zb:3:2:switch");
    }

    #[test]
    fn a_contact_with_battery_and_a_lone_battery() {
        let es = [
            ent(
                "zb:4:1:contact",
                "binary_sensor",
                Some("door"),
                None,
                json!({}),
            ),
            ent(
                "zb:4:1:battery",
                "sensor",
                Some("battery"),
                Some("%"),
                json!({}),
            ),
        ];
        assert_eq!(layout(es.iter())[0].sig(), "C+B");
        assert!(layout(es[1..].iter()).is_empty());
    }

    #[test]
    fn a_meter_stays_with_the_control_of_its_zigbee_endpoint() {
        let num = |uid: &str, dc: &str, unit: &str| {
            let mut e = ent(uid, "sensor", Some(dc), Some(unit), json!({}));
            e.state_class = Some("measurement".into());
            e
        };
        // A covering on endpoint 1 and a metering plug on endpoint 5.
        let es = [
            ent("zb:5:1:cover", "cover", None, None, json!({})),
            ent("zb:5:5:switch", "switch", None, None, json!({})),
            num("zb:5:5:power", "power", "W"),
            num("zb:5:5:voltage", "voltage", "V"),
            num("zb:5:1:temperature", "temperature", "°C"),
        ];
        let g = layout(es.iter());
        assert_eq!(g.len(), 2);
        let plug = g.iter().find(|x| x.sig().starts_with('P')).unwrap();
        assert_eq!(plug.sig(), "P+Ep+Ev");
        // Without a control of their own endpoint: the first free one.
        assert!(
            !g.iter()
                .find(|x| x.sig().contains('T'))
                .unwrap()
                .sig()
                .contains('E')
        );
    }

    #[test]
    fn buttons_are_tagged_and_named_from_their_event_types() {
        let t: Vec<(u8, String)> = [
            "on",
            "off",
            "toggle",
            "brightness_step_up",
            "brightness_move_down",
            "brightness_stop",
            "scene_next",
            "single_left",
            "brightness_move_to_level",
        ]
        .iter()
        .map(|e| (button_tag(e), button_label(e)))
        .collect();
        assert_eq!(
            t,
            [
                (0x00, "On".into()),
                (0x01, "Off".into()),
                (0x02, "Toggle".into()),
                (0x03, "Step up".into()),
                (0x04, "Move down".into()),
                (0x08, "Stop".into()),
                (0x05, "Scene next".into()),
                (0x08, "Single left".into()),
                (0x08, "Move to level".into()),
            ]
        );
        assert_eq!(
            button_label("a_very_long_event_type_name"),
            "A very long even"
        );
    }

    #[test]
    fn shared_clusters_merge_by_kind_buttons_split() {
        let num = |uid: &str, dc: &str, unit: &str, sc: &str| {
            let mut e = ent(uid, "sensor", Some(dc), Some(unit), json!({}));
            e.state_class = Some(sc.into());
            e
        };
        let es = [
            ent("zb:5:1:switch", "switch", None, None, json!({})),
            num("zb:5:1:power", "power", "W", "measurement"),
            num("zb:5:1:voltage", "voltage", "V", "measurement"),
            num("zb:5:1:energy", "energy", "kWh", "total_increasing"),
            num("zb:5:2:power", "power", "W", "measurement"),
        ];
        let g = layout(es.iter());
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].sig(), "P+Ep+Ev+Ee");
        assert_eq!(
            g[0].device_types(),
            vec![
                device_type::ON_OFF_PLUG_IN_UNIT,
                device_type::ELECTRICAL_SENSOR
            ]
        );
        assert_eq!(g[1].sig(), "Ep");
        let alarm = [
            ent(
                "zb:6:1:smoke",
                "binary_sensor",
                Some("smoke"),
                None,
                json!({}),
            ),
            ent(
                "zb:6:1:co",
                "binary_sensor",
                Some("carbon_monoxide"),
                None,
                json!({}),
            ),
        ];
        let g = layout(alarm.iter());
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].variant(cluster::SMOKE_CO_ALARM), 3);
        let remote = ent(
            "zb:7:1:action",
            "event",
            Some("button"),
            None,
            json!({"event_types": ["on", "off", "toggle"]}),
        );
        let g = layout([&remote].into_iter());
        assert_eq!(g.len(), 3);
        // Each button on an endpoint of its own, after the device's other
        // functions; the battery on the first endpoint that is no button.
        let battery = ent(
            "zb:7:1:battery",
            "sensor",
            Some("battery"),
            Some("%"),
            json!({}),
        );
        let sigs = |g: Vec<Group>| g.iter().map(|g| g.sig()).collect::<Vec<_>>();
        assert_eq!(
            sigs(layout([&remote, &battery].into_iter())),
            ["B", "N0", "N1", "N2"]
        );
        assert_eq!(
            sigs(layout([&remote, &battery, &alarm[0]].into_iter())),
            ["Xs+B", "N0", "N1", "N2"]
        );
        // A lock's events are no buttons.
        let le = ent(
            "zb:7:1:lock_event",
            "event",
            None,
            None,
            json!({"event_types": ["lock", "unlock"]}),
        );
        assert!(layout([&le].into_iter()).is_empty());
        assert!(
            g.iter()
                .all(|x| x.device_types() == vec![device_type::GENERIC_SWITCH])
        );
        // A climate with heating and cooling, a cover that only opens and closes.
        let th = ent(
            "zb:8:1:thermostat",
            "climate",
            None,
            None,
            json!({"hvac_modes": ["off", "heat", "cool"]}),
        );
        assert_eq!(layout([&th].into_iter())[0].variant(cluster::THERMOSTAT), 3);
        let cv = ent(
            "zb:9:1:cover",
            "cover",
            None,
            None,
            json!({"supported_features": ["open", "close", "stop"]}),
        );
        assert_eq!(
            layout([&cv].into_iter())[0].variant(cluster::WINDOW_COVERING),
            0
        );
    }
}
