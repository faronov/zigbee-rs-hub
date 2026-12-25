//! The Green Power engine: commissioning, frames, settings.

use std::collections::VecDeque;

use hub_coord::{CoordError, Heard, PRESS_MAX_AGE};

use crate::json;
use serde_json::Value as J;

use super::GP_ENDPOINT;
use super::types::{GpEvent, GpFrame, GpRequest, GpSinkRecord, GpdId, frame_result};
use crate::device::{Device, DeviceKind, GpState, Millis, ts};
use crate::expr::Value;
use crate::fingerprint::{EndpointFp, GpFingerprint};
use crate::hub::control::{AnswerTo, Then};
use crate::hub::{ApiError, DKey, DevEnv, Hub, HubEvent, eval_trigger, set_value};
use crate::model::{Binding, DeviceField, TriggerSource};
use crate::transport::{Request, ZigbeeTransport};
use crate::zcl::PROFILE_GP;

/// Its table is full, or the hub.
const SINK_DROP_TABLE_FULL: u8 = 11;

/// `SinkDrop` reasons of `EVT_GP_COMMISSIONING_FAILED` (ZRHP 7.11).
pub fn sink_drop_reason(r: u8) -> &'static str {
    match r {
        1 => "Invalid",
        2 => "NotCommissioning",
        3 => "NoEntry",
        4 => "SecurityMismatch",
        5 => "AuthFailed",
        6 => "Stale",
        7 => "Duplicate",
        8 => "SecurityPolicy",
        9 => "NoKey",
        10 => "NoTempMaster",
        11 => "TableFull",
        12 => "Unsupported",
        13 => "QueueFull",
        14 => "InvolveTc",
        15 => "DescriptionTimeout",
        // The hub's own sink (`hub_gp::NOT_STORED`, `LOW_MEMORY`).
        0x80 => "NotStored",
        0x81 => "LowMemory",
        _ => "Unknown",
    }
}

/// Device warning, set as its record is loaded: the device was paired in the
/// other kind of sink (the radio's own or the hub's). It has to be
/// commissioned again.
pub const GP_COMMISSION_AGAIN: &str = "gp_commission_again";

/// The settings go to the sink again after this long, then twice as long…
const CONFIG_RETRY_MS: Millis = 5_000;
/// … up to this.
const CONFIG_RETRY_MAX_MS: Millis = 300_000;

/// GPDs in bidirectional commissioning kept for `gp/commissioning/status`.
pub const MAX_PENDING: usize = 8;
/// Recent commissioning failures kept for `gp/commissioning/status`.
pub const MAX_FAILED: usize = 8;
/// A pending GPD without a commissioning frame for this long is dropped.
pub const PENDING_TTL_MS: Millis = 60_000;

/// A GPD in bidirectional commissioning (`gp/pending`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpPending {
    /// GPD.
    pub gpd: GpdId,
    /// Last commissioning command (0xE0 / 0xE3).
    pub command_id: u8,
    /// Last `EVT_GP_FRAME` result.
    pub result: u8,
    /// First commissioning frame.
    pub since: Millis,
    /// Last commissioning frame.
    pub last: Millis,
}

/// A commissioning failure (`gp/failed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpFailure {
    /// GPD.
    pub gpd: GpdId,
    /// `SinkDrop` reason code.
    pub reason: u8,
    /// When.
    pub at: Millis,
}

/// The sink's commissioning window as the hub knows it (its own requests
/// and `EVT_GP_COMMISSIONING`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpWindow {
    /// Open.
    pub open: bool,
    /// Closes at (none: until closed).
    pub deadline: Option<Millis>,
    /// Proxies involved (last request).
    pub involve_proxies: bool,
    /// Exit on the first pairing (last request).
    pub exit_on_first_pairing: bool,
    /// Last exit reason: 0 none, 1 explicit, 2 first pairing, 3 timeout.
    pub exit_reason: u8,
}

impl Default for GpWindow {
    fn default() -> Self {
        Self {
            open: false,
            deadline: None,
            involve_proxies: true,
            exit_on_first_pairing: false,
            exit_reason: 0,
        }
    }
}

/// The sink's configuration (`gp/config`). One set through the API is written
/// to it in every session: a radio with its own sink keeps it in RAM and
/// starts with the default. The default is written before a window opens only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpSinkSettings {
    /// `gpsSecurityLevel`.
    pub security_level: u8,
    /// Communication mode.
    pub communication_mode: u8,
    /// Written through the API and stored (else the default).
    pub from_api: bool,
}

impl Default for GpSinkSettings {
    fn default() -> Self {
        Self {
            security_level: 0,
            // Derived groupcast.
            communication_mode: 1,
            from_api: false,
        }
    }
}

fn exit_reason_name(r: u8) -> &'static str {
    match r {
        1 => "explicit",
        2 => "first_pairing",
        3 => "timeout",
        _ => "none",
    }
}

