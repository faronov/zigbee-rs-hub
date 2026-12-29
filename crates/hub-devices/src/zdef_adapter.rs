//! Adapter from the `zdef` crate (definition model, canonical CBOR,
//! expression VM, matching) to the engine model.
//!
//! The hub accepts CBOR only (D15): `zdef::load` decodes, checks the
//! canonical form, validates (every expression verified) and checks
//! `requires`; this module converts the result into [`crate::model`]
//! records and wraps each bytecode expression so the engine runs it on the
//! `zdef` VM. Matching uses `zdef::matching` for definitions that carry
//! their `zdef` source.

use std::sync::Arc;

use typed_arena::Arena;
use zdef::expr::{FP_FIELDS, GPD_FIELDS, Host, Inputs, Value as ZValue, Vm};
use zdef::model as z;

use crate::expr::{Expr, ExprCtx, ExprEnv, Expression, Value};
use crate::fingerprint::Fingerprint;
use crate::model::*;
use crate::zcl::ZclType;

/// A `zdef` bytecode expression run on the `zdef` VM, with its
/// definition's constant pool (shared by the definition's expressions; not
/// the whole definition, which the entity definitions outlive).
pub struct ZdefExpr {
    consts: Arc<[z::Const]>,
    code: z::Expr,
    /// The first 8 bytes of the definition's content hash (0: none): the
    /// same CBOR decodes to the same constants.
    of: u64,
}

impl std::fmt::Debug for ZdefExpr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "zdef:{}", crate::expr::hex(self.code.code()))
    }
}

struct ZHost<'a> {
    env: &'a dyn ExprEnv,
    strs: &'a Arena<String>,
    bytes: &'a Arena<Vec<u8>>,
}

impl<'a> ZHost<'a> {
    fn borrow(&self, v: Value) -> ZValue<'a> {
        match v {
            Value::Null => ZValue::Null,
            Value::Bool(b) => ZValue::Bool(b),
            Value::Int(i) => ZValue::Int(i),
            Value::Float(f) => ZValue::Float(f),
            Value::Str(s) => ZValue::Str(self.strs.alloc(s).as_str()),
            Value::Bytes(b) => ZValue::Bytes(self.bytes.alloc(b).as_slice()),
        }
    }
}

impl<'a> Host<'a> for ZHost<'a> {
    fn state(&self, key: &str) -> ZValue<'a> {
        self.borrow(self.env.state(key))
    }
    fn opt(&self, key: &str) -> ZValue<'a> {
        self.borrow(self.env.opt(key))
    }
    fn gpd(&self, field: u8) -> ZValue<'a> {
        GPD_FIELDS
            .get(usize::from(field))
            .map_or(ZValue::Null, |f| self.borrow(self.env.gpd(f)))
    }
    fn fp(&self, field: u8) -> ZValue<'a> {
        FP_FIELDS
            .get(usize::from(field))
            .map_or(ZValue::Null, |(f, _)| self.borrow(self.env.fp(f)))
    }
    fn now(&self) -> Option<i64> {
        Some(self.env.now())
    }
    fn tz_offset(&self) -> Option<i64> {
        Some(self.env.tz_offset())
    }
    fn battery_percent(&self, mv: f64) -> Option<f64> {
        self.env.battery_percent(mv).as_f64()
    }
}

impl Expression for ZdefExpr {
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
    /// The same code of the same definition (its content hash).
    fn same(&self, other: &dyn Expression) -> bool {
        other
            .as_any()
            .and_then(|o| o.downcast_ref::<ZdefExpr>())
            .is_some_and(|o| {
                self.code.code() == o.code.code()
                    && (Arc::ptr_eq(&self.consts, &o.consts) || (self.of != 0 && self.of == o.of))
            })
    }
    fn eval(&self, ctx: &ExprCtx<'_>) -> Value {
        let strs = Arena::new();
        let bytes = Arena::new();
        let host = ZHost {
            env: ctx.env,
            strs: &strs,
            bytes: &bytes,
        };
        let x = host.borrow(ctx.x.clone());
        let inputs = Inputs {
            x,
            payload: ctx.payload,
            last: ctx.last,
        };
        let mut vm = Vm::new();
        match vm.eval_or_null(self.code.code(), &self.consts, &inputs, &host) {
            ZValue::Null => Value::Null,
            ZValue::Bool(b) => Value::Bool(b),
            ZValue::Int(i) => Value::Int(i),
            ZValue::Float(f) => Value::Float(f),
            ZValue::Str(s) => Value::Str(s.to_string()),
            ZValue::Bytes(b) => Value::Bytes(b.to_vec()),
        }
    }
}

/// Conversion failure: the definition uses something this engine cannot
/// run (it is then skipped like a `requires` miss).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdaptError(pub String);

struct Cx {
    consts: Arc<[z::Const]>,
    of: u64,
}

impl Cx {
    fn expr(&self, e: &z::Expr) -> Expr {
        Arc::new(ZdefExpr {
            consts: self.consts.clone(),
            code: e.clone(),
            of: self.of,
        })
    }
    fn opt_expr(&self, e: &Option<z::Expr>) -> Option<Expr> {
        e.as_ref().map(|e| self.expr(e))
    }
}

fn num(n: &Option<z::Num>) -> Option<f64> {
    n.map(z::Num::as_f64)
}

