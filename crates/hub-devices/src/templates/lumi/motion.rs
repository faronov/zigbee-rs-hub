//! Template `lumi`: zhc's helpers of the vibration sensors and cubes
//! (`lumi_vibration_analog`, `lumi_vibration_sensitivity`, `lumi_vibration`,
//! `lumi_battery`, `lumi_action_analog`, the cubes' `lumi_action_multistate`).
//! Left out of the builds with `no-lumi-motion` (their definitions are then
//! refused, as on a hub without these helpers).

use super::*;
use crate::model::{Access, EventSel, Trigger};

const LOCK: u16 = 0x0101;
const U16: ZclType = ZclType::U16;
const U32: ZclType = ZclType::U32;
const U48: ZclType = ZclType::U48;

/// The entities: `lumi_vibration_analog`'s on Door Lock ([`Vib`] in this
/// order), `lumi_vibration_sensitivity`'s, a cube's side.
const VIB: [Row; 10] = [
    (
        "vibration",
        K::Binary("vibration"),
        LOCK,
        0x0055,
        U16,
        false,
    ),
    ("strength", K::Sensor("", ""), LOCK, 0x0505, U32, false),
    ("x_axis", K::Sensor("", ""), LOCK, 0x0508, U48, false),
    ("y_axis", K::Sensor("", ""), LOCK, 0x0508, U48, false),
    ("z_axis", K::Sensor("", ""), LOCK, 0x0508, U48, false),
    ("angle_x", K::Sensor("", "°"), LOCK, 0x0508, U48, false),
    ("angle_y", K::Sensor("", "°"), LOCK, 0x0508, U48, false),
    ("angle_z", K::Sensor("", "°"), LOCK, 0x0508, U48, false),
    (
        "sensitivity",
        K::Number(1.0, 21.0, ""),
        0x0000,
        0xFF0D,
        U8,
        true,
    ),
    ("side", K::Sensor("", ""), 0x0012, 0x0055, U16, false),
];

/// Expands helper [`HELPERS`] `i` (13 a cube's `lumi_action_multistate`,
/// 16–20) with arguments `p`; `false`: not implemented.
pub(crate) fn feature<'a>(cx: &mut Cx<'a>, i: usize, f: &str, p: &'a J) -> bool {
    let m = cx.d.model.as_str();
    let (fl, _) = model(m);
    match i {
        13 => cube(cx, m == "CTP-R01"),
        16 => {
            let acts = lab(&[(1, "vibration"), (2, "tilt"), (3, "drop")]);
            cx.on_label(attr(LOCK, 0x0055), acts, ("", ""), None);
            for (k, r) in VIB[..8].iter().enumerate() {
                let v = match k {
                    0 => Vib::On,
                    1 => Vib::Strength,
                    _ => Vib::Axis(k as u8 - 2),
                };
                let mut e = reported(r, v);
                if k == 0 {
                    // zhc's 90 s: no detection interval on this model.
                    e.reset_after = Some(tx(TExpr::Interval(88)));
                }
                cx.add(e);
            }
        }
        17 => {
            // Written only (zhc keeps what it wrote); a sleepy device gets it
            // when next heard from.
            let mut e = build(&VIB[8], None);
            e.value.access = Some(Access {
                read: false,
                write: true,
                report: false,
            });
            cx.add(e);
        }
        18 if fl & CUBE != 0 => {
            let types = &["rotate_left", "rotate_right"];
            let angle = [("action_angle", Vib::Rotate(1))];
            on_vib(cx, attr(0x000C, 0x0055), types, Vib::Rotate(0), &angle);
            cx.provide(&["action_angle"]);
        }
        18 => return false,
        19 => {
            let ias = lab(&[(1, "shake"), (2, "triple_strike")]);
            cx.on_label(attr(0x0500, 0x002D), ias, ("", ""), None);
            let strike = lab(&[(1, "triple_strike")]);
            cx.on_label(attr(0x0012, 0x0055), strike, ("", ""), None);
            let movement = lab(&[(1, "movement")]);
            cx.on_label(attr(LUMI, 0x0118), movement, ("", ""), None);
        }
        20 => {
            // zhc `lumiBattery` with its defaults: tag 1 of the 0x00F7
            // struct, the battery from it on the curve given.
            cx.args(f, p, &[H_CURVE]);
            let c = p.get("voltageToPercentage");
            let n = |k: &str| c.and_then(|c| c.get(k)).and_then(J::as_u64);
            match (n("min"), n("max")) {
                (Some(lo), Some(hi)) => cx.curve = Some((lo as u16, hi as u16)),
                _ => cx.lack("lumi_battery.voltageToPercentage"),
            }
            cx.flags |= SPECIFIC;
        }
        _ => return false,
    }
    true
}

