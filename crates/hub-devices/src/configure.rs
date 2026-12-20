//! Configure (spec 5.3, 6.8, 10.3): binds, reporting, initial reads, IAS
//! enrollment, Poll Control, definition ops, Tuya flags. Every op has an
//! idempotence key; results are recorded per key so a failed configure is
//! retried without repeating what worked, and nothing is redone unless the
//! configure hash changed.

use sha2::{Digest, Sha256};

use crate::device::{Device, InterviewStep, Millis, Stamp};
use crate::fingerprint::Fingerprint;
use crate::hub::control::Then;
use crate::hub::zgroups::BindEntry;
use crate::hub::{Hub, HubEvent, OpKind, OpRun, Purpose};
use crate::intern::Sym;
use crate::model::*;
use crate::reporting::ReportSetting;
use crate::transport::{Request, ZigbeeTransport};
use crate::values;
use crate::vecmap::VecMap;
use crate::zcl::frame::{self as zf, ReportingConfig, global};
use crate::zcl::{FrameType, PROFILE_GP, TypedValue, ZclFrame, ZclType, ZclValue, cluster as cl};
use crate::zdo::{self, BindDst};
use zdef::num::OptF64;

fn mfr_s(m: Option<u16>) -> String {
    m.map_or("-".into(), |m| format!("{m:04x}"))
}

/// `cluster` is a client cluster of endpoint `ep` (the device sends its
/// commands).
fn client_cluster(fp: &Fingerprint, ep: u8, cluster: u16) -> bool {
    fp.endpoint(ep)
        .is_some_and(|e| e.out_clusters.contains(&cluster) && !e.in_clusters.contains(&cluster))
}

/// The configure key of the IAS_CIE_Address write of endpoint `ep`.
pub(crate) fn ias_cie_key(ep: u8, coordinator: u64) -> String {
    format!("write:{ep}:0500:-:0010={coordinator:016x}")
}

/// A configure key of IAS enrollment: the IAS_CIE_Address write or the
/// Zone Enroll Response.
pub(crate) fn ias_enroll_key(key: &str) -> bool {
    key.starts_with("enroll:") || (key.starts_with("write:") && key.contains(":0500:-:0010="))
}

/// Forgets the results of `d`'s IAS enrollment ops: they run again.
#[inline(never)]
pub(crate) fn forget_enrollment(d: &mut Device) {
    d.k_mut().configure_done.retain(|k, _| !ias_enroll_key(k));
}

pub(crate) fn first_ep_with(fp: &Fingerprint, cluster: u16) -> u8 {
    let app = fp.endpoints.iter().filter(|e| e.profile != PROFILE_GP);
    app.clone()
        .find(|e| e.in_clusters.contains(&cluster) || e.out_clusters.contains(&cluster))
        .or_else(|| app.clone().next())
        .map_or(1, |e| e.ep)
}

