//! The bridge's copy of the hub's devices, entities and states, built from
//! the WebSocket JSON API records (device-support 4.1, 4.2, 4.5): only the
//! fields the Zigbee2MQTT mapping needs, so a large network costs little
//! RAM. The subscription snapshot is split into its records without parsing
//! it as one JSON tree ([`Splitter`]).

use hub_vecmap::VecMap;
use serde_json::{Map, Value as J};

/// HA platform of an entity (4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Platform {
    Sensor,
    BinarySensor,
    Number,
    Select,
    Switch,
    Button,
    Text,
    Light,
    Cover,
    Climate,
    Lock,
    Fan,
    Event,
    Siren,
    Valve,
    Other,
}

impl Platform {
    /// From the record's `platform`.
    pub fn parse(s: &str) -> Self {
        match s {
            "sensor" => Self::Sensor,
            "binary_sensor" => Self::BinarySensor,
            "number" => Self::Number,
            "select" => Self::Select,
            "switch" => Self::Switch,
            "button" => Self::Button,
            "text" => Self::Text,
            "light" => Self::Light,
            "cover" => Self::Cover,
            "climate" => Self::Climate,
            "lock" => Self::Lock,
            "fan" => Self::Fan,
            "event" => Self::Event,
            "siren" => Self::Siren,
            "valve" => Self::Valve,
            _ => Self::Other,
        }
    }
}

fn s(v: &J, k: &str) -> Option<String> {
    v.get(k).and_then(J::as_str).map(str::to_string)
}

/// A device (4.1).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Device {
    /// `zb:<ieee>` or `gp:…`.
    pub id: String,
    /// 16 hex digits (Zigbee).
    pub ieee: Option<String>,
    /// 8 hex digits (Green Power).
    pub src_id: Option<String>,
    /// NWK address.
    pub nwk: Option<u16>,
    /// User name, else model.
    pub name: String,
    /// Manufacturer (definition vendor or Basic).
    pub manufacturer: Option<String>,
    /// Model (definition model or Basic).
    pub model: Option<String>,
    /// Basic model identifier.
    pub model_id: Option<String>,
    /// The resolved definition's model.
    pub definition_model: Option<String>,
    /// Basic SW build ID.
    pub sw_version: Option<String>,
    /// `mains`, `battery`, `energy_harvesting`.
    pub power: String,
    /// Available.
    pub available: bool,
    /// Last LQI.
    pub lqi: Option<u8>,
    /// `complete`, `partial`, `in_progress`.
    pub interview: String,
    /// Disabled by the user.
    pub disabled: bool,
    /// A definition beyond the generic tier resolved.
    pub has_definition: bool,
}

impl Device {
    /// From a device record.
    pub fn from_record(v: &J) -> Option<Self> {
        let layers = v.get("definition").and_then(J::as_array);
        Some(Self {
            id: s(v, "id")?,
            ieee: s(v, "ieee"),
            src_id: s(v, "src_id"),
            nwk: v.get("nwk").and_then(J::as_u64).map(|n| n as u16),
            name: s(v, "name").unwrap_or_default(),
            manufacturer: s(v, "manufacturer"),
            model: s(v, "model"),
            model_id: s(v, "model_id"),
            definition_model: s(v, "definition_model"),
            sw_version: s(v, "sw_version"),
            power: s(v, "power").unwrap_or_else(|| "mains".into()),
            available: v.get("available").and_then(J::as_bool).unwrap_or(true),
            lqi: v.get("lqi").and_then(J::as_u64).map(|n| n.min(255) as u8),
            interview: s(v, "interview").unwrap_or_else(|| "complete".into()),
            disabled: v.get("disabled").and_then(J::as_bool).unwrap_or(false),
            has_definition: layers.is_some_and(|l| {
                l.iter().any(|x| {
                    x.get("source")
                        .and_then(J::as_str)
                        .is_some_and(|s| s != "generic")
                })
            }),
        })
    }

    /// `0x` + 16 hex digits: the IEEE, or the GP source ID in the low
    /// 32 bits (as Zigbee2MQTT shows Green Power devices).
    pub fn ieee_address(&self) -> String {
        match (&self.ieee, &self.src_id) {
            (Some(i), _) => format!("0x{i}"),
            (None, Some(s)) => format!("0x00000000{s:0>8}"),
            _ => format!("0x{}", self.id.replace([':', '/'], "")),
        }
    }

    /// Green Power device.
    pub fn is_gp(&self) -> bool {
        self.id.starts_with("gp:")
    }

    /// Battery or energy harvesting.
    pub fn sleepy(&self) -> bool {
        self.power != "mains"
    }
}

