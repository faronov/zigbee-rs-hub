//! Compact last values (`st/<device id>`): the engine's last values
//! ([`crate::hub::Hub::last_values`]) in ~70 B where their JSON took
//! ~360 B (a temperature/humidity sensor's five entities), lossless.
//!
//! ```text
//! record = 0xB8 format(1) flags [seen] [lqi] [rssi] [entities]
//! entity = header key [v] [p] [c] [r]
//! ```
//!
//! - `seen` as Unix milliseconds (a varint), an entity's `c` (changed) and
//!   `r` (reported) as differences from it (zigzag varints: usually 1–4
//!   bytes instead of 13 digits);
//! - an entity's name `<ep>:<key>` as the endpoint byte and the key, one
//!   byte for the keys of a frozen table of common ones;
//! - values with the tags of the device records (21.37 in 3 bytes).
//!
//! Last values of another shape are stored whole (flag `GENERIC`), so
//! nothing a later engine writes is lost.

use serde_json::{Map, Value as J};

use super::Error;
use super::wire::{R, W};

/// First byte of compact last values (never `{`, nor a device record's).
pub const MAGIC: u8 = 0xB8;
const FORMAT: u8 = 1;

const SEEN: u8 = 1;
const LQI: u8 = 2;
const RSSI: u8 = 4;
const ENTITIES: u8 = 8;
const GENERIC: u8 = 16;

const V: u8 = 1;
const P: u8 = 2;
const C: u8 = 4;
const R_: u8 = 8;
/// The name is not `<ep>:<key>`: stored as text.
const RAW: u8 = 16;

/// Common entity and part keys, one byte each (format 1, frozen; 64 at
/// most, so that every code is one byte).
const KEYS: [&str; 64] = [
    "last_seen",
    "linkquality",
    "rssi",
    "temperature",
    "humidity",
    "battery",
    "voltage",
    "state",
    "power",
    "energy",
    "current",
    "occupancy",
    "contact",
    "illuminance",
    "pressure",
    "co2",
    "brightness",
    "color_temp",
    "color_x",
    "color_y",
    "color_mode",
    "action",
    "battery_low",
    "tamper",
    "water_leak",
    "smoke",
    "position",
    "local_temperature",
    "current_heating_setpoint",
    "occupied_heating_setpoint",
    "system_mode",
    "running_state",
    "pi_heating_demand",
    "child_lock",
    "power_on_behavior",
    "identify",
    "soil_moisture",
    "pm25",
    "voc",
    "vibration",
    "motion",
    "presence",
    "power_factor",
    "frequency",
    "battery_voltage",
    "device_temperature",
    "produced_energy",
    "hue",
    "saturation",
    "level",
    "moisture",
    "carbon_monoxide",
    "x",
    "y",
    "tilt",
    "update",
    "switch",
    "light",
    "thermostat",
    "cover",
    "lock",
    "fan",
    "frame_counter",
    "security_level",
];

fn put_key(w: &mut W, k: &str) {
    match KEYS.iter().position(|x| *x == k) {
        Some(i) => w.var(2 * i as u64 + 1),
        None => {
            w.var(2 * k.len() as u64);
            w.raw(k.as_bytes());
        }
    }
}

fn get_key(r: &mut R) -> String {
    let x = r.var();
    let n = usize::try_from(x / 2).unwrap_or(usize::MAX);
    if x & 1 == 1 {
        return match KEYS.get(n) {
            Some(k) => (*k).into(),
            None => {
                r.fail("key code");
                String::new()
            }
        };
    }
    let b = r.take(n);
    r.utf8(b)
}

/// Writes the last values the engine writes; `None` for another shape.
fn put(w: &mut W, v: &J) -> Option<()> {
    let o = v.as_object()?;
    let seen = match o.get("seen") {
        None => 0,
        Some(s) => s.as_i64()?,
    };
    let mut f = 0;
    for k in o.keys() {
        f |= match k.as_str() {
            "seen" => SEEN,
            "lqi" => LQI,
            "rssi" => RSSI,
            "e" => ENTITIES,
            _ => return None,
        };
    }
    w.u8(f);
    if f & SEEN != 0 {
        w.zig(seen);
    }
    for k in ["lqi", "rssi"] {
        if let Some(x) = o.get(k) {
            w.json(x);
        }
    }
    let Some(es) = o.get("e") else {
        return Some(());
    };
    let es = es.as_object()?;
    w.var(es.len() as u64);
    for (name, e) in es {
        let e = e.as_object()?;
        let mut h = 0;
        for (k, x) in e {
            h |= match k.as_str() {
                "v" => V,
                "p" if x.is_object() => P,
                "c" => C,
                "r" => R_,
                _ => return None,
            };
        }
        let split = name.split_once(':').and_then(|(ep, k)| {
            // Decimal, as the engine writes it: no sign, no leading zero.
            let canonical = !ep.is_empty()
                && ep.bytes().all(|c| c.is_ascii_digit())
                && (ep == "0" || !ep.starts_with('0'));
            Some((ep.parse::<u8>().ok().filter(|_| canonical)?, k))
        });
        w.u8(h | if split.is_none() { RAW } else { 0 });
        match split {
            Some((ep, k)) => {
                w.u8(ep);
                put_key(w, k);
            }
            None => put_key(w, name),
        }
        if let Some(x) = e.get("v") {
            w.json(x);
        }
        if let Some(J::Object(p)) = e.get("p") {
            w.var(p.len() as u64);
            for (k, x) in p {
                put_key(w, k);
                w.json(x);
            }
        }
        for k in ["c", "r"] {
            if let Some(t) = e.get(k) {
                w.zig(seen.checked_sub(t.as_i64()?)?);
            }
        }
    }
    Some(())
}

