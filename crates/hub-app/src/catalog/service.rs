//! Catalog service (device-support 9.3, 9.4, 9.6, 14.4). A hub image with
//! TLS downloads the catalog itself (`catalog::sync`: the signed manifest,
//! then the bank in `full` mode or the shards of the devices present on
//! demand). Without TLS (the 4 MB S3, the lite edition), and on any hub
//! when a client chooses to, clients with Internet access — the web UI
//! (from the catalog's GitHub Pages mirror, which allows cross-origin
//! reads), the Home Assistant integration, `hubctl catalog-push` — fetch
//! the signed release files and upload them in chunks; the hub streams
//! each upload into flash, checks it in place against the signed manifest
//! and installs it:
//!
//! ```text
//! client: manifest.cose ─> upload target "manifest": signature, anti-rollback → installed
//!         catalog/status "wants": the bank for this slot size if newer, web tools if different
//! client: bank-4m.zdb ─> target "bank": SHA-256 from the manifest, signature, full decode → A/B flip
//! client: zdefc-web.zwb ─> target "web": SHA-256 from the manifest → served at /zdefc/
//! client: shard-hh.cbor ─> target "shard": SHA-256 from the manifest; records with the keys of
//!         devices that resolve to generic only → local definitions, re-resolution
//! ```
//!
//! An upload survives a dropped connection (`catalog/status` `upload`
//! tells where to continue); a new upload of another target replaces it.
//!
//! The mode (`catalog/mode/get`, `catalog/mode/set`; [`super::mode`])
//! decides whether a bank is wanted at all: on demand the hub keeps only
//! the definitions its devices use (and what else fits its cache), and a
//! newer catalog refreshes the shards those came from (`stale`).
//!
//! A hub without bank slots or web tools area (the 4 MB `hubdata`; any
//! `hubdata` in an image without the feature `catalog-full`, which builds
//! none of their code) is on demand only: `wants` lists neither, an upload
//! of either target and `catalog/mode/set` `full` answer `unsupported`.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use hub_devices::api::ApiExtension;
use hub_devices::bankcat::{StoreCatalog, fingerprint_keys};
use hub_devices::device::{Device, Millis, Refused};
use hub_devices::hub::{ApiError, Hub};
use hub_devices::model::LayerSource;
use hub_devices::transport::ZigbeeTransport;
use log::{info, warn};
use serde_json::Value as J;
use sha2::{Digest, Sha256};
#[cfg(feature = "catalog-full")]
use zdef::sign::ManifestAsset;

use super::data::{AreaWriter, SharedFlash};
#[cfg(feature = "catalog-full")]
use super::local::record_len;
use super::mode::{Mode, Profile};
use super::state::{self, CatalogState};
use super::store::CatalogStore;
#[cfg(feature = "catalog-full")]
use super::store::{Install, Installed, bank_asset};
use super::web::SharedWeb;
#[cfg(feature = "catalog-full")]
use super::web::{self, WebInstall};

/// Default mirror of the catalog releases for clients (GitHub Pages).
pub const DEFAULT_BASE: &str = "https://faronov.github.io/zigbee-rs-definitions/latest";
/// Journal key of the settings.
pub const CONFIG_KEY: &str = "cfg/catalog";
/// Largest chunk of `catalog/upload_chunk` (decoded). A hub without PSRAM
/// holds the WebSocket frame, the parsed request and the decoded bytes at
/// once (BR board: an 8 KiB chunk after a manifest install ran it out of
/// heap).
pub const UPLOAD_CHUNK_MAX: usize = 4 * 1024;
/// An upload idle this long may be replaced by another target's.
pub const UPLOAD_IDLE_MS: Millis = 30_000;

/// Settings the clients follow (stored on the hub so the web UI and the
/// Home Assistant integration agree).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogConfig {
    /// Mirror base URL.
    pub base_url: String,
    /// Clients check daily and install newer catalogs.
    pub auto_update: bool,
    /// Clients fetch definitions for devices that resolve to generic only.
    pub auto_fetch: bool,
    /// The mode chosen (`catalog/mode/set`); `None`: the profile's default.
    pub mode: Option<Mode>,
}

impl Default for CatalogConfig {
    fn default() -> Self {
        Self { base_url: DEFAULT_BASE.into(), auto_update: true, auto_fetch: true, mode: None }
    }
}

impl CatalogConfig {
    /// As JSON.
    pub fn to_json(&self) -> J {
        obj!({"base_url": self.base_url.clone(), "auto_update": self.auto_update, "auto_fetch": self.auto_fetch,
            "mode": self.mode.map(Mode::as_str)})
    }

    /// Applies the fields present in `v`.
    pub fn apply(&mut self, v: &J) -> Result<(), String> {
        if let Some(u) = v.get("base_url") {
            let u = u.as_str().ok_or("base_url: string")?.trim_end_matches('/');
            if !u.starts_with("https://") && !u.starts_with("http://") {
                return Err("base_url: http(s) URL".into());
            }
            self.base_url = u.into();
        }
        for (k, f) in [("auto_update", &mut self.auto_update), ("auto_fetch", &mut self.auto_fetch)] {
            if let Some(b) = v.get(k) {
                *f = b.as_bool().ok_or(format!("{k}: boolean"))?;
            }
        }
        Ok(())
    }
}

/// An upload in progress.
enum Upload {
    /// Manifest or shard into the scratch area.
    Scratch { target: &'static str, writer: AreaWriter, hash: Sha256, size: Option<u32> },
    /// Bank into the inactive slot.
    #[cfg(feature = "catalog-full")]
    Bank(Install),
    /// Web tools into their area.
    #[cfg(feature = "catalog-full")]
    Web(WebInstall),
}

impl Upload {
    fn target(&self) -> &'static str {
        match self {
            Upload::Scratch { target, .. } => target,
            #[cfg(feature = "catalog-full")]
            Upload::Bank(_) => "bank",
            #[cfg(feature = "catalog-full")]
            Upload::Web(_) => "web",
        }
    }

    fn written(&self) -> u32 {
        match self {
            Upload::Scratch { writer, .. } => writer.len(),
            #[cfg(feature = "catalog-full")]
            Upload::Bank(i) => i.written(),
            #[cfg(feature = "catalog-full")]
            Upload::Web(w) => w.written(),
        }
    }
}

/// The answer to an upload of `target` (`bank`, `web`) on a hub without
/// its area: the same with and without the feature `catalog-full`.
fn no_area(target: &str) -> ApiError {
    err(
        "unsupported",
        if target == "bank" {
            "this hub has no bank slots: the catalog is on demand only (upload the shards of the devices)"
        } else {
            "this hub has no web tools area: compile definitions with zdefc (or another client) and upload the CBOR"
        },
    )
}