/// GP state of the hub.
#[derive(Debug, Default)]
pub struct GpHubState {
    /// Last commissioning payload per GPD (kept 30 s).
    pub payloads: crate::vecmap::VecMap<GpdId, (Millis, Vec<u8>)>,
    /// Bindings.
    pub bindings: Vec<super::bindings::GpBindingRecord>,
    /// Probed target capabilities by device ID.
    pub caps: crate::vecmap::VecMap<String, super::bindings::TargetCaps>,
    /// Outstanding remote requests by ZCL TSN.
    pub remote: crate::vecmap::VecMap<u8, super::bindings::RemoteWait>,
    /// Remote answers that came before their request was accepted.
    pub early: VecDeque<GpEvent>,
    /// Last binding ID given out.
    pub next_id: u32,
    /// GPDs being taken off targets.
    pub links: Vec<super::bindings::GpLink>,
    /// Targets whose Sink Table is read (`gp/targets/cleanup`).
    pub inventories: Vec<super::bindings::GpInventory>,
    /// Last ID of a link or inventory.
    pub last_job: u32,
    /// Targets may be asked (the network was up since the bindings came
    /// from the store).
    pub ready: bool,
    /// The bindings are being brought forward ...
    pub pumping: bool,
    /// ... and again when that is done.
    pub again: bool,
    /// When they are looked at again at the latest.
    pub pump_at: Millis,
    /// When the frame being handled was received.
    pub heard: Option<Heard>,
    /// Commissioning window.
    pub window: GpWindow,
    /// GPDs in bidirectional commissioning (≤ [`MAX_PENDING`]).
    pub pending: VecDeque<GpPending>,
    /// Recent failures, oldest first (≤ [`MAX_FAILED`]).
    pub failed: VecDeque<GpFailure>,
    /// The sink settings asked for.
    pub sink: GpSinkSettings,
    /// Those the sink has confirmed in this session.
    pub applied: Option<GpSinkSettings>,
    /// The sink was given others than its defaults: it may still have them.
    pub changed: bool,
    /// A write of settings is under way: one at a time.
    pub writing: bool,
    /// The window that opens once the sink has the settings asked for.
    pub(crate) opening: Option<Box<Opening>>,
    /// When they are written again.
    pub retry: Option<Millis>,
    /// How long after the last refusal that is.
    pub retry_wait: Millis,
}

/// A commissioning window asked for.
#[derive(Debug)]
pub(crate) struct Opening {
    pub duration_s: u16,
    pub involve_proxies: bool,
    pub exit_on_first_pairing: bool,
    pub answer: Option<AnswerTo>,
}

impl GpHubState {
    pub(super) fn job_id(&mut self) -> u32 {
        self.last_job = self.last_job.wrapping_add(1);
        self.last_job
    }
}

fn fp_from_payload(
    gpd_id: GpdId,
    device_id: u8,
    payload: Option<&[u8]>,
    level: u8,
) -> GpFingerprint {
    let mut g = GpFingerprint {
        gpd_id,
        device_id,
        manufacturer_id: None,
        model_id: None,
        commands: Vec::new(),
        server_clusters: Vec::new(),
        client_clusters: Vec::new(),
        switch_info: None,
        security_level: level,
        rx_on_capability: false,
    };
    if let Some(cp) =
        payload.and_then(|p| zigbee_gp::commissioning::CommissioningPayload::decode(p).ok())
    {
        g.device_id = cp.device_id;
        g.rx_on_capability = cp.rx_on_capability;
        if let Some(ai) = cp.app_info {
            g.manufacturer_id = ai.manufacturer_id;
            g.model_id = ai.model_id;
            if let Some(c) = ai.gpd_commands {
                g.commands = c.iter().copied().collect();
            }
            if let Some((s, c)) = ai.clusters {
                g.server_clusters = s.iter().copied().collect();
                g.client_clusters = c.iter().copied().collect();
            }
            if let Some(si) = ai.switch_info {
                g.switch_info = Some((si.num_contacts, si.switch_type));
            }
        }
    }
    g
}

fn identify(d: &mut Device, g: GpFingerprint, device_id: u8) {
    let mut k = d.k_mut();
    k.fp.gp = Some(Box::new(g));
    k.fp.endpoints = vec![EndpointFp {
        ep: GP_ENDPOINT,
        profile: PROFILE_GP,
        device_id: u16::from(device_id),
        in_clusters: Vec::new(),
        out_clusters: Vec::new(),
    }];
    drop(k);
    d.interview = crate::device::InterviewStep::Done;
}

fn gp_state(record: GpSinkRecord) -> Box<GpState> {
    Box::new(GpState {
        frame_counter: record.frame_counter,
        security_level: record.security_level,
        sink: Some(GpSinkRecord {
            key: None,
            ..record
        }),
        contacts: 0,
        recent: Default::default(),
    })
}

impl<T: ZigbeeTransport> Hub<T> {
    /// A GP event the coordinator received at `heard`. A frame that waited
    /// for longer than [`PRESS_MAX_AGE`] is dropped (`false`), unless it is
    /// part of a commissioning: nobody expects a press to work then.
    pub fn on_gp_heard(&mut self, ev: GpEvent, heard: Heard, now: Millis) -> bool {
        if matches!(&ev, GpEvent::Frame(f) if f.command_id < 0xE0) && heard.age() > PRESS_MAX_AGE {
            return false;
        }
        self.gp.heard = Some(heard);
        self.on_gp_event(ev, now);
        self.gp.heard = None;
        true
    }

