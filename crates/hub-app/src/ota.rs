//! The OTA Upgrade server (cluster 0x0019, `hub-ota`) on the app thread:
//! client commands the engine hands over ([`Engine::take_app_frames`]),
//! the per-device state in the host store journal (`ota/d/<device>`,
//! settings `ota/cfg`), the `ota/*` requests and the `ota` topic
//! (device-support 14.11).
//!
//! Images come from two sources:
//!
//! - **streams** (always): a connected client (Home Assistant, a browser
//!   tab, `hubctl ota-stream`) offers an image and serves its bytes on
//!   demand (`ota/block_needed` → `ota/block_data`); the hub keeps a 4 KiB
//!   window per stream, at most `AppConfig::ota_streams` streams. The 4 MB
//!   images have nothing else;
//! - the **store** (feature `ota-store`, [`crate::ota_store`]): uploaded
//!   images in the inactive app slot of the 8 MB layout.
//!
//! The hub downloads nothing itself.
//!
//! Every frame the server sends is a request of the engine's ticketed
//! transport ([`Engine::send_app_zcl`]); its outcome only counts
//! (`ota/status` `tx`, `tx_failed` per device): the device's own requests
//! and the server's timers drive the transfer, as before.
//!
//! The device states are network records (`hub_store::kv::scope`): like
//! the registry, they are loaded once the store's gate shows them and
//! written and swept only once loaded with the gate open; meanwhile they
//! stay in memory, and `auto` acts as `manual` (a device's own `off` may be
//! among the records not loaded). Settings are the hub's and always
//! written.

use hub_devices::device::{Device as EngineDevice, Millis};
use hub_devices::hub::{ApiError, Hub as Engine};
use hub_devices::transport::{RequestId, Terminal, ZigbeeTransport};
use hub_devices::zcl::frame::global;
use hub_devices::zcl::{Direction, FrameType, ZclFrame, ZclHeader, ZclValue};
use hub_ota::images::{Images, Offer, Sources, View};
use hub_ota::json::{Obj, array, try_array};
use hub_ota::server::{Action, CLUSTER, Command, DEFAULT_ASDU, attr};
use hub_ota::stream::{CHUNK as STREAM_CHUNK, Streams};
use hub_ota::{Device, Policy, Server, Settings};
use hub_store::{Gate, KvStore, kv};
use log::{debug, info, warn};
use serde_json::{Value as J, json};

use crate::jw::Jw;

/// Journal key of the settings.
pub const SETTINGS_KEY: &str = "ota/cfg";
/// Journal key prefix of the device states.
pub const DEV_PREFIX: &str = "ota/d/";

/// Request types served here (the store's answer `unsupported` without
/// the store).
pub const TYPES: &[&str] = &[
    "ota/status",
    "ota/settings/set",
    "ota/images/list",
    "ota/images/delete",
    "ota/upload/begin",
    "ota/upload/chunk",
    "ota/upload/commit",
    "ota/upload/abort",
    "ota/store/format",
    "ota/stream/offer",
    "ota/stream/close",
    "ota/block_data",
    "ota/devices/list",
    "ota/devices/check",
    "ota/devices/policy",
    "ota/start",
    "ota/abort",
];

/// The request's `type` if it is one of [`TYPES`].
pub fn head(text: &str) -> Option<(u64, String, J)> {
    if !text.contains("\"ota/") {
        return None;
    }
    let v: J = serde_json::from_slice(text.as_bytes()).ok()?;
    let ty = v.get("type")?.as_str().filter(|t| TYPES.contains(t))?.to_string();
    Some((v.get("id")?.as_u64()?, ty, v))
}

pub(crate) fn err(code: &str, m: impl Into<String>) -> ApiError {
    ApiError::new(code, m)
}

/// The device's OTA client endpoint (client cluster 0x0019).
pub fn ota_ep(d: &EngineDevice) -> Option<u8> {
    d.fp.endpoints.iter().find(|e| e.out_clusters.contains(&CLUSTER)).map(|e| e.ep)
}

/// A request's result as JSON text: written with [`Jw`] (or
/// [`Obj`] for list entries), never as a `Value` tree. Objects keep the
/// sorted keys the API had when they were `Value`s; lists and device
/// records keep their own order.
pub struct Reply(pub String);

impl Reply {
    /// The result frame of request `id` (`no_space` if it does not fit).
    pub fn frame(self, id: u64) -> String {
        let r = Jw::result(id, self.0.len() + 64).and_then(|mut w| {
            w.raw(&self.0);
            w.finish()
        });
        r.unwrap_or_else(|e| hub_devices::api::ServerMessage::err(id, e).to_text())
    }
}

/// The result of the requests that return nothing.
const NULL: &str = "null";

/// `{"sleepy":…}` of `ota/start` and `ota/devices/check`.
fn sleepy(s: bool) -> String {
    if s { "{\"sleepy\":true}" } else { "{\"sleepy\":false}" }.into()
}

