//! The hub's side of the safeboot layout (docs/safeboot.md), shared by the
//! Thread BR board's S3 (`firmware/hub`) and the lite edition's classic
//! ESP32 (`firmware/gateway`, feature `safeboot`): the updater (`factory`,
//! `firmware/safeboot`) installs the hub, the hub asks for that and
//! confirms itself afterwards. The firmware gives its board's facts once,
//! before [`at_boot`] ([`init`]).
//!
//! - **Install**: [`hand_over`] arms the restart (its thread started
//!   first), then [`to_safeboot`] stores a request in NVS (`sb/req`,
//!   `hub_update::handoff`) and selects the updater (`esp_ota_set_boot_partition`
//!   of `factory` erases `otadata`), then the hub restarts into it. Without
//!   the restart thread nothing changes. `firmware/safeboot`
//!   ([`FirmwareHook`]) and the consoles use it; the updater installs an
//!   upload or the signed release and boots the new image on trial.
//! - **At boot** ([`at_boot`]): the request's outcome (`sb/last`, in
//!   `firmware/status`), the request cleared; [`QUICK_RESETS`] resets each
//!   within [`QUICK_RESET_UPTIME_S`] (the EN button, power) boot the updater.
//! - **Trial** ([`confirm_when_healthy`]): an image selected by the updater
//!   boots on trial (`CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`) and confirms
//!   itself once it has run [`CONFIRM_AFTER`] healthy (the firmware's check:
//!   its API reachable, [`app_answers`]); then it records itself as the
//!   last good release (`sb/good`), which the updater installs again if a
//!   later image never confirms. Any reset before that makes the bootloader
//!   start the updater; an image not healthy within [`TRIAL_DEADLINE`]
//!   restarts unconfirmed.
//! - **Crash loop**: the firmware sends the hub to the updater
//!   ([`to_safeboot`], [`add_failed_run`]).

use std::sync::{OnceLock, mpsc};
use std::time::Duration;

use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use esp_idf_svc::sys;
use hub_app::App;
use hub_devices::hub::ApiError;
use hub_update::handoff::{self, Good, Kind, Request, nvs};
use hub_update::otadata::SlotState;
use hub_update::slot::Trial;
use log::{error, warn};
use serde_json::{Value as J, json};

use crate::local::Local;
use crate::ota;

pub use hub_update::handoff::{QUICK_RESET_UPTIME_S, QUICK_RESETS};

/// Healthy run before an image on trial confirms itself.
pub const CONFIRM_AFTER: Duration = Duration::from_secs(60);
/// An image on trial not healthy by then restarts unconfirmed: the
/// bootloader then starts the updater, which puts the last good release
/// back (a hang that crashes nothing must not keep a bad image).
pub const TRIAL_DEADLINE: Duration = Duration::from_secs(10 * 60);
/// How long the hub is away for an install, for clients (reboot, the
/// updater's network and download, the new image's start).
pub const OFFLINE_S: u32 = 90;

/// What the handoff needs of the firmware.
pub struct Host {
    /// The default `nvs` partition (the firmware takes it at boot).
    pub nvs: fn() -> Option<EspDefaultNvsPartition>,
    /// This image's release manifest board id (`None`: no released image
    /// for this board, nothing recorded as good).
    pub board: fn() -> Option<&'static str>,
    /// The running application (`hub/reboot` before a restart).
    pub app: fn() -> Option<&'static App>,
    /// Restarts now.
    pub restart: fn() -> !,
}

static HOST: OnceLock<Host> = OnceLock::new();

/// The firmware's facts; before [`at_boot`].
pub fn init(host: Host) {
    let _ = HOST.set(host);
}

/// A thread (one `spawn` instantiation for the updaters' closures), named
/// on the RTOS too (crash records name the task).
pub fn spawn(name: &str, stack: usize, f: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
    hub_coord::thread::spawn(name, stack, f).map(drop)
}

fn factory() -> *const sys::esp_partition_t {
    unsafe {
        sys::esp_partition_find_first(
            sys::esp_partition_type_t_ESP_PARTITION_TYPE_APP,
            sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_APP_FACTORY,
            core::ptr::null(),
        )
    }
}