fn scalar(s: &z::Scalar) -> Value {
    match s {
        z::Scalar::Null => Value::Null,
        z::Scalar::Bool(b) => Value::Bool(*b),
        z::Scalar::Int(i) => Value::Int(*i),
        z::Scalar::Float(f) => Value::Float(*f),
        z::Scalar::Str(s) => Value::Str(s.clone()),
    }
}

fn report(r: &z::Report) -> ReportSpec {
    match r {
        z::Report::Off => ReportSpec::Off,
        z::Report::Config { min, max, change } => ReportSpec::Config {
            min: *min,
            max: *max,
            change: num(change),
        },
    }
}

fn table(t: Option<zdef::enums::TableRef>, tab: &[&str]) -> Option<String> {
    match t? {
        zdef::enums::TableRef::Known(c) => tab.get(usize::from(c)).map(|s| (*s).to_string()),
        zdef::enums::TableRef::Unknown(_) => None,
    }
}

fn access(bits: Option<u8>) -> Option<Access> {
    bits.map(|b| Access {
        read: b & zdef::enums::ACCESS_READ != 0,
        write: b & zdef::enums::ACCESS_WRITE != 0,
        report: b & zdef::enums::ACCESS_REPORT != 0,
    })
}

fn tuya_ty(t: zdef::enums::TuyaType) -> TuyaType {
    TuyaType::from_code(t.code()).unwrap_or(TuyaType::Raw)
}

fn codec(c: &z::Codec) -> Result<Codec, AdaptError> {
    use zdef::enums::ScheduleVariant as V;
    Ok(match c {
        z::Codec::ZclTagged => Codec::ZclTagged,
        z::Codec::TuyaScheduleDay {
            day,
            transitions,
            variant,
        } => {
            if !matches!(variant, V::MultiDp | V::Trv602z) {
                return Err(AdaptError(format!(
                    "codec tuya_schedule_day/{} has no day-number layout",
                    variant.as_str()
                )));
            }
            Codec::TuyaScheduleDay {
                day: *day,
                transitions: *transitions,
                variant: *variant,
            }
        }
        z::Codec::TuyaScheduleWeek(w) => Codec::TuyaScheduleWeek {
            variant: w.variant,
            transitions: w.transitions.unwrap_or(match w.variant {
                V::MultiDp => 4,
                V::Trv602z => 6,
                V::SingleDp => 10,
                V::Trv603wz => 8,
            }),
            scale: w.scale.unwrap_or(10),
            min: w.min.unwrap_or(5),
            max: w.max.unwrap_or(35),
        },
        z::Codec::BcdTime => Codec::BcdTime,
        z::Codec::Hhmm => Codec::Hhmm,
        z::Codec::Ascii => Codec::Ascii,
        z::Codec::Utf16beHex => Codec::Utf16BeHex,
        z::Codec::BitmapFlags(v) => Codec::BitmapFlags(v.clone()),
    })
}

fn value_def(cx: &Cx, e: &z::Entity) -> Result<ValueDef, AdaptError> {
    let m = e.more();
    let binding = if let Some(b) = &e.zcl {
        Binding::Zcl(ZclBinding {
            cluster: b.cluster,
            attr: b.attr,
            ty: ZclType(b.zcl_type),
            mfr: b.mfr,
            write: ZclWrite::Attribute,
        })
    } else if let Some(t) = &e.tuya {
        Binding::Tuya {
            dp: t.dp,
            ty: tuya_ty(t.ty),
        }
    } else if let Some(s) = &e.more().struct_ {
        if s.codec != zdef::enums::CodecName::ZclTagged {
            return Err(AdaptError(format!("struct codec {}", s.codec.as_str())));
        }
        Binding::Struct {
            cluster: s.cluster,
            attr: s.attr,
            mfr: s.mfr,
            codec: Codec::ZclTagged,
            tag: s.tag.unwrap_or(0) as u8,
        }
    } else if let Some(g) = &e.gp {
        Binding::Gp(match g {
            z::GpBinding::Report {
                cluster,
                attr,
                zcl_type,
                mfr,
            } => GpBinding::Report {
                cluster: *cluster,
                attr: *attr,
                ty: ZclType(*zcl_type),
                mfr: *mfr,
            },
            z::GpBinding::Cmd(c) => GpBinding::Cmd(*c),
        })
    } else if let Some(h) = &e.more().hub {
        Binding::Hub {
            default: h.default.as_ref().map_or(Value::Null, scalar),
        }
    } else {
        Binding::None
    };
    Ok(ValueDef {
        binding,
        transforms: Transforms {
            codec: m.codec.as_ref().map(codec).transpose()?,
            invalid: num(&e.invalid),
            map: e.map.clone(),
            value_on: m.value_on.as_ref().map(scalar),
            value_off: m.value_off.as_ref().map(scalar),
            from: cx.opt_expr(&e.from),
            to: cx.opt_expr(&m.to),
            mul: num(&e.mul),
            div: num(&e.div),
            offset: num(&e.offset),
            precision: e.precision,
            attr_scale: None,
        }
        .into(),
        limits: Limits {
            min: num(&e.min),
            max: num(&e.max),
            step: num(&e.step),
            mode: m.mode.map(|v| v.as_str().to_string()),
        }
        .into(),
        report: e.report.as_ref().map(report),
        access: access(e.access),
    })
}

fn platform(p: zdef::enums::Platform) -> Platform {
    Platform::parse(p.as_str()).unwrap_or(Platform::Sensor)
}

