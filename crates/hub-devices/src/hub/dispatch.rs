//! Frame dispatch (2, rule 2): per-device dispatch tables, attribute
//! reports and commands applied to entity values, triggers and events.

use super::*;

/// Attributes whose value changes the generic entity set or capabilities.
pub(super) fn is_structural(cluster: u16, attr: u16) -> bool {
    matches!(
        (cluster, attr),
        (cl::IAS_ZONE, 0x0001)
            | (cl::COLOR, 0x400A..=0x400C)
            | (cl::THERMOSTAT, 0x001B | 0x0015 | 0x0016)
            | (cl::FAN_CONTROL, 0x0001)
            | (cl::METERING, 0x0300)
            | (
                cl::BINARY_INPUT | cl::ANALOG_INPUT | cl::MULTISTATE_INPUT,
                0x001C
            )
    ) || matches!(
        (cluster, attr),
        (cl::ON_OFF, 0x4003)
            | (cl::LEVEL, 0x0010 | 0x0011)
            | (cl::OCCUPANCY, 0x0010)
            | (cl::POWER_CONFIG, 0x0020 | 0x0021)
            | (cl::DEVICE_TEMPERATURE, 0)
            | (cl::THERMOSTAT, 0x0010 | 0x0008)
            | (cl::WINDOW_COVERING, 0x0009)
            | (cl::METERING, 0x0400)
            | (cl::ELECTRICAL, 0x0510 | 0x0300)
            | (cl::DIAGNOSTICS, 0x011C | 0x011D)
    )
}

/// The value definition of `(entity, part)`.
pub(crate) fn value_of(e: &EntityDef, p: Option<usize>) -> &ValueDef {
    p.map_or(&e.value, |i| &e.parts[i].1)
}

/// Applies a decoded value to an entity (or part).
pub(crate) fn set_value(d: &mut Device, i: usize, part: Option<&str>, v: Value, now: Millis) {
    let e = &mut d.entities[i];
    let changed = match part {
        None => {
            let c = !e.state.value_is(&v);
            e.state.set_value(v);
            c
        }
        Some(p) => match e.state.parts_mut().get_mut(p) {
            Some(x) => {
                let c = *x != v;
                *x = v;
                c
            }
            None => {
                e.state.parts_mut().insert(crate::intern::Sym::new(p), v);
                true
            }
        },
    };
    e.state.set_reported(Stamp::at(now));
    e.state.set_restored(false);
    if changed || e.state.last_changed().is_none() {
        e.state.set_changed(Stamp::at(now));
    }
    if let Some(c) = e.state.cold_if_set() {
        c.pending = None;
    }
}

/// Whether trigger `t` lets the frame through (`when`).
fn passes(t: &Trigger, ctx: &ExprCtx<'_>) -> bool {
    t.when
        .as_ref()
        .is_none_or(|w| w.eval(ctx).truthy() == Some(true))
}

/// Evaluates a trigger: `when`, `event`, `attrs`.
pub(crate) fn eval_trigger(
    t: &Trigger,
    x: Value,
    payload: &[u8],
    last: Option<&str>,
    env: &dyn ExprEnv,
) -> Option<(String, Map<String, J>)> {
    let ctx = ExprCtx {
        x,
        payload: Some(payload),
        last,
        env,
    };
    if !passes(t, &ctx) {
        return None;
    }
    let et = match &t.event {
        EventSel::Fixed(s) => s.clone(),
        EventSel::Expr(e) => match e.eval(&ctx) {
            Value::Str(s) => s,
            _ => return None,
        },
    };
    let mut attrs = Map::new();
    for (k, e) in &t.attrs {
        let v = e.eval(&ctx);
        if !v.is_null() {
            attrs.insert(k.clone(), v.to_json());
        }
    }
    Some((et, attrs))
}

/// One entry of a dispatch table: a key and the entity value it feeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    key: DKey,
    entity: u16,
    part: u8,
}

impl Hit {
    /// `(entity index, part index)`.
    pub fn at(&self) -> (usize, Option<usize>) {
        let part = (self.part != u8::MAX).then_some(usize::from(self.part));
        (usize::from(self.entity), part)
    }
}

