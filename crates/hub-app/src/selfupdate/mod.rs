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
//! 1. the first chunk (at least [`espimage::HEAD_LEN`] bytes), before
//!    anything is written: an ESP application image ([`espimage::Header`])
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
//! | `firmware/begin` | `size`, `sha256` (hex, optional), `replace_stock` | `chunk` size |
//! | `firmware/chunk` | `offset`, `data` (base64, at most [`CHUNK_MAX`] bytes) | `written` |
//! | `firmware/end` | | the image's version; selected for the next boot |
//! | `firmware/abort` | | |

use std::sync::{Arc, Mutex, MutexGuard};

use base64::Engine;
use hub_core::espimage::{self, Finder, HeadBuf, Header};
use hub_devices::hub::ApiError;
use log::{info, warn};
use serde_json::{Value as J, json};
use sha2::{Digest, Sha256};

/// Largest decoded chunk.
pub const CHUNK_MAX: usize = 4096;

/// The update under way: the hub's own, or its NCP's (one at a time).
#[derive(Debug, Default)]
pub struct Lock(Mutex<Option<&'static str>>);

/// The hub's update lock.
pub static LOCK: Lock = Lock::new();

impl Lock {
    /// A free lock.
    pub const fn new() -> Self {
        Lock(Mutex::new(None))
    }

    /// Takes the lock for `who` (again, if `who` has it); otherwise who has
    /// it.
    pub fn take(&self, who: &'static str) -> Result<(), &'static str> {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match *g {
            Some(h) if h != who => Err(h),
            _ => {
                *g = Some(who);
                Ok(())
            }
        }
    }

    /// Gives the lock back if `who` has it.
    pub fn give(&self, who: &'static str) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if *g == Some(who) {
            *g = None;
        }
    }

    /// Who has it.
    pub fn holder(&self) -> Option<&'static str> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// `firmware/*` while the hub downloads an update itself.
const ONLINE_BUSY: &str = "the hub is downloading an update itself (updates/install)";

/// [`LOCK`] holder of the hub's own update.
pub const HUB_UPDATE: &str = "a hub firmware update";
/// [`LOCK`] holder of the NCP's update (its flash).
pub const NCP_UPDATE: &str = "an NCP firmware update";

/// The running image's standing with the bootloader's rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trial {
    /// No rollback in this firmware (the Dongle Max: SONOFF's bootloader).
    Off,
    /// On trial after an update: it confirms itself once healthy; a reset
    /// before that boots the previous image.
    Pending,
    /// Confirmed (or never on trial: installed over USB).
    Confirmed,
    /// Selected by an update, but the bootloader put it on no trial (one
    /// built without rollback, installed before the hub had it): no
    /// automatic rollback until the hub is flashed over USB once.
    NoRollback,
}

impl Trial {
    /// As in `firmware/status`.
    pub fn as_str(self) -> &'static str {
        match self {
            Trial::Off => "off",
            Trial::Pending => "pending",
            Trial::Confirmed => "confirmed",
            Trial::NoRollback => "no_rollback",
        }
    }
}

/// The slot an update writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Partition label.
    pub label: String,
    /// Size.
    pub size: u32,
    /// Project and version of the application it holds.
    pub holds: Option<(String, String)>,
}

/// The platform's app slots (ESP-IDF's `esp_ota_*` on the hubs).
pub trait OtaSlot: Send {
    /// Label of the running slot.
    fn running(&self) -> String;
    /// Version of the running image.
    fn version(&self) -> String;
    /// The slot an update writes (`None`: no other app slot).
    fn target(&self) -> Option<Target>;
    /// Starts writing `size` bytes into the target.
    fn begin(&mut self, size: u32) -> Result<(), String>;
    /// The next bytes.
    fn write(&mut self, data: &[u8]) -> Result<(), String>;
    /// Drops the writing begun (the target holds no valid image then).
    fn abort(&mut self);
    /// Ends the writing (success or not) and validates the whole image;
    /// its project and version.
    fn finish(&mut self) -> Result<(String, String), String>;
    /// Selects the target for the next boot.
    fn activate(&mut self) -> Result<(), String>;
    /// The running image's [`Trial`].
    fn trial(&self) -> Trial;
}

/// What an image for this hub is.
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    /// Start of the app version of this firmware's images (`tbr-hub-`,
    /// `zrh-donglem`).
    pub image: &'static str,
    /// [`espimage::chip`] id.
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

