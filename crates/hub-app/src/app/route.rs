//! Session routing: an authenticated session's requests routed by their
//! `type` (the OTA server, hooks, maintenance, the engine with the
//! catalog), result frames delivered to the session's sink or held
//! behind a snapshot sent in pieces, and the link button's token request.

use hub_devices::gp::stored::GP_BIND_KEY;
#[cfg(feature = "green-power")]
use hub_devices::gp::stored::GP_CONFIG_KEY;
use hub_devices::hub::zgroups::GROUP_KEY;

use super::*;

/// Frames of a session behind a snapshot that goes piece by piece.
#[derive(Default)]
pub(super) struct Outbox {
    items: std::collections::VecDeque<Queued>,
    /// Bytes the items hold: the frames and the snapshots' device lists
    /// (at most [`Pieces::held`]).
    held: usize,
    /// The front snapshot's first piece has been sent.
    started: bool,
    /// Its next piece waits for memory since then ([`PIECE_MIN_FREE`]).
    short: Option<Instant>,
}

enum Queued {
    Frame(String),
    /// A message in pieces and the bytes it holds ([`Stream::held_bytes`]).
    Stream(Box<Stream>, usize),
}

/// A message made as the client takes it.
enum Stream {
    Snapshot(hub_devices::api::SnapshotStream),
    Automations(automations::list::ListStream),
}

impl Stream {
    fn held_bytes(&self) -> usize {
        match self {
            Self::Snapshot(s) => s.held_bytes(),
            Self::Automations(s) => s.held_bytes(),
        }
    }

    fn next_piece(&mut self, engine: &mut Engine<CoordTransport>, a: &Automations, clk: &automations::Clock, size: usize) -> Option<(String, bool)> {
        match self {
            Self::Snapshot(s) => s.next_piece(engine, clk.now_ms, size),
            Self::Automations(s) => s.next_piece(a, clk, size),
        }
    }
}

/// How long a load waits for one client in all; then it is dropped. Home
/// Assistant waits 15 s for the snapshot of a subscription made meanwhile.
const LOAD_WAIT: Duration = Duration::from_secs(4);

/// A load being told, and how long it waited for each client.
pub(super) struct TellingLoad {
    checked: Instant,
    waited: VecMap<SessionId, Duration>,
    /// Since when memory is short, without a break.
    low: Duration,
}

impl Default for TellingLoad {
    fn default() -> Self {
        Self { checked: Instant::now(), waited: VecMap::new(), low: Duration::ZERO }
    }
}

/// A subscription whose snapshot waits: for a load to be told, for another
/// client's snapshot, or for memory.
pub(super) struct Waiting {
    sid: SessionId,
    subscription: u64,
    since: Instant,
}

/// The longest a snapshot waits for another client's or for memory; then it
/// begins. Home Assistant gives a snapshot 15 s, all of it.
#[cfg(not(test))]
const SNAPSHOT_WAIT: Duration = Duration::from_secs(8);
#[cfg(test)]
const SNAPSHOT_WAIT: Duration = Duration::from_secs(2);

/// With less free, or no block for two pieces (the second for the rest of a
/// long record), the next piece of a snapshot or a list is not made, where
/// memory is tight ([`AppConfig::load_min_free`]): what the network stack
/// holds of the pieces before comes back within a moment. A piece and what it
/// is made of take up to ~6 KB, a request that comes meanwhile as much.
const PIECE_MIN_FREE: usize = 12 * 1024;

/// The longest it waits; then its client is closed, which frees what is held
/// for it. The piece is never made without the room: the hub would restart.
#[cfg(not(test))]
const PIECE_WAIT: Duration = Duration::from_secs(8);
#[cfg(test)]
const PIECE_WAIT: Duration = Duration::from_secs(1);

/// Less than `free` is free, or no block of `block` bytes.
fn heap_below(cfg: &AppConfig, free: usize, block: usize) -> bool {
    cfg.platform.as_ref().and_then(|p| p.heap()).is_some_and(|h| h.0 < free || h.1 < block)
}

/// Less than [`AppConfig::load_min_free`] is free.
pub(super) fn low_memory(cfg: &AppConfig) -> bool {
    cfg.load_min_free.is_some_and(|min| heap_below(cfg, min, 0))
}

/// Whether a sink has more unsent than it should before the next message is
/// made for it; with `low` memory, anything.
fn is_slow(sink: &dyn SessionSink, low: bool) -> bool {
    sink.pieces().is_some_and(|p| sink.backlog() > if low { 0 } else { p.backlog })
}