fn entity(cx: &Cx, e: &z::Entity) -> Result<EntityDef, AdaptError> {
    let key = e
        .key
        .clone()
        .ok_or_else(|| AdaptError("entity without key".into()))?;
    let p = e
        .platform
        .ok_or_else(|| AdaptError(format!("{key}: no platform")))?;
    let m = e.more();
    let mut d = EntityDef::new(key, platform(p));
    d.device_class = table(e.device_class, zdef::enums::DEVICE_CLASSES);
    d.unit = table(e.unit, zdef::enums::UNITS);
    d.state_class = e.state_class.and_then(|s| StateClass::parse(s.as_str()));
    d.category = e.category.and_then(|c| Category::parse(c.as_str()));
    d.name = m.name.clone();
    d.enabled = e.enabled.unwrap_or(true);
    d.ep =
        e.ep.or(e.zcl.and_then(|z| z.ep))
            .or(m.struct_.as_ref().and_then(|s| s.ep));
    d.value = value_def(cx, e)?;
    d.parts.reserve_exact(m.parts.len());
    for (k, pe) in &m.parts {
        let name = zdef::keys::sub_name(u64::from(*k))
            .ok_or_else(|| AdaptError(format!("unknown part key {k}")))?;
        d.parts.push((name.to_string(), value_def(cx, pe)?));
    }
    d.triggers.reserve_exact(m.triggers.len());
    for t in &m.triggers {
        let source = if let Some(c) = t.cmd {
            TriggerSource::Cmd {
                ep: c.ep,
                cluster: c.cluster,
                id: c.id,
                mfr: c.mfr,
                global: false,
            }
        } else if let Some(a) = t.attr {
            TriggerSource::Attr {
                ep: a.ep,
                cluster: a.cluster,
                attr: a.attr,
                mfr: a.mfr,
                timing: AttrTiming::Now,
            }
        } else if let Some(g) = t.gp_cmd {
            TriggerSource::GpCmd(g)
        } else if let Some(dp) = t.tuya {
            TriggerSource::Tuya { dp: dp.dp }
        } else {
            return Err(AdaptError("trigger without source".into()));
        };
        let mut attrs: Vec<(String, Expr)> = Vec::with_capacity(t.attrs.len() + m.attrs.len());
        attrs.extend((t.attrs.iter().chain(&m.attrs)).map(|(k, x)| (k.clone(), cx.expr(x))));
        d.triggers.push(Trigger {
            source,
            when: cx.opt_expr(&t.when),
            event: EventSel::Expr(cx.expr(&t.event)),
            attrs,
        });
    }
    let mutes: Vec<Mute> = (0..)
        .zip(&m.triggers)
        .filter_map(|(trigger, t)| {
            let m = t.mute.as_ref()?;
            Some(Mute {
                trigger,
                events: m.events.clone(),
                ms: m.ms,
            })
        })
        .collect();
    d.mutes = (!mutes.is_empty()).then(|| Box::new(Mutes(mutes)));
    d.event_types = m.event_types.clone();
    d.press = Option::map(
        match &m.press {
            None => None,
            Some(z::Press::Cmd { cmd, payload }) => Some(Press::Cmd {
                cluster: cmd.cluster,
                id: cmd.id,
                mfr: cmd.mfr,
                ep: cmd.ep,
                payload: payload.as_ref().map(|p| PressPayload::Expr(cx.expr(p))),
            }),
            Some(z::Press::Write(w)) => Some(Press::Write {
                cluster: w.cluster,
                attr: w.attr,
                ty: ZclType(w.zcl_type),
                value: scalar(&w.value),
                mfr: w.mfr,
            }),
            Some(z::Press::Tuya { dp, value }) => Some(Press::Tuya {
                dp: dp.dp,
                ty: tuya_ty(dp.ty),
                value: scalar(value),
            }),
        },
        Box::new,
    );
    d.reset_after = cx.opt_expr(&m.reset_after);
    d.present_if = cx.opt_expr(&m.present_if);
    d.invert = m.invert.unwrap_or(false);
    Ok(d)
}

fn patch(e: &z::Entity) -> EntityPatch {
    EntityPatch {
        report: e.report.as_ref().map(report),
        mul: num(&e.mul),
        div: num(&e.div),
        offset: num(&e.offset),
        precision: e.precision,
        invalid: num(&e.invalid),
        min: num(&e.min),
        max: num(&e.max),
        step: num(&e.step),
        name: e.more().name.clone(),
        enabled: e.enabled,
        category: e.category.and_then(|c| Category::parse(c.as_str())),
        device_class: table(e.device_class, zdef::enums::DEVICE_CLASSES),
        unit: table(e.unit, zdef::enums::UNITS),
        invert: e.more().invert,
    }
}

fn name_match(m: &z::NameMatch) -> StrMatch {
    match m {
        z::NameMatch::Exact(s) => StrMatch::Exact(s.clone()),
        z::NameMatch::Any(v) => StrMatch::Any(v.clone()),
        z::NameMatch::Prefix(p) => StrMatch::Prefix(p.clone()),
    }
}

fn range(r: &z::VersionRange) -> (u32, u32) {
    (
        r.min.unwrap_or(0).clamp(0, i64::from(u32::MAX)) as u32,
        r.max
            .unwrap_or(i64::from(u32::MAX))
            .clamp(0, i64::from(u32::MAX)) as u32,
    )
}