/// A report trigger on any endpoint.
fn attr(cluster: u16, attr: u16) -> TriggerSource {
    TriggerSource::Attr {
        ep: None,
        cluster,
        attr,
        mfr: None,
        timing: AttrTiming::Now,
    }
}

/// A trigger of the `action` event entity on a report: its event type
/// (`types`) and attributes are [`Vib`] values of the report.
#[inline(never)]
fn on_vib(cx: &mut Cx<'_>, src: TriggerSource, types: &[&str], ev: Vib, attrs: &[(&str, Vib)]) {
    let a = cx.action_entity();
    a.event_types.extend(types.iter().map(|t| t.to_string()));
    let v = |v: Vib| tx(TExpr::Vib(v));
    a.triggers.push(Trigger {
        source: src,
        when: None,
        event: EventSel::Expr(v(ev)),
        attrs: attrs.iter().map(|(n, x)| (n.to_string(), v(*x))).collect(),
    });
}

/// The entity of a [`Row`] from the device's reports only (zhc reads
/// none), its value [`Vib`] `v`.
fn reported(r: &Row, v: Vib) -> crate::model::EntityDef {
    let mut e = build(r, None);
    e.value.access = Some(Access {
        read: false,
        write: false,
        report: true,
    });
    e.value.transforms.from = Some(tx(TExpr::Vib(v)));
    e
}

/// zhc `lumi_action_multistate` of the cubes (MFKZQ01LM; `pro`: CTP-R01):
/// the action with its sides, and the side up as a sensor.
fn cube(cx: &mut Cx<'_>, pro: bool) {
    // MFKZQ01LM's the first 8, CTP-R01's from the third on.
    const ACTS: [&str; 11] = [
        "wakeup",
        "fall",
        "shake",
        "throw",
        "tap",
        "slide",
        "flip180",
        "flip90",
        "1_min_inactivity",
        "hold",
        "flip_to_side",
    ];
    let types = if pro { &ACTS[2..] } else { &ACTS[..8] };
    let c = |f| Vib::Cube(f, pro);
    let sides = [
        ("side", c(1)),
        ("action_from_side", c(2)),
        ("action_to_side", c(3)),
        ("action_side", c(3)),
    ];
    on_vib(cx, attr(0x0012, 0x0055), types, c(0), &sides);
    let mut e = reported(&VIB[9], Vib::Cube(4, pro));
    // Both cubes report their actions from endpoint 2 (endpoint 1 has the
    // cluster as well).
    e.ep = Some(2);
    e.state_class = None;
    cx.add(e);
    cx.provide(&["action_side", "action_from_side", "action_to_side"]);
}

/// Values of the vibration sensor DJT11LM and the cubes ([`TExpr::Vib`]),
/// as zhc `lumi_vibration_analog`, `lumi_action_multistate` and
/// `lumi_action_analog` give them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Vib {
    /// DoorLock 0x0055: `true` for a vibration (1). A `null` here leaves
    /// the state as it was ([`TExpr`] `keeps`).
    On,
    /// DoorLock 0x0505: its bytes 1 and 2, swapped; 0: unchanged.
    Strength,
    /// DoorLock 0x0508 (x, y, z: signed 16-bit): axis 0–2, or the angle
    /// of axis 3–5 to the plane of the others in whole degrees.
    Axis(u8),
    /// Multistate presentValue of a cube (`true`: CTP-R01): the action
    /// (0), its side (1), from side (2), to side (3); the side up,
    /// unchanged when the action has none (4).
    Cube(u8, bool),
    /// Analog presentValue of a cube: `rotate_left` or `rotate_right` (0),
    /// the angle floored to 0.01 (1).
    Rotate(u8),
}

impl Vib {
    pub(crate) fn eval(self, c: &crate::expr::ExprCtx<'_>) -> Value {
        let Some(x) = c.x.as_f64() else {
            return Value::Null;
        };
        let v = x as i64;
        match self {
            Self::On if v == 1 => Value::Bool(true),
            Self::On => Value::Null,
            Self::Strength if v == 0 => Value::Null,
            Self::Strength => Value::Int(((v >> 8) & 0xFF) << 8 | ((v >> 16) & 0xFF)),
            Self::Axis(n) => axis(v, n),
            Self::Cube(f, pro) => {
                let (act, sides) = cube_action(v, pro);
                match f {
                    0 => act.map_or(Value::Null, |a| Value::Str(a.into())),
                    _ => {
                        let s = sides[usize::from(f % 4).saturating_sub(1)];
                        if s < 0 { Value::Null } else { Value::Int(s) }
                    }
                }
            }
            Self::Rotate(0) => Value::Str(
                if x < 0.0 {
                    "rotate_left"
                } else {
                    "rotate_right"
                }
                .into(),
            ),
            Self::Rotate(_) => Value::Float((x * 100.0).floor() / 100.0),
        }
    }
}