/// A frame to session `sid`'s sink, or behind what it has not been sent
/// yet. `false`: the session is to be dropped.
fn push(
    sinks: &mut VecMap<SessionId, Box<dyn SessionSink>>,
    outboxes: &mut VecMap<SessionId, Outbox>,
    cfg: &AppConfig,
    sid: SessionId,
    frame: String,
) -> bool {
    let Some(sink) = sinks.get_mut(&sid) else { return true };
    // Now, with the message made: that takes some KB.
    if !outboxes.contains_key(&sid) && !(low_memory(cfg) && is_slow(&**sink, true)) {
        return sink.send_owned(frame);
    }
    let out = outboxes.entry(sid).or_default();
    out.held += frame.len();
    if out.held > sink.pieces().map_or(0, |p| p.held) {
        warn!("api: session {sid}: {} B held for it, dropping it", out.held);
        return false;
    }
    out.items.push_back(Queued::Frame(frame));
    true
}

/// Request prefixes of optional services and why a build without their
/// hook lacks them: such requests answer `unsupported`, not
/// `invalid_format`.
const OPTIONAL_SERVICES: &[(&str, &str)] = &[
    ("mqtt/", "the MQTT bridge is not enabled in this firmware build"),
    ("matter/", "the Matter bridge is not in this firmware build (the ZBBridge-PR2's experimental image zrh-pr2-matter has it)"),
    (
        "firmware/",
        "this hub cannot update its own firmware: that needs two app slots (the Thread BR board's 8 MB layout, the SONOFF Dongle \
         Max); install new firmware over USB (the web flasher)",
    ),
    ("ncp/", "this hub has no NCP firmware updater"),
    #[cfg(not(feature = "ota"))]
    ("ota/", "Zigbee device OTA is not in this firmware build"),
    #[cfg(not(feature = "green-power"))]
    ("gp/", "Green Power is not in this firmware build (it works with a zigbee-rs radio): stored bindings are kept and stay in backups, but this hub cannot run them"),
    #[cfg(feature = "no-ias-ace")]
    ("alarm/", "the alarm panel is not in this firmware build (zrh-gw03)"),
];

/// The `unsupported` result of a request for an optional service this
/// build does not have.
fn optional_missing(head: &Head) -> Option<String> {
    let (_, why) = OPTIONAL_SERVICES.iter().find(|(p, _)| head.ty.starts_with(p))?;
    Some(result(head.id, Err(hub_devices::hub::ApiError::new("unsupported", *why))))
}

impl Runner {
    /// A request of an authenticated session. Bulk uploads keep their
    /// base64 in the frame ([`Head::bulk`]); any other request is parsed
    /// once, its frame dropped, and routed by its top-level `type`
    /// ([`Runner::route`]).
    #[inline(never)]
    pub(super) fn request(&mut self, sid: SessionId, text: String, now: Millis) {
        #[cfg(feature = "ota")]
        if let Some(frame) = self.ota.block_data_text(sid, &text) {
            drop(text);
            return self.send_owned(sid, frame);
        }
        if let Some(c) = self.catalog.as_mut()
            && let Some((id, r)) = ApiExtension::<CoordTransport>::request_text(c, &mut self.engine, &text, now)
        {
            drop(text);
            return self.send_owned(sid, result(id, r));
        }
        let head = match Head::parse(&text) {
            Ok(head) => head,
            Err(m) => return self.send_owned(sid, m.into_text()),
        };
        drop(text);
        self.route(sid, head, now);
    }