fn clause(c: &z::MatchClause) -> MatchClause {
    MatchClause {
        manufacturer: c.manufacturer.as_ref().map(name_match),
        model: c.model.as_ref().map(name_match),
        mfr_code: c.mfr_code,
        app_version: c.app_version.as_ref().map(range),
        stack_version: c.stack_version.as_ref().map(range),
        hw_version: c.hw_version.as_ref().map(range),
        sw_build: c.sw_build.as_ref().map(name_match),
        power: c.power.and_then(|p| PowerKind::parse(p.as_str())),
        endpoints: c
            .endpoints
            .iter()
            .map(|(ep, m)| EpMatch {
                ep: *ep,
                profile: m.profile,
                device_id: m.device_id,
                in_clusters: m.in_clusters.clone(),
                out_clusters: m.out_clusters.clone(),
            })
            .collect(),
        gp: c.gp.as_ref().map(|g| GpMatch {
            device_id: g.device_id,
            manufacturer_id: g.manufacturer_id,
            model_id: g.model_id.map(|m| (m.value, m.mask.unwrap_or(0xFFFF))),
            src_id: g.src_id,
            ieee_prefix: g.ieee.as_ref().and_then(|h| {
                let n = (h.len() / 2).min(8) as u8;
                // zdefc checks the digits, the CBOR decoder does not: an
                // uploaded definition may put a character across byte 16.
                let padded = format!("{h:0<16}");
                u64::from_str_radix(padded.get(..16)?, 16)
                    .ok()
                    .map(|v| (v, n))
            }),
            commands: g.commands.clone(),
            server_clusters: g
                .clusters
                .as_ref()
                .map(|c| c.server.clone())
                .unwrap_or_default(),
            client_clusters: g
                .clusters
                .as_ref()
                .map(|c| c.client.clone())
                .unwrap_or_default(),
        }),
    }
}

fn configure(cx: &Cx, op: &z::ConfigureOp) -> ConfigureOp {
    match op {
        z::ConfigureOp::Bind { ep, clusters } => ConfigureOp::Bind {
            ep: *ep,
            clusters: clusters.clone(),
        },
        z::ConfigureOp::Write(w) => ConfigureOp::Write {
            ep: w.ep,
            cluster: w.cluster,
            attr: w.attr,
            ty: ZclType(w.zcl_type),
            value: scalar(&w.value),
            mfr: w.mfr,
        },
        z::ConfigureOp::Read {
            ep,
            cluster,
            attrs,
            mfr,
        } => ConfigureOp::Read {
            ep: *ep,
            cluster: *cluster,
            attrs: attrs.clone(),
            mfr: *mfr,
        },
        z::ConfigureOp::Report {
            ep,
            cluster,
            attr,
            zcl_type,
            report: r,
            mfr,
        } => ConfigureOp::Report {
            ep: *ep,
            cluster: *cluster,
            attr: *attr,
            ty: ZclType(*zcl_type),
            report: report(r),
            mfr: *mfr,
        },
        z::ConfigureOp::Cmd {
            ep,
            cluster,
            id,
            mfr,
            payload,
        } => ConfigureOp::Cmd {
            ep: *ep,
            cluster: *cluster,
            id: *id,
            mfr: *mfr,
            payload: payload
                .as_ref()
                .map_or(PressPayload::Bytes(Vec::new()), |p| {
                    PressPayload::Expr(cx.expr(p))
                }),
        },
        z::ConfigureOp::Group { ep, group } => ConfigureOp::Group {
            ep: *ep,
            group: *group,
        },
        z::ConfigureOp::Checkin { interval_qs } => ConfigureOp::Checkin {
            interval_qs: *interval_qs,
        },
    }
}

/// Converts a loaded `zdef` definition. The result keeps all of it
/// ([`Definition::zdef`]: what the hub stores, sends and lists it from).
pub fn adapt(
    zd: z::Definition,
    source: LayerSource,
    content_hash: Option<String>,
) -> Result<Definition, AdaptError> {
    build(zd, source, content_hash, true)
}

/// [`adapt`] for a definition that is only resolved, then dropped: `zd` is
/// taken apart as it is converted, so that the two never hold the same
/// data. [`Definition::zdef`] keeps what a resolution reads (the match
/// clauses and the extension keys), and [`Definition::matches`] is empty.
pub fn adapt_to_resolve(
    zd: z::Definition,
    source: LayerSource,
    content_hash: Option<String>,
) -> Result<Definition, AdaptError> {
    build(zd, source, content_hash, false)
}

/// `v`'s value: a copy when `v` is kept, else moved out of it.
fn take<T: Clone + Default>(v: &mut T, keep: bool) -> T {
    if keep { v.clone() } else { std::mem::take(v) }
}

/// [`adapt`]; the parts that need much stack are out of line: a template's
/// parameters are decoded, and the definition was, under this frame.
#[inline(never)]
fn build(
    mut zd: z::Definition,
    source: LayerSource,
    content_hash: Option<String>,
    keep: bool,
) -> Result<Definition, AdaptError> {
    let of = content_hash
        .as_deref()
        .and_then(|h| u64::from_str_radix(h.get(..16)?, 16).ok())
        .unwrap_or(0);
    let cx = Cx {
        consts: take(&mut zd.consts, keep).into(),
        of,
    };
    let source = if zd.is_fragment() {
        LayerSource::SelfDescription
    } else {
        source
    };
    let id = zd.id.clone().unwrap_or_else(|| {
        if zd.is_fragment() {
            "self-description".into()
        } else {
            "unnamed".into()
        }
    });
    let mut d = Definition::new(id, source);
    identity(&mut d, &mut zd, keep);
    behaviour(&mut d, &cx, &mut zd, keep);
    entities(&mut d.entities, &cx, &mut zd.entities, keep)?;
    if !keep {
        zd.entities = Vec::new();
    }
    templates(&mut d.templates, &zd);
    // What the family templates need that this firmware lacks is required
    // (refused and named like a missing feature, 8.5).
    let lacks = crate::templates::unsupported(&d);
    d.requires.extend(lacks);
    d.mfr = zd.mfr;
    d.content_hash = content_hash;
    d.zdef = Some(Arc::new(zd));
    Ok(d)
}