/// An offer as an image-list entry (JSON text).
pub(crate) fn offer_text(o: &Offer, devices: &[String]) -> String {
    let h = &o.header;
    let mut x = Obj::new();
    x.num("image", o.id)
        .str("state", if o.streamed { "streamed" } else { "ready" })
        .str("name", &o.name)
        .num("size", o.size)
        .num("manufacturer_code", h.manufacturer)
        .num("image_type", h.image_type)
        .num("file_version", h.file_version)
        .num("stack_version", h.stack_version)
        .str("label", &h.label())
        .opt("hw_min", h.hardware.map(|x| x.0))
        .opt("hw_max", h.hardware.map(|x| x.1))
        .opt("min_file_version", o.min_file_version)
        .opt("max_file_version", o.max_file_version)
        .raw("devices", &array(devices.iter().map(|d| format!("\"{d}\""))));
    x.end()
}

/// The OTA server of the app.
pub struct Ota {
    /// The server.
    pub server: Server,
    /// Streamed images.
    pub streams: Streams,
    /// The image store.
    #[cfg(feature = "ota-store")]
    pub store: crate::ota_store::StoreState,
    /// Devices whose state needs writing.
    dirty: hub_vecmap::VecSet<String>,
    /// The stored device states were loaded (the gate was not closed).
    loaded: bool,
    /// The network records are this hub's (the registry is writable).
    writable: bool,
    snapshot_dirty: bool,
    last_sweep: Millis,
    /// Free heap probe (`None`: the desktop).
    platform: Option<std::sync::Arc<dyn crate::platform::Platform>>,
    /// The server's frames in flight.
    tx: Vec<RequestId>,
    /// Outcomes of the server's frames.
    tx_counts: TxCounters,
    /// Frames per device not delivered or refused, since the start.
    tx_failed: Vec<(String, u32)>,
}

/// What became of the server's frames (`ota/status` `tx`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TxCounters {
    /// Handed to the transport.
    pub submitted: u64,
    /// Queued for a sleepy device (submitted when it is awake).
    pub queued: u64,
    /// Confirmed delivered.
    pub delivered: u64,
    /// Accepted without a delivery confirmation.
    pub sent: u64,
    /// Confirmed not delivered.
    pub not_delivered: u64,
    /// Refused by the transport (nothing sent).
    pub refused: u64,
    /// Outcome unknown (no confirm in time, NCP reset).
    pub unknown: u64,
}

/// Streams ask for no chunk while the heap has less free than this, or no
/// block this large (devices get WAIT_FOR_DATA; job threads keep 16 KiB).
pub const STREAM_HEAP_FREE: usize = 20 * 1024;
/// See [`STREAM_HEAP_FREE`].
pub const STREAM_HEAP_BLOCK: usize = 6 * 1024;

/// Mutable image sources of an [`Ota`] (store and streams).
macro_rules! sources {
    ($s:expr) => {{
        let src = Sources::new(&mut $s.streams);
        #[cfg(feature = "ota-store")]
        let src = src.with_store($s.store.store.as_mut());
        src
    }};
}

/// Read-only image sources of an [`Ota`] (field borrows only).
macro_rules! view {
    ($s:expr) => {{
        let v = View::new(&$s.streams);
        #[cfg(feature = "ota-store")]
        let v = v.with_store($s.store.store.as_ref());
        v
    }};
}

impl Ota {
    /// The server; `cfg` holds the store's flash.
    pub fn new(cfg: &crate::AppConfig) -> Self {
        let mut server = Server::new(Settings::default());
        server.settings.tz_offset_s = cfg.tz_offset_s;
        server.hold_auto = true;
        let mut streams = Streams::default();
        streams.set_limit(cfg.ota_streams);
        Self {
            server,
            streams,
            #[cfg(feature = "ota-store")]
            store: crate::ota_store::StoreState::open(&cfg.ota_flash),
            dirty: hub_vecmap::VecSet::new(),
            loaded: false,
            writable: false,
            snapshot_dirty: true,
            last_sweep: 0,
            platform: cfg.platform.clone(),
            tx: Vec::new(),
            tx_counts: TxCounters::default(),
            tx_failed: Vec::new(),
        }
    }

    /// `ota/block_data` (and `ota/upload/chunk`) taken from the request
    /// text: the base64 stays in the WebSocket frame and decodes into the
    /// stream's ring (no `Value` copy, no buffer per chunk). `None`: not
    /// such a request, or one for the generic path (escapes).
    pub fn block_data_text(&mut self, sid: u64, text: &str) -> Option<String> {
        use hub_ota::json::{string_span, uint_field};
        #[cfg(feature = "ota-store")]
        if let Some((id, r)) = crate::ota_store::upload_chunk_text(self, text) {
            return Some(match r {
                Ok(t) => Reply(t).frame(id),
                Err(e) => hub_devices::api::ServerMessage::err(id, e).to_text(),
            });
        }
        if !text.contains("\"ota/block_data\"") {
            return None;
        }
        let (a, b) = string_span(text, "data")?;
        let data = &text[a..b];
        if data.contains('\\') {
            return None;
        }
        let id = uint_field(text, "id")?;
        let num = |k: &str| uint_field(text, k).and_then(|v| u32::try_from(v).ok());
        let r = match (num("session"), num("offset")) {
            (Some(session), Some(offset)) => self
                .streams
                .data_base64(sid, session, offset, data)
                .map(|()| J::Null)
                .map_err(|m| err("invalid_value", m)),
            _ => Err(err("invalid_value", "session, offset")),
        };
        Some(match r {
            Ok(v) => hub_devices::api::ServerMessage::ok(id, v).to_text(),
            Err(e) => hub_devices::api::ServerMessage::err(id, e).to_text(),
        })
    }