/// The table has the updater (`factory`) and the hub runs from `ota_0`.
pub fn safeboot_present() -> bool {
    let running = unsafe { sys::esp_ota_get_running_partition() };
    !factory().is_null() && !running.is_null() && unsafe { (*running).subtype } == sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_APP_OTA_0
}

/// The updater's version (from its app description), if present.
fn safeboot_version() -> Option<String> {
    ota::app_in(factory()).map(|(_, v)| v)
}

/// The release keys of this image and of the updater (its trust marker,
/// docs/release-signing.md): whether the updater checks signatures.
fn trust() -> J {
    static T: OnceLock<J> = OnceLock::new();
    T.get_or_init(|| {
        let marker = ota::trust_in(factory()).and_then(|b| hub_update::release::parse_trust_marker(&b));
        hub_app::provenance::updater_trust(marker, &hub_update::release::release_keys())
    })
    .clone()
}

fn sb() -> Option<EspNvs<NvsDefault>> {
    let p = (HOST.get()?.nvs)()?;
    EspNvs::new(p, nvs::SB, true).map_err(|e| warn!("NVS {}: {e}", nvs::SB)).ok()
}

fn get(n: &EspNvs<NvsDefault>, key: &str) -> Option<String> {
    let mut buf = vec![0u8; 512];
    n.get_str(key, &mut buf).ok().flatten().map(str::to_string)
}

/// The running image's version as its app description has it
/// (`tbr-hub-0.5.0`, `zrh-lite-znp-0.5.1`).
pub(crate) fn app_version() -> &'static str {
    static V: OnceLock<String> = OnceLock::new();
    V.get_or_init(|| {
        let d = unsafe { &*sys::esp_app_get_description() };
        unsafe { core::ffi::CStr::from_ptr(d.version.as_ptr()) }.to_string_lossy().into_owned()
    })
}

/// The running version (`0.5.0` of the app description's `tbr-hub-0.5.0`).
pub fn version() -> &'static str {
    handoff::plain(app_version())
}

fn board() -> Option<&'static str> {
    HOST.get().and_then(|h| (h.board)())
}

const NO_UPDATER: &str = "this hub has no updater (the safeboot layout): install it over USB (the web flasher)";

/// Stores `req` (or none: the updater just waits) and selects the updater
/// for the next boot; the caller restarts at once ([`hand_over`] when a
/// reply goes out first). A select that fails is undone: the request
/// removed, the hub's slot selected again if the erase got that far.
pub fn to_safeboot(req: Option<&Request>, why: &str) -> Result<(), String> {
    if !safeboot_present() {
        return Err(NO_UPDATER.into());
    }
    let n = sb().ok_or("NVS unavailable")?;
    match req {
        Some(r) => n.set_str(nvs::REQUEST, &r.encode()?).map_err(|e| e.to_string())?,
        None => n.remove(nvs::REQUEST).map(drop).map_err(|e| e.to_string())?,
    }
    match unsafe { sys::esp_ota_set_boot_partition(factory()) } {
        sys::ESP_OK => {
            warn!("firmware: the updater starts at the next boot ({why})");
            Ok(())
        }
        e => {
            let _ = n.remove(nvs::REQUEST);
            reselect_running();
            Err(format!("esp_ota_set_boot_partition(factory): error {e}"))
        }
    }
}

/// After a failed select of `factory`: the hub's slot (`ota_0`) again when
/// no otadata entry selects it any more (the erase got that far), so the
/// next reset does not start the updater. Its new entry puts it on trial.
fn reselect_running() {
    let running = unsafe { sys::esp_ota_get_running_partition() };
    if running.is_null() || ota::slot_state(0) != Some(SlotState::None) {
        return;
    }
    match unsafe { sys::esp_ota_set_boot_partition(running) } {
        sys::ESP_OK => warn!("firmware: the hub's slot selected again"),
        e => error!("firmware: the hub's slot not selected again (error {e}): the next reset starts the updater"),
    }
}

/// The armed restart of [`hand_over`]: its thread waits for the go-ahead.
struct RestartThread(mpsc::Sender<bool>);