/// Builds the configure op list of a device (in execution order).
pub fn build_ops(
    d: &Device,
    coordinator: u64,
    hub_ep: u8,
    env: &dyn crate::expr::ExprEnv,
) -> Vec<OpRun> {
    let mut ops: Vec<OpRun> = Vec::new();
    let push = |ops: &mut Vec<OpRun>, key: String, kind: OpKind| {
        if !ops.iter().any(|o| o.key == key) {
            ops.push(OpRun { key, kind });
        }
    };
    if d.gp.is_some() {
        return ops;
    }
    let k = d.k();
    let fp = &k.fp;
    let tuya = d.resolution.tuya.clone();
    let basic_ep = fp
        .endpoints
        .iter()
        .find(|e| e.in_clusters.contains(&cl::BASIC))
        .map_or_else(|| first_ep_with(fp, cl::BASIC), |e| e.ep);
    if tuya.as_ref().is_some_and(|t| t.magic_packet) {
        let attrs = vec![0x0004, 0x0000, 0x0001, 0x0005, 0x0007, 0xFFFE];
        push(
            &mut ops,
            format!("read:{basic_ep}:0000:-:magic"),
            OpKind::Read {
                ep: basic_ep,
                cluster: cl::BASIC,
                mfr: None,
                attrs,
            },
        );
    }
    // IAS enrollment first (zigbee-herdsman enrolls during the interview):
    // many zones leave the network when they are not enrolled soon after
    // joining. The CIE address, then the auto-enroll Zone Enroll Response
    // (a zone that waits for one sends no Zone Enroll Request), before the
    // reads of ZoneState/ZoneType.
    for epd in fp
        .endpoints
        .iter()
        .filter(|e| e.in_clusters.contains(&cl::IAS_ZONE))
    {
        push(
            &mut ops,
            ias_cie_key(epd.ep, coordinator),
            OpKind::Write {
                ep: epd.ep,
                cluster: cl::IAS_ZONE,
                mfr: None,
                attr: 0x0010,
                value: TypedValue::uint(ZclType::IEEE, coordinator),
            },
        );
        push(
            &mut ops,
            format!("enroll:{}", epd.ep),
            OpKind::Enroll { ep: epd.ep },
        );
    }
    // Reporting configs by (ep, cluster, mfr).
    let sleepy_cap = crate::reporting::max_cap(d);
    let mut reports: VecMap<(u8, u16, Option<u16>), Vec<ReportingConfig>> = VecMap::new();
    let mut reads: VecMap<(u8, u16, Option<u16>), Vec<u16>> = VecMap::new();
    let mut binds: Vec<(u8, u16)> = Vec::new();
    // Xiaomi devices report on their own and refuse most binds: they get
    // binds and reporting only where a definition asks (hub::lumi).
    let lumi = crate::hub::lumi::is_lumi(fp);
    for e in d.entities.iter().filter(|e| !e.orphaned) {
        // A generic entity a definition's `x-configure` leaves out gets no
        // reporting and no binds (as with Xiaomi's).
        let undeclared = e.r.source == LayerSource::Generic
            && d.resolution
                .generic_configure
                .as_ref()
                .is_some_and(|l| !l.split(',').any(|k| k == &*e.r.def.key));
        let asked = (!lumi || e.r.source != LayerSource::Generic) && !undeclared;
        for (_, v) in e.r.def.values() {
            let (cluster, attr, ty, mfr) = match &v.binding {
                Binding::Zcl(z) => (z.cluster, z.attr, z.ty, z.mfr),
                Binding::Struct {
                    cluster, attr, mfr, ..
                } => (*cluster, *attr, ZclType::OCTET_STR, *mfr),
                _ => continue,
            };
            let ep = e.r.ep;
            let key = (ep, cluster, attr, mfr);
            let rec = |min, max| ReportingConfig {
                attr,
                ty,
                min,
                max,
                change: None,
            };
            // User settings (5.2): `off` sends max 0xFFFF (stop reporting);
            // a removed override that nothing replaces sends min 0xFFFF,
            // max 0 (back to the device's own default). Neither binds.
            let rec = match (
                d.cold.report_overrides.get(&key),
                crate::reporting::value_report(d, ep, v),
            ) {
                (Some(ReportSetting::Revert), _) if !crate::reporting::inherited_record(d, key) => {
                    Some((rec(0xFFFF, 0), false))
                }
                (_, Some(ReportSpec::Config { min, max, change })) => Some((
                    ReportingConfig {
                        change,
                        ..rec(min, crate::reporting::capped(min, max, sleepy_cap))
                    },
                    true,
                )),
                (_, Some(ReportSpec::Disable)) => Some((rec(0, 0xFFFF), false)),
                _ => None,
            };
            if let Some((rec, bind)) = rec.filter(|_| asked) {
                let l = reports.entry((ep, cluster, mfr)).or_default();
                if !l.iter().any(|r| r.attr == attr) {
                    l.push(rec);
                }
                if bind && !binds.contains(&(ep, cluster)) {
                    binds.push((ep, cluster));
                }
            }
            if e.r.def.access_of(v).read {
                let l = reads.entry((ep, cluster, mfr)).or_default();
                if !l.contains(&attr) {
                    l.push(attr);
                }
            }
        }
        // Client clusters whose commands become events (5.4).
        for t in e.r.def.triggers.iter().filter(|_| !lumi && !undeclared) {
            if let TriggerSource::Cmd { ep, cluster, .. } = t.source {
                for epd in fp
                    .endpoints
                    .iter()
                    .filter(|x| x.out_clusters.contains(&cluster) && ep.is_none_or(|e| e == x.ep))
                {
                    if !binds.contains(&(epd.ep, cluster)) {
                        binds.push((epd.ep, cluster));
                    }
                }
            }
        }
    }
    for (ep, cluster, attrs) in crate::generic::probe_reads(fp) {
        let l = reads.entry((ep, cluster, None)).or_default();
        for a in attrs {
            if !l.contains(&a) {
                l.push(a);
            }
        }
    }
    let has_poll = fp
        .endpoints
        .iter()
        .find(|e| e.in_clusters.contains(&cl::POLL_CONTROL))
        .map(|e| e.ep);
    if let Some(ep) = has_poll.filter(|_| !lumi) {
        binds.push((ep, cl::POLL_CONTROL));
    }
    if tuya.as_ref().is_some_and(|t| t.bind_basic) {
        binds.push((basic_ep, cl::BASIC));
    }
    if crate::hub::ikea::group_only(fp) {
        // An IKEA remote that binds to a group only (hub::ikea): the hub
        // endpoint joins the groups, On/Off goes to the bind group, and no
        // client cluster is bound to the hub.
        for g in crate::hub::ikea::HUB_GROUPS {
            push(
                &mut ops,
                format!("group:{hub_ep}:{g:04x}"),
                OpKind::Group {
                    ep: hub_ep,
                    group: g,
                },
            );
        }
        let g = crate::hub::ikea::BIND_GROUP;
        push(
            &mut ops,
            format!("bind:1:0006:{g:04x}"),
            OpKind::Bind {
                ep: 1,
                cluster: cl::ON_OFF,
                group: Some(g),
            },
        );
        binds.retain(|&(ep, c)| !client_cluster(fp, ep, c));
    }
    for (ep, cluster) in binds {
        push(
            &mut ops,
            format!("bind:{ep}:{cluster:04x}"),
            OpKind::Bind {
                ep,
                cluster,
                group: None,
            },
        );
    }
    for ((ep, cluster, mfr), recs) in reports {
        for chunk in recs.chunks(3) {
            let desc: Vec<String> = chunk
                .iter()
                .map(|r| {
                    let c = OptF64(r.change);
                    format!("{:04x}/{}/{}/{}/{c:?}", r.attr, r.ty, r.min, r.max)
                })
                .collect();
            push(
                &mut ops,
                format!(
                    "report:{ep}:{cluster:04x}:{}:{}",
                    mfr_s(mfr),
                    desc.join(",")
                ),
                OpKind::Report {
                    ep,
                    cluster,
                    mfr,
                    records: chunk.to_vec(),
                },
            );
        }
    }
    for ((ep, cluster, mfr), attrs) in reads {
        if cluster == cl::TUYA {
            continue;
        }
        for chunk in attrs.chunks(5) {
            let desc: Vec<String> = chunk.iter().map(|a| format!("{a:04x}")).collect();
            push(
                &mut ops,
                format!("read:{ep}:{cluster:04x}:{}:{}", mfr_s(mfr), desc.join(",")),
                OpKind::Read {
                    ep,
                    cluster,
                    mfr,
                    attrs: chunk.to_vec(),
                },
            );
        }
    }
    // Definition ops (6.8).
    for op in &d.resolution.configure {
        match op {
            ConfigureOp::Bind { ep, clusters } => {
                for &c in clusters {
                    let ep = ep.unwrap_or_else(|| first_ep_with(fp, c));
                    push(
                        &mut ops,
                        format!("bind:{ep}:{c:04x}"),
                        OpKind::Bind {
                            ep,
                            cluster: c,
                            group: None,
                        },
                    );
                }
            }
            ConfigureOp::Write {
                ep,
                cluster,
                attr,
                ty,
                value,
                mfr,
            } => {
                let ep = ep.unwrap_or_else(|| first_ep_with(fp, *cluster));
                if let Ok(v) = values::to_zcl(*ty, value) {
                    push(
                        &mut ops,
                        format!("write:{ep}:{cluster:04x}:{}:{attr:04x}={v:?}", mfr_s(*mfr)),
                        OpKind::Write {
                            ep,
                            cluster: *cluster,
                            mfr: *mfr,
                            attr: *attr,
                            value: TypedValue::new(*ty, v),
                        },
                    );
                }
            }
            ConfigureOp::Read {
                ep,
                cluster,
                attrs,
                mfr,
            } => {
                let ep = ep.unwrap_or_else(|| first_ep_with(fp, *cluster));
                for chunk in attrs.chunks(5) {
                    let desc: Vec<String> = chunk.iter().map(|a| format!("{a:04x}")).collect();
                    push(
                        &mut ops,
                        format!("read:{ep}:{cluster:04x}:{}:{}", mfr_s(*mfr), desc.join(",")),
                        OpKind::Read {
                            ep,
                            cluster: *cluster,
                            mfr: *mfr,
                            attrs: chunk.to_vec(),
                        },
                    );
                }
            }
            ConfigureOp::Report {
                ep,
                cluster,
                attr,
                ty,
                report,
                mfr,
            } => {
                let ep = ep.unwrap_or_else(|| first_ep_with(fp, *cluster));
                let ReportSpec::Config { min, max, change } = *report else {
                    continue;
                };
                // A user's override of the attribute replaces it (5.2).
                if d.cold
                    .report_overrides
                    .get(&(ep, *cluster, *attr, *mfr))
                    .is_some_and(|s| s.is_override())
                {
                    continue;
                }
                let rec = ReportingConfig {
                    attr: *attr,
                    ty: *ty,
                    min,
                    max,
                    change,
                };
                push(
                    &mut ops,
                    format!(
                        "report:{ep}:{cluster:04x}:{}:{attr:04x}/{ty}/{min}/{max}/{:?}",
                        mfr_s(*mfr),
                        OptF64(change)
                    ),
                    OpKind::Report {
                        ep,
                        cluster: *cluster,
                        mfr: *mfr,
                        records: vec![rec],
                    },
                );
                push(
                    &mut ops,
                    format!("bind:{ep}:{cluster:04x}"),
                    OpKind::Bind {
                        ep,
                        cluster: *cluster,
                        group: None,
                    },
                );
            }
            ConfigureOp::Cmd {
                ep,
                cluster,
                id,
                mfr,
                payload,
            } => {
                let ep = ep.unwrap_or_else(|| first_ep_with(fp, *cluster));
                let payload = match payload {
                    PressPayload::Bytes(b) => Ok(b.clone()),
                    PressPayload::Expr(x) => match x.eval(&crate::expr::ExprCtx {
                        x: crate::expr::Value::Null,
                        payload: None,
                        last: None,
                        env,
                    }) {
                        crate::expr::Value::Bytes(b) => Ok(b),
                        _ => Err("payload expression did not yield bytes".to_string()),
                    },
                };
                match payload {
                    Ok(payload) => push(
                        &mut ops,
                        format!(
                            "cmd:{ep}:{cluster:04x}:{}:{id:02x}:{}",
                            mfr_s(*mfr),
                            crate::expr::hex(&payload)
                        ),
                        OpKind::Cmd {
                            ep,
                            cluster: *cluster,
                            mfr: *mfr,
                            id: *id,
                            payload,
                            no_rsp: *cluster == cl::TUYA,
                        },
                    ),
                    Err(reason) => push(
                        &mut ops,
                        format!("cmd:{ep}:{cluster:04x}:{}:{id:02x}:invalid", mfr_s(*mfr)),
                        OpKind::Invalid { reason },
                    ),
                }
            }
            ConfigureOp::Group { ep, group } => {
                let ep = ep.unwrap_or(hub_ep);
                push(
                    &mut ops,
                    format!("group:{ep}:{group:04x}"),
                    OpKind::Group { ep, group: *group },
                );
            }
            ConfigureOp::Checkin { interval_qs } => {
                let ep = has_poll.unwrap_or_else(|| first_ep_with(fp, cl::POLL_CONTROL));
                push(
                    &mut ops,
                    format!("write:{ep}:0020:-:0000={interval_qs}"),
                    OpKind::Write {
                        ep,
                        cluster: cl::POLL_CONTROL,
                        mfr: None,
                        attr: 0x0000,
                        value: TypedValue::uint(ZclType::U32, u64::from(*interval_qs)),
                    },
                );
            }
        }
    }
    if let Some(t) = &tuya {
        let ep = first_ep_with(fp, cl::TUYA);
        if t.mcu_version {
            push(
                &mut ops,
                format!("cmd:{ep}:ef00:-:10"),
                OpKind::Cmd {
                    ep,
                    cluster: cl::TUYA,
                    mfr: None,
                    id: crate::tuya::cmd::MCU_VERSION_REQUEST,
                    payload: vec![0, 0],
                    no_rsp: true,
                },
            );
        }
        if t.query_on_configure {
            push(
                &mut ops,
                format!("cmd:{ep}:ef00:-:03"),
                OpKind::Cmd {
                    ep,
                    cluster: cl::TUYA,
                    mfr: None,
                    id: crate::tuya::cmd::DATA_QUERY,
                    payload: Vec::new(),
                    no_rsp: true,
                },
            );
        }
    }
    ops
}