    /// Where a request goes, by its `type`: the OTA server, a hook (or an
    /// optional service this build lacks), the maintenance requests, the
    /// automations, the app's checks before the engine's own requests,
    /// then the engine with the catalog.
    #[inline(never)]
    fn route(&mut self, sid: SessionId, mut head: Head, now: Millis) {
        let ty = head.ty.as_str();
        #[cfg(feature = "ota")]
        if crate::ota::TYPES.contains(&ty) {
            let frame = self.ota_request(sid, &head, now);
            return self.send_owned(sid, frame);
        }
        if let Some(frame) = self.hook_request(&head) {
            return self.send_owned(sid, frame);
        }
        if admin::TYPES.contains(&ty) {
            if matches!(ty, "hub/reboot" | "hub/mode/set") {
                self.registry.flush(&*self.records, &mut self.engine, now, true);
                self.last.flush(&*self.records, &self.engine, now, true);
                self.removed.flush(&*self.records, now);
                #[cfg(feature = "host-gp")]
                self.gp_settle();
            }
            for frame in self.admin_request(sid, &mut head, now) {
                self.send_owned(sid, frame);
            }
            return;
        }
        if ty.starts_with("automations/")
            && let Some(r) = {
                self.automations.free_heap = self.cfg.platform.as_ref().and_then(|p| p.data_heap_free());
                match self.automations_refused(ty) {
                    Some(e) => Some(Err(e)),
                    None => self.with_automations(|a, w, clk| a.request(head.id, ty, &head.v, w, clk)),
                }
            }
        {
            let r = match r {
                Ok(automations::Reply::Stream(s)) => {
                    self.send_stream(sid, Stream::Automations(s));
                    self.pump_automations();
                    return;
                }
                Ok(automations::Reply::Json(v)) => Ok(v),
                Err(e) => Err(e),
            };
            // A run waiting for its request action (or deferred behind
            // one) answers once it goes on, as it did when the result
            // was known in place.
            if ty == "automations/run"
                && let Ok(v) = &r
                && let Some(run) = v["run"].as_u64().map(|r| r as u32).filter(|r| self.automations.pending(*r))
            {
                self.run_answers.push((sid, head.id, run));
                self.pump_automations();
                return;
            }
            self.send_owned(sid, result(head.id, r));
            self.pump_automations();
            return;
        }
        if let Some(e) = join_refused(&head.v, &*self.records, &self.cfg) {
            return self.send_owned(sid, result(head.id, Err(e)));
        }
        if ty == "devices/remove"
            && let Some(frame) = self.remove_stored(&head)
        {
            return self.send_owned(sid, frame);
        }
        // With Green Power in this image the device goes once the radio's or
        // the hub's sink has taken the removal, and its bindings with it.
        // Without it the engine removes the device at once and knows of no
        // bindings: those stored for another image go here.
        #[cfg(not(feature = "green-power"))]
        if matches!(ty, "gp/devices/remove" | "devices/remove")
            && let Some(id) = head.v["device"].as_str().filter(|id| id.starts_with("gp:") && self.engine.device(id).is_some())
            && head.v["cancel"] != true
            && let Err(e) = self.forget_gp_bindings(id)
        {
            let text = format!("not removed: its bindings cannot be deleted ({e}). Those already deleted are gone. Remove it again");
            return self.send_owned(sid, result(head.id, Err(hub_devices::hub::ApiError::new("failed", text))));
        }
        let changed = matches!(ty, "definitions/upload" | "definitions/delete");
        let ext: &mut dyn ApiExtension<CoordTransport> = match self.catalog.as_mut() {
            Some(c) => c,
            None => &mut self.no_catalog,
        };
        #[cfg(feature = "green-power")]
        let binding = matches!(ty, "gp/bindings/create" | "gp/bindings/update" | "gp/bindings/delete").then(|| (head.id, ty == "gp/bindings/create"));
        #[cfg(feature = "green-power")]
        if ty == "gp/config" && self.engine.transport.status().caps.is_some_and(|c| !c.green_power()) {
            let e = hub_devices::hub::ApiError::new("unsupported", "this radio has no Green Power sink");
            return self.send_owned(sid, result(head.id, Err(e)));
        }
        #[cfg(feature = "green-power")]
        let config = (ty == "gp/config").then(|| (head.id, self.engine.gp_wanted()));
        #[allow(unused_mut)]
        let mut frames = self.api.handle_head(&mut self.engine, sid, head, now, Some(ext));
        #[cfg(feature = "green-power")]
        if let Some((id, made)) = binding {
            self.store_binding(id, made, &mut frames, now);
        }
        #[cfg(feature = "green-power")]
        if let Some((id, before)) = config {
            self.store_config(id, before, &mut frames, now);
        }
        for frame in frames {
            self.deliver(sid, frame);
        }
        if changed {
            self.registry.definitions_changed(now);
        }
    }

    /// The changed Green Power bindings are stored before the request's
    /// answer (`frames`) goes out; one that cannot be stored is not made.
    #[cfg(feature = "green-power")]
    #[inline(never)]
    fn store_binding(&mut self, id: u64, made: bool, frames: &mut [Frame], now: Millis) {
        let Some(Frame::Text(answer)) = frames.first_mut() else { return };
        if !answer.contains("\"success\":true") {
            return;
        }
        if self.registry.store_gp(&*self.records, &self.engine) {
            return;
        }
        let why = if made {
            let v: serde_json::Value = serde_json::from_slice(answer.as_bytes()).unwrap_or_default();
            if let Some(b) = v["result"]["id"].as_u64() {
                let _ = self.engine.delete_binding(b as u32, now);
            }
            "the binding cannot be stored: not made"
        } else {
            "done, but it cannot be stored: tried again; after a restart before that the binding is as it was"
        };
        *answer = result(id, Err(hub_devices::hub::ApiError::new("failed", why)));
    }

    /// The bindings of a Green Power device that is to be removed: deleted
    /// from the store first, and with it from the engine.
    #[inline(never)]
    pub(super) fn forget_gp_bindings(&mut self, id: &str) -> Result<(), String> {
        let (gone, r) = self.registry.forget_bindings(&*self.records, id);
        self.engine.gp_drop_bindings(&gone);
        r
    }