impl handoff::Armed for RestartThread {
    fn go(self) {
        let _ = self.0.send(true);
    }
    fn cancel(self) {
        let _ = self.0.send(false);
    }
}

/// A thread (its 8 KiB stack taken now) that restarts through `hub/reboot`
/// `ms` after the go-ahead; it ends when cancelled.
fn arm_restart(ms: u64) -> Result<RestartThread, String> {
    let (tx, rx) = mpsc::channel();
    spawn("fw-reboot", 8192, Box::new(move || {
        if rx.recv() == Ok(true) {
            std::thread::sleep(Duration::from_millis(ms));
            restart_hub()
        }
    }))
    .map_err(|e| format!("the restart thread did not start ({e}); nothing changed, try again"))?;
    Ok(RestartThread(tx))
}

/// Stores `req`, selects the updater and restarts into it after `ms` (an
/// API reply goes out first), through `hub/reboot` (the registry saved
/// first). The restart thread starts first: when it cannot (no stack free
/// on a fragmented heap) nothing changes; otadata never points at the
/// updater while the hub keeps running (`handoff::hand_over`).
pub fn hand_over(req: Option<&Request>, why: &str, ms: u64) -> Result<(), String> {
    handoff::hand_over(|| arm_restart(ms), || to_safeboot(req, why))
}

/// The app's own thread answers a request (`hub/time`, through a trusted
/// local session) within 5 s: a network up with a stuck app thread does
/// not confirm a trial.
pub fn app_answers(app: &App) -> bool {
    Local::open(app).and_then(|mut l| l.call("hub/time", json!({}), Duration::from_secs(5))).is_ok()
}

/// Restarts through `hub/reboot` (the registry and the last states saved
/// first), else at once.
fn restart_hub() -> ! {
    let Some(h) = HOST.get() else { unsafe { sys::esp_restart() } };
    if let Some(app) = (h.app)()
        && let Ok(mut l) = Local::open(app)
    {
        match l.call("hub/reboot", json!({}), Duration::from_secs(5)) {
            Ok(_) => {
                std::thread::sleep(Duration::from_secs(8));
                warn!("firmware: hub/reboot did not restart the hub");
            }
            Err(e) => warn!("firmware: hub/reboot: {e}"),
        }
    }
    (h.restart)()
}

/// Restarts after `ms` through `hub/reboot`, which saves the registry and
/// the last states first; at once when its thread cannot start.
fn restart_soon(ms: u64) {
    if let Err(e) = spawn("fw-reboot", 8192, Box::new(move || {
        std::thread::sleep(Duration::from_millis(ms));
        restart_hub()
    })) {
        warn!("firmware: the restart thread: {e}: restarting now");
        match HOST.get() {
            Some(h) => (h.restart)(),
            None => unsafe { sys::esp_restart() },
        }
    }
}

/// At boot (NVS open, before the hub starts): the last request's outcome,
/// and the quick-reset count. Never returns when it boots the updater.
pub fn at_boot() {
    if !safeboot_present() {
        return;
    }
    let Some(n) = sb() else { return };
    if let Some(s) = get(&n, nvs::REQUEST) {
        let msg = match Request::parse(&s) {
            Ok(r) => {
                let o = handoff::outcome(&r, version());
                if o.installed {
                    let _ = n.set_str(nvs::INSTALLED, version());
                }
                o.message
            }
            Err(e) => format!("unreadable request ({e})"),
        };
        warn!("firmware: the updater's request: {msg}");
        let _ = n.set_str(nvs::LAST, &msg);
        if let Err(e) = n.remove(nvs::REQUEST) {
            warn!("firmware: the request stays: {e}");
        }
    } else if let Some(inst) = get(&n, nvs::INSTALLED).filter(|v| v != version()) {
        let msg = format!("{inst} did not confirm itself: the updater put {} back", version());
        warn!("firmware: {msg}");
        let _ = n.set_str(nvs::LAST, &msg);
        let _ = n.remove(nvs::INSTALLED);
    }
    let quick = n.get_u8(nvs::QUICK).ok().flatten().unwrap_or(0).saturating_add(1);
    if quick >= QUICK_RESETS {
        let _ = n.set_u8(nvs::QUICK, 0);
        warn!("firmware: {quick} quick resets in a row: the updater");
        if to_safeboot(None, "quick resets").is_ok()
            && let Some(h) = HOST.get()
        {
            (h.restart)();
        }
    }
    let _ = n.set_u8(nvs::QUICK, quick);
    let _ = spawn("fw-quick", 3072, Box::new(|| {
        std::thread::sleep(Duration::from_secs(u64::from(QUICK_RESET_UPTIME_S)));
        if let Some(n) = sb() {
            let _ = n.set_u8(nvs::QUICK, 0);
        }
    }));
}