/// A device's dispatch table: the entity values (index, part) each key
/// feeds, sorted by key (in entity order within one); none until the
/// device's entities are first made. Devices with equal tables (devices of
/// a model) share one.
#[derive(Debug, Clone, Default)]
pub struct Dispatch(Option<std::sync::Arc<[Hit]>>);

impl Dispatch {
    /// Whether the table was made.
    pub fn built(&self) -> bool {
        self.0.is_some()
    }

    /// Whether `o` is the same table (not only an equal one).
    #[cfg(test)]
    pub(crate) fn shared_with(&self, o: &Self) -> bool {
        matches!((&self.0, &o.0), (Some(a), Some(b)) if std::sync::Arc::ptr_eq(a, b))
    }

    /// The entity values `k` feeds.
    pub fn get(&self, k: &DKey) -> &[Hit] {
        let t = self.0.as_deref().unwrap_or_default();
        let from = t.partition_point(|h| h.key < *k);
        let to = from + t[from..].partition_point(|h| h.key == *k);
        &t[from..to]
    }
}

/// Builds the dispatch table of a device.
pub(crate) fn build_dispatch(d: &Device) -> Dispatch {
    let mut t: Vec<Hit> = Vec::new();
    for (i, e) in d.entities.iter().enumerate() {
        if e.orphaned {
            continue;
        }
        let Ok(entity) = u16::try_from(i) else {
            break;
        };
        let mut add = |vd: &ValueDef, p: Option<usize>| {
            let k = match &vd.binding {
                Binding::Zcl(z) => Some(DKey::Attr(e.r.ep, z.cluster, z.attr, z.mfr)),
                Binding::Struct {
                    cluster, attr, mfr, ..
                } => Some(DKey::Attr(e.r.ep, *cluster, *attr, *mfr)),
                Binding::Tuya { dp, .. } => Some(DKey::Tuya(*dp)),
                Binding::Gp(GpBinding::Report {
                    cluster, attr, mfr, ..
                }) => Some(DKey::GpAttr(*cluster, *attr, *mfr)),
                Binding::Gp(GpBinding::Cmd(c)) => Some(DKey::GpCmd(*c)),
                _ => None,
            };
            let part = match p {
                None => Some(u8::MAX),
                Some(p) => u8::try_from(p).ok().filter(|p| *p != u8::MAX),
            };
            if let (Some(key), Some(part)) = (k, part) {
                // After the entries of the same key (entity order).
                let at = t.partition_point(|h| h.key <= key);
                t.insert(at, Hit { key, entity, part });
            }
        };
        add(&e.r.def.value, None);
        for (pi, (_, vd)) in e.r.def.parts.iter().enumerate() {
            add(vd, Some(pi));
        }
    }
    Dispatch(Some(t.into()))
}

impl<T: ZigbeeTransport> Hub<T> {
    /// Devices wait for [`Self::resolve_next`].
    pub fn resolve_due(&self) -> bool {
        !self.unresolved.is_empty()
    }

    /// Resolves the next device that waits ([`HubConfig::resolve_later`]).
    pub fn resolve_next(&mut self, now: Millis) {
        if let Some(id) = self.unresolved.pop_front() {
            self.resolve_again(&id, now);
        }
    }

    pub(super) fn maybe_reresolve(&mut self, id: &str, now: Millis) {
        if !self.cfg.resolve_later {
            self.resolve_again(id, now);
        } else if !self.unresolved.iter().any(|u| u == id) {
            self.unresolved.push_back(id.to_string());
        }
    }

    fn resolve_again(&mut self, id: &str, now: Millis) {
        let interviewing = self.devices.get(id).is_some_and(|d| {
            matches!(
                d.interview,
                InterviewStep::NodeDesc
                    | InterviewStep::ActiveEp
                    | InterviewStep::SimpleDesc(_)
                    | InterviewStep::Basic(_)
            )
        });
        if !interviewing {
            self.resolve_device(id, now);
            self.redo_configure(id, now);
        }
    }

