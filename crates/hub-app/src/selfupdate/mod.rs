//! The hub's own firmware update (`firmware/*` requests, maintenance
//! feature `firmware`), shared by the firmwares with two app slots: the
//! SONOFF Dongle Max (`zrh-donglem`, SONOFF's table) and the Thread BR
//! board's 8 MB layout (`tbr-hub`). An image uploaded through the API in
//! chunks goes into the other app slot (sequential writes: each sector is
//! erased as it is reached), is checked and selected for the next boot;
//! the client then reboots the hub (`hub/reboot`, which saves the registry
//! first).
//!
//! Checks, in order:
//!
//! 1. the first chunk (at least [`hub_core::espimage::HEAD_LEN`] bytes), before
//!    anything is written: an ESP application image ([`hub_core::espimage::Header`])
//!    for this chip ([`Policy::chip`]) and this firmware (the app version
//!    starts with [`Policy::image`]), for this flash size
//!    ([`Policy::flash_size`]: a 4 MB image on the 8 MB layout is refused);
//! 2. while it arrives: the image carries [`Policy::needle`] (the S3: its
//!    PSRAM variant's build marker, `;psram=octal;`);
//! 3. at the end: the upload's SHA-256 (when `firmware/begin` gave one),
//!    then the platform's own check of the whole image in the slot
//!    ([`OtaSlot::finish`]: ESP-IDF's `esp_ota_end`: header, chip,
//!    segments, appended SHA-256).
//!
//! **Where the image came from** (docs/release-signing.md): `firmware/begin`
//! may carry the release statement of the board's app file (`release`,
//! [`crate::provenance`]); it is checked against the release keys compiled
//! into this image before anything is written, and the upload's SHA-256
//! against it at the end. The answer of `firmware/end` and the status say
//! `authenticity`: `verified` (a release's own file), `unchecked` (this
//! image has no release key) or `unauthenticated` (no statement: a local
//! upload, still allowed: the offline and recovery path).
//!
//! The slot an update writes may hold something worth keeping: SONOFF's
//! application on the Dongle Max until the first update ([`Policy::stock`]:
//! `"replace_stock": true` needed), the devices' OTA images on the S3
//! (`ota_store::APP_SLOT`, taken over at the first chunk), the previous hub
//! image for a rollback (refused while the running image is on trial,
//! [`Trial::Pending`]). One update at a time: the hub's own and its NCP's
//! share [`LOCK`].
//!
//! | Request | Fields | Result |
//! |---|---|---|
//! | `firmware/status` | | running and target slot, what the target holds, upload state, trial |
//! | `firmware/begin` | `size`, `sha256` (hex, optional), `replace_stock`, `release` (optional: `statement`, `signature`) | `chunk` size, `authenticity` expected |
//! | `firmware/chunk` | `offset`, `data` (base64, at most [`CHUNK_MAX`] bytes) | `written` |
//! | `firmware/end` | | the image's version, `authenticity`; selected for the next boot |
//! | `firmware/abort` | | |

use std::sync::{Arc, Mutex, MutexGuard};

use base64::Engine;
use hub_devices::hub::ApiError;
use hub_update::image::{Check, Rules};
pub use hub_update::slot::{OtaSlot, Target, Trial};
use hub_update::statement::{Authenticity, Provenance};
use log::{info, warn};
use hub_devices::json;
use serde_json::Value as J;

/// Largest decoded chunk.
pub const CHUNK_MAX: usize = 4096;