/// The names, versions, match clauses and required features of `zd`.
#[inline(never)]
fn identity(d: &mut Definition, zd: &mut z::Definition, keep: bool) {
    d.revision = zd.revision.unwrap_or(1);
    d.vendor = take(&mut zd.vendor, keep).unwrap_or_default();
    d.model = take(&mut zd.model, keep).unwrap_or_default();
    if keep {
        d.matches = zd.match_.iter().map(clause).collect();
    }
    d.white_label = take(&mut zd.white_label, keep)
        .into_iter()
        .map(|mut w| WhiteLabel {
            vendor: w.vendor.take().unwrap_or_else(|| d.vendor.clone()),
            model: w.model.take().unwrap_or_else(|| d.model.clone()),
            select: w,
        })
        .collect();
    // A code this build does not know stays, as `feature N`: no hub has a
    // feature by that name, so the definition is refused (8.5) wherever it
    // is checked (shard install, bank and fetched candidates) instead of
    // being run without it.
    d.requires = zd.requires.iter().map(|f| feature_name(*f)).collect();
    d.priority = zd.priority.unwrap_or(0) as i32;
    d.endpoints = take(&mut zd.endpoints, keep).into_iter().collect();
}

/// The device fields, generic knobs, configure ops, rules and flags of
/// `zd`.
#[inline(never)]
fn behaviour(d: &mut Definition, cx: &Cx, zd: &mut z::Definition, keep: bool) {
    if let Some(dev) = &zd.device {
        d.device = DeviceFields {
            power: dev.power.and_then(|p| PowerKind::parse(p.as_str())),
            sleepy: dev.sleepy,
            battery: dev.battery.as_ref().map(|b| match b {
                z::Battery::Linear { min_mv, max_mv } => {
                    BatteryCurve::Linear(f64::from(*min_mv), f64::from(*max_mv))
                }
                z::Battery::Curve(n) => BatteryCurve::Named(n.as_str().to_string()),
            }),
            checkin_s: dev.checkin_s,
            availability_timeout_s: dev.availability.and_then(|a| a.timeout_s).map(u64::from),
            ota: dev.ota,
        };
    }
    if let Some(g) = &zd.generic {
        d.generic = GenericKnobs {
            exclude: g.exclude.clone(),
            only_endpoints: (!g.only_endpoints.is_empty()).then(|| g.only_endpoints.clone()),
            patch: g.patch.iter().map(|(k, e)| (k.clone(), patch(e))).collect(),
            disable: g.disable.unwrap_or(false),
        };
    }
    d.self_description = match zd.self_description {
        Some(z::SelfDescription::Ignore) => SelfDescMode::Ignore,
        Some(z::SelfDescription::Under) => SelfDescMode::Under,
        _ => SelfDescMode::Over,
    };
    d.configure = zd.configure.iter().map(|o| configure(cx, o)).collect();
    if !keep {
        zd.configure = Vec::new();
    }
    d.ignore = zd
        .ignore
        .iter()
        .map(|r| IgnoreRule {
            ep: r.ep,
            cluster: r.cluster,
            cmd: r.cmd,
        })
        .collect();
    d.tuya = zd.tuya.as_ref().map(|t| {
        let mut f = TuyaFlags::default();
        f.time_sync = match t.time_sync {
            Some(z::TimeSync::Epoch1970) => TimeSync::Epoch1970,
            Some(z::TimeSync::Epoch2000) => TimeSync::Epoch2000,
            _ => TimeSync::Off,
        };
        f.force_time_sync_s = t.force_time_sync_s;
        f.magic_packet = t.magic_packet.unwrap_or(false);
        if let Some(q) = &t.query {
            f.query_on_configure = q.configure;
            f.query_on_announce = q.announce;
            f.query_interval_s = q.interval_s;
        }
        f.bind_basic = t.bind_basic.unwrap_or(false);
        f.gateway_status = t.gateway_status.unwrap_or(true);
        f.send = if t.send == Some(z::TuyaSend::SendData) {
            TuyaSend::SendData
        } else {
            TuyaSend::DataRequest
        };
        f.mcu_version = t.mcu_version.unwrap_or(false);
        f.optimistic = t.optimistic.unwrap_or(false);
        f.dedup = t.dedup.unwrap_or(true);
        f
    });
    d.gp = zd.gp.as_ref().map(|g| GpFlags {
        report_interval_s: g.report_interval_s,
        security_min: g.security_min,
        ignore_commands: g.ignore_commands.clone(),
    });
}

/// `from` converted; unless it is kept, each entity is freed as soon as it
/// is converted.
#[inline(never)]
fn entities(
    to: &mut Vec<EntityDef>,
    cx: &Cx,
    from: &mut [z::Entity],
    keep: bool,
) -> Result<(), AdaptError> {
    to.reserve_exact(from.len());
    for e in from {
        to.push(entity(cx, e)?);
        if !keep {
            *e = z::Entity::default();
        }
    }
    Ok(())
}