    /// The Green Power settings are stored before the request's answer goes
    /// out and the sink gets them; else they stay those `before`.
    #[cfg(feature = "green-power")]
    #[inline(never)]
    fn store_config(&mut self, id: u64, before: hub_devices::gp::GpSinkSettings, frames: &mut [Frame], now: Millis) {
        let Some(Frame::Text(answer)) = frames.first_mut() else { return };
        if !answer.contains("\"success\":true") {
            return;
        }
        if self.registry.store_gp(&*self.records, &self.engine) {
            return self.engine.gp_apply_config(now);
        }
        self.engine.gp_replace_settings(before);
        *answer = result(id, Err(hub_devices::hub::ApiError::new("failed", "the settings cannot be stored: not changed")));
    }

    /// `devices/remove` of a device the engine lacks whose record is stored
    /// but not loaded (it could not be read or decoded, the engine holds
    /// its limit): `not_found` saying so; with `force`, or if the device
    /// left by itself (what is kept of it goes), its stored record
    /// and last values are deleted, and it is not imported from the NCP
    /// again unless it is paired again.
    #[inline(never)]
    fn remove_stored(&mut self, head: &Head) -> Option<String> {
        let (id, v) = (head.id, &head.v);
        let device = v["device"].as_str()?;
        if v["cancel"] == true || self.engine.device(device).is_some() {
            return None;
        }
        let left = self.registry.is_departed(device);
        let why = if left { "" } else { self.registry.unloaded_device(device)? };
        let r = if v["force"] != true && !left {
            Err(hub_devices::hub::ApiError::new("not_found", format!("{device} is stored but not loaded ({why}); force deletes its stored record, and the device is asked to leave when it is heard")))
        } else {
            let bindings = if device.starts_with("gp:") { self.forget_gp_bindings(device) } else { Ok(()) };
            bindings.and_then(|()| self.registry.forget(&*self.records, device)).map_err(|e| hub_devices::hub::ApiError::new("failed", e)).map(|()| {
                info!("app: the stored record of {device}, not loaded, deleted");
                if let Some(ieee) = device.strip_prefix("zb:").and_then(|h| u64::from_str_radix(h, 16).ok()) {
                    self.removed.add(ieee);
                }
                hub_devices::json!({"status": "removed"})
            })
        };
        Some(match r {
            Ok(v) => hub_devices::api::ServerMessage::ok(id, v),
            Err(e) => hub_devices::api::ServerMessage::err(id, e),
        }
        .to_text())
    }

    /// An `ota/*` request's result frame.
    #[cfg(feature = "ota")]
    fn ota_request(&mut self, sid: SessionId, head: &Head, now: Millis) -> String {
        let (id, ty) = (head.id, head.ty.as_str());
        // A job and a device's policy are network records (see `ota`).
        if matches!(ty, "ota/start" | "ota/devices/policy")
            && let Some(e) = self.registry_read_only()
        {
            return hub_devices::api::ServerMessage::err(id, e).to_text();
        }
        match self.ota.request(&mut self.engine, &*self.records, sid, ty, &head.v, now) {
            Ok(r) => r.frame(id),
            Err(e) => hub_devices::api::ServerMessage::err(id, e).to_text(),
        }
    }

    /// A request of a [`RequestHook`] (by its type's prefix), or of an
    /// optional service this build lacks: the result frame; `None` for
    /// other requests.
    fn hook_request(&mut self, head: &Head) -> Option<String> {
        let ty = head.ty.as_str();
        let Some(h) = self.hooks.iter_mut().find(|h| ty.starts_with(h.prefix())) else {
            return optional_missing(head);
        };
        Some(result(head.id, h.request(ty, &head.v)))
    }