/// The service, owned by the app thread.
pub struct CatalogService {
    pub(crate) flash: SharedFlash,
    /// The store.
    pub store: CatalogStore,
    /// Settings.
    pub cfg: CatalogConfig,
    #[cfg(feature = "catalog-full")]
    pub(crate) web: SharedWeb,
    upload: Option<Upload>,
    /// When the upload last advanced.
    upload_at: Millis,
    /// Devices announced as needing a definition.
    announced: BTreeSet<String>,
    /// Events for the `catalog` topic, drained by the app.
    pub events: Vec<J>,
    /// Settings changed (to persist).
    pub config_dirty: bool,
    /// What this hub can hold and do.
    pub profile: Profile,
    /// Kept between starts ([`state::KEY`]).
    pub state: CatalogState,
    /// [`Self::state`] changed (to persist).
    pub state_dirty: bool,
    /// Tests: the hub's clock is never set ([`crate::CatalogSetup`]).
    #[cfg(test)]
    pub(crate) unsynced: bool,
    /// Engine time of the last catalog change in this boot.
    updated_at: Option<Millis>,
    /// Engine time of the last [`Self::poll`].
    now: Millis,
    /// The hub's own download (images with TLS).
    #[cfg(feature = "catalog-fetch")]
    pub(crate) sync: Option<super::sync::Sync>,
    /// The platform asked for room before a bank, web tools, a manifest or
    /// a shard is written ([`crate::Platform::storage_room`]).
    #[cfg(feature = "host-storage")]
    pub(crate) room: Option<std::sync::Arc<dyn crate::Platform>>,
    /// Automatic updates are off by the hub's configuration
    /// ([`crate::CatalogSetup::automatic`]): `auto_update` and `auto_fetch`
    /// stay off, `catalog/config` refuses to turn them on.
    #[cfg(feature = "host-storage")]
    pub(crate) automatic_off: bool,
    /// Erase the inactive bank slot after a bank is activated
    /// ([`crate::CatalogSetup::prune`]).
    #[cfg(feature = "host-storage")]
    pub(crate) prune: bool,
}

fn err(code: &str, m: impl Into<String>) -> ApiError {
    ApiError::new(code, m)
}

/// A failed write into `hubdata`: `busy` where a reader holds the region
/// (`data::Leases`), else `no_space`.
fn write_err(e: std::io::Error) -> ApiError {
    let code = if e.kind() == std::io::ErrorKind::ResourceBusy { "busy" } else { "no_space" };
    err(code, e.to_string())
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    let v: Option<Vec<u8>> = (0..32).map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()).collect();
    v?.try_into().ok()
}

#[cfg(feature = "catalog-full")]
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(feature = "catalog-full")]
fn asset_json(a: &ManifestAsset) -> J {
    obj!({"name": a.name.clone(), "size": a.size, "sha256": hex(&a.sha256)})
}

/// Devices whose shards clients are to fetch, with the shards not checked
/// yet under catalog `version`: those generic only (listed also once every
/// shard is checked: they have no definition, `refused` says why), and
/// those to check again ([`recheck`], with whether it is that).
pub(crate) fn to_fetch<'a, T: ZigbeeTransport>(
    hub: &'a Hub<T>,
    store: &'a CatalogStore,
    version: u64,
) -> impl Iterator<Item = (&'a Device, Vec<u8>, bool)> + 'a {
    shard_targets(hub, store, version).filter_map(move |d| {
        let generic = d.resolution.layers.iter().all(|l| l.source == LayerSource::Generic);
        (generic || recheck(store, d, version)).then(|| (d, unchecked(store, d, version), !generic))
    })
}

/// The device's shards (those the manifest lists) not checked yet under
/// catalog `version`: all of them under an older one.
fn unchecked(store: &CatalogStore, d: &Device, version: u64) -> Vec<u8> {
    // The identity in RAM gives the index keys: no record read per tick.
    let all = shards_of(store, &d.ident().index_keys());
    if d.refused_version != version {
        return all;
    }
    all.into_iter().filter(|n| !d.refused_checked.contains(n)).collect()
}

/// The version of the installed manifest.
pub(crate) fn manifest_version(store: &CatalogStore) -> u64 {
    store.manifest.as_ref().map_or(0, |m| m.version())
}

/// Devices an uploaded shard is matched against: those generic only, those
/// that got their definition from a shard, and those to check again
/// ([`recheck`]). A device's index keys span several shards, and a later
/// one may hold a better definition (the zhc choice for a TS011F with
/// application version 69 is in shard d9, a white-label match in b0):
/// matching only generic devices kept the first.
fn shard_targets<'a, T: ZigbeeTransport>(
    hub: &'a Hub<T>,
    store: &'a CatalogStore,
    version: u64,
) -> impl Iterator<Item = &'a Device> + 'a {
    hub.devices().filter(move |d| {
        fetch_target(d)
            && (d.resolution.layers.iter().all(|l| matches!(l.source, LayerSource::Generic | LayerSource::Fetched))
                || recheck(store, d, version))
    })
}

/// A device whose shards may be fetched: its fingerprint is complete
/// (`fingerprint_ready`, from the configure on: the device is configured
/// by its definition, so that comes first, and a device whose configure
/// never finishes still gets it) and it has a model ID or a GP identity.
pub(crate) fn fetch_target(d: &Device) -> bool {
    d.interview.fingerprint_ready() && (d.ident().model_id().is_some() || d.ident().gp().is_some())
}

/// A device that ran into definitions this firmware cannot run (or, after
/// an update, can run some now: [`Device::refused_recheck`], which only a
/// check of all its shards clears) is checked again
/// under a newer catalog until every one of its shards is (a shard
/// uploaded for another device checks only that shard), so `missing`
/// lists it (`recheck`) also while it has a definition.
fn recheck(store: &CatalogStore, d: &Device, version: u64) -> bool {
    (d.cold.refused_recheck || !d.cold.refused.is_empty()) && !unchecked(store, d, version).is_empty()
}

/// [`Device::refused_better`] as messages (`catalog/status` `missing`,
/// `definitions/fetch`, a shard's commit).
fn refused_messages(d: &Device) -> Vec<String> {
    d.refused_better().iter().map(|r| r.message()).collect()
}

/// A device's entry of `missing` or `definitions/fetch`: shards that hold
/// its keys and, once fetched, what matched that it cannot run.
fn fetch_entry(d: &Device, shards: Vec<u8>) -> J {
    let mut e = obj!({"device": d.id.clone(), "shards": shards});
    let why = refused_messages(d);
    if !why.is_empty() {
        e["refused"] = why.into();
    }
    e
}

/// Shards holding a device's keys (only those the manifest lists),
/// ascending (insertion: a sort or a collected set costs kilobytes).
fn shards_of(store: &CatalogStore, keys: &[u64]) -> Vec<u8> {
    let mut v: Vec<u8> = Vec::new();
    for n in keys.iter().map(|k| zdef::bank::shard_of(*k)) {
        if let Err(i) = v.binary_search(&n)
            && store.manifest_shard(n).is_some()
        {
            v.insert(i, n);
        }
    }
    v
}