#[inline(never)]
fn templates(to: &mut Vec<Template>, zd: &z::Definition) {
    to.reserve_exact(zd.templates.len());
    for t in &zd.templates {
        to.push(Template {
            name: t.name.as_str().to_string(),
            params: t
                .params
                .as_deref()
                .map_or(serde_json::Value::Null, crate::templates::params_from_cbor),
        });
    }
}

/// The name of feature `code` (8.5); `feature N` for a code this build
/// does not know.
pub fn feature_name(code: u16) -> String {
    match zdef::enums::Feature::from_code(u64::from(code)) {
        Some(x) => x.as_str().to_string(),
        None => format!("feature {code}"),
    }
}

/// A feature name as this build names it: `feature N` saved by an older
/// build becomes the name of code N if this build knows it.
pub fn canonical_feature(name: &str) -> String {
    match name
        .strip_prefix("feature ")
        .and_then(|n| n.parse::<u16>().ok())
    {
        Some(code) => feature_name(code),
        None => name.to_string(),
    }
}

/// The `zdef` features this engine implements: all of v1 (not `wasm`) and
/// the vendor templates (17.4) `tuya_metering_zero_debounce`, `tuya` and
/// `lumi` ([`crate::templates`]; what a family template needs beyond the
/// helpers implemented is a required `template.<family>.<item>`).
pub fn hub_features() -> zdef::HubFeatures {
    use zdef::enums::TemplateName as T;
    zdef::HubFeatures::v1()
        .with(T::TuyaMeteringZeroDebounce.feature())
        .with(T::Tuya.feature())
        .with(T::Lumi.feature())
}

/// The hub's load path for CBOR (catalog, uploads, fetched definitions,
/// self-descriptions): `zdef::load` + [`adapt`].
pub fn load_cbor(cbor: &[u8], source: LayerSource) -> Result<Definition, AdaptError> {
    load_with(cbor, source, true)
}

/// [`load_cbor`] with [`adapt_to_resolve`].
pub fn load_to_resolve(cbor: &[u8], source: LayerSource) -> Result<Definition, AdaptError> {
    load_with(cbor, source, false)
}

fn load_with(cbor: &[u8], source: LayerSource, keep: bool) -> Result<Definition, AdaptError> {
    let zd = zdef::load(cbor, &hub_features()).map_err(|e| AdaptError(e.to_string()))?;
    let hash = zdef::ContentHash::of(cbor);
    build(zd, source, Some(format!("{hash}")), keep)
}

/// The engine fingerprint as a `zdef` identity.
pub fn zdef_fingerprint(fp: &Fingerprint) -> zdef::Fingerprint {
    let u8v = |v: Option<u32>| v.map(|x| x.min(255) as u8);
    zdef::Fingerprint {
        manufacturer_name: fp.manufacturer_name.clone(),
        model_id: fp.model_id.clone(),
        mfr_code: fp.mfr_code,
        logical_type: fp.logical_type.map(|l| match l {
            crate::zdo::LogicalType::Coordinator => 0,
            crate::zdo::LogicalType::Router => 1,
            crate::zdo::LogicalType::EndDevice => 2,
            crate::zdo::LogicalType::Unknown => 7,
        }),
        power_source: fp.power_source,
        rx_on_when_idle: fp.rx_on_when_idle,
        app_version: u8v(fp.app_version),
        stack_version: u8v(fp.stack_version),
        hw_version: u8v(fp.hw_version),
        zcl_version: u8v(fp.zcl_version),
        date_code: fp.date_code.clone(),
        sw_build_id: fp.sw_build_id.clone(),
        endpoints: fp
            .endpoints
            .iter()
            .map(|e| zdef::matching::Endpoint {
                ep: e.ep,
                profile: e.profile,
                device_id: e.device_id,
                in_clusters: e.in_clusters.clone(),
                out_clusters: e.out_clusters.clone(),
            })
            .collect(),
        self_description: fp.self_description.as_ref().and_then(|h| {
            let b: Vec<u8> = (0..h.len() / 2)
                .filter_map(|i| u8::from_str_radix(h.get(2 * i..2 * i + 2)?, 16).ok())
                .collect();
            b.try_into().ok()
        }),
    }
}

/// The GP part of the fingerprint as a `zdef` identity.
pub fn zdef_gp_fingerprint(g: &crate::fingerprint::GpFingerprint) -> zdef::GpFingerprint {
    zdef::GpFingerprint {
        gpd_id: match g.gpd_id {
            crate::gp::types::GpdId::SrcId(s) => zdef::matching::GpdId::SrcId(s),
            crate::gp::types::GpdId::Ieee { ieee, endpoint } => {
                zdef::matching::GpdId::Ieee { ieee, ep: endpoint }
            }
        },
        device_id: g.device_id,
        manufacturer_id: g.manufacturer_id,
        model_id: g.model_id,
        commands: g.commands.clone(),
        server_clusters: g.server_clusters.clone(),
        client_clusters: g.client_clusters.clone(),
        switch_info: g
            .switch_info
            .map(|(contacts, switch_type)| zdef::matching::GpSwitchInfo {
                contacts,
                switch_type,
                contact_status: 0,
            }),
        security_level: Some(g.security_level),
    }
}

/// `zdef::matching` score of a definition for a device.
pub fn zdef_score(zd: &z::Definition, fp: &Fingerprint) -> Option<u32> {
    let s = match &fp.gp {
        Some(g) => zd.match_score(zdef::Identity::Gp(&zdef_gp_fingerprint(g))),
        None => zd.match_score(zdef::Identity::Zigbee(&zdef_fingerprint(fp))),
    };
    s.map(u32::from)
}