/// Records the running image as the last good release (once confirmed).
fn record_good() {
    if !safeboot_present() {
        return;
    }
    let Some(board) = board() else { return };
    let good = Good { version: version().into(), board: board.into() };
    let Some(n) = sb() else { return };
    let _ = n.remove(nvs::INSTALLED);
    let Ok(text) = good.encode() else { return };
    if get(&n, nvs::GOOD).as_deref() != Some(text.as_str()) {
        match n.set_str(nvs::GOOD, &text) {
            Ok(()) => warn!("firmware: {} recorded as the last good release", good.version),
            Err(e) => warn!("firmware: last good release: {e}"),
        }
    }
}

/// The hub's failed runs in a row (`sb/fails`).
fn fails() -> u8 {
    sb().and_then(|n| n.get_u8(nvs::FAILS).ok().flatten()).unwrap_or(0)
}

/// One more failed run (`sb/fails`): a trial starts (cleared when it
/// confirms), a failed trial restarts, a crash loop goes to the updater.
/// The updater waits longer before it boots an image whose runs keep
/// failing (`handoff::idle_exit_after_s`): otadata is not worn out by an
/// image that fails every trial.
pub fn add_failed_run() {
    if !safeboot_present() {
        return;
    }
    if let Some(n) = sb() {
        let _ = n.set_u8(nvs::FAILS, fails().saturating_add(1));
    }
}

/// A healthy run: the count of failed runs starts again.
fn clear_failed_runs() {
    if let Some(n) = sb()
        && n.get_u8(nvs::FAILS).ok().flatten().unwrap_or(0) != 0
    {
        let _ = n.set_u8(nvs::FAILS, 0);
    }
}

/// An image on trial confirms itself once `healthy` holds after
/// [`CONFIRM_AFTER`] of uptime (checked every second, on a thread); a
/// confirmed one records itself as the last good release. A trial counts as
/// a failed run until it confirms (`sb/fails`); any image that runs healthy
/// clears the count.
pub fn confirm_when_healthy(healthy: impl Fn() -> bool + Send + 'static) {
    let trial = ota::trial(true);
    match trial {
        Trial::Pending => {
            add_failed_run();
            warn!(
                "firmware: on trial; it confirms itself after {} s of healthy run, else restarts after {} min (a reset before starts the updater)",
                CONFIRM_AFTER.as_secs(),
                TRIAL_DEADLINE.as_secs() / 60
            );
        }
        Trial::NoRollback => {
            warn!("firmware: this image was selected by an update, but the bootloader has no rollback (flash the release's bootloader over USB once)");
        }
        Trial::Failed => {
            // Otadata says this image's trial failed already (a second entry
            // booted it again): neither confirmed nor recorded as good.
            error!("firmware: this image's trial failed before: restarting unconfirmed (the updater puts the last good release back)");
            add_failed_run();
            restart_soon(10_000);
            return;
        }
        Trial::Confirmed | Trial::Off => record_good(),
    }
    if trial != Trial::Pending && fails() == 0 {
        return;
    }
    let spawned = spawn("fw-trial", 4096, Box::new(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let up = Duration::from_micros(unsafe { sys::esp_timer_get_time() } as u64);
            if up >= CONFIRM_AFTER && healthy() {
                break;
            }
            if up >= TRIAL_DEADLINE {
                if trial == Trial::Pending {
                    error!("firmware: not healthy within {} min of trial: restarting unconfirmed", TRIAL_DEADLINE.as_secs() / 60);
                    if let Some(h) = HOST.get() {
                        (h.restart)();
                    }
                    unsafe { sys::esp_restart() };
                }
                // Not healthy: the failed runs stay counted.
                return;
            }
        }
        if trial == Trial::Pending {
            match ota::confirm() {
                Ok(true) => {
                    warn!("firmware: confirmed");
                    record_good();
                }
                Ok(false) => {}
                Err(e) => warn!("firmware: {e}"),
            }
        }
        clear_failed_runs();
    }));
    if let Err(e) = spawned {
        warn!("firmware: the trial thread: {e}");
    }
}