/// The warning of a device whose interview ended with configure ops that
/// failed or have not run yet ([`Hub::finish_interview`]).
pub const CONFIGURE_PARTIAL: &str = "configure_partial";

/// Failed attempts of the op `key` in this run.
fn failures(d: &Device, key: &str) -> u8 {
    d.configure
        .failures
        .iter()
        .find(|(k, _)| &**k == key)
        .map_or(0, |(_, n)| *n)
}

/// Whether a sleepy device's op that failed `fails` times is given up (the
/// hub endpoint's group joins, `group:`, are the hub's own: they back off).
fn gives_up(d: &Device, key: &str, fails: u8) -> bool {
    d.sleepy() && fails >= crate::hub::CONFIGURE_ATTEMPTS && !key.starts_with("group:")
}

/// Whether configure ops of `d` failed or wait to run.
fn configure_incomplete(d: &Device) -> bool {
    !d.configure.queue.is_empty()
        || d.configure.in_flight
        || d.k().configure_done.values().any(|v| !*v)
}

/// Whether a configure write sets an attribute a setting entity of `d`
/// writes (select, switch, number).
fn sets_setting(d: &Device, k: &OpKind) -> bool {
    let OpKind::Write {
        ep, cluster, attr, ..
    } = k
    else {
        return false;
    };
    d.entities.iter().any(|e| {
        !e.orphaned
            && e.r.ep == *ep
            && matches!(&e.r.def.value.binding, Binding::Zcl(z)
                if z.cluster == *cluster && z.attr == *attr && z.write != ZclWrite::ReadOnly)
    })
}

