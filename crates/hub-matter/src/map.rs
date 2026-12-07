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
        }
    }

    /// The order functions are laid out in: controls first.
    fn rank(&self) -> u8 {
        match self {
            Self::Light(_) => 0,
            Self::Plug => 1,
            Self::Contact | Self::Leak | Self::Occupancy => 2,
            Self::Temperature | Self::Humidity | Self::Pressure | Self::Illuminance => 3,
            Self::Battery => 4,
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
        }
    }
}

/// One function: its kind and the entity behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Func {
    pub kind: Kind,
    /// The entity's UID.
    pub uid: String,
}

/// The function of an entity, if it has one in Matter.
pub fn func_of(e: &Entity) -> Option<Func> {
    let dc = e.device_class.as_deref();
    let category = e.category.as_deref();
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
    /// The device types of the endpoint (without Bridged Node).
    pub fn device_types(&self) -> Vec<(u16, u16)> {
        let mut v: Vec<(u16, u16)> = self
            .funcs
            .iter()
            .filter_map(|f| f.kind.device_type())
            .collect();
        v.dedup();
        v
    }

    /// Its application clusters, ascending.
    pub fn clusters(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self
            .funcs
            .iter()
            .flat_map(|f| f.kind.clusters().iter().copied())
            .collect();
        v.sort_unstable();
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
}

/// Whether a device is bridged at all.
pub fn eligible(d: &Device) -> bool {
    !d.disabled && d.interview != "in_progress"
}

/// The endpoints of a device: the first holds its Bridged Node, the rest
/// are its children. Empty: nothing to bridge.
pub fn layout<'a>(entities: impl Iterator<Item = &'a Entity>) -> Vec<Group> {
    let mut funcs: Vec<Func> = entities.filter_map(func_of).collect();
    // Stable: entities come in UID order (endpoint, key).
    funcs.sort_by_key(|f| f.kind.rank());
    let mut groups: Vec<Group> = Vec::new();
    for f in funcs {
        // The battery powers the device: its first endpoint, once.
        if f.kind == Kind::Battery {
            if groups
                .iter()
                .any(|g| g.funcs.iter().any(|x| x.kind == Kind::Battery))
            {
                continue;
            }
            match groups.first_mut() {
                Some(g) => g.funcs.push(f),
                None => groups.push(Group { funcs: vec![f] }),
            }
            continue;
        }
        let free = groups.iter_mut().find(|g| {
            let have = g.clusters();
            // Two device types of one family on one endpoint confuse
            // controllers (a light and a plug): one control per endpoint.
            let control = |k: &Kind| matches!(k, Kind::Light(_) | Kind::Plug);
            let taken = f.kind.clusters().iter().any(|c| have.contains(c));
            let second_control = control(&f.kind) && g.funcs.iter().any(|x| control(&x.kind));
            !taken && !second_control
        });
        match free {
            Some(g) => g.funcs.push(f),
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
    use serde_json::json;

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
}