    /// A maintenance request (`admin`), with what it may need from here.
    fn admin_request(&mut self, sid: SessionId, head: &mut Head, now: Millis) -> Vec<String> {
        if head.ty.starts_with("network/registry/") {
            return vec![self.registry_request(head, now)];
        }
        if head.ty.starts_with("network/manufacturer_code") {
            return vec![self.mfr_request(head, now)];
        }
        let engine = &self.engine;
        let known = || {
            engine
                .devices()
                .filter_map(|d| {
                    Some(crate::topology::Known {
                        ieee: d.ieee()?,
                        nwk: d.nwk(),
                        id: d.id.clone(),
                        name: d.user_name.clone().or_else(|| d.model()),
                        router: d.ident().logical_type() == Some(hub_devices::zdo::LogicalType::Router),
                        end_device: d.ident().logical_type() == Some(hub_devices::zdo::LogicalType::EndDevice),
                        rx_on: d.ident().rx_on_when_idle(),
                        entities: d.entities.len(),
                    })
                })
                .collect()
        };
        let registry = &self.registry;
        let host = || {
            // One record at a time next to the text.
            fn list(prefix: &str, l: impl Iterator<Item = (String, Vec<u8>)>) -> String {
                let mut out = String::from("[");
                for (_, v) in l.filter(|(k, _)| k.starts_with(prefix)) {
                    if out.len() > 1 {
                        out.push(',');
                    }
                    out.push_str(&String::from_utf8_lossy(&v));
                }
                out.push(']');
                out
            }
            let gp = engine.devices().filter(|d| matches!(d.kind, hub_devices::device::DeviceKind::Gp { .. }));
            let ours = |k: &str| k.starts_with(GROUP_KEY) || k.starts_with(GP_BIND_KEY);
            crate::admin::HostRecords {
                known: known(),
                groups: list(GROUP_KEY, engine.zg_export()),
                #[cfg(feature = "green-power")]
                gp_bindings: list(GP_BIND_KEY, engine.gp_export().filter(|(k, _)| k != GP_CONFIG_KEY)),
                #[cfg(not(feature = "green-power"))]
                gp_bindings: crate::registry::stored_gp(&*self.records),
                gp_devices: gp.map(|d| d.id.as_str()).chain(registry.unloaded_gp()).map(str::to_string).collect(),
                unreadable: registry.unreadable().filter(|(k, _)| ours(k)).map(|(k, _)| k.to_string()).collect(),
            }
        };
        let status = self.status.clone();
        let sessions = self.sinks.len();
        let inbound = self.inbound.stats();
        let mfr = &self.mfr;
        let app_facts = || {
            let a = status.lock().unwrap().clone();
            #[cfg_attr(not(feature = "cold-data"), allow(unused_mut))]
            let mut v = hub_devices::json!({
                "devices": a.devices,
                "sessions": sessions,
                "restored": a.restored,
                "imported": a.imported,
                "registry_writes": a.registry_writes,
                "registry_errors": a.registry_errors,
                "registry_pending": a.registry_pending,
                "registry_unreadable": a.registry_unreadable.0,
                "registry_unreadable_keys": a.registry_unreadable.1.iter().map(|(k, why)| [k, why]).collect::<Vec<_>>(),
                // Kept last values: [states restored, records written, bytes, errors].
                "last_values": [a.last_values.0, a.last_values.1, a.last_values.2, a.last_values.3],
                "aps": {"accepted": a.aps.accepted, "busy": a.aps.busy, "failed": a.aps.failed,
                    "delivered": a.aps.delivered, "not_delivered": a.aps.not_delivered, "unconfirmed": a.aps.unconfirmed},
                // API 1.11: the clients' request bytes waiting for the app.
                "inbound": {"queued": inbound.queued, "high_water": inbound.high_water, "refused": inbound.refused},
                // The coordinator's manufacturer code (LUMI joins).
                "manufacturer_code": mfr.json(now),
            });
            // A catalog store the firmware expected and the app does not have.
            if let Some(why) = &a.catalog_unavailable {
                v["catalog_unavailable"] = why.as_str().into();
            }
            // API 1.11, without PSRAM: devices whose interview knowledge is
            // in RAM, the cache, the records read back.
            #[cfg(feature = "cold-data")]
            if let Some(k) = a.knowledge {
                v["knowledge"] = hub_devices::json!({
                    "in_ram": k.resident, "cache": k.cache, "loads": k.loads, "reads": k.reads,
                    "failed": k.failed, "evictions": k.evictions,
                });
            }
            v
        };
        // The engine's order (by id, `zb:` and the IEEE in hex) keeps pages
        // stable.
        let members = || {
            engine
                .devices()
                .filter_map(|d| {
                    Some(crate::health::Member {
                        ieee: d.ieee()?,
                        id: d.id.clone(),
                        role: match d.ident().logical_type() {
                            Some(hub_devices::zdo::LogicalType::Router) => "router",
                            Some(hub_devices::zdo::LogicalType::EndDevice) => "end_device",
                            _ => "unknown",
                        },
                        sleepy: d.sleepy(),
                        available: d.available,
                    })
                })
                .collect::<Vec<_>>()
        };
        let aps = (self.engine.transport.counters.delivered, self.engine.transport.counters.not_delivered);
        let out = self.job_out();
        let st = self.engine.transport.status();
        let preview = |d: &hub_devices::hub::import::ImportedDevice| engine.preview_import(d);
        let ctx = admin::Ctx {
            records: &self.records,
            status: &st,
            net: &self.net,
            preview: &preview,
            api: &mut self.api,
            known: &known,
            host: &host,
            max_devices: self.cfg.max_devices,
            live: self.engine.devices().count(),
            app_facts: &app_facts,
            members: &members,
            aps,
            store_state: self.store_state,
            out,
            now_s: hub_devices::device::ts(now),
        };
        self.admin.handle(ctx, sid, head)
    }