/// Configured under a definition: every op has a result (none queued or
/// in flight), so a later definition keeps the settings (`paired` 0).
fn configured(d: &mut Device) {
    if d.configure.queue.is_empty()
        && !d.configure.in_flight
        && d.resolution
            .layers
            .iter()
            .any(|l| l.source != crate::model::LayerSource::Generic)
        && d.k().paired != 0
    {
        d.k_mut().paired = 0;
    }
}

/// Configure hash (3.4): SHA-256 over the op keys, first 16 bytes.
pub fn configure_hash(ops: &[OpRun]) -> String {
    let mut h = Sha256::new();
    for o in ops {
        h.update(o.key.as_bytes());
        h.update(b"\n");
    }
    crate::expr::hex(&h.finalize()[..16])
}

impl<T: ZigbeeTransport> Hub<T> {
    pub(crate) fn start_configure(&mut self, id: &str, now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        if d.gp.is_some() {
            return;
        }
        d.interview = InterviewStep::Configure;
        // A new configure pass: failures of earlier runs are tried again.
        let c = &mut *d.configure;
        c.started = Some(now);
        c.failures.clear();
        c.held = false;
        self.emit(HubEvent::InterviewProgress {
            device: id.to_string(),
            step: "configure".into(),
        });
        if self.devices[id].resolution.layers.is_empty() {
            self.resolve_device(id, now);
        }
        // On demand, the catalog may have its definition: fetched first,
        // the device is configured by it (`DEFINITION_WAIT_MS` at most; a
        // sleepy device only while it is awake, so that its configure
        // still goes out before it sleeps).
        if self.definition_awaited(id, now) {
            if let Some(d) = self.devices.get_mut(id) {
                d.configure.held = true;
            }
            return;
        }
        self.redo_configure(id, now);
    }

