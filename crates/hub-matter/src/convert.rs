//! Hub entity values (HA units, `docs/device-support.md` 4.3–4.5) to and
//! from Matter attribute encodings.

use serde_json::Value as J;

/// An HA on/off state (`true`/`false`, `"on"`/`"off"`).
pub fn on_off(v: &J) -> Option<bool> {
    match v {
        J::Bool(b) => Some(*b),
        J::String(s) if s.eq_ignore_ascii_case("on") => Some(true),
        J::String(s) if s.eq_ignore_ascii_case("off") => Some(false),
        _ => None,
    }
}

/// A light entity's `brightness` to a Matter level 1–254 (Lighting
/// feature: 0 is not a level). The hub's brightness is the ZCL level
/// itself (`hub_devices::commands`: 1–254 both ways), as Matter's is.
pub fn level_of_brightness(b: f64) -> u8 {
    (b.round() as i64).clamp(1, 254) as u8
}

/// A Matter level to the `brightness` of a `turn_on`.
pub fn brightness_of_level(level: u8) -> u8 {
    level.clamp(1, 254)
}

/// Kelvin to mireds (and back: the same formula), within Matter's 1–65279.
pub fn mireds(kelvin: f64) -> Option<u16> {
    (kelvin > 0.0).then(|| ((1_000_000.0 / kelvin).round() as i64).clamp(1, 0xFEFF) as u16)
}

/// Mireds to kelvin.
pub fn kelvin(mireds: u16) -> u32 {
    (1_000_000.0 / f64::from(mireds.max(1))).round() as u32
}

/// A CIE x or y (0–1) as Matter's CurrentX/CurrentY (`x` × 65536, at most
/// 0xFEFF).
pub fn xy_u16(v: f64) -> u16 {
    ((v * 65536.0).round() as i64).clamp(0, 0xFEFF) as u16
}

/// Matter's CurrentX/CurrentY as a CIE x or y (4 decimals, as HA shows).
pub fn xy_f64(v: u16) -> f64 {
    (f64::from(v) / 65536.0 * 10000.0).round() / 10000.0
}

/// A temperature in the entity's unit (°C, °F, K) to Matter's 0.01 °C.
pub fn temperature(v: f64, unit: Option<&str>) -> Option<i16> {
    let c = match unit {
        Some("°F") => (v - 32.0) * 5.0 / 9.0,
        Some("K") => v - 273.15,
        _ => v,
    };
    let x = (c * 100.0).round();
    (-27315.0..=32767.0).contains(&x).then_some(x as i16)
}

/// Relative humidity in % to Matter's 0.01 % (0–10000).
pub fn humidity(v: f64) -> Option<u16> {
    (0.0..=100.0)
        .contains(&v)
        .then(|| (v * 100.0).round() as u16)
}

/// Illuminance in lx to Matter's 10000 × log10(lx) + 1 (1–0xFFFE; 0: too
/// dark to measure).
pub fn illuminance(lux: f64) -> Option<u16> {
    if !lux.is_finite() || lux < 0.0 {
        return None;
    }
    if lux < 1.0 {
        // Below 1 lx Matter's scale is 1 (or 0 for "too low").
        return Some(if lux == 0.0 { 0 } else { 1 });
    }
    Some(((10000.0 * lux.log10() + 1.0).round() as i64).clamp(1, 0xFFFE) as u16)
}

/// A pressure in the entity's unit to Matter's 0.1 kPa (= hPa).
pub fn pressure(v: f64, unit: Option<&str>) -> Option<i16> {
    let hpa = match unit {
        Some("kPa") => v * 10.0,
        Some("Pa") => v / 100.0,
        Some("bar") => v * 1000.0,
        Some("psi") => v * 68.947_572_9,
        Some("inHg") => v * 33.863_886_7,
        Some("mmHg") => v * 1.333_223_7,
        // hPa, mbar.
        _ => v,
    };
    let x = hpa.round();
    (-32767.0..=32767.0).contains(&x).then_some(x as i16)
}

/// Battery % to Matter's BatPercentRemaining (half percents, 0–200).
pub fn battery(v: f64) -> Option<u8> {
    (0.0..=100.0).contains(&v).then(|| (v * 2.0).round() as u8)
}

/// Transition time in Matter's tenths of a second to HA's seconds
/// (`None`: as fast as the device can).
pub fn transition_s(ds: Option<u16>) -> Option<f64> {
    ds.filter(|t| *t != 0xFFFF).map(|t| f64::from(t) / 10.0)
}

/// `s` truncated to at most `max` bytes at a character boundary (Matter
/// strings have byte limits: NodeLabel 32, SoftwareVersionString 64 …).
pub fn clip(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_are_the_zcl_level() {
        assert_eq!(level_of_brightness(0.0), 1);
        assert_eq!(level_of_brightness(255.0), 254);
        assert_eq!(level_of_brightness(127.6), 128);
        assert_eq!(brightness_of_level(0), 1);
        for b in 1..=254u8 {
            assert_eq!(brightness_of_level(level_of_brightness(f64::from(b))), b);
        }
    }

    #[test]
    fn sensors() {
        assert_eq!(temperature(21.37, Some("°C")), Some(2137));
        assert_eq!(temperature(70.0, Some("°F")), Some(2111));
        assert_eq!(temperature(-300.0, None), None);
        assert_eq!(humidity(55.2), Some(5520));
        assert_eq!(humidity(101.0), None);
        assert_eq!(illuminance(0.0), Some(0));
        assert_eq!(illuminance(1.0), Some(1));
        assert_eq!(illuminance(1000.0), Some(30001));
        assert_eq!(illuminance(1e9), Some(0xFFFE));
        assert_eq!(pressure(1013.25, Some("hPa")), Some(1013));
        assert_eq!(pressure(101.325, Some("kPa")), Some(1013));
        assert_eq!(battery(87.5), Some(175));
        assert_eq!(mireds(2700.0), Some(370));
        assert_eq!(kelvin(370), 2703);
        assert_eq!(xy_u16(0.3127), 20493);
        assert_eq!(xy_f64(20493), 0.3127);
        assert_eq!(transition_s(Some(15)), Some(1.5));
        assert_eq!(transition_s(Some(0xFFFF)), None);
    }

    #[test]
    fn clips_at_a_char_boundary() {
        assert_eq!(clip("Лампа", 3), "Л");
        assert_eq!(clip("abc", 32), "abc");
    }
}