impl CatalogService {
    /// The service over an opened store, for a hub of `profile`; `fetch`:
    /// the platform's HTTPS client, on images with TLS.
    #[inline(never)]
    pub fn new(
        flash: SharedFlash,
        store: CatalogStore,
        #[cfg_attr(not(feature = "catalog-full"), allow(unused_mut))] mut cfg: CatalogConfig,
        web: SharedWeb,
        mut profile: Profile,
        state: CatalogState,
        fetch: Option<super::FetchSetup>,
    ) -> Self {
        #[cfg(feature = "catalog-full")]
        {
            let f = flash.lock().unwrap();
            if let Err(e) = web.load(&**f, store.map.web.offset, store.map.web.size) {
                log::debug!("catalog: {e}");
            }
        }
        profile.slot_size = store.map.bank_a.size;
        // A hub that holds a bank keeps it, whatever its default (a board
        // without PSRAM that clients gave the full catalog before modes).
        #[allow(unused_mut)]
        let mut config_dirty = false;
        #[cfg(feature = "catalog-full")]
        if cfg.mode.is_none() && store.active.is_some() && profile.default_mode() == Mode::OnDemand {
            cfg.mode = Some(Mode::Full);
            config_dirty = true;
        }
        #[cfg(feature = "catalog-fetch")]
        let sync = fetch.map(super::sync::Sync::new);
        #[cfg(not(feature = "catalog-fetch"))]
        if fetch.is_some() {
            warn!("catalog: this build has no download of its own (feature catalog-fetch)");
        }
        #[cfg(feature = "catalog-fetch")]
        {
            profile.self_fetch = sync.is_some();
        }
        #[cfg(not(feature = "catalog-fetch"))]
        {
            profile.self_fetch = false;
        }
        #[cfg(not(feature = "catalog-full"))]
        let _ = web;
        Self {
            flash,
            store,
            cfg,
            #[cfg(feature = "catalog-full")]
            web,
            upload: None,
            upload_at: 0,
            announced: BTreeSet::new(),
            events: Vec::new(),
            config_dirty,
            profile,
            state,
            state_dirty: false,
            #[cfg(test)]
            unsynced: false,
            updated_at: None,
            now: 0,
            #[cfg(feature = "catalog-fetch")]
            sync,
            #[cfg(feature = "host-storage")]
            room: None,
            #[cfg(feature = "host-storage")]
            automatic_off: false,
            #[cfg(feature = "host-storage")]
            prune: false,
        }
    }

    /// Automatic updates off ([`Self::automatic_off`]) for this run; the
    /// stored settings are not rewritten for it.
    #[cfg(feature = "host-storage")]
    pub(crate) fn turn_off_automatic(&mut self) {
        self.automatic_off = true;
        self.cfg.auto_update = false;
        self.cfg.auto_fetch = false;
    }

    /// Room for `bytes` of `what` ([`crate::Platform::storage_room`]).
    #[cfg(feature = "host-storage")]
    pub(crate) fn room(&self, what: &str, bytes: u64) -> Result<(), ApiError> {
        crate::platform::storage_room(self.room.as_ref(), what, bytes)
    }

    /// The mode in effect.
    pub fn mode(&self) -> Mode {
        self.profile.effective(self.cfg.mode)
    }

    /// Settings, state or events wait for the app ([`crate::app`]'s pump).
    pub fn needs_pump(&self) -> bool {
        self.config_dirty || self.state_dirty || !self.events.is_empty()
    }

    pub(crate) fn event(&mut self, topic: &str, mut body: J) {
        body["topic"] = topic.into();
        self.events.push(body);
    }

    /// A client's bank upload is in progress.
    #[cfg(feature = "catalog-fetch")]
    pub(crate) fn uploading_bank(&self) -> bool {
        matches!(self.upload, Some(Upload::Bank(_)))
    }

    /// The bank this hub wants from the installed manifest (`full` mode, a
    /// newer generation than the active one).
    #[cfg(feature = "catalog-full")]
    pub(crate) fn wanted_bank(&self) -> Option<zdef::sign::ManifestAsset> {
        let m = self.store.manifest.as_ref()?;
        bank_asset(m, self.store.map.bank_a.size)
            .filter(|_| self.mode() == Mode::Full)
            .filter(|a| self.store.active.as_ref().is_none_or(|c| a.generation > c.generation))
            .cloned()
    }

    /// The web tools the installed manifest lists, when they fit and differ
    /// from the installed ones.
    #[cfg(feature = "catalog-full")]
    pub(crate) fn wanted_web(&self) -> Option<zdef::sign::ManifestAsset> {
        self.store
            .manifest
            .as_ref()?
            .tools
            .iter()
            .find(|t| t.name == web::ASSET && t.size <= self.store.map.web.size as u64)
            .filter(|t| self.web.installed().is_none_or(|i| i.sha256 != t.sha256))
            .cloned()
    }

    /// The installed web tools (`web_tools_updated`).
    #[cfg(feature = "catalog-full")]
    pub(crate) fn web_installed(&self) -> J {
        let i = self.web.installed();
        obj!({"size": i.as_ref().map(|i| i.size()), "files": i.map(|i| i.files())})
    }

    /// What the installed manifest offers that this hub lacks.
    #[inline(never)]
    fn wants(&self) -> J {
        if self.store.manifest.is_none() {
            return J::Null;
        }
        #[cfg(feature = "catalog-full")]
        let (bank, web) = (self.wanted_bank().as_ref().map(asset_json), self.wanted_web().as_ref().map(asset_json));
        #[cfg(not(feature = "catalog-full"))]
        let (bank, web) = (J::Null, J::Null);
        obj!({"bank": bank, "web": web})
    }

    /// `[{device, shards, refused?, recheck?}]` for devices that resolve
    /// to generic only or whose refused definitions are to be checked again.
    #[inline(never)]
    fn missing<T: ZigbeeTransport>(&self, hub: &Hub<T>) -> J {
        if self.store.manifest.is_none() {
            return J::Array(Vec::new());
        }
        to_fetch(hub, &self.store, manifest_version(&self.store))
            .map(|(d, shards, again)| {
                let mut e = fetch_entry(d, shards);
                if again {
                    e["recheck"] = true.into();
                }
                e
            })
            .collect()
    }

    /// Announces devices that newly need a definition (event
    /// `definition_needed`), once per device and start, and those left
    /// without one once every shard holding their keys was checked (event
    /// `definition_missing`: `status` `none`, or `refused` with why).
    #[inline(never)]
    pub fn tick<T: ZigbeeTransport>(&mut self, hub: &Hub<T>) {
        if self.store.manifest.is_none() {
            return;
        }
        let mut evs = Vec::new();
        for (d, shards, again) in to_fetch(hub, &self.store, manifest_version(&self.store)) {
            if !self.announced.contains(&d.id) {
                self.announced.insert(d.id.clone());
                if !shards.is_empty() {
                    evs.push(("definition_needed", obj!({"device": d.id.clone(), "shards": shards.clone()})));
                }
            }
            let key = format!("!{}", d.id);
            if shards.is_empty() && !again && !self.announced.contains(&key) {
                self.announced.insert(key);
                let why = refused_messages(d);
                let status = if why.is_empty() { "none" } else { "refused" };
                evs.push(("definition_missing", obj!({"device": d.id.clone(), "status": status, "refused": why})));
            }
        }
        for (topic, body) in evs {
            self.event(topic, body);
        }
    }