    /// Whether the configure of the interview is to wait for the device's
    /// catalog definition: on demand ([`Hub::catalog_on_demand`]), the
    /// device resolves generic only, has a model ID (the catalog service
    /// fetches for such devices) and has index keys in shards not checked
    /// for it under this catalog version.
    pub(crate) fn definition_awaited(&self, id: &str, now: Millis) -> bool {
        let (Some(version), Some(d)) = (self.catalog_on_demand, self.devices.get(id)) else {
            return false;
        };
        // A sleepy device only while it is awake, with
        // `AWAKE_CONFIGURE_MS` left for its configure (every message it
        // sends keeps it awake longer).
        if d.sleepy() && now + crate::hub::AWAKE_CONFIGURE_MS >= d.awake_until {
            return false;
        }
        // (A GP device has no configure.)
        if d.ident().model_id().is_none()
            || d.resolution
                .layers
                .iter()
                .any(|l| l.source != LayerSource::Generic)
        {
            return false;
        }
        crate::bankcat::fingerprint_keys(&d.k().fp).iter().any(|k| {
            d.refused_version != version || !d.refused_checked.contains(&zdef::bank::shard_of(*k))
        })
    }

    /// Ends a held configure ([`ConfigureState::held`]) once the
    /// definition came, the shards were checked without one, or the wait
    /// is over (for a sleepy device: [`crate::hub::AWAKE_CONFIGURE_MS`]
    /// before it is taken to sleep): `true` when the configure is (still)
    /// held.
    fn configure_held(&mut self, id: &str, now: Millis) -> bool {
        let Some(d) = self.devices.get(id).filter(|d| d.configure.held) else {
            return false;
        };
        let waiting = d
            .configure
            .started
            .is_some_and(|s| now < s + crate::hub::DEFINITION_WAIT_MS);
        if waiting && self.definition_awaited(id, now) {
            return true;
        }
        if let Some(c) = self.devices.get_mut(id).and_then(|d| d.configure.if_set()) {
            c.held = false;
            c.started = Some(now);
        }
        false
    }