    /// The frames of `events` to their sessions, each as it is made. A
    /// session that takes no more is dropped, one that is slow is held
    /// ([`ApiServer::hold`]): looked at for every event, as memory may run
    /// short with the one before.
    pub(super) fn tell(&mut self, events: Vec<hub_devices::hub::HubEvent>) {
        for event in events {
            let low = self.low_memory();
            for (sid, sink) in &self.sinks {
                if self.outboxes.contains_key(sid) || is_slow(&**sink, low) {
                    self.api.hold(*sid);
                }
            }
            let Self { api, engine, sinks, outboxes, automations, cfg, .. } = self;
            let refused = api.pump_to(engine, vec![event], &mut |sid, frame| {
                if sid == AUTOMATIONS_SESSION {
                    // A command result that followed later.
                    if let Some((id, r)) = reply(&frame) {
                        automations.command_result(id, r.map(|_| ()));
                    }
                    return true;
                }
                push(sinks, outboxes, cfg, sid, frame)
            });
            for sid in refused {
                self.drop_session(sid);
            }
        }
    }

    /// Whether a client has not taken what a load told so far (what a
    /// snapshot's next piece waits for, too): the next batch is made once it
    /// has. Without this each client had its whole budget queued, and was
    /// then dropped, however fast it reads. A client waited for longer than
    /// [`LOAD_WAIT`] in all is dropped; so are all when memory was short
    /// ([`AppConfig::load_min_free`]) for as long: what the network stack
    /// holds of a connection that stalls does not count as its backlog.
    pub(super) fn behind(&mut self) -> bool {
        self.pump_outboxes();
        let (mut behind, mut clients) = (Vec::new(), Vec::new());
        for (sid, s) in &self.sinks {
            let Some(p) = s.pieces() else { continue };
            clients.push(*sid);
            if s.backlog() > p.backlog || self.outboxes.contains_key(sid) {
                behind.push(*sid);
            }
        }
        let low = !clients.is_empty() && self.low_memory();
        let t = self.telling.get_or_insert_default();
        // Looked at every few milliseconds, unless the hub itself was busy:
        // that is not the client's delay.
        let passed = std::mem::replace(&mut t.checked, Instant::now()).elapsed().min(Duration::from_millis(100));
        behind.retain(|sid| {
            let waited = t.waited.entry(*sid).or_default();
            *waited += passed;
            *waited < LOAD_WAIT
        });
        let late: Vec<SessionId> = t.waited.iter().filter(|(_, w)| **w >= LOAD_WAIT).map(|(sid, _)| *sid).collect();
        t.waited.retain(|_, w| *w < LOAD_WAIT);
        t.low = if low { t.low + passed } else { Duration::ZERO };
        if t.low >= LOAD_WAIT {
            warn!("api: too little memory to tell the clients what was loaded, dropping them");
            for sid in clients {
                self.drop_session(sid);
            }
            return false;
        }
        for sid in late {
            warn!("api: session {sid} takes what a load tells too slowly, dropping it");
            self.drop_session(sid);
        }
        low || !behind.is_empty()
    }

    /// A command result that followed later, for the automations.
    fn to_automations(&mut self, frame: &str) {
        if let Some((id, r)) = reply(frame) {
            self.automations.command_result(id, r.map(|_| ()));
        }
    }

    pub(super) fn send(&mut self, sid: SessionId, frame: &str) {
        if sid == AUTOMATIONS_SESSION {
            return self.to_automations(frame);
        }
        self.send_owned(sid, frame.to_string());
    }

    /// [`send`](Self::send) of a frame the caller no longer needs.
    pub(super) fn send_owned(&mut self, sid: SessionId, frame: String) {
        if sid == AUTOMATIONS_SESSION {
            return self.to_automations(&frame);
        }
        if !push(&mut self.sinks, &mut self.outboxes, &self.cfg, sid, frame) {
            self.drop_session(sid);
        }
    }

    pub(super) fn deliver(&mut self, sid: SessionId, frame: Frame) {
        match frame {
            Frame::Text(t) => self.send_owned(sid, t),
            // While a load is told: once it is, so that the snapshot has
            // everything and nothing of it is told again.
            // Or while another one is sent, or memory is short.
            Frame::Snapshot(snap) => match snap.subscription() {
                Some(id) if self.engine.load_pending() || !self.waiting.is_empty() || !self.may_snapshot(sid) => {
                    self.api.postpone(sid, id);
                    self.waiting.retain(|w| (w.sid, w.subscription) != (sid, id));
                    self.waiting.push(Waiting { sid, subscription: id, since: Instant::now() });
                }
                _ => self.send_stream(sid, Stream::Snapshot(snap)),
            },
        }
    }