/// The compact form of the engine's last values.
#[inline(never)]
pub fn encode(v: &J) -> Vec<u8> {
    let mut w = W(Vec::with_capacity(96));
    w.u8(MAGIC);
    w.u8(FORMAT);
    if put(&mut w, v).is_none() {
        w.0.truncate(2);
        w.u8(GENERIC);
        w.json(v);
    }
    w.0
}

/// The engine's last values of a compact record.
#[inline(never)]
pub fn decode(b: &[u8]) -> Result<J, Error> {
    let r = &mut R::new(b);
    let v = get(r);
    r.finish().map(|()| v)
}

fn get(r: &mut R) -> J {
    if r.array() != [MAGIC, FORMAT] {
        r.fail("not compact last values of format 1");
        return J::Null;
    }
    let f = r.u8();
    if f == GENERIC {
        return r.json();
    }
    if f & !(SEEN | LQI | RSSI | ENTITIES) != 0 {
        r.fail("flags");
        return J::Null;
    }
    let mut o = Map::new();
    let seen = if f & SEEN != 0 { r.zig() } else { 0 };
    if f & SEEN != 0 {
        o.insert("seen".into(), seen.into());
    }
    for (bit, k) in [(LQI, "lqi"), (RSSI, "rssi")] {
        if f & bit != 0 {
            o.insert(k.into(), r.json());
        }
    }
    if f & ENTITIES != 0 {
        let mut es = Map::new();
        for _ in 0..r.count(2) {
            let h = r.u8();
            if h & !(V | P | C | R_ | RAW) != 0 {
                r.fail("entity");
                break;
            }
            let name = if h & RAW != 0 {
                get_key(r)
            } else {
                let ep = r.u8();
                format!("{ep}:{}", get_key(r))
            };
            let mut e = Map::new();
            if h & V != 0 {
                e.insert("v".into(), r.json());
            }
            if h & P != 0 {
                let mut p = Map::new();
                for _ in 0..r.count(2) {
                    let k = get_key(r);
                    p.insert(k, r.json());
                }
                e.insert("p".into(), p.into());
            }
            for (bit, k) in [(C, "c"), (R_, "r")] {
                if h & bit != 0 {
                    let t = seen.checked_sub(r.zig()).unwrap_or_else(|| {
                        r.fail("time");
                        0
                    });
                    e.insert(k.into(), t.into());
                }
            }
            es.insert(name, e.into());
        }
        o.insert("e".into(), es.into());
    }
    o.into()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A temperature/humidity sensor's last values as a lab hub stored
    /// them (0.4.4, 361 B of JSON).
    fn th() -> J {
        json!({"e":{"0:last_seen":{"c":1795829871268u64,"r":1795829871268u64,"v":1795829871.268},
            "0:linkquality":{"c":1795823151339u64,"r":1795829871268u64,"v":235},
            "0:rssi":{"c":1795823151339u64,"r":1795829871268u64,"v":-26},
            "1:humidity":{"c":1795829751393u64,"r":1795829751393u64,"v":52.0},
            "1:temperature":{"c":1795828971390u64,"r":1795829871268u64,"v":29.04}},
            "lqi":235,"rssi":-26,"seen":1795829871268u64})
    }

    #[test]
    fn the_key_table_has_each_key_once() {
        for (i, k) in KEYS.iter().enumerate() {
            assert_eq!(KEYS.iter().position(|x| x == k), Some(i), "{k}");
        }
    }

    #[test]
    fn last_values_round_trip_in_a_fifth() {
        let cases = [
            th(),
            json!({"e": {}}),
            json!({"lqi": 80, "e": {"1:state": {"v": "ON"}, "2:color": {"p": {"x": 0.3, "y": 0.31, "hue": 7}}}}),
            json!({"seen": 5, "e": {"1:x": {"v": null, "c": 9, "r": -3}, "weird name": {"v": [1, {"a": true}]}}}),
            // Shapes the engine does not write are kept whole.
            json!({"seen": 5, "other": 1}),
            json!({"seen": "now"}),
            json!({"e": {"1:x": {"c": 1.5}}}),
            json!([1, 2]),
        ];
        for v in cases {
            let c = encode(&v);
            assert_eq!(decode(&c), Ok(v.clone()), "{v} {c:02x?}");
        }
        let (json, compact) = (
            serde_json::to_vec(&th()).unwrap().len(),
            encode(&th()).len(),
        );
        assert_eq!(json, 361);
        assert!(compact * 5 < json, "{compact} B");
    }

    #[test]
    fn damaged_last_values_never_panic() {
        let good = encode(&th());
        let mut x = 0x1234_5678u32;
        for _ in 0..20_000 {
            let mut b = good.clone();
            for _ in 0..3 {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let at = (x >> 8) as usize % b.len();
                match x % 3 {
                    0 => b[at] ^= 1 << (x >> 20 & 7),
                    1 => b.truncate(at.max(1)),
                    _ => b.insert(at, (x >> 12) as u8),
                }
            }
            if let Ok(v) = decode(&b) {
                assert_eq!(decode(&encode(&v)).unwrap(), v);
            }
        }
    }
}