    pub(crate) fn dispatch_attrs(
        &mut self,
        id: &str,
        ep: u8,
        cluster: u16,
        mfr: Option<u16>,
        recs: &[(u16, TypedValue)],
        push: bool,
        now: Millis,
    ) {
        let Some(d) = self.devices.get(id).filter(|d| d.dispatch.built()) else {
            return;
        };
        let mut work: Vec<(usize, Option<usize>, Value)> = Vec::new();
        let mut unknown = Vec::new();
        for (attr, tv) in recs {
            let mut hit = false;
            {
                for (i, p) in d
                    .dispatch
                    .get(&DKey::Attr(ep, cluster, *attr, mfr))
                    .iter()
                    .map(Hit::at)
                {
                    hit = true;
                    let e = &d.entities[i];
                    let vd = value_of(&e.r.def, p);
                    let raw = match &vd.binding {
                        Binding::Struct { tag, .. } => match &tv.value {
                            ZclValue::Octets(b) => crate::codec::decode_tagged(b)
                                .into_iter()
                                .find(|(t, _)| t == tag)
                                .map_or(Value::Null, |(_, v)| values::from_zcl(&v.value)),
                            // A ZCL structure (Xiaomi Basic 0xFF02): the
                            // tag is the element's index.
                            ZclValue::Struct(items) => items
                                .get(usize::from(*tag))
                                .map_or(Value::Null, |(_, v)| values::from_zcl(v)),
                            _ => Value::Null,
                        },
                        _ => values::from_zcl(&tv.value),
                    };
                    if matches!(vd.binding, Binding::Struct { .. }) && raw.is_null() {
                        continue;
                    }
                    work.push((i, p, raw));
                }
            }
            if !hit {
                unknown.push((*attr, format!("{:?}", tv.value)));
            }
        }
        if let Some(d) = self.devices.get_mut(id) {
            for (a, v) in unknown {
                d.diag.more.unknown_attrs.insert((ep, cluster, a), v);
            }
        }
        // A spray can finish before the Default Response to On. Do not let
        // that response later overwrite the device's own state.
        if push
            && ep == 1
            && cluster == cl::ON_OFF
            && mfr.is_none()
            && recs
                .iter()
                .any(|(a, v)| *a == 0 && matches!(v.value, ZclValue::Bool(Some(_))))
            && self.devices.get(id).and_then(|d| d.ident().model_id())
                == Some(crate::generic::AIR_FRESHENER)
        {
            for p in self
                .pending
                .values()
                .filter(|p| p.device == id && p.req.cluster == cluster && p.req.dst_ep == ep)
            {
                if let Purpose::Command(ticket) = p.purpose
                    && let Some(tk) = self.tickets.get_mut(&ticket)
                {
                    tk.clear_optimistic();
                }
            }
        }
        self.apply_raw(id, work, push, now);
    }