    /// Whether a snapshot to session `sid` may begin now: where memory is
    /// tight ([`AppConfig::load_min_free`]) one client gets one at a time,
    /// and with that much free. A client's own next one follows its first.
    fn may_snapshot(&self, sid: SessionId) -> bool {
        if self.cfg.load_min_free.is_none() || self.sinks.get(&sid).is_none_or(|s| s.pieces().is_none()) {
            return true;
        }
        let sending = |o: &Outbox| o.items.iter().any(|i| matches!(i, Queued::Stream(s, _) if matches!(**s, Stream::Snapshot(_))));
        if self.outboxes.get(&sid).is_some_and(sending) {
            return true;
        }
        !self.outboxes.values().any(sending) && !self.low_memory()
    }

    /// What held clients missed, once they take it.
    pub(super) fn catch_up(&mut self) {
        let held: Vec<SessionId> = self.sinks.keys().copied().filter(|s| self.api.is_held(*s)).collect();
        for sid in held {
            loop {
                let low = self.low_memory();
                if self.outboxes.contains_key(&sid) || self.sinks.get(&sid).is_none_or(|s| is_slow(&**s, low)) {
                    break;
                }
                let Some(frames) = self.api.owed(&mut self.engine, sid) else { break };
                for f in frames {
                    self.send_owned(sid, f);
                }
            }
        }
    }

    /// The snapshots that waited, the first first.
    pub(super) fn begin_waiting(&mut self) {
        while let Some(w) = self.waiting.first() {
            if w.since.elapsed() < SNAPSHOT_WAIT && !self.may_snapshot(w.sid) {
                return;
            }
            let w = self.waiting.remove(0);
            if let Some(snap) = self.api.begin(&self.engine, w.sid, w.subscription) {
                info!("api: session {}: its snapshot begins after {} ms", w.sid, w.since.elapsed().as_millis());
                self.send_stream(w.sid, Stream::Snapshot(snap));
            }
        }
    }

    fn send_stream(&mut self, sid: SessionId, mut stream: Stream) {
        if let Some(p) = self.sinks.get(&sid).and_then(|s| s.pieces()) {
            // A client subscribing again and again while it reads
            // nothing holds a device list each time (the one being
            // sent does not count).
            let out = self.outboxes.entry(sid).or_default();
            let cost = if out.items.is_empty() { 0 } else { stream.held_bytes() };
            out.held += cost;
            if out.held > p.held {
                warn!("api: session {sid}: {} B held behind its snapshot, dropping it", out.held);
                self.drop_session(sid);
                return;
            }
            out.items.push_back(Queued::Stream(Box::new(stream), cost));
            self.pump_outboxes();
        } else {
            let clk = self.clock();
            let mut text = String::new();
            while let Some((piece, _)) = stream.next_piece(&mut self.engine, &self.automations, &clk, 16 * 1024) {
                text += &piece;
            }
            self.send_owned(sid, text);
        }
    }

    /// Sends what the sinks of snapshots in progress can take now.
    pub(super) fn pump_outboxes(&mut self) {
        let clk = self.clock();
        let sids: Vec<SessionId> = self.outboxes.keys().copied().collect();
        for sid in sids {
            let (Some(sink), Some(out)) = (self.sinks.get_mut(&sid), self.outboxes.get_mut(&sid)) else {
                self.drop_session(sid);
                continue;
            };
            let Some(p) = sink.pieces() else {
                self.drop_session(sid);
                continue;
            };
            let mut ok = true;
            while ok {
                let low = low_memory(&self.cfg);
                match out.items.front_mut() {
                    None => break,
                    Some(Queued::Frame(f)) => {
                        let backlog = sink.backlog();
                        if backlog > 0 && (low || backlog > p.backlog || backlog + f.len() > p.held) {
                            break;
                        }
                        let Some(Queued::Frame(f)) = out.items.pop_front() else { unreachable!() };
                        out.held -= f.len();
                        ok = sink.send_owned(f);
                    }
                    Some(Queued::Stream(stream, cost)) => {
                        if is_slow(&**sink, low) {
                            break;
                        }
                        if self.cfg.load_min_free.is_some() && heap_below(&self.cfg, PIECE_MIN_FREE, 2 * p.size) {
                            if out.short.get_or_insert_with(Instant::now).elapsed() >= PIECE_WAIT {
                                warn!("api: session {sid}: no memory for what it is sent for {} s, closing it", PIECE_WAIT.as_secs());
                                ok = false;
                            }
                            break;
                        }
                        out.short = None;
                        let cost = *cost;
                        match stream.next_piece(&mut self.engine, &self.automations, &clk, p.size) {
                            Some((piece, last)) => {
                                ok = sink.send_piece(piece, !out.started, last);
                                out.started = !last;
                                if last {
                                    out.items.pop_front();
                                    out.held -= cost;
                                }
                            }
                            None => {
                                out.items.pop_front();
                                out.held -= cost;
                                out.started = false;
                            }
                        }
                    }
                }
            }
            if !ok {
                self.drop_session(sid);
            } else if out.items.is_empty() {
                self.outboxes.remove(&sid);
            }
        }
    }