/// A cube's presentValue: the action, its side, from side and to side
/// (-1: none).
fn cube_action(v: i64, pro: bool) -> (Option<&'static str>, [i64; 3]) {
    let o = i64::from(pro);
    let (a, s, from, to) = match v {
        0 => ("shake", -1, -1, -1),
        1 => ("throw", -1, -1, -1),
        2 if pro => ("1_min_inactivity", -1, -1, -1),
        2 => ("wakeup", -1, -1, -1),
        3 if !pro => ("fall", -1, -1, -1),
        4 if pro => ("hold", -1, -1, -1),
        1024.. if pro => ("flip_to_side", v - 1023, -1, -1),
        512.. => ("tap", v - 512 + o, -1, -1),
        256.. => ("slide", v - 256 + o, -1, -1),
        128.. if pro => ("flip180", v - 127, 134 - v, -1),
        128.. => ("flip180", v - 128, -1, -1),
        64.. if pro => ("flip90", v % 8 + 1, (v - 64) / 8 + 1, -1),
        64.. => ("flip90", v % 8, (v - 64) / 8, v % 8),
        _ => return (None, [-1; 3]),
    };
    (Some(a), [s, from, to])
}

/// tan² of 0.5°, 1.5° … 44.5°, scaled by 2³²: the rounding bounds of
/// whole degrees up to 45°.
const TAN2: [u32; 45] = [
    327097, 2945070, 8187401, 16066898, 26602850, 39821136, 55754357, 74442006, 95930679,
    120274326, 147534539, 177780886, 211091301, 247552511, 287260534, 330321222, 376850887,
    426976985, 480838888, 538588742, 600392420, 666430588, 736899888, 812014254, 892006382,
    977129364, 1067658518, 1163893420, 1266160189, 1374814034, 1490242117, 1612866760, 1743149058,
    1881592943, 2028749776, 2185223529, 2351676669, 2528836829, 2717504395, 2918561175, 3132980289,
    3361837520, 3606324354, 3867763000, 4147623765,
];

/// Axis `n` of an accelerometer report (3–5: zhc's
/// `round(atan(a / sqrt(b² + c²)))` in degrees, in integers: the squares
/// compared with [`TAN2`]).
fn axis(v: i64, n: u8) -> Value {
    let a = |i: u8| i64::from((v >> (16 * (i % 3))) as u16 as i16);
    if n < 3 {
        return Value::Int(a(n));
    }
    let s = a(n);
    let num = (s * s) as u64;
    let den = (a(n + 1).pow(2) + a(n + 2).pow(2)) as u64;
    if num == 0 && den == 0 {
        return Value::Null;
    }
    // Whole degrees below 45 of atan(sqrt(p / q)), p <= q.
    let deg = |p: u64, q: u64| {
        TAN2.iter()
            .filter(|&&t| p << 32 >= q * u64::from(t))
            .count() as i64
    };
    let d = if num <= den {
        deg(num, den)
    } else {
        90 - deg(den, num)
    };
    Value::Int(if s < 0 { -d } else { d })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The integer angles are zhc's `Math.round(atan(a / sqrt(b² + c²)))`
    /// in degrees within 1° (exactly but for float rounding at the
    /// half-degree bounds), over the whole signed 16-bit range.
    #[test]
    fn accelerometer_angles_match_zhc_within_a_degree() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            // Small values as often as large ones.
            let v = (seed >> 16) as u16 as i16;
            if seed & 1 == 0 {
                v >> (seed >> 8 & 15)
            } else {
                v
            }
        };
        let mut exact = 0;
        let n = 200_000;
        for _ in 0..n {
            let (x, y, z) = (next(), next(), next());
            if (x, y, z) == (0, 0, 0) {
                continue;
            }
            let raw = i64::from(x as u16) | i64::from(y as u16) << 16 | i64::from(z as u16) << 32;
            let (x, y, z) = (f64::from(x), f64::from(y), f64::from(z));
            let js = |a: f64, b: f64, c: f64| {
                ((a / (b * b + c * c).sqrt()).atan().to_degrees() + 0.5).floor()
            };
            for (k, want) in [js(x, y, z), js(y, z, x), js(z, x, y)]
                .into_iter()
                .enumerate()
            {
                let Value::Int(got) = axis(raw, 3 + k as u8) else {
                    panic!("{x} {y} {z}");
                };
                assert!(
                    (got as f64 - want).abs() <= 1.0,
                    "{x} {y} {z} {k}: {got} {want}"
                );
                exact += usize::from(got as f64 == want);
            }
        }
        assert!(exact * 1000 >= 3 * n * 999, "{exact} of {}", 3 * n);
    }
}