/// Self-description decoder backed by `zdef` (12.3 step 5).
#[derive(Debug, Default, Clone, Copy)]
pub struct ZdefSchemaDecoder;

impl crate::hub::SchemaDecoder for ZdefSchemaDecoder {
    fn decode(&self, cbor: &[u8]) -> Result<Definition, String> {
        let d = load_cbor(cbor, LayerSource::SelfDescription).map_err(|e| e.0)?;
        if d.source != LayerSource::SelfDescription {
            return Err("not a definition fragment".into());
        }
        Ok(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::{ExprCtx, ExprEnv, Value};

    fn load(src: &str) -> Definition {
        let c = zdefc::compile_str(src, zdefc::Format::Yaml, &zdefc::Options::default())
            .unwrap_or_else(|e| panic!("{e:?}"));
        load_cbor(&c.cbor, LayerSource::Catalog).unwrap()
    }

    struct Opts;
    impl ExprEnv for Opts {
        fn opt(&self, k: &str) -> Value {
            if k == "sensitivity" {
                Value::Int(2)
            } else {
                Value::Null
            }
        }
    }

    /// A definition decoded again (for each device of a model fetched on
    /// demand) has entity definitions equal to the first decode's, its
    /// expressions and its family templates' included: the engine keeps
    /// them once, not once per device.
    #[test]
    fn a_definition_decoded_again_has_equal_entity_definitions() {
        let src = "zdef: 1\nid: t/again\nrevision: 1\nvendor: T\nmodel: M\nmatch: [{model: lumi.sensor_switch.aq2}]\n\
                   templates:\n  - name: lumi\n    params:\n      features: {lumi_action: {}, lumi_basic: {}}\n      \
                   keys: [action, battery, power_outage_count, voltage]\n\
                   entities:\n  - key: low\n    platform: binary_sensor\n    tuya: [35, value]\n    from: x == 1\n";
        let (a, b) = (load(src), load(src));
        assert!(
            a.entities.iter().any(|e| e.value.transforms.from.is_some()),
            "{:?}",
            a.entities
        );
        assert_eq!(a.entities, b.entities);
        let (xa, xb) = (crate::templates::expand(&a), crate::templates::expand(&b));
        assert!(xa.entities.len() >= 3, "{:?}", xa.entities);
        assert_eq!(xa.entities, xb.entities);
        // Different code is not the same function.
        let c = load(&src.replace("x == 1", "x == 2"));
        assert_ne!(a.entities, c.entities);
    }

    /// An entity definition's expressions keep their constants, not the
    /// whole `zdef` definition (its matches, white labels, other entities):
    /// the engine keeps entity definitions for as long as devices use them.
    #[test]
    fn expressions_keep_the_constants_not_the_definition() {
        let src = "zdef: 1\nid: t/consts\nrevision: 1\nvendor: T\nmodel: M\nmatch: [{model: M}]\n\
                   entities:\n  - key: mode\n    platform: sensor\n    tuya: [4, value]\n    from: x * 2.5\n";
        let d = load(src);
        let z = d.zdef.clone().unwrap();
        let e = d.entities[0].clone();
        drop(d);
        assert_eq!(Arc::strong_count(&z), 1);
        let from = e.value.transforms.from.as_ref().unwrap();
        assert_eq!(
            from.eval(&ExprCtx::with_x(Value::Int(2), &Opts)).as_f64(),
            Some(5.0)
        );
    }

    /// Text that is not hex where the adapter reads hex (a GP clause's
    /// IEEE prefix in an uploaded definition's CBOR, which zdefc would have
    /// refused; a fingerprint's self-description hash from a stored
    /// snapshot): a character of more than one byte across a slice bound
    /// panicked.
    #[test]
    fn hex_fields_with_other_characters_do_not_panic() {
        let src = include_str!("../../../definitions/examples/gp-zigbee-rs-switch.yaml");
        let c = zdefc::compile_str(src, zdefc::Format::Yaml, &zdefc::Options::default()).unwrap();
        let mut d = zdef::decode(&c.cbor).unwrap();
        d.match_[0].gp.as_mut().unwrap().ieee = Some(format!("{}é", "a".repeat(15)));
        let def = load_cbor(&d.encode().unwrap(), LayerSource::User).unwrap();
        assert_eq!(def.matches[0].gp.as_ref().unwrap().ieee_prefix, None);

        let fp = Fingerprint {
            self_description: Some(format!("a{}", "é".repeat(16))),
            ..Fingerprint::default()
        };
        assert_eq!(zdef_fingerprint(&fp).self_description, None);
    }

    /// A unit appended to the table (zhc's absolute humidity in g/m³)
    /// reaches the entity; a unit code past this build's table, as an older
    /// hub sees one of a newer catalog, keeps the entity without a unit.
    #[test]
    fn appended_unit_and_unit_code_from_a_newer_table() {
        let src = r#"
zdef: 1
id: test/abs_humidity
revision: 1
vendor: Test
model: AH
match: [{manufacturer: Test, model: AH}]
entities:
  - {key: absolute_humidity, platform: sensor, device_class: absolute_humidity, unit: "g/m³", state_class: measurement, zcl: {cluster: 0xFC00, attr: 0, type: u16}}
"#;
        assert_eq!(load(src).entities[0].unit.as_deref(), Some("g/m³"));

        let c = zdefc::compile_str(src, zdefc::Format::Yaml, &zdefc::Options::default()).unwrap();
        let mut d = zdef::decode(&c.cbor).unwrap();
        let newer = zdef::enums::UNITS.len() as u16;
        d.entities[0].unit = Some(zdef::enums::TableRef::Unknown(newer));
        let def = load_cbor(&d.encode().unwrap(), LayerSource::Catalog).unwrap();
        assert_eq!(def.entities.len(), 1);
        assert_eq!(def.entities[0].unit, None);
        assert_eq!(
            def.entities[0].device_class.as_deref(),
            Some("absolute_humidity")
        );
    }

    const TRV: &str = r#"
zdef: 1
id: test/trv
revision: 1
vendor: Test
model: TRV
match: [{manufacturer: _TZE200_test, model: TS0601, logical_type: end_device, x-priority: 1}]
x-partial: true
tuya: {time_sync: "1970", query: [configure, {interval_s: 30}]}
configure:
  - cmd: {cluster: 0xEF00, id: 0x10, payload: 'pack("u8 u16be", int(opt.sensitivity ?? 1), 0x0102)'}
entities:
  - {key: schedule, platform: text, tuya: [101, raw], codec: {tuya_schedule_week: {variant: trv602z}}}
  - {key: schedule_mon, platform: text, tuya: [102, raw], codec: {tuya_schedule_day: {day: 1, transitions: 4}}}
  - {key: mode, platform: select, tuya: [2, enum], map: {0: auto, 1: manual}}
  - {key: child_lock, platform: switch, tuya: [7, bool], map: {"false": unlocked, "true": locked}}
"#;

    #[test]
    fn configure_payload_schedule_week_and_flags() {
        let d = load(TRV);
        let ConfigureOp::Cmd {
            payload: PressPayload::Expr(x),
            ..
        } = &d.configure[0]
        else {
            panic!("{:?}", d.configure)
        };
        let v = x.eval(&ExprCtx {
            x: Value::Null,
            payload: None,
            last: None,
            env: &Opts,
        });
        assert_eq!(v, Value::Bytes(vec![2, 1, 2]));
        let week = d.entities[0].value.transforms.codec.clone().unwrap();
        assert_eq!(
            week,
            Codec::TuyaScheduleWeek {
                variant: zdef::enums::ScheduleVariant::Trv602z,
                transitions: 6,
                scale: 10,
                min: 5,
                max: 35
            }
        );
        let t = d.tuya.unwrap();
        assert!(t.query_on_configure && !t.query_on_announce);
        assert_eq!(t.query_interval_s, Some(30));
        assert_eq!(t.time_sync, TimeSync::Epoch1970);
        assert_eq!(
            d.entities[3].value.transforms.map,
            vec![(0, "unlocked".into()), (1, "locked".into())]
        );
        let z = d.zdef.as_ref().unwrap();
        assert_eq!(z.ext.len(), 1);
        assert_eq!(
            z.match_[0].logical_type,
            Some(zdef::enums::LogicalType::EndDevice)
        );
    }

    /// A family template's helper the hub does not implement is a required
    /// feature it lacks (`template.<family>.<helper>`): such a catalog
    /// definition is skipped, not half-loaded; a template it does not know
    /// at all is refused by `zdef::load`.
    #[test]
    fn templates_are_required_features() {
        let with = |t: &str| {
            let src = TRV.replace(
                "x-partial: true\n",
                &format!("x-partial: true\ntemplates: [{t}]\n"),
            );
            zdefc::compile_str(&src, zdefc::Format::Yaml, &zdefc::Options::default()).unwrap()
        };
        let c =
            with("{name: tuya, params: {features: {tuya_light: {color: true}}, keys: [light]}}");
        assert_eq!(c.def.templates[0].name, zdef::enums::TemplateName::Tuya);
        let d = load_cbor(&c.cbor, LayerSource::Catalog).unwrap();
        assert_eq!(
            crate::resolve::missing_features(&d, crate::resolve::HUB_FEATURES),
            ["template.tuya.expose.light", "template.tuya.tuya_light"]
        );
        let c =
            with("{name: tuya, params: {features: {operation_mode: {}}, keys: [operation_mode]}}");
        let d = load_cbor(&c.cbor, LayerSource::Catalog).unwrap();
        assert!(crate::resolve::missing_features(&d, crate::resolve::HUB_FEATURES).is_empty());
        let e = load_cbor(&with("{name: hue_light}").cbor, LayerSource::Catalog).unwrap_err();
        assert!(e.0.contains("template.hue_light"), "{}", e.0);
    }

    /// A feature code this build does not know is kept (`feature N`), so
    /// the definition is skipped where `adapt` alone decodes it (bank
    /// candidates, the shard install) as `load_cbor` would refuse it.
    #[test]
    fn unknown_feature_codes_are_required_features() {
        let c = zdefc::compile_str(TRV, zdefc::Format::Yaml, &zdefc::Options::default()).unwrap();
        let mut zd = c.def.clone();
        zd.requires.push(99);
        assert!(load_cbor(&zd.encode().unwrap(), LayerSource::Catalog).is_err());
        let d = adapt(zd, LayerSource::Catalog, None).unwrap();
        assert!(
            d.requires.contains(&"feature 99".to_string()),
            "{:?}",
            d.requires
        );
        assert_eq!(
            crate::resolve::missing_features(&d, crate::resolve::HUB_FEATURES),
            ["feature 99"]
        );
    }
}