    /// Decodes raw values for `(entity, part)` and applies them; `push`:
    /// the device sent them on its own (see [`Self::publish`]).
    pub(crate) fn apply_raw(
        &mut self,
        id: &str,
        work: Vec<(usize, Option<usize>, Value)>,
        push: bool,
        now: Millis,
    ) {
        if work.is_empty() {
            return;
        }
        let tz = self.cfg.tz_offset_s;
        let Some(d) = self.devices.get(id) else {
            return;
        };
        let mut decoded = Vec::new();
        {
            let env = DevEnv { dev: d, now, tz };
            let scale = |c: u16, a: u16| d.attrs.number(c, a);
            for (i, p, raw) in work {
                let e = &d.entities[i];
                if !push && unreported_empty_battery(e, p, &raw) {
                    continue;
                }
                let vd = value_of(&e.r.def, p);
                let is_bool = match p {
                    None => e.r.def.platform.is_bool(),
                    Some(pi) => e.r.def.parts[pi].0 == "on_off",
                };
                let (v, flags) = values::decode(vd, is_bool, raw, &env, &scale);
                decoded.push((i, p, v, flags));
            }
        }
        let d = self.devices.get_mut(id).unwrap();
        if d.resolution.metering_zero_debounce {
            crate::templates::zero_debounce(d, &mut decoded, now);
        }
        // An IAS Zone bit (the zone status feeds alarm, tamper, battery
        // low…) is pushed only when set, and either just set or no other
        // bit changed: a repeated alarm is a new press, a battery-low or
        // tamper change is not one, nor is the alarm clearing.
        let mut pushed = crate::vecmap::VecSet::new();
        if push {
            let zone: Vec<Option<bool>> = decoded
                .iter()
                .map(|(i, p, v, _)| {
                    let e = &d.entities[*i];
                    let bit = p.is_none()
                        && matches!(&e.r.def.value.binding,
                            Binding::Zcl(z) if z.cluster == cl::IAS_ZONE && z.attr == 0x0002);
                    bit.then(|| !e.state.value_is(v))
                })
                .collect();
            for (k, (i, _, v, _)) in decoded.iter().enumerate() {
                let own = match zone[k] {
                    None => true,
                    Some(changed) => {
                        *v == Value::Bool(true)
                            && (changed
                                || !zone
                                    .iter()
                                    .enumerate()
                                    .any(|(j, c)| j != k && *c == Some(true)))
                    }
                };
                if own {
                    pushed.insert(*i);
                }
            }
        }
        let mut touched = crate::vecmap::VecSet::new();
        for (i, p, v, flags) in decoded {
            // Not in this report: the state stays.
            if flags.keep {
                continue;
            }
            if flags.map_miss || flags.expr_error {
                d.entities[i].state.cold_mut().errors += 1;
                d.diag.count(if flags.map_miss {
                    "map_miss"
                } else {
                    "expr_error"
                });
            }
            let part = p.map(|pi| d.entities[i].r.def.parts[pi].0.clone());
            set_value(d, i, part.as_deref(), v, now);
            touched.insert(i);
        }
        // reset_after (occupancy auto-reset).
        let mut resets = Vec::new();
        {
            let env = DevEnv { dev: d, now, tz };
            for &i in &touched {
                let e = &d.entities[i];
                if let (Some(ra), true) =
                    (&e.r.def.reset_after, e.state.value_is(&Value::Bool(true)))
                {
                    if let Some(secs) = ra.eval(&ExprCtx::with_x(Value::Null, &env)).as_f64() {
                        resets.push((i, now + (secs * 1000.0) as Millis));
                    }
                }
            }
        }
        for (i, at) in resets {
            d.entities[i].state.cold_mut().reset_at = Some(at);
        }
        let uids: Vec<(String, bool)> = touched
            .iter()
            .map(|&i| (d.uid(i), pushed.contains(&i)))
            .collect();
        for (u, p) in uids {
            self.publish(&u, p);
        }
    }

    /// De-duplication of commands: the same endpoint, cluster, TSN and
    /// command from device `id` within 2 s. `kind` (bits 48 on) keeps
    /// other uses apart (0: commands, counted).
    pub(super) fn duplicate(
        &mut self,
        id: &str,
        ep: u8,
        cluster: u16,
        h: &ZclHeader,
        kind: u64,
        now: Millis,
    ) -> bool {
        let Some(d) = self.devices.get_mut(id) else {
            return true;
        };
        let key = kind
            | (u64::from(ep) << 40)
            | (u64::from(cluster) << 24)
            | (u64::from(h.tsn) << 8)
            | u64::from(h.cmd);
        d.cold
            .dedup
            .retain(|(t, _)| now.saturating_sub(*t) < DEDUP_MS);
        if d.cold.dedup.iter().any(|(_, k)| *k == key) {
            if kind == 0 {
                d.diag.count("duplicate_command");
            }
            return true;
        }
        d.cold.dedup.push_back((now, key));
        false
    }