    /// The first record of a GPD that was just paired, before the engine
    /// knows it: with all that its commissioning told. `payload`: of its
    /// Commissioning command, unless the engine heard that before.
    #[inline(never)]
    pub fn gp_first_record(
        &self,
        record: &GpSinkRecord,
        payload: Option<&[u8]>,
    ) -> crate::persist::DeviceSnapshot {
        let gpd_id = record.gpd_id;
        let heard = self.gp.payloads.get(&gpd_id).map(|(_, p)| &p[..]);
        let mut d = Device::new(gpd_id.device_id(), DeviceKind::Gp { gpd_id }, 0);
        let g = fp_from_payload(
            gpd_id,
            record.device_id,
            payload.or(heard),
            record.security_level,
        );
        identify(&mut d, g, record.device_id);
        d.gp = Some(gp_state(record.clone()));
        let k = d.k();
        crate::persist::DeviceSnapshot::with(&d, &k)
    }

    /// The pairing of a GPD whose record was loaded: its level and counter
    /// are those of the pairing, whatever the rest of the record said.
    pub fn gp_loaded(&mut self, record: GpSinkRecord, now: Millis) {
        let id = record.gpd_id.device_id();
        let Some(d) = self.devices.get_mut(&id) else {
            return;
        };
        d.gp = Some(gp_state(record));
        self.gp_update_warnings(&id);
        self.gp_device_fields(&id, now);
    }

    /// Whether the commissioning window is open.
    pub fn gp_window_open(&self) -> bool {
        self.gp.window.open
    }

    /// These bindings are deleted from the store: so they are here.
    pub fn gp_drop_bindings(&mut self, ids: &[u32]) {
        for id in ids {
            self.binding_drop(*id);
        }
    }

    /// A session with the radio begins: it has none of the settings yet, and
    /// a sink of its own has closed its window.
    pub fn gp_session(&mut self) {
        self.gp.applied = None;
        self.gp.retry = None;
        if self.gp.window.open && !self.cfg.gp_own_sink {
            self.gp.window = GpWindow {
                exit_reason: 1,
                open: false,
                deadline: None,
                ..self.gp.window
            };
        }
    }

    /// The device joined, came back or told its endpoints: if it has a Green
    /// Power endpoint, its proxy gets the pairings of the hub's own sink. A
    /// new router knows none, and a network that was formed again has only
    /// new ones.
    pub(crate) fn gp_proxy_seen(&mut self, device: &str) {
        let Some(d) = self.devices.get(device) else {
            return;
        };
        if d.gp.is_none()
            && d.ident().ep(GP_ENDPOINT).is_some()
            && let Some(nwk) = d.nwk()
        {
            self.transport.gp_new_proxy(nwk);
        }
    }

    /// GP events from the NCP.
    pub fn on_gp_event(&mut self, ev: GpEvent, now: Millis) {
        let Some(ev) = self.gp_early(ev) else {
            return;
        };
        match ev {
            GpEvent::Frame(f) => self.gp_frame(f, now),
            GpEvent::Commissioning {
                state,
                window_s,
                exit_reason,
            } => {
                let w = &mut self.gp.window;
                w.open = state == 1;
                if w.open {
                    w.deadline = (window_s != 0 && window_s != 0xFFFF)
                        .then(|| now + Millis::from(window_s) * 1000);
                    w.exit_reason = 0;
                } else {
                    w.deadline = None;
                    w.exit_reason = exit_reason;
                }
                self.gp_window_event(now);
            }
            GpEvent::Commissioned {
                gpd_id,
                device_id,
                flags,
                record,
            } => {
                self.gp.pending.retain(|p| p.gpd != gpd_id);
                if self.full() && !self.devices.contains_key(&gpd_id.device_id()) {
                    self.gp_no_room(gpd_id, now);
                } else {
                    self.gp_commissioned(gpd_id, device_id, flags, record, now);
                }
                if self.gp.window.open && self.gp.window.exit_on_first_pairing {
                    // The sink leaves on the first pairing (an NCP need not
                    // report it).
                    self.gp_window_closed(2, now);
                }
            }
            GpEvent::CommissioningFailed { gpd_id, reason } => {
                self.gp.pending.retain(|p| p.gpd != gpd_id);
                self.gp_failed(gpd_id, reason, now);
            }
            GpEvent::Decommissioned { gpd_id } => {
                let id = gpd_id.device_id();
                if self.devices.contains_key(&id) {
                    self.forget_device(&id);
                }
            }
            GpEvent::RemoteStatus {
                src_nwk,
                zcl_tsn,
                zcl_status,
                ..
            } => self.gp_remote_status(src_nwk, zcl_tsn, zcl_status, now),
            GpEvent::RemoteSinkTable {
                src_nwk,
                zcl_tsn,
                status,
                total,
                incomplete,
                records,
                ..
            } => {
                let page = super::bindings::SinkPage {
                    status,
                    total,
                    incomplete,
                    records,
                };
                self.gp_remote_sink_table(src_nwk, zcl_tsn, &page, now);
            }
            // The hub asks no target for it.
            GpEvent::RemoteTranslationTable { .. } => {}
        }
    }

    /// The sink paired a new device that the hub has no room for: it is
    /// taken off the sink again, and said to have failed.
    fn gp_no_room(&mut self, gpd_id: GpdId, now: Millis) {
        self.full_refused += 1;
        let req = GpRequest::SinkRemove { gpd_id, flags: 1 };
        self.control(Request::Gp(req), Then::Nothing, None, now);
        self.gp_failed(gpd_id, SINK_DROP_TABLE_FULL, now);
    }