/// An entity (4.2).
#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    /// `<device>:<ep>:<key>`.
    pub uid: String,
    /// Endpoint.
    pub ep: u8,
    /// Key.
    pub key: String,
    /// Platform.
    pub platform: Platform,
    /// HA device class.
    pub device_class: Option<String>,
    /// HA unit.
    pub unit: Option<String>,
    /// HA state class.
    pub state_class: Option<String>,
    /// `config`, `diagnostic`.
    pub category: Option<String>,
    /// Enabled by default.
    pub enabled_default: bool,
    /// Display name (`None`: derived).
    pub name: Option<String>,
    /// Platform capabilities (options, limits, modes …) as JSON text: read
    /// only for exposes and discovery, and a map node per entity costs
    /// more than the text.
    caps: Option<Box<str>>,
    /// Orphaned (no binding any more).
    pub orphaned: bool,
    /// The last state.
    pub st: Option<State>,
}

impl Entity {
    /// From an entity record (its `uid` must start with its `device`).
    pub fn from_record(v: &J) -> Option<Self> {
        let dev = v.get("device").and_then(J::as_str)?;
        Some(Self {
            uid: s(v, "uid").filter(|u| u.starts_with(dev))?,
            ep: v.get("endpoint").and_then(J::as_u64).unwrap_or(1) as u8,
            key: s(v, "key")?,
            platform: Platform::parse(v.get("platform").and_then(J::as_str).unwrap_or("")),
            device_class: s(v, "device_class"),
            unit: s(v, "unit"),
            state_class: s(v, "state_class"),
            category: s(v, "category"),
            enabled_default: v
                .get("enabled_default")
                .and_then(J::as_bool)
                .unwrap_or(true),
            name: s(v, "name"),
            caps: v
                .get("capabilities")
                .filter(|c| c.as_object().is_some_and(|o| !o.is_empty()))
                .map(|c| c.to_string().into_boxed_str()),
            orphaned: v.get("orphaned").and_then(J::as_bool).unwrap_or(false),
            st: None,
        })
    }

    /// The device ID (the UID without `:<ep>:<key>`).
    pub fn device(&self) -> &str {
        let mut it = self.uid.rsplitn(3, ':');
        let _ = (it.next(), it.next());
        it.next().unwrap_or("")
    }

    /// A capability.
    pub fn cap(&self, k: &str) -> Option<J> {
        let mut m: Map<String, J> =
            serde_json::from_slice(self.caps.as_deref()?.as_bytes()).ok()?;
        m.remove(k)
    }

    /// A capability as a list of strings.
    pub fn cap_list(&self, k: &str) -> Vec<String> {
        match self.cap(k) {
            Some(J::Array(a)) => a
                .into_iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// A numeric capability.
    pub fn cap_f64(&self, k: &str) -> Option<f64> {
        self.cap(k).and_then(|v| v.as_f64())
    }
}

/// An entity's state (4.5): HA state and attributes (a few pairs at most:
/// a list costs less than a map).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// State.
    pub state: J,
    /// Attributes.
    pub attrs: Vec<(String, J)>,
}

impl State {
    /// From a state message; `None` without `uid`.
    pub fn from_msg(v: &J) -> Option<(String, Self, Option<bool>)> {
        let uid = s(v, "uid")?;
        let attrs = match v.get("attributes") {
            Some(J::Object(o)) => o.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            _ => Vec::new(),
        };
        let st = Self {
            state: v.get("state").cloned().unwrap_or(J::Null),
            attrs,
        };
        Some((uid, st, v.get("available").and_then(J::as_bool)))
    }

    /// An attribute.
    pub fn attr(&self, k: &str) -> Option<&J> {
        self.attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v)
    }
}

/// Devices, entities and states.
#[derive(Debug, Default)]
pub struct Model {
    /// Devices by ID (boxed: inserts move the later entries).
    pub devices: VecMap<String, Box<Device>>,
    /// Entities by UID, with their states.
    pub entities: VecMap<String, Box<Entity>>,
}

impl Model {
    /// The entities of a device, in UID order.
    pub fn entities_of<'a>(&'a self, dev: &'a str) -> impl Iterator<Item = &'a Entity> + 'a {
        let from = format!("{dev}:");
        self.entities
            .range(from.clone()..)
            .take_while(move |(k, _)| k.starts_with(&from))
            .map(|(_, e)| &**e)
            .filter(move |e| e.device() == dev)
    }

    /// Removes the entities of `dev` other than `uids`.
    pub fn keep_entities(&mut self, dev: &str, uids: &[String]) {
        let gone: Vec<String> = self
            .entities_of(dev)
            .filter(|e| !uids.contains(&e.uid))
            .map(|e| e.uid.clone())
            .collect();
        for u in gone {
            self.entities.remove(&u);
        }
    }

    /// Removes a device and its entities and states.
    pub fn remove_device(&mut self, id: &str) -> Option<Box<Device>> {
        let uids: Vec<String> = self.entities_of(id).map(|e| e.uid.clone()).collect();
        for u in uids {
            self.entities.remove(&u);
        }
        self.devices.remove(id)
    }
}