    /// The triggers of a command, or the attribute triggers of a Report
    /// Attributes frame (its records `recs`, [`TriggerSource::Attr`]) with
    /// their timers. A Zone Status Change Notification, which the caller
    /// has checked for repeats, is a report of ZoneStatus.
    pub(crate) fn dispatch_command(
        &mut self,
        id: &str,
        ep: u8,
        cluster: u16,
        frame: &ZclFrame,
        recs: &[(u16, TypedValue)],
        now: Millis,
    ) {
        let h = frame.header;
        let zone = h.frame_type == FrameType::Cluster && !recs.is_empty();
        let report =
            zone || h.frame_type == FrameType::Global && h.cmd == global::REPORT_ATTRIBUTES;
        let listens = |s: &TriggerSource| {
            matches!(*s, TriggerSource::Attr { cluster: c, ep: e, mfr: m, .. }
                if c == cluster && e.is_none_or(|e| e == ep) && (m.is_none() || m == h.mfr))
        };
        if report
            && !self.devices.get(id).is_some_and(|d| {
                d.entities
                    .iter()
                    .any(|e| e.r.def.triggers.iter().any(|t| listens(&t.source)))
            })
        {
            return;
        }
        if !zone && self.duplicate(id, ep, cluster, &h, 0, now) {
            return;
        }
        if ep == 1
            && cluster == cl::ON_OFF
            && h.frame_type == FrameType::Cluster
            && h.direction == Direction::ClientToServer
            && h.mfr.is_none()
            && h.cmd <= 1
            && frame.payload.is_empty()
            && self.devices.get(id).and_then(|d| d.ident().model_id())
                == Some(crate::generic::AIR_FRESHENER)
        {
            let v = ZclValue::Bool(Some(h.cmd == 1));
            self.devices
                .get_mut(id)
                .unwrap()
                .attr_set(ep, cluster, 0, None, Some(v.clone()));
            self.dispatch_attrs(
                id,
                ep,
                cluster,
                None,
                &[(0, TypedValue::new(ZclType::BOOL, v))],
                true,
                now,
            );
            return;
        }
        let d = self.devices.get_mut(id).unwrap();
        let ignored = d.resolution.ignore.iter().any(|r| {
            r.cluster == cluster && r.ep.is_none_or(|e| e == ep) && r.cmd.is_none_or(|c| c == h.cmd)
        });
        let mut fired = Vec::new();
        let mut mutes = Vec::new();
        // When the frame was received, not when the hub got to it.
        let heard = now.saturating_sub(self.rx_waited);
        {
            let env = DevEnv {
                dev: d,
                now,
                tz: self.cfg.tz_offset_s,
            };
            for (i, e) in d.entities.iter().enumerate() {
                if e.orphaned || (ignored && e.r.source == LayerSource::Generic) {
                    continue;
                }
                for (k, t) in e.r.def.triggers.iter().enumerate() {
                    let mut x = Value::Null;
                    let timing = match t.source {
                        TriggerSource::Cmd {
                            ep: tep,
                            cluster: tc,
                            id: tid,
                            mfr,
                            global,
                        } if !report => {
                            if tc != cluster
                                || tid != h.cmd
                                || tep.is_some_and(|x| x != ep)
                                || mfr.is_some_and(|m| h.mfr != Some(m))
                                || global != (h.frame_type == FrameType::Global)
                            {
                                continue;
                            }
                            AttrTiming::Now
                        }
                        TriggerSource::Attr { attr, timing, .. }
                            if report && listens(&t.source) =>
                        {
                            let Some((_, v)) = recs.iter().find(|r| r.0 == attr) else {
                                continue;
                            };
                            x = values::from_zcl(&v.value);
                            timing
                        }
                        _ => continue,
                    };
                    let last = e.state.cold().last_event.as_deref();
                    let mute = e.r.def.mutes.iter().flat_map(|m| &m.0);
                    if let Some(m) = (0..).zip(mute).find(|(_, m)| usize::from(m.trigger) == k) {
                        let ctx = ExprCtx {
                            x: Value::Null,
                            payload: Some(&frame.payload),
                            last,
                            env: &env,
                        };
                        if passes(t, &ctx) {
                            mutes.push((i, m.0));
                        }
                    }
                    if let Some(ev) = eval_trigger(t, x, &frame.payload, last, &env) {
                        let mut attrs = ev.1;
                        attrs.insert("endpoint".into(), ep.into());
                        fired.push((i, ev.0, attrs, timing));
                        break;
                    }
                }
            }
        }
        if fired.is_empty() && mutes.is_empty() && !report {
            d.diag.count("unhandled_command");
        }
        // Timed events: a timer is the entity's `held` event.
        for (i, et, mut attrs, timing) in fired {
            let Some(d) = self.devices.get_mut(id) else {
                return;
            };
            let s = &mut d.entities[i].state;
            let et = match timing {
                AttrTiming::Now => Some(et),
                AttrTiming::HoldRelease => {
                    s.cold_mut().held = et.strip_suffix("_hold").map(|b| {
                        let r = crate::templates::cat(b, "_release", "");
                        (now + 5000, Value::Str(r))
                    });
                    Some(et)
                }
                AttrTiming::PressRelease if et == "hold" => {
                    s.cold_mut().held = Some((now + 1000, Value::Str(et)));
                    None
                }
                AttrTiming::PressRelease => {
                    let ms = now.saturating_sub(s.last_reported().get().unwrap_or(now));
                    if s.cold_if_set().and_then(|c| c.held.take()).is_some() {
                        Some(et)
                    } else if s.cold().last_event.as_deref() == Some("hold") && ms <= 4000 {
                        attrs.insert("duration".into(), ms.into());
                        Some("release".into())
                    } else {
                        None
                    }
                }
            };
            let Some(et) = et else { continue };
            if self.muted(id, i, &et, heard) {
                continue;
            }
            self.fire_event(id, i, et, attrs, now);
        }
        for (i, m) in mutes {
            if let Some(d) = self.devices.get_mut(id) {
                let c = d.entities[i].state.cold_mut();
                (c.mute, c.muted_by) = (Stamp::at(heard), m);
            }
        }
    }