    /// `catalog/status`.
    #[inline(never)]
    pub fn status<T: ZigbeeTransport>(&self, hub: &Hub<T>) -> J {
        let mut s = self.store.status();
        s["config"] = self.cfg.to_json();
        s["wants"] = self.wants();
        s["missing"] = self.missing(hub);
        s["upload"] = self.upload.as_ref().map_or(J::Null, |u| obj!({"target": u.target(), "written": u.written()}));
        #[cfg(feature = "catalog-full")]
        let web = self.web.installed().map_or(
            obj!({"installed": false}),
            |i| obj!({"installed": true, "size": i.size(), "sha256": hex(&i.sha256), "files": i.files()}),
        );
        #[cfg(not(feature = "catalog-full"))]
        let web = obj!({"installed": false});
        s["web_tools"] = web;
        s["engine"] = hub.catalog().status();
        s["mode"] = self.mode_json();
        s["space"] = self.space_json();
        s["stale"] = self.stale_shards().into();
        s["last_update"] = (self.state.last_update > 0).then_some(self.state.last_update).into();
        s["last_update_age_s"] = state::age(self.updated_at, self.state.last_update, self.now).into();
        s["sync"] = self.sync_json();
        #[cfg(feature = "host-storage")]
        if self.automatic_off {
            s["automatic_off"] = true.into();
        }
        s
    }

    /// `catalog/upload_chunk`, parsed from the request text: the base64
    /// stays in the WebSocket frame and decodes into a stack buffer (a hub
    /// without PSRAM ran out of heap with a `Value` copy and a decoded
    /// `Vec` per chunk next to the frame).
    #[inline(never)]
    fn upload_chunk(&mut self, req: &J, data: &str, now: Millis) -> Result<J, ApiError> {
        let target = req["target"].as_str().unwrap_or("bank");
        let offset = req["offset"].as_u64().ok_or_else(|| err("invalid_format", "offset: number"))?;
        let mut buf = [0u8; UPLOAD_CHUNK_MAX + 3];
        let n = base64::engine::general_purpose::STANDARD.decode_slice(data.trim(), &mut buf).map_err(|e| match e {
            base64::DecodeSliceError::OutputSliceTooSmall => {
                err("invalid_value", format!("chunks are at most {UPLOAD_CHUNK_MAX} bytes"))
            }
            e => err("invalid_format", format!("base64: {e}")),
        })?;
        if n > UPLOAD_CHUNK_MAX {
            return Err(err("invalid_value", format!("chunks are at most {UPLOAD_CHUNK_MAX} bytes")));
        }
        let data = &buf[..n];
        if offset == 0 {
            // Before anything else: an upload of another target goes on.
            if (target == "bank" && self.profile.slot_size == 0) || (target == "web" && self.store.map.web.size == 0) {
                return Err(no_area(target));
            }
            // Another target's upload that is still advancing belongs to
            // another client (or another task of the same page): refuse
            // rather than drop it; an idle one is taken over.
            if let Some(u) = &self.upload
                && u.target() != target
                && now.saturating_sub(self.upload_at) < UPLOAD_IDLE_MS
            {
                return Err(err("busy", format!("a {} upload is in progress", u.target())));
            }
            self.begin(target, req["size"].as_u64().map(|s| s as u32), req["sha256"].as_str().and_then(unhex32))?;
        }
        self.upload_at = now;
        let up = self
            .upload
            .as_mut()
            .filter(|u| u.target() == target)
            .ok_or_else(|| err("invalid_value", format!("no {target} upload in progress (start at offset 0)")))?;
        if offset != up.written() as u64 {
            return Err(err("invalid_value", format!("expected offset {}", up.written())));
        }
        let r = {
            let f = &mut **self.flash.lock().unwrap();
            match up {
                Upload::Scratch { writer, hash, size, .. } => {
                    if size.is_some_and(|n| writer.len() as u64 + data.len() as u64 > n as u64) {
                        Err(std::io::Error::other("more bytes than announced"))
                    } else {
                        hash.update(data);
                        writer.write(f, data)
                    }
                }
                #[cfg(feature = "catalog-full")]
                Upload::Bank(i) => i.write(f, data),
                #[cfg(feature = "catalog-full")]
                Upload::Web(w) => w.write(f, data),
            }
        };
        let written = up.written();
        if let Err(e) = r {
            self.abort();
            return Err(write_err(e));
        }
        Ok(obj!({"written": written}))
    }

    #[inline(never)]
    fn abort(&mut self) {
        #[cfg(feature = "catalog-full")]
        if let Some(Upload::Bank(_)) = self.upload.take() {
            self.store.end_install();
        }
        #[cfg(not(feature = "catalog-full"))]
        {
            self.upload = None;
        }
    }

    #[inline(never)]
    fn begin(&mut self, target: &str, size: Option<u32>, sha: Option<[u8; 32]>) -> Result<(), ApiError> {
        #[cfg(not(feature = "catalog-full"))]
        let _ = sha;
        #[cfg(feature = "host-storage")]
        self.room(&format!("the catalog's {target}"), size.unwrap_or(0).into())?;
        self.abort();
        let map = self.store.map;
        self.upload = Some(match target {
            "manifest" | "shard" => {
                let area =
                    if target == "manifest" { map.manifest.size.min(map.scratch.size) } else { map.scratch.size };
                if size.is_some_and(|n| n > area) {
                    return Err(err("no_space", format!("{target} larger than {area} bytes")));
                }
                Upload::Scratch {
                    target: if target == "manifest" { "manifest" } else { "shard" },
                    writer: AreaWriter::new(map.scratch.offset, area),
                    hash: Sha256::new(),
                    size,
                }
            }
            #[cfg(feature = "catalog-full")]
            "bank" => {
                if self.mode() != Mode::Full {
                    return Err(err(
                        "invalid_value",
                        "the catalog is on demand on this hub: no bank (catalog/mode/set full first)",
                    ));
                }
                #[cfg(feature = "catalog-fetch")]
                if self.sync.as_ref().is_some_and(|s| s.downloading_bank()) {
                    return Err(err("busy", "the hub is downloading the bank itself"));
                }
                // A client's bank replaces what a download of the hub left.
                if self.state.resume.take().is_some() {
                    self.state_dirty = true;
                }
                // The manifest's entry for this file, if one is installed.
                let listed = self.store.manifest.as_ref().and_then(|m| {
                    m.banks
                        .iter()
                        .find(|b| sha.is_none_or(|h| h == b.sha256) && size.is_none_or(|n| n as u64 == b.size))
                });
                let (size, sha) = match listed {
                    Some(b) => (Some(b.size as u32), Some(b.sha256)),
                    None => (size, sha),
                };
                Upload::Bank(self.store.begin_install(size, sha).map_err(|e| err("busy", e))?)
            }
            #[cfg(feature = "catalog-full")]
            "web" => {
                // Code for the browser: only the bundle the signed manifest lists.
                let listed = self.store.manifest.as_ref().and_then(|m| m.tools.iter().find(|t| t.name == web::ASSET));
                let Some(t) = listed else {
                    return Err(err("invalid_value", "install a manifest that lists zdefc-web.zwb first"));
                };
                let f = &mut **self.flash.lock().unwrap();
                Upload::Web(
                    WebInstall::begin(&self.web, f, map.web.offset, map.web.size, Some(t.size as u32), Some(t.sha256))
                        .map_err(write_err)?,
                )
            }
            t => return Err(err("invalid_value", format!("unknown target {t}"))),
        });
        Ok(())
    }