    fn gp_failed(&mut self, gpd_id: GpdId, reason: u8, now: Millis) {
        if self.gp.failed.len() >= MAX_FAILED {
            self.gp.failed.pop_front();
        }
        self.gp.failed.push_back(GpFailure {
            gpd: gpd_id,
            reason,
            at: now,
        });
        self.emit(HubEvent::Gp {
            kind: "gp/failed".into(),
            body: json!({"gpd": gpd_id.device_id(), "reason": sink_drop_reason(reason), "reason_code": reason, "time": ts(now)}),
        });
    }

    fn gp_commissioned(
        &mut self,
        gpd_id: GpdId,
        device_id: u8,
        flags: u8,
        record: GpSinkRecord,
        now: Millis,
    ) {
        let payload = self
            .gp
            .payloads
            .remove(&gpd_id)
            .filter(|(t, _)| now.saturating_sub(*t) <= 30_000)
            .map(|(_, p)| p);
        let id = gpd_id.device_id();
        let fresh = !self.devices.contains_key(&id);
        if fresh && self.full() {
            self.full_refused += 1;
            return;
        }
        let level = record.security_level;
        let mut g = fp_from_payload(gpd_id, device_id, payload.as_deref(), level);
        if payload.is_none() {
            if let Some(old) = self.devices.get(&id).and_then(|d| d.ident().gp().cloned()) {
                // Re-commissioning without a payload keeps the known identity.
                g = GpFingerprint {
                    security_level: level,
                    ..old
                };
            }
        }
        let d = self.devices.get_or_insert_with(id.clone(), || {
            Device::new(id.clone(), DeviceKind::Gp { gpd_id }, now)
        });
        identify(d, g, device_id);
        d.last_seen = crate::device::Stamp::at(now);
        d.gp = Some(gp_state(record));
        if fresh {
            self.emit(HubEvent::DeviceAdded(id.clone()));
        }
        self.resolve_device(&id, now);
        if let Some(c) = self.devices.get_mut(&id).and_then(|d| d.cold.if_set()) {
            c.warnings.retain(|w| w != GP_COMMISSION_AGAIN);
        }
        self.gp_update_warnings(&id);
        self.gp_device_fields(&id, now);
        let rec = self.devices[&id].record();
        let layers = serde_json::to_value(&self.devices[&id].resolution.layers).unwrap_or_default();
        self.emit(HubEvent::Gp {
            kind: "gp/commissioned".into(),
            body: json!({"device": rec, "bidirectional": flags & 1 != 0, "layers": layers}),
        });
    }