    /// `hub/link/start` from session `sid` (not authenticated): it waits
    /// for the hub's button, answered by [`Self::link_tick`].
    pub(super) fn link_start(&mut self, sid: SessionId, id: u64) {
        use hub_core::link::Start;
        let Some(link) = self.cfg.link.clone() else {
            let e = hub_devices::hub::ApiError::new(
                "unsupported",
                "this hub has no link button: read the API token where the hub keeps it (the console's `token`, the data directory's `token`)",
            );
            return self.send_owned(sid, result(id, Err(e)));
        };
        if !self.sinks.get(&sid).is_some_and(|s| s.may_link()) {
            let e = hub_devices::hub::ApiError::new(
                "forbidden",
                "only a device on the hub's own network (its subnet) may ask, a browser from the hub's own page (its address or its .local name): from another subnet or VLAN read the token on the hub's console (`token`) or in its web UI",
            );
            return self.send_owned(sid, result(id, Err(e)));
        }
        let (ended, started) = link.start(sid);
        if let Some(e) = ended {
            self.link_answer(e);
        }
        let conflict = |retry_ms: u64| {
            hub_devices::hub::ApiError::new(
                "conflict",
                format!(
                    "another client asked for the token at the same time, so none gets it: try again in {} s",
                    retry_ms.div_ceil(1000)
                ),
            )
        };
        match started {
            Start::Waiting { left_ms } => {
                warn!(
                    "api: session {sid} asks for the API token: hold the hub's button 3-10 s within {} s to give it (or `link confirm` on the console)",
                    left_ms / 1000
                );
                self.link_request = Some((sid, id));
                // The asking page knows the hub waits for its request (not
                // another client's) before it says to hold the button.
                self.send_owned(sid, hub_devices::json!({"type": "link_waiting", "id": id, "left_s": left_ms / 1000}).to_string());
            }
            Start::Busy => {
                let e = hub_devices::hub::ApiError::new("busy", "this connection waits for the hub's button already");
                self.send_owned(sid, result(id, Err(e)));
            }
            Start::Conflict { voided, retry_ms } => {
                // Logged when it voids a waiting request (not for each
                // request refused meanwhile).
                if let Some(v) = voided {
                    warn!("api: session {sid} asks for the API token while session {v}'s request waited: neither counts for {} s", retry_ms / 1000);
                    if let Some((s, rid)) = self.link_request.take_if(|(s, _)| *s == v) {
                        self.send_owned(s, result(rid, Err(conflict(retry_ms))));
                    }
                }
                self.send_owned(sid, result(id, Err(conflict(retry_ms))));
            }
        }
    }

    /// Answers the `hub/link/start` that ended: the token once the hub's
    /// button granted it.
    fn link_answer(&mut self, (sid, outcome): (SessionId, hub_core::link::Outcome)) {
        use hub_core::link::Outcome;
        let Some((s, id)) = self.link_request.take_if(|(s, _)| *s == sid) else { return };
        let r = match outcome {
            Outcome::Granted => {
                warn!("api: the API token given to session {s} (the hub's button)");
                Ok(hub_devices::json!({"token": self.api.token()}))
            }
            Outcome::TimedOut => Err(hub_devices::hub::ApiError::new("timeout", "nobody held the hub's button in time: ask again")),
            Outcome::Voided => {
                warn!("api: session {s}'s request for the token came during the hold: voided");
                Err(hub_devices::hub::ApiError::new(
                    "conflict",
                    "the request came while the hub's button was already held, so it does not count: try again in a minute",
                ))
            }
        };
        self.send_owned(s, result(id, r));
    }

    /// Each second: the `hub/link/start` that ended.
    pub(super) fn link_tick(&mut self) {
        if let Some(e) = self.cfg.link.as_ref().and_then(|l| l.ended()) {
            self.link_answer(e);
        }
    }

    pub(super) fn drop_session(&mut self, sid: SessionId) {
        if let Some(l) = &self.cfg.link {
            l.cancel(sid);
        }
        self.link_request.take_if(|(s, _)| *s == sid);
        if let Some(mut sink) = self.sinks.remove(&sid) {
            sink.close();
        }
        self.outboxes.remove(&sid);
        self.api.disconnect(sid);
        self.admin.session_closed(sid);
    }
}