    #[inline(never)]
    fn commit<T: ZigbeeTransport>(&mut self, hub: &mut Hub<T>, req: &J, now: Millis) -> Result<J, ApiError> {
        let target = req["target"].as_str().unwrap_or("bank");
        if self.upload.as_ref().is_none_or(|u| u.target() != target) {
            return Err(err("invalid_value", format!("no {target} upload in progress")));
        }
        let up = self.upload.take().unwrap();
        let vf = |e: String| err("verification_failed", e);
        match up {
            Upload::Scratch { target: "manifest", writer, size, .. } => {
                if size.is_some_and(|n| n != writer.len()) {
                    return Err(vf(format!("{} bytes, announced {}", writer.len(), size.unwrap())));
                }
                let before = manifest_version(&self.store);
                let m = {
                    let f = &mut **self.flash.lock().unwrap();
                    self.store.install_manifest(f, writer.len()).map_err(vf)?
                };
                Ok(self.manifest_installed(&m, before, now))
            }
            Upload::Scratch { writer, hash, .. } => {
                let n =
                    req["shard"].as_u64().filter(|n| *n < 256).ok_or_else(|| err("invalid_format", "shard: 0..255"))?;
                let want = self.store.manifest_shard(n as u8);
                if want != Some(hash.finalize().into()) {
                    return Err(vf(format!("shard {n:02x}: SHA-256 differs from the installed manifest")));
                }
                let bytes = self.flash.lock().unwrap().view(self.store.map.scratch.offset, writer.len());
                self.install_shard(hub, n as u8, &bytes, req["device"].as_str(), now).map(|r| r.0)
            }
            #[cfg(feature = "catalog-full")]
            Upload::Bank(ins) => {
                let installed = {
                    let f = &**self.flash.lock().unwrap();
                    ins.finish(f)
                };
                let ins = installed.map_err(|e| {
                    self.store.end_install();
                    vf(e)
                })?;
                self.activate_bank(hub, ins, req["force"].as_bool().unwrap_or(false), now).map_err(vf)
            }
            #[cfg(feature = "catalog-full")]
            Upload::Web(w) => {
                {
                    let f = &mut **self.flash.lock().unwrap();
                    w.finish(&self.web, f).map_err(vf)?;
                }
                let r = self.web_installed();
                self.event("web_tools_updated", r.clone());
                Ok(r)
            }
        }
    }

    /// After a manifest install (an upload, the hub's own check): events,
    /// what it wants.
    #[inline(never)]
    pub(crate) fn manifest_installed(&mut self, m: &zdef::sign::Manifest, before: u64, now: Millis) -> J {
        // Devices with refused definitions are listed in `missing`
        // again: the new release's shards decide.
        self.announced.clear();
        let r = obj!({"version": m.version(), "catalog_date": m.catalog_date, "catalog_serial": m.catalog_serial,
            "wants": self.wants(), "stale": self.stale_shards()});
        if m.version() != before {
            self.touch(now);
        }
        self.event("catalog_manifest", r.clone());
        r
    }

    /// [`state::unix`].
    fn unix(&self, now: Millis) -> Option<u64> {
        #[cfg(test)]
        if self.unsynced {
            return None;
        }
        state::unix(now)
    }

    /// The installed catalog changed now.
    fn touch(&mut self, now: Millis) {
        self.updated_at = Some(now);
        if let Some(t) = self.unix(now) {
            self.state.last_update = t;
            self.state_dirty = true;
        }
    }