    fn gp_update_warnings(&mut self, id: &str) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        let level = d.gp.as_ref().map_or(0, |g| g.security_level);
        let min = d
            .resolution
            .gp
            .as_ref()
            .and_then(|g| g.security_min)
            .unwrap_or(0);
        if let Some(c) = d.cold.if_set() {
            c.warnings.retain(|w| w != "gp_unsecured");
        }
        if level == 0 || level < min {
            d.cold.warnings.push("gp_unsecured".into());
        }
    }

    fn gp_device_fields(&mut self, id: &str, now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        let Some(g) = d.gp.clone() else { return };
        let mut touched = Vec::new();
        for i in 0..d.entities.len() {
            let v = match d.entities[i].r.def.value.binding {
                Binding::DeviceField(DeviceField::FrameCounter) => {
                    Value::Int(i64::from(g.frame_counter))
                }
                Binding::DeviceField(DeviceField::SecurityLevel) => {
                    Value::Int(i64::from(g.security_level))
                }
                _ => continue,
            };
            if !d.entities[i].state.value_is(&v) {
                set_value(d, i, None, v, now);
                touched.push(d.uid(i));
            }
        }
        for u in touched {
            self.publish_state(&u);
        }
    }

    fn gp_frame(&mut self, f: GpFrame, now: Millis) {
        if f.command_id == 0xE0 || f.command_id == 0xE3 {
            if f.command_id == 0xE0
                && matches!(
                    f.result,
                    frame_result::COMMISSIONED | frame_result::COMMISSIONING_REPLY_SENT
                )
            {
                self.gp
                    .payloads
                    .retain(|_, (t, _)| now.saturating_sub(*t) <= 30_000);
                self.gp.payloads.insert(f.gpd_id, (now, f.payload.clone()));
            }
            if matches!(
                f.result,
                frame_result::COMMISSIONING_REPLY_SENT | frame_result::COMMISSIONING_STEP
            ) {
                self.gp_pending(&f, now);
                self.emit(HubEvent::Gp {
                    kind: "gp/pending".into(),
                    body: json!({"gpd": f.gpd_id.device_id(), "command_id": f.command_id, "result": f.result, "time": ts(now)}),
                });
            }
            return;
        }
        if !matches!(
            f.result,
            frame_result::TRANSLATED | frame_result::PASSED_THROUGH
        ) {
            return;
        }
        let id = f.gpd_id.device_id();
        if !self.devices.contains_key(&id) {
            // In the NCP's Sink Table but unknown to the hub (imported):
            // resolve on DeviceID and SrcID only (13.2).
            let record = GpSinkRecord {
                gpd_id: f.gpd_id,
                device_id: f.device_id,
                communication_mode: 2,
                group: self.cfg.gp_group,
                assigned_alias: 0xFFFF,
                flags: 0,
                security_level: f.security_level,
                key_type: f.key_type,
                key: None,
                frame_counter: f.frame_counter,
                groupcast_radius: 0,
            };
            self.gp_commissioned(f.gpd_id, f.device_id, 0, record, now);
            if !self.devices.contains_key(&id) {
                // No room for it: counted there.
                return;
            }
        }
        // Hub-side de-duplication (the NCP already filters proxies' copies).
        {
            let d = self.devices.get_mut(&id).unwrap();
            let g = d.gp.get_or_insert_with(|| {
                Box::new(GpState {
                    sink: None,
                    frame_counter: 0,
                    security_level: 0,
                    contacts: 0,
                    recent: Default::default(),
                })
            });
            g.recent.retain(|(t, _, _)| now.saturating_sub(*t) < 2_000);
            if g.recent
                .iter()
                .any(|(_, c, cmd)| *c == f.frame_counter && *cmd == f.command_id)
            {
                d.diag.count("gp_duplicate");
                return;
            }
            g.recent.push_back((now, f.frame_counter, f.command_id));
            g.frame_counter = g.frame_counter.max(f.frame_counter);
            g.security_level = f.security_level;
            if d.resolution
                .gp
                .as_ref()
                .is_some_and(|x| x.ignore_commands.contains(&f.command_id))
            {
                return;
            }
        }
        self.seen(&id, Some(f.lqi), Some(f.rssi), now);
        self.gp_device_fields(&id, now);
        match f.command_id {
            0xA0..=0xA3 => self.gp_report(&id, &f, now),
            0xA8 => {
                if let Some(d) = self.devices.get_mut(&id) {
                    d.diag
                        .more
                        .gp_data
                        .insert(f.command_id, crate::expr::hex(&f.payload));
                }
            }
            _ => self.gp_command(&id, &f, now),
        }
    }

    fn gp_report(&mut self, id: &str, f: &GpFrame, now: Millis) {
        let Ok(recs) = super::generic::decode_report(f.command_id, &f.payload) else {
            if let Some(d) = self.devices.get_mut(id) {
                d.diag.count("gp_malformed_report");
                d.diag
                    .more
                    .gp_data
                    .insert(f.command_id, crate::expr::hex(&f.payload));
            }
            return;
        };
        let mut new_attr = false;
        if let Some(d) = self.devices.get_mut(id) {
            for (c, a, m, v) in &recs {
                let known = d.attrs.contains_key(&(GP_ENDPOINT, *c, *a, *m));
                d.attr_set(GP_ENDPOINT, *c, *a, *m, Some(v.value.clone()));
                // A manufacturer's too: the device's support gaps (coverage).
                new_attr |= !known;
            }
        }
        if new_attr {
            self.resolve_device(id, now);
        }
        let Some(d) = self.devices.get(id).filter(|d| d.dispatch.built()) else {
            return;
        };
        let mut work = Vec::new();
        let mut unbound = Vec::new();
        for (c, a, m, v) in &recs {
            match d.dispatch.get(&DKey::GpAttr(*c, *a, *m)) {
                [] => unbound.push(format!(
                    "0x{c:04x}/0x{a:04x}{}={:?}",
                    m.map_or(String::new(), |m| format!("@{m:04x}")),
                    v.value
                )),
                list => work.extend(list.iter().map(|h| {
                    let (i, p) = h.at();
                    (i, p, crate::values::from_zcl(&v.value))
                })),
            }
        }
        if let Some(d) = self.devices.get_mut(id) {
            if !unbound.is_empty() {
                d.diag.more.gp_data.insert(f.command_id, unbound.join(" "));
            }
        }
        // Every accepted report refreshes the states (D16): apply_raw
        // publishes each touched entity even when the value is unchanged.
        self.apply_raw(id, work, true, now);
    }

    fn gp_command(&mut self, id: &str, f: &GpFrame, now: Millis) {
        // Remember the command (the generic tier grows its event types).
        let new_cmd = self.devices.get_mut(id).is_some_and(|d| {
            let k = (
                GP_ENDPOINT,
                super::generic::SEEN_COMMANDS,
                u16::from(f.command_id),
                None,
            );
            let known_list = d
                .ident()
                .gp()
                .is_some_and(|g| g.commands.contains(&f.command_id));
            let new = !d.attrs.contains_key(&k) && !known_list;
            d.attrs.insert(
                k,
                crate::device::AttrEntry {
                    support: crate::generic::Support::Supported,
                    value: None,
                },
            );
            // A manufacturer's command: the device's support gaps.
            new && (super::generic::command_event(f.command_id).is_some()
                || (0xB0..=0xBF).contains(&f.command_id))
        });
        if new_cmd {
            self.resolve_device(id, now);
        }
        let d = &self.devices[id];
        let work: Vec<_> = d
            .dispatch
            .get(&DKey::GpCmd(f.command_id))
            .iter()
            .map(|h| {
                let (i, p) = h.at();
                (i, p, Value::Bytes(f.payload.clone()))
            })
            .collect();
        let mut fired = Vec::new();
        let contacts_before = d.gp.as_ref().map_or(0, |g| g.contacts);
        {
            let env = DevEnv {
                dev: d,
                now,
                tz: self.cfg.tz_offset_s,
            };
            for (i, e) in d.entities.iter().enumerate() {
                if e.orphaned {
                    continue;
                }
                // Generic per-contact entities (0x69/0x6A with switch information).
                if let Some(bit) =
                    e.r.def
                        .capabilities
                        .get("contact_bit")
                        .and_then(crate::model::Cap::as_u64)
                {
                    if matches!(f.command_id, 0x69 | 0x6A) {
                        let now_bits = f.payload.first().copied().unwrap_or(0);
                        let (was, is) = (
                            (contacts_before >> bit) & 1 == 1,
                            (now_bits >> bit) & 1 == 1,
                        );
                        if is && !was {
                            fired.push((i, "press".to_string(), serde_json::Map::new()));
                        } else if !is && was {
                            fired.push((i, "release".to_string(), serde_json::Map::new()));
                        }
                    }
                    continue;
                }
                for t in &e.r.def.triggers {
                    if t.source != TriggerSource::GpCmd(f.command_id) {
                        continue;
                    }
                    if let Some(ev) = eval_trigger(
                        t,
                        Value::Null,
                        &f.payload,
                        e.state.cold().last_event.as_deref(),
                        &env,
                    ) {
                        fired.push((i, ev.0, ev.1));
                        break;
                    }
                }
            }
        }
        if matches!(f.command_id, 0x69 | 0x6A) {
            if let Some(g) = self.devices.get_mut(id).and_then(|d| d.gp.as_mut()) {
                g.contacts = f.payload.first().copied().unwrap_or(0);
            }
        }
        if work.is_empty() && fired.is_empty() && matches!(f.command_id, 0xB0..=0xBF) {
            if let Some(d) = self.devices.get_mut(id) {
                d.diag
                    .more
                    .gp_data
                    .insert(f.command_id, crate::expr::hex(&f.payload));
            }
        }
        self.apply_raw(id, work, true, now);
        // Hub-side virtual bindings (13.8 b) run on passed-through frames.
        // Events fire either way (a binding never swallows an event).
        if f.result == frame_result::PASSED_THROUGH {
            self.gp_execute_bindings(f);
        }
        self.gp_last_frame = Some((f.gpd_id, f.command_id, f.payload.clone()));
        for (i, et, attrs) in fired {
            self.fire_event(id, i, et, attrs, now);
        }
        self.gp_last_frame = None;
    }

    /// The device of `gpd_id` was removed: so are its bindings, and its
    /// pairing in the hub's own sink.
    pub(crate) fn gp_gone(&mut self, gpd_id: GpdId) {
        let bindings = self.gp.bindings.iter();
        let ids: Vec<u32> = bindings.filter(|b| b.gpd == gpd_id).map(|b| b.id).collect();
        for b in ids {
            self.binding_drop(b);
        }
        self.transport.gp_forget(&gpd_id);
    }

    /// Removes a GPD: its Sink Table entry, then (once the sink took that)
    /// device `id` with everything of it ([`Self::forget_device`]).
    pub(crate) fn gp_remove(
        &mut self,
        gpd_id: GpdId,
        send_remove: bool,
        id: String,
        now: Millis,
    ) -> Result<J, ApiError> {
        let ticket = self.answer_ticket();
        let req = GpRequest::SinkRemove {
            gpd_id,
            flags: u8::from(send_remove),
        };
        self.control(Request::Gp(req), Then::GpRemove(id), Some(ticket), now);
        self.answer(ticket)
    }

    /// `gp/commissioning/open`; a duration of 0 closes the window.
    pub fn gp_commissioning_open(
        &mut self,
        duration_s: u16,
        involve_proxies: bool,
        exit_on_first_pairing: bool,
        now: Millis,
    ) -> Result<(), ApiError> {
        if duration_s > 600 {
            return Err(ApiError::new("invalid_value", "duration_s must be ≤ 600"));
        }
        if duration_s == 0 {
            return self.gp_commissioning_close(now);
        }
        self.has_room()?;
        let ticket = self.answer_ticket();
        self.gp_open(
            duration_s,
            involve_proxies,
            exit_on_first_pairing,
            Some(ticket),
            now,
        );
        self.answer(ticket).map(drop)
    }

    /// Opens the window; `answer` follows from it. Not before the sink has
    /// the settings asked for: they decide what may pair.
    pub(crate) fn gp_open(
        &mut self,
        duration_s: u16,
        involve_proxies: bool,
        exit_on_first_pairing: bool,
        answer: Option<AnswerTo>,
        now: Millis,
    ) {
        // The last one asked for counts.
        self.gp_not_opened("another window was asked for");
        self.gp.opening = Some(Box::new(Opening {
            duration_s,
            involve_proxies,
            exit_on_first_pairing,
            answer,
        }));
        self.gp_sync(now);
    }

    /// The window asked for does not open.
    fn gp_not_opened(&mut self, why: &str) {
        if let Some(a) = self.gp.opening.take().and_then(|o| o.answer) {
            self.answered(a, Err(ApiError::new("busy", why)));
        }
    }

    /// `GP_SINK_COMMISSIONING` open.
    fn gp_open_now(&mut self, o: Opening, now: Millis) {
        let Opening {
            duration_s,
            involve_proxies,
            exit_on_first_pairing,
            answer,
        } = o;
        let flags = u8::from(involve_proxies) | (u8::from(exit_on_first_pairing) << 1);
        let req = GpRequest::SinkCommissioning {
            action: 1,
            flags,
            window_s: duration_s,
        };
        let then = Then::GpOpen {
            duration_s,
            involve_proxies,
            exit_on_first_pairing,
            at: now,
        };
        self.control(Request::Gp(req), then, answer, now);
    }

    /// The NCP opened the commissioning window.
    pub(crate) fn gp_window_opened(
        &mut self,
        duration_s: u16,
        involve_proxies: bool,
        exit_on_first_pairing: bool,
        now: Millis,
    ) {
        // The hub keeps its own deadline: an NCP image need not report
        // `EVT_GP_COMMISSIONING` (as for permit join, 14.2).
        self.gp.window = GpWindow {
            open: true,
            deadline: (duration_s > 0).then(|| now + Millis::from(duration_s) * 1000),
            involve_proxies,
            exit_on_first_pairing,
            exit_reason: 0,
        };
        self.gp_window_event(now);
    }

    /// `gp/commissioning/close`.
    pub fn gp_commissioning_close(&mut self, now: Millis) -> Result<(), ApiError> {
        let ticket = self.answer_ticket();
        self.gp_close(Some(ticket), now);
        self.answer(ticket).map(drop)
    }

    /// `GP_SINK_COMMISSIONING` close; `answer` follows from it.
    pub(crate) fn gp_close(&mut self, answer: Option<AnswerTo>, now: Millis) {
        self.gp_not_opened("the window was closed");
        let req = GpRequest::SinkCommissioning {
            action: 0,
            flags: 0,
            window_s: 0,
        };
        self.control(Request::Gp(req), Then::GpClose, answer, now);
    }

    pub(crate) fn gp_window_closed(&mut self, reason: u8, now: Millis) {
        let w = &mut self.gp.window;
        w.open = false;
        w.deadline = None;
        w.exit_reason = reason;
        self.gp_window_event(now);
    }

    fn gp_window_json(&self, now: Millis) -> J {
        let w = &self.gp.window;
        let remaining = match (w.open, w.deadline) {
            (false, _) => json!(0),
            (true, Some(d)) => json!(d.saturating_sub(now).div_ceil(1000)),
            (true, None) => J::Null,
        };
        let mut o = json!({
            "open": w.open,
            "state": if w.open { "open" } else { "closed" },
            "remaining_s": remaining,
            "involve_proxies": w.involve_proxies,
            "exit_on_first_pairing": w.exit_on_first_pairing,
            "exit_reason": exit_reason_name(w.exit_reason),
        });
        if let Some(why) = self.gp_range_warning() {
            o["warning"] = why.into();
        }
        o
    }

    /// Why a commissioning may find no device: the coordinator does not
    /// hear Green Power devices, so a router has to.
    fn gp_range_warning(&self) -> Option<String> {
        if self.cfg.gp_direct != Some(false) {
            return None;
        }
        let known = self
            .devices()
            .filter(|d| d.gp.is_none() && d.ident().ep(GP_ENDPOINT).is_some())
            .count();
        let hint = if known == 0 {
            "no router of this network is known to have one".to_string()
        } else {
            format!("{known} known in this network")
        };
        Some(format!(
            "this coordinator does not hear Green Power devices itself: a router with a \
             Green Power proxy has to be near the device ({hint})"
        ))
    }

    fn gp_window_event(&mut self, now: Millis) {
        let body = self.gp_window_json(now);
        self.emit(HubEvent::Gp {
            kind: "gp/commissioning".into(),
            body,
        });
    }

    fn gp_pending(&mut self, f: &GpFrame, now: Millis) {
        let p = &mut self.gp.pending;
        p.retain(|x| now.saturating_sub(x.last) <= PENDING_TTL_MS);
        if let Some(x) = p.iter_mut().find(|x| x.gpd == f.gpd_id) {
            x.command_id = f.command_id;
            x.result = f.result;
            x.last = now;
            return;
        }
        if p.len() >= MAX_PENDING {
            p.pop_front();
        }
        p.push_back(GpPending {
            gpd: f.gpd_id,
            command_id: f.command_id,
            result: f.result,
            since: now,
            last: now,
        });
    }

    /// Window expiry and pending clean-up (called from `tick`).
    pub(crate) fn gp_window_tick(&mut self, now: Millis) {
        if self.gp.window.open && self.gp.window.deadline.is_some_and(|d| now >= d) {
            self.gp_window_closed(3, now);
        }
        if self.gp.retry.is_some_and(|at| now >= at) {
            self.gp_apply_config(now);
        }
        self.gp
            .pending
            .retain(|x| now.saturating_sub(x.last) <= PENDING_TTL_MS);
    }

    /// `gp/commissioning/status`: the window, the GPDs in bidirectional
    /// commissioning and the recent failures (newest first).
    pub fn gp_commissioning_status(&self, now: Millis) -> J {
        let mut r = self.gp_window_json(now);
        r["pending"] = self
            .gp
            .pending
            .iter()
            .filter(|x| now.saturating_sub(x.last) <= PENDING_TTL_MS)
            .map(|x| {
                json!({"gpd": x.gpd.device_id(), "command_id": x.command_id, "result": x.result, "since": ts(x.since), "time": ts(x.last)})
            })
            .collect();
        r["failed"] = self
            .gp
            .failed
            .iter()
            .rev()
            .map(|x| {
                json!({"gpd": x.gpd.device_id(), "reason": sink_drop_reason(x.reason), "reason_code": x.reason, "time": ts(x.at)})
            })
            .collect();
        r
    }

    /// The sink's settings: those written through the API, else its kind's
    /// defaults. A radio with its own sink stays in its mode, the derived
    /// group of each GPD; the hub's own has one group for all, as each
    /// takes an entry of the radio's small group table.
    fn gp_settings(&self) -> GpSinkSettings {
        let mut s = self.gp.sink;
        if self.cfg.gp_own_sink {
            s.communication_mode = 2;
        }
        s
    }

    /// `gp/config/get` (and the result of `gp/config`).
    pub fn gp_config(&self) -> J {
        let s = self.gp_settings();
        json!({
            "security_level": s.security_level,
            "communication_mode": s.communication_mode,
            "group": self.cfg.gp_group,
            "source": if s.from_api { "api" } else { "default" },
            "applied": !self.gp_config_due(),
            "warning": (s.security_level > 0).then_some("GPDs below this level (e.g. FlowerX GP) are rejected"),
        })
    }

    /// `gp/config`: the settings the sink is to have; an absent field keeps
    /// its current value. The caller stores them and then has them written
    /// ([`Self::gp_apply_config`]).
    pub fn gp_set_config(
        &mut self,
        security_level: Option<u8>,
        communication_mode: Option<u8>,
    ) -> Result<J, ApiError> {
        let now_set = self.gp_settings();
        let level = security_level.unwrap_or(now_set.security_level);
        let mode = communication_mode.unwrap_or(now_set.communication_mode);
        if level > 3 {
            return Err(ApiError::new("invalid_value", "security_level must be 0–3"));
        }
        if mode > 3 {
            return Err(ApiError::new(
                "invalid_value",
                "communication_mode must be 0–3",
            ));
        }
        if self.cfg.gp_own_sink && mode != 2 {
            return Err(ApiError::new(
                "unsupported",
                "with this radio the hub runs the Green Power sink: only mode 2 (one group for all devices)",
            ));
        }
        self.gp_replace_settings(GpSinkSettings {
            security_level: level,
            communication_mode: mode,
            from_api: true,
        });
        Ok(self.gp_config())
    }

    /// The settings asked for ([`Self::gp_replace_settings`]).
    pub fn gp_wanted(&self) -> GpSinkSettings {
        self.gp.sink
    }

    /// Takes `s` for the settings asked for (`gp/config`, or those before
    /// it when the new ones could not be stored).
    pub fn gp_replace_settings(&mut self, s: GpSinkSettings) {
        if std::mem::replace(&mut self.gp.sink, s) != s {
            let body = self.gp_config();
            self.emit(HubEvent::Gp {
                kind: "gp/config".into(),
                body,
            });
        }
    }

    /// The sink may have other settings than those asked for.
    fn gp_config_due(&self) -> bool {
        let s = self.gp_settings();
        self.gp.applied != Some(s) && (s.from_api || self.gp.changed)
    }

    /// Writes the settings to the sink; again until it confirms them. Not
    /// while its window is open: that keeps the way it ends.
    pub fn gp_apply_config(&mut self, now: Millis) {
        self.gp.retry = None;
        if self.cfg.gp_direct.is_none() || !self.gp_config_due() {
            return;
        }
        if self.gp.window.open {
            self.gp.retry = Some(now + CONFIG_RETRY_MS);
        } else {
            self.gp_sync(now);
        }
    }

    /// Brings the sink to the settings asked for, one write at a time, and
    /// opens the window that waits once it has them.
    fn gp_sync(&mut self, now: Millis) {
        if self.gp.writing {
            return;
        }
        let s = self.gp_settings();
        if self.gp.applied == Some(s) {
            if let Some(o) = self.gp.opening.take() {
                self.gp_open_now(*o, now);
            }
            return;
        }
        if self.gp.opening.is_none() && !self.gp_config_due() {
            return;
        }
        self.gp.writing = true;
        let req = GpRequest::SinkConfig {
            mode: 1,
            communication_mode: s.communication_mode,
            group: self.cfg.gp_group,
            exit_mode: 0x02,
            window_s: 180,
            security_level: s.security_level,
            groupcast_radius: 0,
        };
        self.control(Request::Gp(req), Then::GpConfig(s), None, now);
    }

    /// The sink has the settings `s`, or did not take them. Others may have
    /// been asked for meanwhile: they are written then.
    pub(crate) fn gp_config_written(
        &mut self,
        s: GpSinkSettings,
        r: Result<(), CoordError>,
        now: Millis,
    ) {
        self.gp.writing = false;
        if let Err(e) = r {
            let wait = self.gp.retry_wait.max(CONFIG_RETRY_MS);
            self.gp.retry = Some(now + wait);
            self.gp.retry_wait = (wait * 2).min(CONFIG_RETRY_MAX_MS);
            return self.gp_not_opened(&e.to_string());
        }
        self.gp.applied = Some(s);
        self.gp.changed = s.from_api;
        self.gp.retry = None;
        self.gp.retry_wait = 0;
        self.gp_sync(now);
    }
}