static LAST: OnceLock<Option<String>> = OnceLock::new();

/// `firmware/status`.
pub fn status() -> J {
    let last = LAST.get_or_init(|| sb().and_then(|n| get(&n, nvs::LAST)));
    let good = sb().and_then(|n| get(&n, nvs::GOOD)).and_then(|s| Good::parse(&s).ok());
    json!({
        "method": "safeboot",
        "running": "app",
        "version": app_version(),
        "trial": ota::trial(true).as_str(),
        "board": board(),
        "safeboot": safeboot_version(),
        "trust": trust(),
        "last_good_board": good.as_ref().map(|g| g.board.clone()),
        "last_good": good.map(|g| g.version),
        "last_update": last,
        "upload_url": handoff::http::UPLOAD,
        "status_url": handoff::http::STATUS,
        "offline_s": OFFLINE_S,
    })
}

fn api(code: &str, m: impl Into<String>) -> ApiError {
    ApiError::new(code, m)
}

/// `firmware/safeboot {for: upload|online|idle, tag?}`: the request, then
/// the reboot into the updater (`failed`, nothing changed, when it cannot
/// be armed).
pub fn request_safeboot(req: &J) -> Result<J, ApiError> {
    if let Some(h) = hub_app::selfupdate::LOCK.holder() {
        return Err(api("busy", format!("{h} is running")));
    }
    if !safeboot_present() {
        return Err(api("unsupported", NO_UPDATER));
    }
    let board = board().unwrap_or_default().to_string();
    let base = |kind| Request { kind, tag: String::new(), board: board.clone(), size: None, sha256: None, from: version().into() };
    let (r, what) = match req["for"].as_str().unwrap_or("upload") {
        "upload" => (Some(base(Kind::Upload)), "waits for an upload"),
        "online" => {
            let tag = req["tag"].as_str().unwrap_or_default();
            if !tag.is_empty() && !tag.starts_with("hub-v") {
                return Err(api("invalid_value", "tag: a hub release (hub-v…)"));
            }
            (Some(Request { tag: tag.into(), ..base(Kind::Online) }), "installs the release from GitHub")
        }
        "idle" => (None, "waits"),
        f => return Err(api("invalid_value", format!("for {f:?}: upload, online or idle"))),
    };
    hand_over(r.as_ref(), what, 1000).map_err(|e| api("failed", e))?;
    Ok(json!({"rebooting": true, "safeboot": what, "offline_s": OFFLINE_S, "upload_url": handoff::http::UPLOAD, "status_url": handoff::http::STATUS}))
}

/// `firmware/*` on the safeboot layout.
pub struct FirmwareHook;

impl hub_app::RequestHook for FirmwareHook {
    fn prefix(&self) -> &'static str {
        "firmware/"
    }
    fn feature(&self) -> Option<&'static str> {
        Some("firmware")
    }
    fn request(&mut self, ty: &str, req: &J) -> Result<J, ApiError> {
        match ty {
            "firmware/status" => Ok(status()),
            "firmware/safeboot" => request_safeboot(req),
            "firmware/begin" | "firmware/chunk" | "firmware/end" | "firmware/abort" => Err(api(
                "unsupported",
                "this hub installs its firmware in its updater: firmware/safeboot {\"for\": \"upload\"}, then POST the image to \
                 http://<hub>/upload (Authorization: Bearer <token>)",
            )),
            _ => Err(api("invalid_format", format!("unknown request {ty}"))),
        }
    }
}