    /// Activates a checked bank (an upload, the hub's own download) and
    /// re-resolves every device.
    #[cfg(feature = "catalog-full")]
    #[inline(never)]
    pub(crate) fn activate_bank<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        ins: Installed,
        force: bool,
        now: Millis,
    ) -> Result<J, String> {
        let sha = hex(&ins.sha256);
        let (generation, definitions) = (ins.checked.generation, ins.checked.definitions);
        let bank = {
            let f = &mut **self.flash.lock().unwrap();
            self.store.activate(f, ins, force)?
        };
        if self.state.resume.take().is_some() {
            self.state_dirty = true;
        }
        let devices = match hub.catalog_mut().as_any_mut().and_then(|a| a.downcast_mut::<StoreCatalog>()) {
            Some(c) => {
                c.bank = Some(bank);
                // The examples only stand in until a bank exists.
                c.builtin = Default::default();
                hub.reresolve(None, now)
            }
            None => hub.set_catalog(
                Box::new(StoreCatalog { bank: Some(bank), fetched: self.store.local.catalog(), ..Default::default() }),
                now,
            ),
        };
        self.announced.clear();
        self.touch(now);
        info!(
            "catalog: bank generation {generation} active ({definitions} definitions), {} devices re-resolved",
            devices.len()
        );
        #[cfg(feature = "host-storage")]
        if self.prune {
            // The previous bank's bytes go (a file system that compresses
            // keeps only the erased slot's few bytes); a slot something
            // still holds stays.
            let area = self.store.map.bank(self.store.inactive_slot());
            if let Err(e) = self.flash.lock().unwrap().erase(area.offset, area.size) {
                log::debug!("catalog: the previous bank stays: {e}");
            }
        }
        let r = obj!({"sha256": sha, "generation": generation, "definitions": definitions, "devices": devices});
        self.event("catalog_updated", r.clone());
        Ok(r)
    }

    /// Takes the records of a checked shard that match devices resolving to
    /// generic only (or `device`), or that would outrank the fetched
    /// definition of a device, keeps those the hub can run, re-resolves
    /// those devices. With the result, whether every record to keep was
    /// stored: if not (no room), the shard stays unchecked for those
    /// devices and is `stale` (a tag no release has), so that it is
    /// fetched again (a device a smaller record resolved meanwhile is no
    /// fetch target).
    #[inline(never)]
    pub(crate) fn install_shard<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        number: u8,
        shard: &[u8],
        device: Option<&str>,
        now: Millis,
    ) -> Result<(J, bool), ApiError> {
        // (device, fingerprint, the (score, priority) a record must beat,
        // the fetched definition it runs: a newer release of it replaces it).
        type Target = (String, hub_devices::fingerprint::Fingerprint, Option<(u32, i32)>, Option<String>);
        let targets: Vec<Target> = match device {
            Some(id) => {
                vec![(
                    id.to_string(),
                    hub.device(id).ok_or_else(|| err("not_found", format!("no device {id}")))?.k().fp.clone(),
                    None,
                    None,
                )]
            }
            None => shard_targets(hub, &self.store, manifest_version(&self.store))
                .map(|d| {
                    let top = d.resolution.layers.iter().rev().find(|l| {
                        matches!(l.source, LayerSource::Catalog | LayerSource::Fetched | LayerSource::User)
                    });
                    let runs = top.filter(|l| l.source == LayerSource::Fetched).map(|l| l.id.to_string());
                    (d.id.clone(), d.k().fp.clone(), top.map(|l| (l.score.unwrap_or(u32::MAX), l.priority)), runs)
                })
                .collect(),
        };
        let keys: Vec<u64> = targets.iter().flat_map(|(_, fp, _, _)| fingerprint_keys(fp)).collect();
        let recs =
            zdef::bank::shard_matches(shard, &keys).map_err(|e| err("verification_failed", format!("shard: {e}")))?;
        let used: Vec<String> = hub
            .devices()
            .flat_map(|d| d.resolution.layers.iter().filter(|l| l.source == LayerSource::Fetched).map(|l| l.id.to_string()))
            .collect();
        // The keys every stored definition is found under, loadable or not:
        // a record adds to them only with keys of its own. A shard record
        // carries the definition's keys in that shard only (TS011F_plug_1
        // stored from b0 for `_TZ3000_gjnozsaz` lacked the model key in d9
        // that every other TS011F is found by).
        // With the newest record of each (its SHA-256: the records move
        // when the area is compacted): a record of another content is a
        // newer release of the definition (a catalog update on demand).
        let mut have: BTreeMap<String, (Vec<u64>, [u8; 32])> = BTreeMap::new();
        for f in self.store.local.defs() {
            if let Some(id) = zdef::codec::peek_summary(&f.cbor, &Default::default()).ok().and_then(|s| s.id) {
                let e = have.entry(id).or_default();
                e.0.extend(&f.keys);
                e.1 = Sha256::digest(&*f.cbor).into();
            }
        }
        let (mut stored, mut skipped) = (Vec::new(), Vec::new());
        let mut refused: BTreeMap<String, Vec<Refused>> = BTreeMap::new();
        let mut affected = BTreeMap::new();
        // Devices a definition could not be stored for: their shard is not
        // checked (fetched again).
        let mut failed: BTreeSet<String> = BTreeSet::new();
        // Decoded whatever features they need, so that a definition this
        // hub cannot run is still matched and named (not silently dropped).
        let every = zdef::HubFeatures(u128::MAX);
        for (rk, _req, cbor) in recs {
            let d = match zdef::load(cbor, &every)
                .map_err(|e| e.to_string())
                .and_then(|zd| hub_devices::zdef_adapter::adapt_to_resolve(zd, LayerSource::Fetched, None).map_err(|e| e.0))
            {
                Ok(d) => d,
                Err(e) => {
                    skipped.push(format!("invalid: {e}"));
                    continue;
                }
            };
            let known = have.get(&d.id);
            let digest: [u8; 32] = Sha256::digest(cbor).into();
            let changed = known.is_some_and(|(_, c)| *c != digest);
            let hits: Vec<(&String, &hub_devices::fingerprint::Fingerprint, u32)> = targets
                .iter()
                .filter_map(|(id, fp, bar, runs)| {
                    let s = hub_devices::resolve::score(&d, fp)?;
                    let renewed = changed && runs.as_deref() == Some(d.id.as_str());
                    (renewed || bar.is_none_or(|b| (s, d.priority) > b)).then_some((id, fp, s))
                })
                .collect();
            if hits.is_empty() || (!changed && known.is_some_and(|(k, _)| rk.iter().all(|h| k.contains(h)))) {
                continue;
            }
            let missing = hub_devices::resolve::missing_features(&d, &hub.features);
            if !missing.is_empty() {
                skipped.push(format!("{} requires {}", d.id, missing.join(", ")));
                for (h, fp, score) in hits {
                    // Named as the user knows the device: its white label.
                    let zfp = hub_devices::zdef_adapter::zdef_fingerprint(fp);
                    let (vendor, model) = d
                        .white_label
                        .iter()
                        .find(|w| w.selects(&zfp))
                        .map_or((&d.vendor, &d.model), |w| (&w.vendor, &w.model));
                    let r = Refused {
                        shard: number,
                        id: d.id.clone(),
                        vendor: vendor.clone(),
                        model: model.clone(),
                        requires: missing.clone(),
                        score,
                        priority: d.priority,
                        templates: hub_devices::templates::REVISION,
                    };
                    refused.entry(h.clone()).or_default().push(r);
                }
                continue;
            }
            // Pinned: what the devices run, and what this shard stored
            // already (its devices run it once resolution reruns below): a
            // record that does not fit beside them fails, whatever the order.
            let keep = |x: &hub_devices::bankcat::Fetched| {
                zdef::codec::peek_summary(&x.cbor, &Default::default())
                    .ok()
                    .and_then(|s| s.id)
                    .is_some_and(|id| used.contains(&id) || stored.contains(&id) || id == d.id)
            };
            // Stored again with every key it is known under (the newest
            // record of a definition is the one read).
            let mut keys: Vec<u64> = known.map(|(k, _)| k.clone()).unwrap_or_default();
            keys.extend(&rk);
            // An insertion sort (a few hundred keys at most): core's
            // quicksort recurses, a frame per level, deep in the app
            // thread's stack (`tools/stack-recursion.txt`).
            zdef::small_sort::sort_by_key(&mut keys, |k| *k);
            keys.dedup();
            keys.truncate(255);
            let r = {
                let f = &mut **self.flash.lock().unwrap();
                self.store.local.append(f, &keys, cbor, &keep)
            };
            match r {
                Ok(()) => {
                    for (h, _, _) in hits {
                        affected.insert(h.clone(), ());
                    }
                    have.insert(d.id.clone(), (keys, digest));
                    stored.push(d.id);
                    // The engine reads the records the area has now: its
                    // views of a half a compaction left do not keep the
                    // next one from erasing that half.
                    if let Some(c) = hub.catalog_mut().as_any_mut().and_then(|a| a.downcast_mut::<StoreCatalog>()) {
                        c.fetched = self.store.local.catalog();
                    }
                }
                Err(e) => {
                    failed.extend(hits.iter().map(|h| h.0.clone()));
                    skipped.push(format!("{}: {e}", d.id))
                }
            }
        }
        let fetched = self.store.local.catalog();
        match hub.catalog_mut().as_any_mut().and_then(|a| a.downcast_mut::<StoreCatalog>()) {
            Some(c) => c.fetched = fetched,
            None => {
                hub.set_catalog(Box::new(StoreCatalog { fetched, ..Default::default() }), now);
            }
        }
        let ids: Vec<String> = affected.into_keys().collect();
        let devices = hub.reresolve(Some(&ids), now);
        if !stored.is_empty() {
            info!("catalog: {} fetched definitions stored", stored.len());
            self.touch(now);
        }
        // The release this shard came from, for a later update; a shard
        // whose records could not all be stored is stale.
        let complete = failed.is_empty();
        if let Some(h) = self.store.manifest_shard(number) {
            self.state.note_shard(number, if complete { state::tag(&h) } else { state::STALE });
        }
        self.state.retain_shards(&self.store.local.shards());
        self.state_dirty = true;
        // Kept with each device whose keys this shard holds, as this shard's
        // findings (they replace what it found before).
        let version = manifest_version(&self.store);
        for (id, fp, _, _) in &targets {
            let keys = fingerprint_keys(fp);
            if !keys.iter().any(|k| zdef::bank::shard_of(*k) == number) {
                continue;
            }
            let found = refused.remove(id).unwrap_or_default();
            for r in &found {
                info!("catalog: {id} matches {}, which this firmware cannot run", r.message());
            }
            let all = shards_of(&self.store, &keys);
            hub.note_refused(id, version, number, &all, !failed.contains(id), found);
        }
        // Per target device, what it would use if this hub could run it.
        let mut why = serde_json::Map::new();
        for (id, _, _, _) in &targets {
            if let Some(m) = hub.device(id).map(refused_messages).filter(|m| !m.is_empty()) {
                why.insert(id.clone(), m.into());
            }
        }
        let r = obj!({"definitions": stored, "skipped": skipped, "refused": why, "devices": devices});
        self.event("definition_fetched", r.clone());
        Ok((r, complete))
    }
}