/// The update under way: the hub's own, or its NCP's (one at a time).
///
/// A holder whose client may vanish (the safeboot layout's install of the
/// updater, `zrh_espapp::safeboot`) registers a reclaim ([`Lock::set_reclaim`]):
/// every [`Lock::take`] and [`Lock::holder`] that finds the lock held runs
/// it first, so a stale install frees the lock without anyone polling its
/// status (the app's tick asks [`Lock::holder`] too).
#[derive(Debug, Default)]
pub struct Lock(Mutex<Option<&'static str>>, std::sync::OnceLock<fn()>);

/// The hub's update lock.
pub static LOCK: Lock = Lock::new();

impl Lock {
    /// A free lock.
    pub const fn new() -> Self {
        Lock(Mutex::new(None), std::sync::OnceLock::new())
    }

    /// `f` frees the lock when its holder's work is stale (it calls
    /// [`Lock::give`]); run, outside the lock, whenever the lock is found
    /// held. Set once.
    pub fn set_reclaim(&self, f: fn()) {
        let _ = self.1.set(f);
    }

    /// Runs the reclaim if the lock is held.
    fn reclaim(&self) {
        let held = self.0.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        if held && let Some(f) = self.1.get() {
            f();
        }
    }

    /// Takes the lock for `who` (again, if `who` has it); otherwise who has
    /// it. A stale holder is reclaimed first ([`Lock::set_reclaim`]).
    pub fn take(&self, who: &'static str) -> Result<(), &'static str> {
        self.reclaim();
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match *g {
            Some(h) if h != who => Err(h),
            _ => {
                *g = Some(who);
                Ok(())
            }
        }
    }

    /// Runs `f` (a hand-over to the updater) holding the lock as `who`,
    /// taken only if nobody has it, `who` included: a second hand-over
    /// neither runs nor, when it fails, frees the first's lock. Kept when
    /// `f` succeeds (until the restart), given back when it fails.
    pub fn hand_over(&self, who: &'static str, f: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        self.reclaim();
        {
            let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(h) = *g {
                return Err(format!("{h} is running: try again once it is done"));
            }
            *g = Some(who);
        }
        let r = f();
        if r.is_err() {
            self.give(who);
        }
        r
    }

    /// Gives the lock back if `who` has it.
    pub fn give(&self, who: &'static str) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if *g == Some(who) {
            *g = None;
        }
    }

    /// Who has it (a stale holder reclaimed first).
    pub fn holder(&self) -> Option<&'static str> {
        self.reclaim();
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// [`LOCK`] holder of the hub's own update.
pub const HUB_UPDATE: &str = "a hub firmware update";
/// [`LOCK`] holder of the NCP's update (its flash).
pub const NCP_UPDATE: &str = "an NCP firmware update";

/// What an image for this hub is.
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    /// Start of the app version of this firmware's images (`tbr-hub-`,
    /// `zrh-donglem`).
    pub image: &'static str,
    /// [`hub_core::espimage::chip`] id.
    pub chip: u16,
    /// Flash size code the image header must name (`None`: any).
    pub flash_size: Option<u8>,
    /// Bytes the image must contain, and what their absence means.
    pub needle: Option<(&'static [u8], &'static str)>,
    /// Project name of an application in the target slot that an update
    /// replaces only with `"replace_stock": true` (SONOFF's `Dongle-M`).
    pub stock: Option<&'static str>,
    /// The target slot is the OTA image store's too (`ota_store::APP_SLOT`).
    pub app_slot: bool,
    /// The release manifest's board id of the running image, in the status.
    pub board: Option<&'static str>,
}

impl Policy {
    /// The image checks of this policy.
    pub fn rules(&self) -> Rules {
        Rules { image: self.image, chip: self.chip, flash_size: self.flash_size, needle: self.needle }
    }
}

struct Upload {
    size: u32,
    /// The image as it arrived (start, size, SHA-256, build marker).
    check: Check,
    /// The slot was taken and its writing begun.
    begun: bool,
    /// Its release statement, checked at `firmware/begin`.
    provenance: Provenance,
}

struct Inner {
    slot: Box<dyn OtaSlot>,
    policy: Policy,
    upload: Option<Upload>,
    /// The version written and selected in this boot.
    ready: Option<String>,
    /// Where that image came from.
    ready_authenticity: Option<Authenticity>,
}

/// The update service: [`Firmware::hook`] serves `firmware/*`;
/// [`Firmware::status`] is also in `hub/system`.
#[derive(Clone)]
pub struct Firmware {
    inner: Arc<Mutex<Inner>>,
    lock: &'static Lock,
    /// The release keys statements are checked with (`hub_update::release::RELEASE_KEYS`).
    keys: Arc<Vec<[u8; 32]>>,
    #[cfg(feature = "ota-store")]
    arbiter: &'static crate::ota_store::AppSlot,
}

fn err(code: &str, msg: impl Into<String>) -> ApiError {
    ApiError::new(code, msg)
}

impl Firmware {
    /// The service on `slot`, with the hub's [`LOCK`] (and on the S3 the
    /// OTA image store's arbiter).
    pub fn new(slot: Box<dyn OtaSlot>, policy: Policy) -> Self {
        Firmware {
            inner: Arc::new(Mutex::new(Inner { slot, policy, upload: None, ready: None, ready_authenticity: None })),
            lock: &LOCK,
            keys: Arc::new(hub_update::release::release_keys()),
            #[cfg(feature = "ota-store")]
            arbiter: &crate::ota_store::APP_SLOT,
        }
    }

    /// The service with a lock (and arbiter) of its own (tests run in
    /// parallel).
    #[cfg(test)]
    fn isolated(slot: Box<dyn OtaSlot>, policy: Policy) -> Self {
        Firmware {
            lock: Box::leak(Box::new(Lock::new())),
            #[cfg(feature = "ota-store")]
            arbiter: Box::leak(Box::default()),
            ..Self::new(slot, policy)
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The `firmware/*` hook.
    pub fn hook(&self) -> Box<dyn crate::RequestHook> {
        Box::new(Hook(self.clone()))
    }

    /// `firmware/status`.
    pub fn status(&self) -> J {
        let i = self.inner();
        let t = i.slot.target();
        let holds = t.as_ref().and_then(|t| t.holds.clone());
        let up = i.upload.as_ref();
        json!({
            "running": i.slot.running(),
            "version": i.slot.version(),
            "target": t.as_ref().map_or("-".into(), |t| t.label.clone()),
            "target_size": t.as_ref().map_or(0, |t| t.size),
            "target_holds": holds.as_ref().map(|(p, v)| format!("{p} {v}")),
            "replaces_stock": holds.as_ref().is_some_and(|(p, _)| Some(p.as_str()) == i.policy.stock),
            "state": if up.is_some() { "uploading" } else if i.ready.is_some() { "ready" } else { "idle" },
            "written": up.map(|u| u.check.written()),
            "size": up.map(|u| u.size),
            "ready_version": i.ready,
            "ready_authenticity": i.ready_authenticity.as_ref().map(Authenticity::as_str),
            "ready_release": i.ready_authenticity.as_ref().and_then(Authenticity::tag),
            "trust": crate::provenance::trust(),
            "chunk": CHUNK_MAX,
            "trial": i.slot.trial().as_str(),
            "board": i.policy.board,
            "busy": self.lock.holder().filter(|h| *h != HUB_UPDATE),
        })
    }

    /// Ends an upload that failed: the slot's writing dropped, the slot and
    /// the lock given back.
    fn drop_upload(&self, i: &mut Inner) {
        if let Some(up) = i.upload.take()
            && up.begun
        {
            i.slot.abort();
            self.give_slot(i);
        }
        if i.ready.is_none() {
            self.lock.give(HUB_UPDATE);
        }
    }

    #[allow(unused_variables)]
    fn give_slot(&self, i: &Inner) {
        #[cfg(feature = "ota-store")]
        if i.policy.app_slot {
            self.arbiter.end_hub_update();
        }
    }

    fn begin(&self, req: &J) -> Result<J, ApiError> {
        let size = req["size"].as_u64().ok_or_else(|| err("invalid_format", "size missing"))?;
        let expect = match req["sha256"].as_str() {
            Some(h) => Some(hub_update::unhex32(h).ok_or_else(|| err("invalid_value", "sha256: 64 hex digits"))?),
            None => None,
        };
        let mut i = self.inner();
        let t = i.slot.target().ok_or_else(|| err("unsupported", "no other app slot to update into"))?;
        if size < 1024 || size > u64::from(t.size) {
            let hint = if size > u64::from(t.size) {
                ": a whole-flash (merged) image? Choose the release's …-app.bin file (the web UI takes a merged image apart by itself)"
            } else {
                ""
            };
            return Err(err("invalid_value", format!("size {size}: the {} slot holds {} bytes{hint}", t.label, t.size)));
        }
        if i.slot.trial() == Trial::Pending {
            return Err(err(
                "busy",
                "the running hub firmware is on trial (it confirms itself after a minute of healthy run): the other slot keeps the \
                 previous one until then",
            ));
        }
        if i.ready.is_some() {
            return Err(err("busy", "an update was written and waits for the reboot that starts it (hub/reboot)"));
        }
        let stock = i.policy.stock.is_some() && t.holds.as_ref().map(|(p, _)| p.as_str()) == i.policy.stock;
        if stock && req["replace_stock"] != J::Bool(true) {
            return Err(err(
                "confirm_required",
                format!(
                    "This update writes over SONOFF's firmware in {}: afterwards `stock confirm` cannot return to it, only USB can \
                     (SONOFF Dongle Flasher or a backup). Send again with \"replace_stock\": true.",
                    t.label
                ),
            ));
        }
        let boards: Vec<&str> = i.policy.board.into_iter().collect();
        let provenance = crate::provenance::from_request_with(req, &self.keys, &crate::provenance::hub_app(&boards), size as u32, expect)?;
        self.drop_upload(&mut i);
        self.lock.take(HUB_UPDATE).map_err(|h| err("busy", format!("{h} is running")))?;
        let expected = provenance.expected();
        info!("firmware: update of {size} B into {} begins ({})", t.label, expected.text());
        let check = Check::new(i.policy.rules(), Some(size as u32), expect.or(provenance.sha256()));
        i.upload = Some(Upload { size: size as u32, check, begun: false, provenance });
        let mut r = json!({"target": t.label, "chunk": CHUNK_MAX});
        crate::provenance::add(&mut r, &expected);
        Ok(r)
    }

    /// Before the first write: the image's start checked, the slot taken.
    fn start_writing(&self, i: &mut Inner, first: &[u8]) -> Result<(), ApiError> {
        let up = i.upload.as_mut().expect("upload");
        up.check.feed(first).map_err(|r| {
            warn!("firmware: refused: {}", r.message);
            err(r.code, r.message)
        })?;
        #[cfg(feature = "ota-store")]
        if i.policy.app_slot {
            self.arbiter.begin_hub_update().map_err(|why| err("busy", why))?;
        }
        let size = up.size;
        up.begun = true;
        i.slot.begin(size).map_err(|e| err("failed", e))
    }

    fn chunk(&self, req: &J) -> Result<J, ApiError> {
        let offset = req["offset"].as_u64().ok_or_else(|| err("invalid_format", "offset missing"))?;
        let data = req["data"].as_str().ok_or_else(|| err("invalid_format", "data missing"))?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| err("invalid_value", format!("data: {e}")))?;
        let mut g = self.inner();
        let i = &mut *g;
        let up = i.upload.as_mut().ok_or_else(|| err("not_found", "no update in progress (firmware/begin)"))?;
        let written = up.check.written();
        if offset != u64::from(written) {
            return Err(err("invalid_value", format!("offset {offset}: expected {written}")));
        }
        if bytes.is_empty() || bytes.len() > CHUNK_MAX || written as usize + bytes.len() > up.size as usize {
            return Err(err("invalid_value", format!("chunk of {} B at {offset} of {}", bytes.len(), up.size)));
        }
        let begun = up.begun;
        let written = (|| {
            if begun {
                let up = i.upload.as_mut().expect("upload");
                up.check.feed(&bytes).map_err(|r| err(r.code, r.message))?;
            } else {
                self.start_writing(i, &bytes)?;
            }
            i.slot.write(&bytes).map_err(|e| err("failed", e))
        })();
        if let Err(mut e) = written {
            self.drop_upload(i);
            e.message += " (update aborted)";
            return Err(e);
        }
        Ok(json!({"written": i.upload.as_ref().expect("upload").check.written()}))
    }

    fn end(&self) -> Result<J, ApiError> {
        let mut g = self.inner();
        let i = &mut *g;
        let up = i.upload.as_mut().ok_or_else(|| err("not_found", "no update in progress (firmware/begin)"))?;
        let authenticity = match up.check.finish() {
            Ok(sha) => up.provenance.finish(up.size, &sha).map_err(|e| err("verification_failed", e)),
            Err(r) => Err(err(r.code, r.message)),
        };
        let authenticity = match authenticity {
            Ok(a) => a,
            Err(e) => {
                warn!("firmware: {}", e.message);
                self.drop_upload(i);
                return Err(err(&e.code, format!("{} (update aborted)", e.message)));
            }
        };
        // `finish` ends the slot's writing whatever its verdict.
        up.begun = false;
        let checked = i.slot.finish();
        i.upload = None;
        let selected = checked
            .map_err(|e| err("failed", format!("the image is not valid for this chip: {e}")))
            .and_then(|(project, version)| {
                if !version.starts_with(i.policy.image) {
                    return Err(err("unsupported", format!("{project} {version} is not a {} image; not selected", i.policy.image)));
                }
                i.slot.activate().map_err(|e| err("failed", format!("selecting it for the next boot: {e}")))?;
                Ok(version)
            });
        match selected {
            Ok(version) => {
                let target = i.slot.target().map(|t| t.label).unwrap_or_default();
                warn!("firmware: {version} written to {target} and selected for the next boot ({})", authenticity.text());
                i.ready = Some(version.clone());
                let mut r = json!({"version": version, "target": target, "reboot": "hub/reboot starts it"});
                crate::provenance::add(&mut r, &authenticity);
                i.ready_authenticity = Some(authenticity);
                Ok(r)
            }
            Err(e) => {
                warn!("firmware: {}", e.message);
                self.give_slot(i);
                self.lock.give(HUB_UPDATE);
                Err(e)
            }
        }
    }

    fn abort(&self) -> J {
        let mut i = self.inner();
        if i.upload.is_some() {
            warn!("firmware: upload aborted");
        }
        self.drop_upload(&mut i);
        json!({})
    }

    /// A `firmware/*` request.
    pub fn request(&self, ty: &str, req: &J) -> Result<J, ApiError> {
        match ty {
            "firmware/status" => Ok(self.status()),
            "firmware/begin" => self.begin(req),
            "firmware/chunk" => self.chunk(req),
            "firmware/end" => self.end(),
            "firmware/abort" => Ok(self.abort()),
            _ => Err(err("invalid_format", format!("unknown request {ty}"))),
        }
    }
}

struct Hook(Firmware);

impl crate::RequestHook for Hook {
    fn prefix(&self) -> &'static str {
        "firmware/"
    }
    fn feature(&self) -> Option<&'static str> {
        Some("firmware")
    }
    fn request(&mut self, ty: &str, req: &J) -> Result<J, ApiError> {
        self.0.request(ty, req)
    }
}

#[cfg(test)]
mod tests;