    /// The interview's configure is over (its ops drained, or
    /// [`crate::hub::CONFIGURE_DEADLINE_MS`] passed): the interview is
    /// done. Ops that failed or are still queued leave the warning
    /// `configure_partial` and go on in the background.
    pub(crate) fn finish_interview(&mut self, id: &str) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        if d.interview != InterviewStep::Configure {
            return;
        }
        d.interview = InterviewStep::Done;
        // An imported device configured again: verified.
        d.imported = 0;
        let partial = configure_incomplete(d);
        if let Some(c) = d.configure.if_set() {
            c.started = None;
        }
        if !d.interview_partial {
            self.note_interview_start(id, true);
        }
        self.emit(HubEvent::InterviewProgress {
            device: id.to_string(),
            step: "done".into(),
        });
        if !self.set_warning(id, CONFIGURE_PARTIAL, partial) {
            self.emit(HubEvent::DeviceUpdated(id.to_string()));
        }
    }

    /// `devices/reconfigure`: forgets all results and runs everything.
    pub fn reconfigure(&mut self, id: &str, now: Millis) -> Result<(), crate::hub::ApiError> {
        let d = self
            .devices
            .get_mut(id)
            .ok_or_else(|| crate::hub::ApiError::new("not_found", id.to_string()))?;
        let mut k = d.k_mut();
        k.configure_done.clear();
        k.configure_hash = None;
        drop(k);
        // Asked for: an imported device does not wait for its turn.
        d.imported = 0;
        self.redo_configure(id, now);
        Ok(())
    }

    /// Rebuilds the op list and queues what has not succeeded yet.
    pub(crate) fn redo_configure(&mut self, id: &str, now: Millis) {
        if self.configure_held(id, now) {
            return;
        }
        let (coord, hub_ep, tz) = (
            self.cfg.coordinator_ieee,
            self.cfg.hub_endpoint,
            self.cfg.tz_offset_s,
        );
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        if d.gp.is_some()
            || matches!(
                d.interview,
                InterviewStep::NodeDesc
                    | InterviewStep::ActiveEp
                    | InterviewStep::SimpleDesc(_)
                    | InterviewStep::Basic(_)
            )
        {
            return;
        }
        if d.imported == crate::hub::import::IMPORT_RECONFIGURE
            && d.interview == InterviewStep::Done
        {
            // An imported device waits for its turn (`import_reconfigure`).
            return;
        }
        // In RAM for the change (build_ops reads it too).
        d.k_mut();
        let ops = build_ops(d, coord, hub_ep, &crate::hub::DevEnv { dev: d, now, tz });
        let hash = configure_hash(&ops);
        let mut k = d.know.get_mut(&d.id);
        // A device configured under a definition, or paired by a build with
        // other templates, that gets another resolution (a new definition,
        // a firmware that now runs one): an attribute a setting entity
        // writes (a remote's operation mode) stays as the device has it;
        // zhc writes such attributes at pairing or on an explicit
        // reconfigure. One paired by this build whose first definition
        // comes after its interview (a fetched one) still writes them.
        let redefined = d.interview == InterviewStep::Done
            && k.configure_hash.as_ref().is_some_and(|h| **h != *hash)
            && k.paired != crate::templates::REVISION;
        if k.configure_hash.as_deref() != Some(hash.as_str()) {
            k.configure_hash = Some(Sym::new(&hash));
        }
        drop(k);
        // A superseded op whose key is current again: its result counts.
        let reports_changed = d.configure.if_set().is_some_and(|c| {
            c.stale.retain(|k| !ops.iter().any(|o| o.key == *k));
            std::mem::take(&mut c.reports_changed)
        });
        if reports_changed {
            // Reporting settings changed: forget the results of superseded
            // Configure Reporting ops (so that going back re-sends the old
            // one), drop them from the queue, and ignore the result of one
            // already sent. An attribute that will be configured again
            // learns anew whether the device refuses it.
            let live = |k: &str| !k.starts_with("report:") || ops.iter().any(|o| o.key == k);
            // (Queued ones are dropped below with the other ops the plan
            // no longer has.)
            d.k_mut().configure_done.retain(|k, _| live(k));
            let in_flight = d
                .wait
                .queue
                .iter()
                .map(|q| &q.purpose)
                .chain(
                    self.pending
                        .values()
                        .filter(|p| p.device == id)
                        .map(|p| &p.purpose),
                )
                .filter_map(|p| match p {
                    Purpose::Configure(k) if !live(k) => Some(k.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            for k in in_flight {
                if !d.configure.stale.contains(&k) {
                    d.configure.stale.push(k);
                }
            }
            let kn = d.know.get(&d.id);
            let done = &kn.configure_done;
            d.configure.unreportable.retain(|&(ep, c, a)| {
                !ops.iter().any(|o| match &o.kind {
                    OpKind::Report {
                        ep: e,
                        cluster,
                        records,
                        ..
                    } => {
                        *e == ep
                            && *cluster == c
                            && records.iter().any(|r| r.attr == a)
                            && done.get(o.key.as_str()) != Some(&true)
                    }
                    _ => false,
                })
            });
        }
        // Queued ops the plan no longer has (the generic plan's before the
        // definition came, superseded reporting) are dropped: the device is
        // configured by the plan it has now.
        if let Some(c) = d.configure.if_set() {
            c.queue.retain(|o| ops.iter().any(|p| p.key == o.key));
        }
        let queued: Vec<String> = d.configure.queue.iter().map(|o| o.key.clone()).collect();
        // IAS enrollment goes first, also when it is retried (a write the
        // sleeping zone never got) or redone (a zone that left): behind the
        // binds and reporting of a sleepy zone it would come minutes late,
        // after the zone left the network again.
        let mut ias = Vec::new();
        for op in ops {
            let done = d.k().configure_done.get(op.key.as_str()).copied();
            if done == Some(true) || queued.contains(&op.key) {
                continue;
            }
            // An op that failed in this run: once per interview (its
            // configure ends; it is retried after), and a sleepy device's
            // is given up after `CONFIGURE_ATTEMPTS`.
            let fails = failures(d, &op.key);
            if done == Some(false)
                && fails > 0
                && (d.interview == InterviewStep::Configure || gives_up(d, &op.key, fails))
            {
                continue;
            }
            // Never sent (a failed one is retried).
            if redefined && sets_setting(d, &op.kind) && done.is_none() {
                d.k_mut().configure_done.insert(Sym::from(op.key), true);
                continue;
            }
            if ias_enroll_key(&op.key) {
                ias.push(op);
            } else {
                d.configure.queue.push_back(op);
            }
        }
        for op in ias.into_iter().rev() {
            d.configure.queue.push_front(op);
        }
        configured(d);
        if let Some(t) = &d.resolution.tuya {
            if let Some(iv) = t.query_interval_s {
                d.cold
                    .tuya_query_at
                    .get_or_insert(now + u64::from(iv) * 1000);
            }
        }
        self.pump_configure(id, now);
    }

    /// Sends the next op if none is in flight.
    pub(crate) fn pump_configure(&mut self, id: &str, now: Millis) {
        loop {
            let Some(d) = self.devices.get_mut(id) else {
                return;
            };
            if d.configure.in_flight {
                return;
            }
            let Some(op) = d.configure.if_set().and_then(|c| c.queue.pop_front()) else {
                // A drained queue keeps no buffer.
                if let Some(c) = d.configure.if_set() {
                    c.queue = Default::default();
                }
                // A held configure has queued nothing yet.
                let held = d.configure.held;
                d.configure.tidy();
                if d.interview == InterviewStep::Configure && !held {
                    self.finish_interview(id);
                }
                return;
            };
            if d.k().configure_done.get(op.key.as_str()) == Some(&true) {
                continue;
            }
            d.configure.in_flight = true;
            let ieee = d.ieee().unwrap_or(0);
            let key = op.key.clone();
            let purpose = Purpose::Configure(key.clone());
            match op.kind {
                OpKind::Invalid { reason } => {
                    self.configure_result(id, &key, false, format!("INVALID: {reason}"), now);
                    continue;
                }
                OpKind::Bind { ep, cluster, group } => {
                    let tsn = self.next_zdo_tsn();
                    let dst = group.map_or(
                        BindDst::Ieee(self.cfg.coordinator_ieee, self.cfg.hub_endpoint),
                        BindDst::Group,
                    );
                    let p = zdo::bind_req(tsn, ieee, ep, cluster, dst);
                    self.send_zdo(id, zdo::cluster::BIND_REQ, p, purpose, now);
                }
                OpKind::Report {
                    ep,
                    cluster,
                    mfr,
                    records,
                } => {
                    let tsn = self.next_zcl_tsn();
                    let payload = zf::configure_reporting(&records).unwrap_or_default();
                    let f = ZclFrame::command(
                        FrameType::Global,
                        tsn,
                        global::CONFIGURE_REPORTING,
                        mfr,
                        payload,
                    );
                    self.send_zcl(id, ep, cluster, f, purpose, now);
                }
                OpKind::Read {
                    ep,
                    cluster,
                    mfr,
                    attrs,
                } => self.read_attrs(id, ep, cluster, mfr, &attrs, purpose, now),
                OpKind::Write {
                    ep,
                    cluster,
                    mfr,
                    attr,
                    value,
                } => self.send_write(id, ep, cluster, mfr, &[(attr, value)], purpose, now),
                OpKind::Cmd {
                    ep,
                    cluster,
                    mfr,
                    id: cmd,
                    payload,
                    no_rsp,
                } => {
                    let tsn = self.next_zcl_tsn();
                    let mut f = ZclFrame::command(FrameType::Cluster, tsn, cmd, mfr, payload);
                    f.header.disable_default_response = no_rsp;
                    if no_rsp {
                        self.send_zcl(id, ep, cluster, f, Purpose::None, now);
                        self.configure_result(id, &key, true, "SENT".into(), now);
                        continue;
                    }
                    self.send_zcl(id, ep, cluster, f, purpose, now);
                }
                OpKind::Enroll { ep } => {
                    // Without the CIE address the zone has nowhere to send:
                    // retried with the write.
                    let cie = ias_cie_key(ep, self.cfg.coordinator_ieee);
                    let written = self
                        .devices
                        .get(id)
                        .is_some_and(|d| d.k().configure_done.get(cie.as_str()) == Some(&true));
                    if !written {
                        self.configure_result(id, &key, false, "NO_CIE_ADDRESS".into(), now);
                        continue;
                    }
                    let zone = self.zone_id(id, ep);
                    let f = Self::enroll_rsp(self.next_zcl_tsn(), zone);
                    self.send_zcl(id, ep, cl::IAS_ZONE, f, Purpose::None, now);
                    // Too Many Zones is not tried again before the zone
                    // joins again after a leave or a reconfigure.
                    let status = if zone.is_some() {
                        "SENT"
                    } else {
                        "TOO_MANY_ZONES"
                    };
                    self.configure_result(id, &key, true, status.into(), now);
                    continue;
                }
                OpKind::Group { .. } if self.group_table_full => {
                    self.configure_result(id, &key, false, "TABLE_FULL".into(), now);
                    continue;
                }
                OpKind::Group { ep, group } => {
                    // `configure_done` follows the outcome.
                    let req = Request::Group {
                        endpoint: ep,
                        group,
                        add: true,
                    };
                    let then = Then::Configure {
                        device: id.to_string(),
                        key,
                    };
                    self.control(req, then, None, now);
                }
            }
            return;
        }
    }

    /// Records an op result and sends the next op.
    pub(crate) fn configure_done(
        &mut self,
        id: &str,
        key: &str,
        ok: bool,
        status: String,
        now: Millis,
    ) {
        self.configure_result(id, key, ok, status, now);
        self.pump_configure(id, now);
    }

    /// Records an op result ([`Self::configure_done`] without the next op:
    /// [`Self::pump_configure`]'s loop sends that, instead of a call of its
    /// own per op that ends at once).
    fn configure_result(&mut self, id: &str, key: &str, ok: bool, status: String, now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        d.configure.in_flight = false;
        if let Some(i) = d.configure.stale.iter().position(|k| k == key) {
            d.configure.stale.remove(i);
            return;
        }
        if d.k().configure_done.get(key) != Some(&ok) {
            d.k_mut().configure_done.insert(Sym::new(key), ok);
        }
        configured(d);
        // Failed attempts of the op in this run (kept until the next
        // configure: a success makes them moot).
        let f = &mut d.configure.failures;
        let fails = match f.iter_mut().find(|(k, _)| &**k == key) {
            _ if ok => 0,
            Some((_, n)) => {
                *n = n.saturating_add(1);
                *n
            }
            None => {
                f.push((Sym::new(key), 1));
                1
            }
        };
        let mut status = status;
        if gives_up(d, key, fails) {
            status.push_str(" (given up)");
        }
        d.diag.configure.insert(Sym::new(key), Sym::from(status));
        if ok {
            d.configure.backoff_s = 0;
        } else {
            let b = if d.configure.backoff_s == 0 {
                60
            } else {
                (d.configure.backoff_s * 2).min(3600)
            };
            d.configure.backoff_s = b;
            // A sleepy device's own requests wait for its wake; the hub
            // endpoint's group joins (`group:`) back off like mains ones.
            let wake = d.sleepy() && !key.starts_with("group:");
            d.configure.retry_at = Stamp::at(if wake { now } else { now + b * 1000 });
            if !d.cold.warnings.iter().any(|w| w == "configure_failed") {
                d.cold.warnings.push("configure_failed".into());
            }
        }
        let all_done = d.k().configure_done.values().all(|v| *v);
        // All done and nothing queued: no longer partial either.
        let queued = !d.configure.queue.is_empty();
        if let Some(c) = d.cold.if_set().filter(|_| all_done) {
            c.warnings
                .retain(|w| w != "configure_failed" && (w != CONFIGURE_PARTIAL || queued));
        }
        if let Some(e) = self.remote_bind(id, key).filter(|_| ok) {
            self.zg_bound(id, e);
        }
    }

    /// The binding a configure bind (`bind:<ep>:<cluster>[:<group>]`)
    /// makes when it is a remote's (to a group, or of a client cluster to
    /// the hub endpoint): kept with the device's bindings.
    fn remote_bind(&self, id: &str, key: &str) -> Option<BindEntry> {
        let mut p = key.strip_prefix("bind:")?.split(':');
        let ep = p.next()?.parse().ok()?;
        let cluster = u16::from_str_radix(p.next()?, 16).ok()?;
        let dst = match p.next() {
            Some(g) => BindDst::Group(u16::from_str_radix(g, 16).ok()?),
            None if client_cluster(&self.devices.get(id)?.k().fp, ep, cluster) => {
                BindDst::Ieee(self.cfg.coordinator_ieee, self.cfg.hub_endpoint)
            }
            None => return None,
        };
        Some(BindEntry { ep, cluster, dst })
    }
}

/// Encodes a value for a ZCL write from an entity's binding (commands use
/// it too).
pub fn zcl_write_value(ty: ZclType, v: &crate::expr::Value) -> Result<ZclValue, String> {
    values::to_zcl(ty, v)
}