impl CatalogService {
    /// `catalog/mode/get`.
    #[inline(never)]
    pub fn mode_json(&self) -> J {
        let available: &[&str] = if self.profile.full_available(self.store.manifest.as_ref()) {
            &["full", "on_demand"]
        } else {
            &["on_demand"]
        };
        obj!({
            "mode": self.mode().as_str(),
            "default": self.profile.default_mode().as_str(),
            "explicit": self.cfg.mode.is_some(),
            "available": available.to_vec(),
            "self_fetch": self.profile.self_fetch,
            "slot_size": self.profile.slot_size,
        })
    }

    /// `catalog/status` `space`: what the catalog takes of `hubdata`.
    #[inline(never)]
    fn space_json(&self) -> J {
        let (used, size) = self.store.local.usage();
        let bank = self.store.bank_bytes();
        obj!({
            "bank": bank,
            "bank_slots": 2 * self.profile.slot_size,
            "cache": used,
            "cache_size": size,
            "definitions": self.store.local.defs().len(),
            "shards": self.store.local.shards().len(),
            "used": bank + used,
        })
    }

    /// Fetched shards a newer installed manifest changed: fetched again,
    /// their definitions are renewed (the update of a catalog on demand).
    pub fn stale_shards(&self) -> Vec<u8> {
        self.state
            .shards
            .iter()
            .filter(|(n, t)| self.store.manifest_shard(*n).is_some_and(|h| state::tag(&h) != *t))
            .map(|(n, _)| *n)
            .collect()
    }

    /// `catalog/status` `sync`.
    fn sync_json(&self) -> J {
        #[cfg(feature = "catalog-fetch")]
        if let Some(s) = &self.sync {
            return s.json(&self.state);
        }
        obj!({"self_fetch": false})
    }

    /// `catalog/missing`: the devices without a definition (`missing` of
    /// the status), the stale shards, and every shard a client is to fetch.
    #[inline(never)]
    fn missing_list<T: ZigbeeTransport>(&self, hub: &Hub<T>) -> J {
        let missing = self.missing(hub);
        let stale = self.stale_shards();
        let mut shards = stale.clone();
        for n in missing.as_array().into_iter().flatten().flat_map(|e| e["shards"].as_array().into_iter().flatten()) {
            if let Some(n) = n.as_u64().map(|n| n as u8)
                && let Err(i) = shards.binary_search(&n)
            {
                shards.insert(i, n);
            }
        }
        obj!({"missing": missing, "stale": stale, "shards": shards, "self_fetch": self.profile.self_fetch})
    }

    /// `catalog/mode/set`.
    #[inline(never)]
    fn set_mode<T: ZigbeeTransport>(&mut self, hub: &mut Hub<T>, req: &J, now: Millis) -> Result<J, ApiError> {
        let want = req["mode"]
            .as_str()
            .and_then(Mode::parse)
            .ok_or_else(|| err("invalid_value", "mode: full or on_demand"))?;
        let was = self.mode();
        let (mut freed, mut kept) = (0, Vec::new());
        match want {
            Mode::Full => {
                if self.profile.slot_size == 0 {
                    return Err(err(
                        "unsupported",
                        "this hub has no room for the full catalog (no bank slots): on demand only",
                    ));
                }
                if !self.profile.full_available(self.store.manifest.as_ref()) {
                    return Err(err(
                        "invalid_value",
                        "the catalog's bank does not fit this hub's bank slots: on demand only",
                    ));
                }
            }
            Mode::OnDemand => (freed, kept) = self.drop_bank(hub, now)?,
        }
        if self.cfg.mode != Some(want) {
            self.cfg.mode = Some(want);
            self.config_dirty = true;
        }
        #[cfg(feature = "catalog-fetch")]
        if want == Mode::Full
            && was != Mode::Full
            && let Some(s) = self.sync.as_mut()
        {
            s.kick(now, false);
        }
        let _ = was;
        let mut r = self.mode_json();
        r["freed"] = freed.into();
        r["kept"] = kept.into();
        if want == Mode::Full {
            r["wants"] = self.wants();
        }
        self.event("catalog_mode", r.clone());
        Ok(r)
    }

    /// No bank to drop without bank slots.
    #[cfg(not(feature = "catalog-full"))]
    fn drop_bank<T: ZigbeeTransport>(&mut self, _: &mut Hub<T>, _: Millis) -> Result<(u32, Vec<String>), ApiError> {
        Ok((0, Vec::new()))
    }

    /// On demand from full: the definitions the devices run from the bank
    /// become fetched ones (they keep working, also without Internet), then
    /// the bank goes. Refused, with nothing changed, when they do not fit
    /// next to the pinned fetched ones. The bytes freed and the definitions
    /// kept.
    #[cfg(feature = "catalog-full")]
    #[inline(never)]
    fn drop_bank<T: ZigbeeTransport>(&mut self, hub: &mut Hub<T>, now: Millis) -> Result<(u32, Vec<String>), ApiError> {
        if self.store.busy || matches!(self.upload, Some(Upload::Bank(_))) {
            return Err(err("busy", "a bank is being installed: wait for it to end, or stop it (catalog/abort)"));
        }
        let mut wanted: Vec<(hub_devices::fingerprint::Fingerprint, String)> = Vec::new();
        for d in hub.devices() {
            for l in d.resolution.layers.iter().filter(|l| l.source == LayerSource::Catalog) {
                wanted.push((d.k().fp.clone(), l.id.to_string()));
            }
        }
        let mut used: Vec<String> = hub
            .devices()
            .flat_map(|d| d.resolution.layers.iter().filter(|l| l.source == LayerSource::Fetched).map(|l| l.id.to_string()))
            .collect();
        let bank_version = self.store.active.as_ref().map(|c| ((c.version.0 as u64) << 16) | c.version.1 as u64);
        let Some(cat) = hub.catalog_mut().as_any_mut().and_then(|a| a.downcast_mut::<StoreCatalog>()) else {
            return Ok((0, Vec::new()));
        };
        // (definition, keys, standalone CBOR) of every one the devices run.
        let mut keep: Vec<(String, Vec<u64>, Vec<u8>)> = Vec::new();
        if let Some(bank) = &cat.bank {
            for (fp, id) in &wanted {
                let Some((keys, cbor)) = bank.export(fp, id) else {
                    warn!("catalog: {id} is not in the bank (not kept)");
                    continue;
                };
                match keep.iter_mut().find(|k| &k.0 == id) {
                    Some(k) => {
                        k.1.extend(keys);
                        zdef::small_sort::sort_by_key(&mut k.1, |k| *k);
                        k.1.dedup();
                        k.1.truncate(255);
                    }
                    None => keep.push((id.clone(), keys.into_iter().take(255).collect(), cbor)),
                }
            }
        }
        used.extend(keep.iter().map(|k| k.0.clone()));
        let pin = |x: &hub_devices::bankcat::Fetched| {
            zdef::codec::peek_summary(&x.cbor, &Default::default()).ok().and_then(|s| s.id).is_some_and(|id| used.contains(&id))
        };
        let sizes: Vec<u32> = keep.iter().map(|(_, k, c)| record_len(k.len(), c.len())).collect();
        if !self.store.local.fits(&pin, &sizes) {
            let (_, size) = self.store.local.usage();
            return Err(err(
                "no_space",
                format!(
                    "the {} definitions of the paired devices ({} B) do not fit the {size} B of fetched definitions: the full catalog stays",
                    keep.len(),
                    sizes.iter().sum::<u32>()
                ),
            ));
        }
        let freed = {
            let f = &mut **self.flash.lock().unwrap();
            for (id, keys, cbor) in &keep {
                self.store.local.append(f, keys, cbor, &pin).map_err(|e| err("no_space", format!("{id}: {e}")))?;
                // As in `install_shard`: no views of a half left behind.
                cat.fetched = self.store.local.catalog();
            }
            self.store.deactivate(f).map_err(|e| err("busy", e))?
        };
        cat.bank = None;
        cat.fetched = self.store.local.catalog();
        let devices = hub.reresolve(None, now);
        // Of the bank's release: current while the manifest is of the same;
        // else (a newer manifest, or none) stale at once: a tag no shard
        // has, so their shards are fetched and the definitions renewed.
        let current = self.store.manifest.as_ref().is_some_and(|m| bank_version == Some(m.version()));
        for n in keep.iter().flat_map(|k| k.1.iter().map(|h| zdef::bank::shard_of(*h))) {
            let tag = self.store.manifest_shard(n).filter(|_| current).map_or([0; state::SHARD_TAG], |h| state::tag(&h));
            self.state.note_shard(n, tag);
        }
        self.state.retain_shards(&self.store.local.shards());
        self.state_dirty = true;
        self.touch(now);
        self.announced.clear();
        info!(
            "catalog: on demand; bank of {freed} B dropped, {} definitions kept, {} devices re-resolved",
            keep.len(),
            devices.len()
        );
        Ok((freed, keep.into_iter().map(|k| k.0).collect()))
    }