struct Upload {
    size: u32,
    written: u32,
    sha: Sha256,
    expect: Option<[u8; 32]>,
    head: HeadBuf,
    needle: Option<Finder<'static>>,
    /// The slot was taken and its writing begun.
    begun: bool,
    /// The hub's own download ([`Firmware::begin_local`]): `firmware/*`
    /// requests leave it alone.
    local: bool,
}

struct Inner {
    slot: Box<dyn OtaSlot>,
    policy: Policy,
    upload: Option<Upload>,
    /// The version written and selected in this boot.
    ready: Option<String>,
}

/// The update service: [`Firmware::hook`] serves `firmware/*`;
/// [`Firmware::status`] is also in `hub/system`.
#[derive(Clone)]
pub struct Firmware {
    inner: Arc<Mutex<Inner>>,
    lock: &'static Lock,
    #[cfg(feature = "ota-store")]
    arbiter: &'static crate::ota_store::AppSlot,
}

fn err(code: &str, msg: impl Into<String>) -> ApiError {
    ApiError::new(code, msg)
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    let v: Option<Vec<u8>> = (0..32).map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()).collect();
    v?.try_into().ok()
}

/// Why the start of an image is not one for this hub.
fn check_head(p: &Policy, head: &[u8]) -> Result<String, String> {
    let h = Header::parse(head).map_err(|e| e.to_string())?;
    if h.chip != p.chip {
        return Err(format!(
            "an image for {} (chip id {}), this hub is an {}",
            espimage::chip::name(h.chip),
            h.chip,
            espimage::chip::name(p.chip)
        ));
    }
    let app = h.app().map_err(|e| e.to_string())?;
    let version = app.version.as_str();
    if !version.starts_with(p.image) {
        return Err(format!("{version:?} ({}) is not a {} image", app.project.as_str(), p.image.trim_end_matches('-')));
    }
    if let Some(want) = p.flash_size
        && h.flash_size != want
    {
        let mb = |c: u8| espimage::flash_size_bytes(c).map_or("an unknown size".into(), |b| format!("{} MB", b >> 20));
        return Err(format!("{version} is built for {} of flash, this hub's layout for {}", mb(h.flash_size), mb(want)));
    }
    Ok(version.to_string())
}