/// Splits the text of a snapshot event, given in pieces, into the elements
/// of its lists and its other fields without building a tree: no more than
/// one of them is held.
#[derive(Debug, Default)]
pub struct Splitter {
    depth: usize,
    in_str: bool,
    escaped: bool,
    /// The field whose value is being read.
    key: Option<String>,
    /// Its value is a list, given element by element.
    list: bool,
    /// The text of the key, element or value read so far.
    text: Vec<u8>,
}

/// The fields of `{"type":"event",…,"event":{…}}` that are split.
const FIELDS: usize = 2;

impl Splitter {
    /// Reads on; `each` gets the field's name and the text of one element
    /// of its list, or of its value if that is no list.
    pub fn feed(&mut self, piece: &str, mut each: impl FnMut(&str, &[u8])) {
        for &c in piece.as_bytes() {
            if self.in_str {
                match c {
                    _ if self.escaped => self.escaped = false,
                    b'\\' => self.escaped = true,
                    b'"' => self.in_str = false,
                    _ => {}
                }
                self.keep(c);
                continue;
            }
            // Between the elements of the list, or the fields.
            let between = self.depth == FIELDS + usize::from(self.list);
            match c {
                b'"' => {
                    self.in_str = true;
                    self.keep(c);
                }
                b' ' | b'\t' | b'\r' | b'\n' => {}
                b':' if between && self.key.is_none() => {
                    let key = self.text.strip_prefix(b"\"").unwrap_or_default();
                    let key = key.strip_suffix(b"\"").unwrap_or_default();
                    self.key = Some(String::from_utf8_lossy(key).into_owned());
                    self.text.clear();
                }
                b'[' if between && !self.list && self.text.is_empty() => {
                    self.list = true;
                    self.depth += 1;
                }
                b',' | b']' | b'}' if between => {
                    if let Some(key) = self.key.as_deref().filter(|_| !self.text.is_empty()) {
                        each(key, &self.text);
                    }
                    self.text.clear();
                    match c {
                        b']' => self.list = false,
                        _ if self.list => {}
                        _ => self.key = None,
                    }
                    self.depth -= usize::from(c != b',');
                }
                b'{' | b'[' => {
                    self.keep(c);
                    self.depth += 1;
                }
                b'}' | b']' => {
                    self.depth = self.depth.saturating_sub(1);
                    self.keep(c);
                }
                _ => self.keep(c),
            }
        }
    }

    fn keep(&mut self, c: u8) {
        if self.depth >= FIELDS {
            self.text.push(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_is_split_wherever_it_is_cut() {
        let t = r#"{"type":"event","id":2,"seq":5,"event":{"topic":"snapshot","devices":[{"id":"zb:1","name":"a]\"b\\"},{"id":"zb:2","x":[1,[2]],"devices":[3]}],"entities":[],"states":[ {"uid":"ü","state":1.5} , {"uid":"v","state":"x,y"} ],"permit":true,"network":{"channel":15,"ncp":{"fw":"1"}}}}"#;
        let all = [
            ("topic", r#""snapshot""#),
            ("devices", r#"{"id":"zb:1","name":"a]\"b\\"}"#),
            ("devices", r#"{"id":"zb:2","x":[1,[2]],"devices":[3]}"#),
            ("states", r#"{"uid":"ü","state":1.5}"#),
            ("states", r#"{"uid":"v","state":"x,y"}"#),
            ("permit", "true"),
            ("network", r#"{"channel":15,"ncp":{"fw":"1"}}"#),
        ];
        for at in (0..=t.len()).filter(|i| t.is_char_boundary(*i)) {
            let mut got = Vec::new();
            let mut sp = Splitter::default();
            for piece in [&t[..at], &t[at..]] {
                sp.feed(piece, |k, v| {
                    got.push((k.to_string(), String::from_utf8(v.to_vec()).unwrap()));
                });
            }
            let got: Vec<_> = got.iter().map(|(k, v)| (&**k, &**v)).collect();
            assert_eq!(got, all, "cut at {at}");
        }
    }

    #[test]
    fn records() {
        let d = Device::from_record(&hub_devices::json!({
            "id": "gp:017171f8", "ieee": null, "src_id": "017171f8", "name": "BGT1", "power": "battery",
            "definition": [{"source": "generic"}], "available": false, "lqi": 300
        }))
        .unwrap();
        assert_eq!(d.ieee_address(), "0x00000000017171f8");
        assert!(d.is_gp() && d.sleepy() && !d.available && !d.has_definition);
        assert_eq!(d.lqi, Some(255));
        let mut m = Model::default();
        m.devices.insert(d.id.clone(), Box::new(d));
        for (uid, key) in [
            ("gp:017171f8:242:temperature", "temperature"),
            ("gp:017171f9:242:x", "x"),
        ] {
            let e = Entity::from_record(&hub_devices::json!({"uid": uid, "device": &uid[..11], "key": key, "platform": "sensor", "endpoint": 242})).unwrap();
            m.entities.insert(uid.into(), Box::new(e));
        }
        assert_eq!(m.entities_of("gp:017171f8").count(), 1);
        m.remove_device("gp:017171f8");
        assert_eq!(m.entities.len(), 1);
    }
}