    /// Whether event `et` of entity `i`, of a frame received at `heard`, is
    /// one a trigger muted (`x-mute`). The mute ends with it, whatever the
    /// answer: it takes one event.
    fn muted(&mut self, id: &str, i: usize, et: &str, heard: Millis) -> bool {
        let Some(d) = self.devices.get_mut(id) else {
            return false;
        };
        let e = &mut d.entities[i];
        let Some(c) = e.state.cold_if_set() else {
            return false;
        };
        let Some(since) = std::mem::take(&mut c.mute).get() else {
            return false;
        };
        let k = usize::from(c.muted_by);
        let mute = e.r.def.mutes.as_ref().and_then(|m| m.0.get(k));
        let muted = mute.is_some_and(|m| {
            heard.saturating_sub(since) <= m.ms.into() && m.events.iter().any(|e| e == et)
        });
        if muted {
            d.diag.count("event_muted");
        }
        muted
    }

    /// Fires an event on entity `i` (4.7).
    pub(crate) fn fire_event(
        &mut self,
        id: &str,
        i: usize,
        event_type: String,
        mut attrs: Map<String, J>,
        now: Millis,
    ) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        let e = &mut d.entities[i];
        if !e.r.def.event_types.is_empty() && !e.r.def.event_types.contains(&event_type) {
            d.diag.count("event_type_dropped");
            return;
        }
        e.state.cold_mut().last_event = Some(event_type.clone());
        e.state.set_reported(Stamp::at(now));
        e.state.set_changed(Stamp::at(now));
        let mut st_attrs = Map::new();
        st_attrs.insert("event_type".into(), event_type.clone().into());
        for (k, v) in &attrs {
            st_attrs.insert(k.clone(), v.clone());
        }
        e.state.cold_mut().attributes = st_attrs;
        let uid = e.uid(id);
        if let Some(extra) = self.gp_binding_attrs(id, i) {
            for (k, v) in extra {
                attrs.insert(k, v);
            }
        }
        self.emit(HubEvent::EntityEvent {
            uid: uid.clone(),
            event_type,
            attributes: attrs,
            time: ts(now),
            seen: false,
        });
        self.publish(&uid, true);
    }

    /// Makes device `id`'s dispatch table, or takes another device's equal
    /// one.
    pub(super) fn set_dispatch(&mut self, id: &str) {
        let Some(d) = self.devices.get(id) else {
            return;
        };
        let mut t = build_dispatch(d);
        if let Some(same) = self
            .devices
            .values()
            .filter_map(|o| o.dispatch.0.as_ref())
            .find(|o| Some(*o) == t.0.as_ref())
        {
            t.0 = Some(same.clone());
        }
        if let Some(d) = self.devices.get_mut(id) {
            d.dispatch = t;
        }
    }
}

/// A battery percentage (Power Configuration 0x0021) of 0 the device did
/// not report (a read, the attribute cache) while the entity has no value
/// yet: many battery devices (Tuya's scene switches) answer 0 until they
/// have measured, so it stays unknown until a report says otherwise,
/// instead of a "0 %, low" battery.
fn unreported_empty_battery(e: &crate::device::Entity, part: Option<usize>, raw: &Value) -> bool {
    part.is_none()
        && e.state.value_is(&Value::Null)
        && matches!(&e.r.def.value.binding, Binding::Zcl(z) if z.cluster == cl::POWER_CONFIG && z.attr == 0x0021)
        && raw.as_f64() == Some(0.0)
}