impl Firmware {
    /// The service on `slot`, with the hub's [`LOCK`] (and on the S3 the
    /// OTA image store's arbiter).
    pub fn new(slot: Box<dyn OtaSlot>, policy: Policy) -> Self {
        Firmware {
            inner: Arc::new(Mutex::new(Inner { slot, policy, upload: None, ready: None })),
            lock: &LOCK,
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
            "written": up.map(|u| u.written),
            "size": up.map(|u| u.size),
            "ready_version": i.ready,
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

    fn begin(&self, req: &J, local: bool) -> Result<J, ApiError> {
        let size = req["size"].as_u64().ok_or_else(|| err("invalid_format", "size missing"))?;
        let expect = match req["sha256"].as_str() {
            Some(h) => Some(unhex32(h).ok_or_else(|| err("invalid_value", "sha256: 64 hex digits"))?),
            None => None,
        };
        let mut i = self.inner();
        if let Some(up) = &i.upload
            && (local || up.local)
        {
            return Err(err("busy", if up.local { ONLINE_BUSY } else { "a firmware upload is running (firmware/abort ends it)" }));
        }
        let t = i.slot.target().ok_or_else(|| err("unsupported", "no other app slot to update into"))?;
        if size < 1024 || size > u64::from(t.size) {
            return Err(err("invalid_value", format!("size {size}: the {} slot holds {} bytes", t.label, t.size)));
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
        self.drop_upload(&mut i);
        self.lock.take(HUB_UPDATE).map_err(|h| err("busy", format!("{h} is running")))?;
        info!("firmware: update of {size} B into {} begins", t.label);
        let needle = i.policy.needle.map(|(n, _)| Finder::new(n));
        i.upload =
            Some(Upload { size: size as u32, written: 0, sha: Sha256::new(), expect, head: HeadBuf::default(), needle, begun: false, local });
        Ok(json!({"target": t.label, "chunk": CHUNK_MAX}))
    }

    /// Before the first write: the image's start checked, the slot taken.
    fn start_writing(&self, i: &mut Inner, first: &[u8]) -> Result<(), ApiError> {
        let up = i.upload.as_mut().expect("upload");
        if !up.head.feed(first) {
            return Err(err("invalid_value", format!("the first chunk must hold at least {} bytes", espimage::HEAD_LEN)));
        }
        check_head(&i.policy, up.head.bytes()).map_err(|why| {
            warn!("firmware: refused: {why}");
            err("unsupported", format!("not an image for this hub: {why}"))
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
        self.write(offset, &bytes).map(|written| json!({"written": written}))
    }

    /// The hub's own download (the online install), as `firmware/begin`.
    pub fn begin_local(&self, size: u32, sha256: &[u8; 32]) -> Result<J, ApiError> {
        let hex: String = sha256.iter().map(|b| format!("{b:02x}")).collect();
        self.begin(&json!({"size": size, "sha256": hex}), true)
    }

    /// As `firmware/chunk`, the bytes at `offset` (at most [`CHUNK_MAX`]; the
    /// first at least the image header); the bytes written.
    pub fn write(&self, offset: u64, bytes: &[u8]) -> Result<u32, ApiError> {
        let mut g = self.inner();
        let i = &mut *g;
        let up = i.upload.as_mut().ok_or_else(|| err("not_found", "no update in progress (firmware/begin)"))?;
        if offset != u64::from(up.written) {
            return Err(err("invalid_value", format!("offset {offset}: expected {}", up.written)));
        }
        if bytes.is_empty() || bytes.len() > CHUNK_MAX || up.written as usize + bytes.len() > up.size as usize {
            return Err(err("invalid_value", format!("chunk of {} B at {offset} of {}", bytes.len(), up.size)));
        }
        let begun = up.begun;
        let written = (|| {
            if !begun {
                self.start_writing(i, bytes)?;
            }
            i.slot.write(bytes).map_err(|e| err("failed", e))
        })();
        if let Err(mut e) = written {
            self.drop_upload(i);
            e.message += " (update aborted)";
            return Err(e);
        }
        let up = i.upload.as_mut().expect("upload");
        if let Some(f) = up.needle.as_mut() {
            f.feed(bytes);
        }
        up.sha.update(bytes);
        up.written += bytes.len() as u32;
        Ok(up.written)
    }

    /// As `firmware/end`.
    pub fn end_local(&self) -> Result<J, ApiError> {
        self.end()
    }

    /// As `firmware/abort`, of the hub's own download only.
    pub fn abort_local(&self) {
        if self.inner().upload.as_ref().is_some_and(|u| u.local) {
            self.abort();
        }
    }

    /// The hub's own download is running.
    fn local_upload(&self) -> bool {
        self.inner().upload.as_ref().is_some_and(|u| u.local)
    }

    fn end(&self) -> Result<J, ApiError> {
        let mut g = self.inner();
        let i = &mut *g;
        let up = i.upload.as_mut().ok_or_else(|| err("not_found", "no update in progress (firmware/begin)"))?;
        let refused = if up.written != up.size {
            Some(("invalid_value", format!("{} of {} B written", up.written, up.size)))
        } else if up.expect.is_some_and(|e| e != <[u8; 32]>::from(up.sha.clone().finalize())) {
            Some(("verification_failed", "SHA-256 of the upload differs".to_string()))
        } else if let (Some(f), Some((_, what))) = (up.needle.as_ref(), i.policy.needle)
            && !f.found()
        {
            Some(("unsupported", format!("not an image for this hub: {what}")))
        } else {
            None
        };
        if let Some((code, msg)) = refused {
            warn!("firmware: {msg}");
            self.drop_upload(i);
            return Err(err(code, format!("{msg} (update aborted)")));
        }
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
                info!("firmware: {version} written to {target} and selected for the next boot");
                i.ready = Some(version.clone());
                Ok(json!({"version": version, "target": target, "reboot": "hub/reboot starts it"}))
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
            info!("firmware: upload aborted");
        }
        self.drop_upload(&mut i);
        json!({})
    }

    /// A `firmware/*` request.
    pub fn request(&self, ty: &str, req: &J) -> Result<J, ApiError> {
        match ty {
            "firmware/status" => Ok(self.status()),
            "firmware/begin" => self.begin(req, false),
            "firmware/chunk" | "firmware/end" | "firmware/abort" if self.local_upload() => Err(err("busy", ONLINE_BUSY)),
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