    /// `catalog/update`: the hub's own check now.
    fn update_now(&mut self, now: Millis) -> Result<J, ApiError> {
        #[cfg(feature = "catalog-fetch")]
        if let Some(s) = self.sync.as_mut() {
            let started = s.kick(now, true);
            return Ok(obj!({"started": started, "sync": s.json(&self.state)}));
        }
        let _ = now;
        Err(err(
            "unsupported",
            "this hub does not download the catalog itself (no TLS in this image): clients fetch the files from the \
             mirror and upload them (catalog/upload_chunk)",
        ))
    }

    /// The hub's own download: what the worker finished, the next step, a
    /// check when due ([`super::sync`]). Every tick.
    pub fn poll<T: ZigbeeTransport>(&mut self, hub: &mut Hub<T>, now: Millis) {
        self.now = now;
        // What the engine's configure waits on (on demand, a manifest).
        hub.catalog_on_demand =
            (self.mode() == Mode::OnDemand && self.store.manifest.is_some()).then(|| manifest_version(&self.store));
        #[cfg(feature = "catalog-fetch")]
        super::sync::poll(self, hub, now);
        #[cfg(not(feature = "catalog-fetch"))]
        let _ = (hub, now);
    }
}

impl<T: ZigbeeTransport> ApiExtension<T> for CatalogService {
    fn request_text(&mut self, _hub: &mut Hub<T>, text: &str, now: Millis) -> Option<(u64, Result<J, ApiError>)> {
        // The base64 stays in the frame; the rest is parsed without it
        // (escaped base64: the `Value` path).
        let (head, data) = hub_devices::api::Head::bulk(text, "catalog/upload_chunk", "data")?;
        Some((head.id, self.upload_chunk(&head.v, data, now)))
    }

    fn request(&mut self, hub: &mut Hub<T>, kind: &str, req: &J, now: Millis) -> Option<Result<J, ApiError>> {
        Some(match kind {
            "catalog/status" => Ok(self.status(hub)),
            #[cfg(feature = "host-storage")]
            "catalog/config" if self.automatic_off && (req["auto_update"] == true || req["auto_fetch"] == true) => Err(err(
                "invalid_value",
                "automatic catalog updates are off in the hub's configuration (catalog_updates): update by hand \
                 (catalog/update) or turn them on there",
            )),
            "catalog/config" => {
                let before = self.cfg.clone();
                self.cfg.apply(req).map_err(|e| err("invalid_value", e)).map(|_| {
                    self.config_dirty |= self.cfg != before;
                    self.cfg.to_json()
                })
            }
            "catalog/upload_chunk" => match req["data"].as_str() {
                Some(d) => self.upload_chunk(req, d, now),
                None => Err(err("invalid_format", "data: base64")),
            },
            "catalog/commit" => self.commit(hub, req, now),
            "catalog/abort" => {
                self.abort();
                #[cfg(feature = "catalog-fetch")]
                if let Some(s) = self.sync.as_mut() {
                    s.cancel();
                }
                Ok(J::Null)
            }
            "catalog/mode/get" => Ok(self.mode_json()),
            "catalog/mode/set" => self.set_mode(hub, req, now),
            "catalog/missing" => Ok(self.missing_list(hub)),
            "catalog/update" => self.update_now(now),
            // The client fetches; the hub says what to fetch.
            "definitions/fetch" => {
                let id = req["device"].as_str().unwrap_or_default();
                match (hub.device(id), &self.store.manifest) {
                    (None, _) => Err(err("not_found", format!("no device {id}"))),
                    (Some(_), None) => Err(err("not_found", "no catalog manifest installed")),
                    (Some(d), Some(_)) => Ok(fetch_entry(d, shards_of(&self.store, &d.ident().index_keys()))),
                }
            }
            _ => return None,
        })
    }
}

/// The catalog requests of a hub without a catalog store: `catalog/status`
/// has what the engine resolves with (as the API's own answer) and why
/// there is no store (`unavailable`), so a client shows that instead of a
/// catalog; the other `catalog/` requests and `definitions/fetch` are
/// refused with it.
pub struct Unavailable(pub String);

impl<T: ZigbeeTransport> ApiExtension<T> for Unavailable {
    fn request(&mut self, hub: &mut Hub<T>, kind: &str, _req: &J, _now: Millis) -> Option<Result<J, ApiError>> {
        use hub_devices::resolve::Catalog as _;
        match kind {
            "catalog/status" => Some(Ok(hub_devices::json!({
                "definitions": hub.catalog().all().len(),
                "user_definitions": hub.user_definitions().all().len(),
                "features": hub.features,
                "unavailable": self.0,
            }))),
            k if k.starts_with("catalog/") || k == "definitions/fetch" => {
                Some(Err(err("unsupported", format!("no catalog store: {}", self.0))))
            }
            _ => None,
        }
    }
}

/// Logs a failed settings load.
pub fn load_config(bytes: Option<Vec<u8>>) -> CatalogConfig {
    let mut cfg = CatalogConfig::default();
    if let Some(v) = bytes
        && let Ok(j) = serde_json::from_slice::<J>(&v)
    {
        if let Err(e) = cfg.apply(&j) {
            warn!("catalog: settings: {e}");
        }
        cfg.mode = j["mode"].as_str().and_then(Mode::parse);
    }
    cfg
}

/// The stored state ([`state::KEY`]).
pub fn load_state(bytes: Option<Vec<u8>>) -> CatalogState {
    bytes.and_then(|v| serde_json::from_slice::<J>(&v).ok()).map_or_else(CatalogState::default, |j| CatalogState::from_json(&j))
}