    /// Pauses the streams' asking while the heap is low.
    fn heap_guard(&mut self) {
        let Some((free, largest)) = self.platform.as_ref().and_then(|p| p.heap()) else { return };
        let low = free < STREAM_HEAP_FREE || largest < STREAM_HEAP_BLOCK;
        if low != self.streams.low_heap() {
            if low {
                warn!("ota: heap low ({free} B free, largest block {largest} B): streams paused");
            } else {
                info!("ota: heap {free} B free again: streams go on");
            }
            self.streams.set_low_heap(low);
        }
    }

    /// Read-only image sources.
    pub(crate) fn view(&self) -> View<'_> {
        view!(self)
    }

    /// Whether this build has an image store.
    pub fn has_store(&self) -> bool {
        cfg!(feature = "ota-store")
    }

    /// The settings from the journal (the hub's: always readable; the
    /// device states load with the network's records).
    pub fn load_settings(&mut self, kv: &dyn KvStore) {
        if let Some(b) = kv::get(kv, SETTINGS_KEY) {
            let tz = self.server.settings.tz_offset_s;
            self.server.settings = Settings::from_bytes(&b);
            self.server.settings.tz_offset_s = tz;
        }
    }

    /// The stored device states, once the gate shows them and after the
    /// devices: at the start, or when the app loads the network's records
    /// later (adopted, or readable after the start). A stored state
    /// replaces the one made meanwhile; one that runs a job is kept with
    /// the stored policy (a stored `off` ends the job at the next tick).
    /// Records of devices the engine does not know are deleted (gate open).
    pub fn load_devices<T: ZigbeeTransport>(&mut self, kv: &dyn KvStore, engine: &Engine<T>, now: Millis) {
        type Records = Vec<(String, Vec<u8>)>;
        let (gate, devs): (Gate, Records) =
            kv::with(kv, |s| (s.gate(), kv::records(s, DEV_PREFIX)));
        self.writable = gate == Gate::Open;
        if gate == Gate::Closed {
            self.sync_hold();
            return;
        }
        self.loaded = true;
        self.sync_hold();
        let mut stale = Vec::new();
        for (k, v) in devs {
            let id = &k[DEV_PREFIX.len()..];
            match hub_ota::server::DevState::from_bytes(&v, now) {
                Some(st) if engine.device(id).is_some() => match self.server.devices.get_mut(id) {
                    Some(d) if d.job.as_ref().is_some_and(|j| j.state.active()) => {
                        d.policy = st.policy;
                        self.dirty.insert(id.to_string());
                    }
                    _ => {
                        self.server.devices.insert(id.to_string(), st);
                        self.dirty.remove(id);
                    }
                },
                _ => stale.push(k),
            }
        }
        if gate == Gate::Open && !stale.is_empty() {
            kv::with(kv, |s| {
                for k in &stale {
                    let _ = s.delete(k);
                }
            });
        }
        self.snapshot_dirty = true;
    }

    /// The network's records were cleared (`network/registry/clear`): the
    /// device states and their jobs go; the empty set is this hub's.
    pub fn forget_devices(&mut self) {
        self.server.devices.clear();
        self.dirty.clear();
        self.tx_failed.clear();
        self.loaded = true;
        self.snapshot_dirty = true;
    }

    /// Whether the stored device states were loaded ([`load_devices`](Self::load_devices)).
    pub fn loaded(&self) -> bool {
        self.loaded
    }

    /// Whether the network records are this hub's (every tick, from the
    /// registry state).
    pub fn set_writable(&mut self, writable: bool) {
        self.writable = writable;
        self.sync_hold();
    }

    fn sync_hold(&mut self) {
        let hold = !(self.loaded && self.writable);
        if hold != self.server.hold_auto {
            self.server.hold_auto = hold;
            self.snapshot_dirty = true;
        }
    }

    /// The next paced block response.
    pub fn next_due(&self) -> Option<Millis> {
        self.server.next_due()
    }

    /// A device downloads an image now (its next block request may come
    /// any moment), or a paced response is due.
    pub fn transferring(&self) -> bool {
        self.next_due().is_some() || self.server.devices.values().any(|d| d.job.as_ref().is_some_and(|j| j.state == hub_ota::server::JobState::Downloading))
    }

    fn device<T: ZigbeeTransport>(engine: &Engine<T>, id: &str) -> Option<Device> {
        let d = engine.device(id)?;
        Some(Device { id: id.to_string(), ieee: d.ieee()?, sleepy: d.sleepy() })
    }

    /// Client commands the engine handed over.
    pub fn frames<T: ZigbeeTransport>(&mut self, engine: &mut Engine<T>, now: Millis) {
        for f in engine.take_app_frames() {
            if f.cluster != CLUSTER {
                continue;
            }
            let Some(dev) = Self::device(engine, &f.device) else { continue };
            let c = Command {
                ep: f.ep,
                tsn: f.header.tsn,
                cmd: f.header.cmd,
                payload: &f.payload,
                default_rsp: !f.header.disable_default_response,
            };
            // Manufacturer-specific commands of the cluster are not ours.
            if f.header.mfr.is_some() {
                if c.default_rsp {
                    self.exec(engine, vec![Action::DefaultRsp { device: dev.id, ep: c.ep, tsn: c.tsn, cmd: c.cmd, status: 0x83 }], now);
                }
                continue;
            }
            let out = {
                let mut src = sources!(self);
                self.server.on_command(&dev, &c, &mut src, now)
            };
            self.exec(engine, out, now);
        }
    }

    /// Frames for API sessions (`ota/block_needed`).
    pub fn outbox(&mut self) -> Vec<(u64, String)> {
        std::mem::take(&mut self.streams.outbox)
    }

    /// Streams whose API session is gone wait for a client.
    pub fn prune(&mut self, alive: impl Fn(u64) -> bool, now: Millis) {
        let gone: Vec<u64> = self.streams.list().iter().filter_map(|s| s.owner).filter(|o| !alive(*o)).collect();
        for sid in gone {
            info!("ota: the client of a stream went away");
            self.streams.disconnected(sid, now);
        }
    }

    /// Paced responses, housekeeping, version reads, persistence and the
    /// topic snapshot.
    pub fn poll<T: ZigbeeTransport>(&mut self, engine: &mut Engine<T>, kv: &dyn KvStore, now: Millis) {
        self.heap_guard();
        self.outcomes(engine);
        let gone = self.streams.poll(now);
        if !gone.is_empty() {
            for o in &gone {
                info!("ota: stream {} ({}) without a client dropped", o.id, o.name);
                let out = self.server.image_gone(o.ident(), "the stream's client did not come back", now);
                self.exec(engine, out, now);
            }
            self.images_changed(engine, now);
        }
        #[cfg(feature = "ota-store")]
        if self.store.poll(&self.server) {
            self.images_changed(engine, now);
        }
        let out = {
            let e: &Engine<T> = engine;
            let mut src = sources!(self);
            self.server.poll(&mut src, &|id| e.device(id)?.ieee(), now)
        };
        self.exec(engine, out, now);
        // CurrentFileVersion answers land in the engine's attribute cache.
        let got: Vec<(String, u32)> = self
            .server
            .devices
            .iter()
            .filter_map(|(id, d)| {
                let ep = d.reading?;
                match engine.device(id)?.attrs.get(&(ep, CLUSTER, attr::CURRENT_FILE_VERSION, None))?.value {
                    Some(&ZclValue::Uint(v)) => Some((id.clone(), v as u32)),
                    _ => None,
                }
            })
            .collect();
        for (id, v) in got {
            if let Some(d) = self.server.devices.get_mut(&id) {
                d.reading = None;
            }
            let out = self.server.on_version(&id, v, now);
            self.exec(engine, out, now);
        }
        // Devices removed from the engine.
        if now.saturating_sub(self.last_sweep) >= 60_000 {
            self.last_sweep = now;
            let gone: Vec<String> = self.server.devices.keys().filter(|id| engine.device(id).is_none()).cloned().collect();
            self.tx_failed.retain(|(d, _)| engine.device(d).is_some());
            for id in gone {
                self.server.devices.remove(&id);
                let loaded = self.loaded;
                kv::with(kv, |s| {
                    if loaded && s.gate() == Gate::Open {
                        let _ = s.delete(&format!("{DEV_PREFIX}{id}"));
                    }
                });
                self.snapshot_dirty = true;
            }
        }
        // Written once this hub's (see the module); kept until then.
        if !self.dirty.is_empty() {
            let (loaded, devices, dirty) = (self.loaded, &self.server.devices, &mut self.dirty);
            kv::with(kv, |s| {
                if !loaded || s.gate() != Gate::Open {
                    return;
                }
                for id in std::mem::take(dirty) {
                    if let Some(st) = devices.get(&id)
                        && let Err(e) = s.put(&format!("{DEV_PREFIX}{id}"), &st.to_bytes())
                    {
                        warn!("ota: persist {id}: {e}");
                    }
                }
            });
        }
        if self.snapshot_dirty {
            self.snapshot_dirty = false;
            let snap = self.summary(engine, None);
            engine.app_snapshots.insert("ota", snap);
        }
    }

    /// The `ota` snapshot and `ota_images` body (with its `topic`): the
    /// area and counts (clients list devices and images with
    /// `ota/devices/list` and `ota/images/list`).
    fn summary<T: ZigbeeTransport>(&self, engine: &Engine<T>, topic: Option<&str>) -> String {
        let devices = engine.devices().filter(|d| ota_ep(d).is_some() || self.server.devices.contains_key(&d.id)).count();
        let mut o = Obj::new();
        o.raw("area", &self.area_text()).num("devices", devices).num("images", self.view().offers().len());
        if let Some(t) = topic {
            o.str("topic", t);
        }
        o.end()
    }

    /// `area` of `ota/status` and the snapshot.
    fn area_text(&self) -> String {
        #[cfg(feature = "ota-store")]
        return self.store.area_text();
        #[cfg(not(feature = "ota-store"))]
        "{\"capacity\":0,\"store\":false}".into()
    }

    pub(crate) fn exec<T: ZigbeeTransport>(&mut self, engine: &mut Engine<T>, actions: Vec<Action>, now: Millis) {
        for a in actions {
            match a {
                Action::Send { device, ep, tsn, cmd, payload } => {
                    let tsn = tsn.unwrap_or_else(|| engine.new_tsn());
                    let header = ZclHeader {
                        frame_type: FrameType::Cluster,
                        mfr: None,
                        direction: Direction::ServerToClient,
                        disable_default_response: true,
                        tsn,
                        cmd,
                    };
                    self.send(engine, &device, ep, ZclFrame { header, payload }, now);
                }
                Action::DefaultRsp { device, ep, tsn, cmd, status } => {
                    let header = ZclHeader {
                        frame_type: FrameType::Global,
                        mfr: None,
                        direction: Direction::ServerToClient,
                        disable_default_response: true,
                        tsn,
                        cmd: global::DEFAULT_RSP,
                    };
                    self.send(engine, &device, ep, ZclFrame { header, payload: vec![cmd, status] }, now);
                }
                Action::ReadVersion { device, ep } => {
                    // A fresh answer replaces the cached value.
                    if let Some(d) = engine.device_mut(&device) {
                        d.attrs.remove(&(ep, CLUSTER, attr::CURRENT_FILE_VERSION, None));
                    }
                    // Attributes of the client cluster: server → client.
                    let header = ZclHeader {
                        frame_type: FrameType::Global,
                        mfr: None,
                        direction: Direction::ServerToClient,
                        disable_default_response: true,
                        tsn: engine.new_tsn(),
                        cmd: global::READ_ATTRIBUTES,
                    };
                    let payload = attr::CURRENT_FILE_VERSION.to_le_bytes().to_vec();
                    self.send(engine, &device, ep, ZclFrame { header, payload }, now);
                    if let Some(d) = self.server.devices.get_mut(&device) {
                        d.reading = Some(ep);
                    }
                }
                // Zigbee2MQTT reads SWBuildID and DateCode after an upgrade: the
                // definition or white label may change with them.
                Action::Upgraded { device } => engine.refresh_identity(&device, true, now),
                Action::Changed { device, persist, structural } => {
                    if persist {
                        self.dirty.insert(device.clone());
                    }
                    if structural {
                        self.snapshot_dirty = true;
                    }
                    self.device_event(engine, &device, now);
                }
            }
        }
    }

    /// Sends a frame of the server: a request of the ticketed transport,
    /// kept until its outcome.
    fn send<T: ZigbeeTransport>(&mut self, engine: &mut Engine<T>, device: &str, ep: u8, frame: ZclFrame, now: Millis) {
        match engine.send_app_zcl(device, ep, CLUSTER, frame, now) {
            Ok(Some(id)) => {
                self.tx_counts.submitted += 1;
                self.tx.push(id);
            }
            Ok(None) => self.tx_counts.queued += 1,
            Err(e) => {
                self.tx_counts.refused += 1;
                self.tx_failure(device, &e);
            }
        }
    }

    fn tx_failure(&mut self, device: &str, e: &hub_devices::transport::CoordError) {
        debug!("ota: {device}: a frame was not delivered: {e}");
        match self.tx_failed.iter_mut().find(|(d, _)| d == device) {
            Some((_, n)) => *n += 1,
            None => self.tx_failed.push((device.to_string(), 1)),
        }
    }

    /// Outcomes of the server's frames: counted, nothing else changes (a
    /// device asks again for what did not arrive).
    fn outcomes<T: ZigbeeTransport>(&mut self, engine: &mut Engine<T>) {
        for o in engine.take_app_outcomes() {
            if o.cluster != CLUSTER {
                continue;
            }
            // A queued frame's ID is new to the server.
            if let Some(i) = o.id.and_then(|id| self.tx.iter().position(|t| *t == id)) {
                self.tx.swap_remove(i);
            }
            let c = &mut self.tx_counts;
            match &o.terminal {
                Terminal::Delivered => c.delivered += 1,
                Terminal::Sent | Terminal::Done(_) => c.sent += 1,
                Terminal::NotDelivered(_) => c.not_delivered += 1,
                Terminal::Refused(_) => c.refused += 1,
                Terminal::Unknown(_) | Terminal::Cancelled => c.unknown += 1,
            }
            if let Terminal::NotDelivered(e) | Terminal::Refused(e) = &o.terminal {
                self.tx_failure(&o.device, e);
            }
        }
    }

    fn device_text<T: ZigbeeTransport>(&self, engine: &Engine<T>, id: &str, now: Millis) -> Option<String> {
        let d = engine.device(id)?;
        let ep = self.server.devices.get(id).and_then(|s| s.ep).or_else(|| ota_ep(d));
        Some(self.server.record(id, d.ieee()?, &self.view(), now, |o| {
            o.opt("ota_ep", ep)
                .ostr("name", d.user_name.clone().or_else(|| d.model()).as_deref())
                .ostr("model", d.model().as_deref())
                .ostr("manufacturer", d.manufacturer().as_deref())
                .ostr("sw_version", d.fp.sw_build_id.as_deref())
                .bool("sleepy", d.sleepy())
                .bool("available_device", d.available)
                .num("tx_failed", self.tx_failed.iter().find(|(d, _)| d == id).map_or(0, |x| x.1));
        }))
    }

    /// `ota_device` with the device's record.
    fn device_event<T: ZigbeeTransport>(&self, engine: &mut Engine<T>, id: &str, now: Millis) {
        if let Some(rec) = self.device_text(engine, id, now) {
            let mut body = String::with_capacity(rec.len() + 32);
            body.push_str("{\"topic\":\"ota_device\",\"device\":");
            body.push_str(&rec);
            body.push('}');
            engine.app_event_text("ota", body);
        }
    }

    fn devices_text<T: ZigbeeTransport>(&self, engine: &Engine<T>, now: Millis) -> Result<String, ApiError> {
        try_array(
            engine
                .devices()
                .filter(|d| ota_ep(d).is_some() || self.server.devices.contains_key(&d.id))
                .filter_map(|d| self.device_text(engine, &d.id, now)),
        )
        .map_err(|_| err("no_space", "the device list does not fit the hub's free memory"))
    }

    pub(crate) fn images_changed<T: ZigbeeTransport>(&mut self, engine: &mut Engine<T>, now: Millis) {
        self.snapshot_dirty = true;
        let body = self.summary(engine, Some("ota_images"));
        engine.app_event_text("ota", body);
        // Available updates may have changed for every device.
        let ids: Vec<String> = self.server.devices.keys().cloned().collect();
        for id in ids {
            self.device_event(engine, &id, now);
        }
    }

    /// Devices image `image` is the update for.
    pub(crate) fn targets_of<T: ZigbeeTransport>(&self, engine: &Engine<T>, image: u32) -> Vec<String> {
        let v = self.view();
        self.server
            .devices
            .iter()
            .filter(|(id, st)| {
                engine
                    .device(id)
                    .and_then(|d| d.ieee())
                    .and_then(|ieee| self.server.candidate(&v, ieee, st, false))
                    .is_some_and(|i| i.id == image)
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Every image (stored and streamed) as JSON text.
    fn images_text<T: ZigbeeTransport>(&self, engine: &Engine<T>) -> String {
        #[allow(unused_mut)]
        let mut items: Vec<String> = Vec::new();
        #[cfg(feature = "ota-store")]
        items.extend(self.store.images_text(|id| self.targets_of(engine, id)));
        items.extend(self.streams.offers().iter().map(|o| offer_text(o, &self.targets_of(engine, o.id))));
        array(items)
    }

    /// One `ota/*` request of session `sid`: its result as JSON text.
    pub fn request<T: ZigbeeTransport>(&mut self, engine: &mut Engine<T>, kv: &dyn KvStore, sid: u64, ty: &str, v: &J, now: Millis) -> Result<Reply, ApiError> {
        self.request_text(engine, kv, sid, ty, v, now).map(Reply)
    }

    fn request_text<T: ZigbeeTransport>(&mut self, engine: &mut Engine<T>, kv: &dyn KvStore, sid: u64, ty: &str, v: &J, now: Millis) -> Result<String, ApiError> {
        let str_ = |k: &str| v.get(k).and_then(J::as_str);
        let u32_ = |k: &str| v.get(k).and_then(J::as_u64).and_then(|n| u32::try_from(n).ok());
        let device = || -> Result<Device, ApiError> {
            let id = str_("device").ok_or_else(|| err("invalid_value", "device"))?;
            Self::device(engine, id).ok_or_else(|| err("not_found", format!("no device {id}")))
        };
        match ty {
            "ota/status" => self.status_text(),
            "ota/settings/set" => {
                self.server.settings.apply(v).map_err(|m| err("invalid_value", m))?;
                kv::with(kv, |s| s.put(SETTINGS_KEY, &self.server.settings.to_bytes())).map_err(|e| err("failed", e.to_string()))?;
                self.snapshot_dirty = true;
                Ok(self.server.settings.to_json())
            }
            "ota/images/list" => Ok(self.images_text(engine)),
            "ota/devices/list" => self.devices_text(engine, now),
            "ota/stream/offer" => {
                let size = u32_("size").ok_or_else(|| err("invalid_value", "size"))?;
                let head = hub_ota::json::base64_decode(str_("header").ok_or_else(|| err("invalid_value", "header: the file's first bytes (base64)"))?)
                    .map_err(|e| err("invalid_format", format!("header: {e}")))?;
                if head.len() > 512 {
                    return Err(err("invalid_value", "header: at most 512 B"));
                }
                let id = self
                    .streams
                    .offer(sid, &head, size, str_("name").unwrap_or_default(), u32_("min_file_version"), u32_("max_file_version"))
                    .map_err(|m| err("invalid_value", m))?;
                let o = self.streams.list().iter().find(|s| s.offer.id == id).map(|s| s.offer.clone()).unwrap();
                info!("ota: stream {id}: {} 0x{:08X}, {} B", o.name, o.header.file_version, o.size);
                self.images_changed(engine, now);
                let devices = self.targets_of(engine, id);
                let mut w = Jw::value(160 + 32 * devices.len())?;
                w.obj().key("chunk").num(STREAM_CHUNK).key("devices").arr();
                for d in &devices {
                    w.str(d);
                }
                w.end_arr()
                    .key("file_version")
                    .num(o.header.file_version)
                    .key("image_type")
                    .num(o.header.image_type)
                    .key("manufacturer_code")
                    .num(o.header.manufacturer)
                    .key("session")
                    .num(id)
                    .end_obj();
                w.finish_value()
            }
            "ota/block_data" => {
                let id = u32_("session").ok_or_else(|| err("invalid_value", "session"))?;
                let offset = u32_("offset").ok_or_else(|| err("invalid_value", "offset"))?;
                let data = str_("data").ok_or_else(|| err("invalid_value", "data"))?;
                self.streams.data_base64(sid, id, offset, data).map_err(|m| err("invalid_value", m))?;
                Ok(NULL.into())
            }
            "ota/stream/close" => {
                let id = u32_("session").ok_or_else(|| err("invalid_value", "session"))?;
                if !self.streams.close(sid, id) {
                    return Err(err("not_found", "no such stream of this session"));
                }
                self.images_changed(engine, now);
                Ok(NULL.into())
            }
            "ota/devices/check" => {
                let d = device()?;
                let ep = engine.device(&d.id).and_then(ota_ep);
                let out = self.server.check(&d, ep).map_err(|e| err(e.code, e.message))?;
                self.exec(engine, out, now);
                Ok(sleepy(d.sleepy))
            }
            "ota/devices/policy" => {
                let d = device()?;
                let p = match v.get("policy") {
                    Some(J::Null) | None => None,
                    Some(p) => Some(p.as_str().and_then(Policy::parse).ok_or_else(|| err("invalid_value", "policy: manual, auto, off or null"))?),
                };
                self.server.devices.entry(d.id.clone()).or_default().policy = p;
                if let Some(e) = engine.device(&d.id).and_then(ota_ep) {
                    self.server.devices.get_mut(&d.id).unwrap().ep.get_or_insert(e);
                }
                self.exec(engine, vec![Action::Changed { device: d.id.clone(), persist: true, structural: true }], now);
                Ok(NULL.into())
            }
            "ota/start" => {
                let d = device()?;
                let ep = engine.device(&d.id).and_then(ota_ep);
                let force = v.get("force").and_then(J::as_bool).unwrap_or(false);
                let out = {
                    let view = view!(self);
                    self.server.start(&d, ep, u32_("image"), force, &view, now)
                }
                .map_err(|e| err(e.code, e.message))?;
                self.exec(engine, out, now);
                Ok(sleepy(d.sleepy))
            }
            "ota/abort" => {
                let d = device()?;
                let out = self.server.abort(&d.id, now).map_err(|e| err(e.code, e.message))?;
                self.exec(engine, out, now);
                Ok(NULL.into())
            }
            #[cfg(feature = "ota-store")]
            _ => crate::ota_store::request(self, engine, ty, v, now),
            #[cfg(not(feature = "ota-store"))]
            _ => Err(err("unsupported", "this hub has no image store (4 MB layout): stream the image (ota/stream/offer)")),
        }
    }

    /// `ota/status` (keys sorted, as when it was a `Value`).
    fn status_text(&self) -> Result<String, ApiError> {
        let streams = self.streams.list();
        let mut w = Jw::value(900 + 200 * streams.len())?;
        w.obj()
            .key("area")
            .raw(&self.area_text())
            .key("asdu_max")
            .num(self.server.asdu_max)
            .key("block_max")
            .num(self.server.block_cap());
        #[cfg(feature = "ota-store")]
        w.key("chunk_max").num(crate::ota_store::CHUNK_MAX);
        w.key("settings")
            .raw(&self.server.settings.to_json())
            .key("store")
            .num(self.has_store())
            .key("stream_chunk")
            .num(STREAM_CHUNK)
            .key("stream_paused")
            .num(self.streams.low_heap())
            .key("streams")
            .arr();
        for s in streams {
            w.obj()
                .key("asks")
                .num(s.asks)
                .key("client")
                .num(s.owner.is_some())
                .key("file_version")
                .num(s.offer.header.file_version)
                .key("memory")
                .num(s.memory())
                .key("name")
                .str(&s.offer.name)
                .key("received")
                .num(s.received)
                .key("session")
                .num(s.offer.id)
                .key("size")
                .num(s.offer.size)
                .key("waits")
                .num(s.waits)
                .end_obj();
        }
        let c = &self.tx_counts;
        w.end_arr()
            .key("tx")
            .obj()
            .key("delivered")
            .num(c.delivered)
            .key("in_flight")
            .num(self.tx.len())
            .key("not_delivered")
            .num(c.not_delivered)
            .key("queued")
            .num(c.queued)
            .key("refused")
            .num(c.refused)
            .key("sent")
            .num(c.sent)
            .key("submitted")
            .num(c.submitted)
            .key("unknown")
            .num(c.unknown)
            .end_obj();
        #[cfg(feature = "ota-store")]
        w.key("upload").raw(&self.store.upload_text());
        w.end_obj();
        w.finish_value()
    }

    /// The NCP's `max_asdu` (blocks are cut to fit unfragmented frames).
    pub fn set_asdu(&mut self, asdu: Option<u32>) {
        let a = asdu.map_or(DEFAULT_ASDU, |a| a as usize);
        if a != self.server.asdu_max {
            info!("ota: NCP max_asdu {a}, blocks up to {} B", a.saturating_sub(hub_ota::server::BLOCK_OVERHEAD));
            self.server.asdu_max = a;
        }
    }

    /// `hub/info` `ota`.
    pub fn info(&self) -> J {
        #[allow(unused_mut)]
        let mut v = json!({"store": self.has_store(), "stream": true, "stream_chunk": STREAM_CHUNK, "max_streams": self.streams.limit()});
        #[cfg(feature = "ota-store")]
        self.store.info(&mut v);
        v
    }
}

#[cfg(test)]
#[path = "ota_json_tests.rs"]
mod json_tests;

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    struct Heap(AtomicBool);

    impl crate::platform::Platform for Heap {
        fn random(&self, buf: &mut [u8]) {
            buf.fill(4);
        }
        fn heap(&self) -> Option<(usize, usize)> {
            Some(if self.0.load(Ordering::Relaxed) { (60_000, 30_000) } else { (30_000, 4_000) })
        }
    }

    #[test]
    fn streams_pause_while_the_heap_is_low() {
        let p = Arc::new(Heap(AtomicBool::new(false)));
        let cfg = crate::AppConfig { platform: Some(p.clone()), ..Default::default() };
        let mut ota = Ota::new(&cfg);
        ota.heap_guard();
        assert!(ota.streams.low_heap(), "largest block below {STREAM_HEAP_BLOCK} B");
        p.0.store(true, Ordering::Relaxed);
        ota.heap_guard();
        assert!(!ota.streams.low_heap());
    }

    #[test]
    fn block_data_is_taken_from_the_text() {
        let mut ota = Ota::new(&crate::AppConfig::default());
        assert!(ota.block_data_text(1, r#"{"id":1,"type":"ota/status"}"#).is_none());
        let f = r#"{"id":7,"type":"ota/block_data","session":65536,"offset":0,"data":"QUJD"}"#;
        let r = ota.block_data_text(1, f).unwrap();
        assert!(r.contains("\"id\":7") && r.contains("no such stream"), "{r}");
        // Escaped data goes the generic way.
        assert!(ota.block_data_text(1, r#"{"id":7,"type":"ota/block_data","data":"QU\/D"}"#).is_none());
    }

    /// An upgrade reads Basic DateCode and SWBuildID again, also of a
    /// lumi device (whose identity is otherwise not re-read): the new
    /// SWBuildID becomes its `sw_version`.
    #[test]
    fn an_upgraded_lumi_device_reads_its_identity_again() {
        use hub_devices::hub::HubConfig;
        use hub_devices::resolve::MemoryCatalog;
        use hub_devices::sim_device::{Sim, SimDevice};
        use hub_devices::transport::{MockTransport, Sent};
        use hub_devices::zcl::{TypedValue, ZclType, ZclValue};
        use hub_devices::zdo::LogicalType;

        let ieee = 0x54ef_4410_0000_0001;
        let id = "zb:54ef441000000001";
        let sw = |v: &str| TypedValue::new(ZclType::CHAR_STR, ZclValue::String(v.into()));
        let mut engine = Engine::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
        let mut sim = Sim::default();
        sim.devices.push(
            SimDevice::new(ieee, 0x5A01, LogicalType::Router, true, 0x115F)
                .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0006, 0x0019], &[])
                .basic("LUMI", "lumi.plug.maeu01", 1)
                .attr(1, 0x0000, 0x4000, sw("0.0.0_0025")),
        );
        sim.join(&mut engine, ieee, 0);
        sim.devices[0].attrs.insert((1, 0x0000, 0x4000, None), sw("0.0.0_0030"));
        sim.log.clear();
        let mut ota = Ota::new(&crate::AppConfig::default());
        ota.exec(&mut engine, vec![Action::Upgraded { device: id.into() }], 1000);
        let read = engine.transport.sent.iter().any(|s| matches!(s, Sent::Aps(a) if a.cluster == 0x0000 && a.payload[3..] == [0x06, 0x00, 0x00, 0x40]));
        assert!(read, "{:?}", engine.transport.sent);
        sim.run(&mut engine, 1000);
        assert_eq!(engine.device(id).unwrap().fp.sw_build_id.as_deref(), Some("0.0.0_0030"));
    }

    /// Loaded later (adopt): a job that ran meanwhile is kept with the
    /// stored policy; a stored `off` ends it and stays stored.
    #[test]
    fn a_job_kept_at_load_takes_the_stored_policy() {
        use hub_devices::hub::HubConfig;
        use hub_devices::resolve::MemoryCatalog;
        use hub_devices::transport::MockTransport;
        use hub_ota::server::{DevState, Job, JobState};

        let mut engine = Engine::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
        engine.on_device_joined(0x5a52_5300_0000_0001, 0x5A01, 0);
        let id = "zb:5a52530000000001";
        let key = format!("{DEV_PREFIX}{id}");
        let kv = std::sync::Mutex::new(hub_store::Store::volatile());
        let off = DevState { policy: Some(Policy::Off), ..Default::default() };
        kv::with(&kv, |s| s.put(&key, &off.to_bytes())).unwrap();
        let mut ota = Ota::new(&crate::AppConfig::default());
        let job = Job {
            target: None,
            size: 1000,
            state: JobState::Downloading,
            offset: 100,
            manual: false,
            force: false,
            error: None,
            started_s: 0,
            updated: 0,
            notified: 0,
            poked: 0,
            installing_since: 0,
            period_told: false,
        };
        ota.server.devices.insert(id.into(), DevState { ep: Some(1), job: Some(job), ..Default::default() });
        // Between two blocks nothing is due, but the download goes on (the
        // health's light scan waits).
        assert!(ota.next_due().is_none() && ota.transferring());
        ota.load_devices(&kv, &engine, 0);
        assert_eq!(ota.server.devices[id].policy, Some(Policy::Off));
        ota.poll(&mut engine, &kv, 2_000);
        let stored = DevState::from_bytes(&kv::with(&kv, |s| s.get(&key).unwrap().to_vec()), 2_000).unwrap();
        assert_eq!((stored.policy, stored.job.map(|j| j.state)), (Some(Policy::Off), Some(JobState::Aborted)));
        assert!(!ota.transferring());
    }
}
