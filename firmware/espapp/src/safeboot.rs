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
//! - **The updater's own update** (`firmware/updater/*`,
//!   `hub_update::factory`): the confirmed hub rewrites `factory` with a
//!   signed release's updater for its board, sent twice by a client (the
//!   first pass checked, the second written and read back). At boot an
//!   install found under way is checked ([`at_boot`]); while the updater
//!   is broken or being written nothing starts it ([`to_safeboot`]
//!   refuses), and the hub runs on.

use std::ffi::CString;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use base64::Engine;

use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use esp_idf_svc::sys;
use hub_app::App;
use hub_devices::hub::ApiError;
use hub_update::factory::{self, End, Updater};
use hub_update::handoff::{self, Good, Kind, Request, TrialStep, nvs};
use hub_update::otadata::SlotState;
use hub_update::slot::Trial;
use log::{error, warn};
use hub_devices::json;
use serde_json::Value as J;

use crate::local::Local;
use crate::ota;

pub use hub_update::handoff::{AfterCrash, QUICK_RESET_UPTIME_S, QUICK_RESETS, after_crash};

/// Healthy run before an image on trial confirms itself.
pub const CONFIRM_AFTER: Duration = Duration::from_secs(handoff::CONFIRM_AFTER_S as u64);
/// An image on trial not healthy by then restarts unconfirmed: the
/// bootloader then starts the updater, which puts the last good release
/// back (a hang that crashes nothing must not keep a bad image).
pub const TRIAL_DEADLINE: Duration = Duration::from_secs(handoff::TRIAL_DEADLINE_S as u64);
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

/// The updater's version (its head, as the boot check reads it); none
/// while it is being installed or broken, when the head may be torn.
fn safeboot_version() -> Option<String> {
    updater().as_ref().and_then(|u| u.version())
}

/// The release keys of this image and of the updater (its trust marker,
/// docs/release-signing.md): whether the updater checks signatures. Read
/// each time: an install of the updater changes it. `unknown` while it is
/// being installed or broken (`state`): its head says nothing then.
fn trust(state: &str) -> J {
    let marker = ota::trust_in(factory()).and_then(|b| hub_update::release::parse_trust_marker(&b));
    hub_app::provenance::updater_trust_now(marker, &hub_update::release::release_keys(), state)
}

/// `factory` as `hub_update::factory` writes it.
struct FactoryPart(*const sys::esp_partition_t);

fn esp(what: &str, e: sys::esp_err_t) -> Result<(), String> {
    if e == sys::ESP_OK { Ok(()) } else { Err(format!("{what}: error {e}")) }
}

impl factory::Flash for FactoryPart {
    fn size(&self) -> u32 {
        if self.0.is_null() { 0 } else { unsafe { (*self.0).size } }
    }
    fn erase(&mut self, offset: u32, len: u32) -> Result<(), String> {
        esp("esp_partition_erase_range", unsafe { sys::esp_partition_erase_range(self.0, offset as usize, len as usize) })
    }
    fn write(&mut self, offset: u32, data: &[u8]) -> Result<(), String> {
        esp("esp_partition_write", unsafe { sys::esp_partition_write(self.0, offset as usize, data.as_ptr().cast(), data.len()) })
    }
    fn hub_selected(&self) -> bool {
        let boot = unsafe { sys::esp_ota_get_boot_partition() };
        !boot.is_null() && unsafe { (*boot).subtype } == sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_APP_OTA_0
    }
    fn read(&self, offset: u32, buf: &mut [u8]) -> Result<(), String> {
        if self.0.is_null() {
            return Err("no factory partition".into());
        }
        esp("esp_partition_read", unsafe { sys::esp_partition_read(self.0, offset as usize, buf.as_mut_ptr().cast(), buf.len()) })
    }
}

/// NVS `sb` for the install's records (`factory::Records`: `sb/j0`,
/// `sb/j1`).
struct NvsKv;

impl factory::Kv for NvsKv {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        let n = sb().ok_or("NVS unavailable")?;
        let mut buf = vec![0u8; 512];
        n.get_str(key, &mut buf).map(|v| v.map(str::to_string)).map_err(|e| e.to_string())
    }
    fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let n = sb().ok_or("NVS unavailable")?;
        let (k, v) = (CString::new(key).map_err(|e| e.to_string())?, CString::new(value).map_err(|e| e.to_string())?);
        // nvs_set_str writes the new entry before it erases the old one
        // (EspNvs::set_str erases the key first: a cut there loses both).
        esp("nvs_set_str", unsafe { sys::nvs_set_str(n.handle(), k.as_ptr(), v.as_ptr()) })?;
        esp("nvs_commit", unsafe { sys::nvs_commit(n.handle()) })
    }
    fn remove(&mut self, key: &str) -> Result<(), String> {
        sb().ok_or("NVS unavailable")?.remove(key).map(drop).map_err(|e| e.to_string())
    }
}

/// The install's records: one for the whole run, so clearing them uses
/// the key last read whole or written (`factory::Records`).
static JOURNAL: Mutex<factory::Records<NvsKv>> = Mutex::new(factory::Records::new(NvsKv));

fn journal() -> MutexGuard<'static, factory::Records<NvsKv>> {
    JOURNAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// The updater's state ([`Updater`]), from its boot check (the first use
/// runs it: [`at_boot`] on the safeboot layout). Boxed: on the heap, not
/// 352 B of the internal RAM's static data.
static UPDATER: Mutex<Option<Box<Updater>>> = Mutex::new(None);

/// The holder of `hub_app::selfupdate::LOCK` while the updater is installed.
const UPDATER_INSTALL: &str = "an install of the updater";

fn updater() -> MutexGuard<'static, Option<Box<Updater>>> {
    let mut g = UPDATER.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        let loaded = journal().load();
        if let Some(d) = &loaded.doubt {
            error!("firmware: the updater install's record: {d}");
        }
        let check = factory::boot_check(&FactoryPart(factory()), target(), &loaded);
        if let Some(m) = &check.message {
            warn!("firmware: {m}");
        }
        if let factory::Health::Broken(why) = &check.health {
            error!("firmware: the updater is broken ({why}): nothing starts it until it is installed again");
        }
        if check.clear {
            if let Err(e) = factory::Journal::store(&mut *journal(), None) {
                warn!("firmware: the updater install's records: {e}");
            }
        }
        // Records of unreleased development builds: ignored, erased (no write when absent).
        for k in factory::LEGACY_KEYS {
            let _ = factory::Kv::remove(&mut NvsKv, k);
        }
        // Install ids start from a random number of this boot.
        *g = Some(Box::new(Updater::new(&check, &loaded, unsafe { sys::esp_random() })));
        // Every taker of the update lock (the NCP updaters, the app's tick)
        // expires an idle install first.
        hub_app::selfupdate::LOCK.set_reclaim(reclaim_lock);
    }
    g
}

fn now_ms() -> u64 {
    (unsafe { sys::esp_timer_get_time() } / 1000) as u64
}

/// Drops an idle install of the updater and gives the update lock back
/// once no install is under way (every path that looks at the state).
fn settle(u: &mut Updater) {
    u.settle(now_ms(), &mut || hub_app::selfupdate::LOCK.give(UPDATER_INSTALL));
}

/// `hub_app::selfupdate::LOCK`'s reclaim: an idle install of the updater
/// expires and gives the lock back (skipped while the state is in use).
fn reclaim_lock() {
    if let Ok(mut g) = UPDATER.try_lock()
        && let Some(u) = g.as_mut()
    {
        settle(u);
    }
}

/// The updater is broken or being installed: nothing starts it now
/// ([`to_safeboot`] refuses). A crash loop then keeps the hub running
/// (its API is the way to install the updater again) instead of a safe
/// mode reachable over USB only.
pub fn updater_unavailable() -> bool {
    updater_blocked().is_some()
}

/// Why nothing may start the updater now (`None`: it may).
fn updater_blocked() -> Option<String> {
    let mut g = updater();
    let u = g.as_mut()?;
    settle(u);
    u.app_update_blocked()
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
    if let Some(blocked) = updater_blocked() {
        error!("firmware: the updater is not started ({why}): {blocked}");
        return Err(blocked);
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
struct RestartThread(hub_coord::mpsc::Sender<bool>);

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
    let (tx, rx) = hub_coord::mpsc::channel();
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
///
/// Every hand-over at run time (the API's, the consoles') takes the update
/// lock first and keeps it until the restart (given back only when it
/// fails): no install of the updater, nor an NCP update, runs while
/// otadata selects the updater.
pub fn hand_over(req: Option<&Request>, why: &str, ms: u64) -> Result<(), String> {
    hub_app::selfupdate::LOCK.hand_over(HAND_OVER, || handoff::hand_over(|| arm_restart(ms), || to_safeboot(req, why)))
}

/// The holder of `hub_app::selfupdate::LOCK` from a hand-over to the
/// updater until the restart.
const HAND_OVER: &str = "a restart into the updater";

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

/// The RST button or a power cycle, not a software restart or a crash. A
/// watchdog reset without a panic record counts here: it is no crash
/// ([`crate::cpanic::reset_kind`]), and a hang that only the hardware
/// watchdog ends must still reach the updater.
fn reset_by_hand() -> bool {
    !crate::cpanic::crashed_last_boot() && unsafe { sys::esp_reset_reason() } != sys::esp_reset_reason_t_ESP_RST_SW
}

/// At boot (NVS open, before the hub starts): the last request's outcome,
/// and the quick-reset count. Never returns when it boots the updater.
pub fn at_boot() {
    if !safeboot_present() {
        return;
    }
    arm_deadline();
    // The updater's boot check first: an unfinished install of it blocks every way into it.
    drop(updater());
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
    // Quick resets cannot start an updater that is broken: not counted
    // (no NVS write at every boot of a crash loop).
    if updater_unavailable() {
        return;
    }
    let had = n.get_u8(nvs::QUICK).ok().flatten().unwrap_or(0);
    let (quick, updater) = handoff::quick_reset(had, reset_by_hand());
    if quick != had {
        let _ = n.set_u8(nvs::QUICK, quick);
    }
    if updater {
        warn!("firmware: {QUICK_RESETS} quick resets in a row: the updater");
        if to_safeboot(None, "quick resets").is_ok()
            && let Some(h) = HOST.get()
        {
            (h.restart)();
        }
    }
    if quick == 0 {
        return;
    }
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
/// [`CONFIRM_AFTER`] of uptime (checked every second, on a thread:
/// `handoff::trial_step`); a confirmed one records itself as the last good
/// release. Until a confirmation has succeeded the deadline holds
/// ([`arm_deadline`]), also without the thread. A trial counts as a failed
/// run until it confirms (`sb/fails`); any image that runs healthy clears
/// the count.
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
    let pending = trial == Trial::Pending;
    let spawned = spawn("fw-trial", 4096, Box::new(move || {
        let mut failed = None;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let up = uptime_s();
            match handoff::trial_step(up, failed, &healthy) {
                TrialStep::Wait => {}
                TrialStep::Confirm if !pending => break,
                TrialStep::Confirm => match ota::confirm() {
                    Ok(true) => {
                        disarm_deadline();
                        warn!("firmware: confirmed");
                        record_good();
                        break;
                    }
                    // Confirmed by other means.
                    Ok(false) if ota::trial(true) == Trial::Confirmed => {
                        disarm_deadline();
                        break;
                    }
                    r => {
                        error!("firmware: not confirmed: {}", r.err().unwrap_or_else(|| "no longer on trial".into()));
                        failed = Some(up);
                    }
                },
                // Not healthy, no trial: the failed runs stay counted.
                TrialStep::GiveUp if !pending => return,
                TrialStep::GiveUp => {
                    error!("firmware: not confirmed within {} min of trial: restarting unconfirmed", handoff::TRIAL_DEADLINE_S / 60);
                    restart_now()
                }
            }
        }
        clear_failed_runs();
    }));
    if let Err(e) = spawned {
        if pending {
            // Too little memory for its stack: nothing would confirm this image.
            error!("firmware: the trial thread: {e}: restarting unconfirmed");
            restart_now()
        }
        warn!("firmware: the trial thread: {e}");
    }
}

fn uptime_s() -> u32 {
    u32::try_from(unsafe { sys::esp_timer_get_time() } / 1_000_000).unwrap_or(u32::MAX)
}

fn restart_now() -> ! {
    if let Some(h) = HOST.get() {
        (h.restart)();
    }
    unsafe { sys::esp_restart() }
}

/// The trial's deadline while this image is unconfirmed (an `esp_timer`).
static DEADLINE: AtomicPtr<sys::esp_timer> = AtomicPtr::new(core::ptr::null_mut());

/// The trial thread restarts an unconfirmed image at the deadline; this
/// timer does when the thread never came or is stuck.
const DEADLINE_GRACE_S: u32 = 30;

unsafe extern "C" fn deadline(_: *mut core::ffi::c_void) {
    unsafe { sys::esp_restart() }
}

/// An image on trial, before the hub takes its memory: whatever happens to
/// the rest of the boot, it does not run on unconfirmed.
fn arm_deadline() {
    if ota::trial(true) != Trial::Pending || !DEADLINE.load(Ordering::Acquire).is_null() {
        return;
    }
    let args = sys::esp_timer_create_args_t { callback: Some(deadline), name: c"fw-deadline".as_ptr(), ..Default::default() };
    let mut timer = core::ptr::null_mut();
    let left = handoff::TRIAL_DEADLINE_S + DEADLINE_GRACE_S - uptime_s().min(handoff::TRIAL_DEADLINE_S);
    let armed = unsafe {
        sys::esp_timer_create(&args, &mut timer) == sys::ESP_OK && sys::esp_timer_start_once(timer, u64::from(left) * 1_000_000) == sys::ESP_OK
    };
    if !armed {
        error!("firmware: no timer for the trial's deadline: restarting unconfirmed");
        restart_now()
    }
    DEADLINE.store(timer, Ordering::Release);
}

fn disarm_deadline() {
    let timer = DEADLINE.swap(core::ptr::null_mut(), Ordering::AcqRel);
    if !timer.is_null() {
        unsafe {
            sys::esp_timer_stop(timer);
            sys::esp_timer_delete(timer);
        }
    }
}

static LAST: OnceLock<Option<String>> = OnceLock::new();

/// `firmware/status`.
pub fn status() -> J {
    let last = LAST.get_or_init(|| sb().and_then(|n| get(&n, nvs::LAST)));
    let good = sb().and_then(|n| get(&n, nvs::GOOD)).and_then(|s| Good::parse(&s).ok());
    let updater = updater_status();
    let state = updater["state"].as_str().unwrap_or("ok").to_string();
    json!({
        "method": "safeboot",
        "running": "app",
        "version": app_version(),
        "trial": ota::trial(true).as_str(),
        "board": board(),
        "safeboot": safeboot_version(),
        "trust": trust(&state),
        "last_good_board": good.as_ref().map(|g| g.board.clone()),
        "last_good": good.map(|g| g.version),
        "last_update": last,
        "upload_url": handoff::http::UPLOAD,
        "status_url": handoff::http::STATUS,
        "offline_s": OFFLINE_S,
        "updater": updater,
    })
}

/// `firmware/status` `updater`: its state (`ok`, `installing`: `factory`
/// being written, `broken`), the last install's outcome, the install
/// under way.
#[inline(never)]
fn updater_status() -> J {
    let size = factory::Flash::size(&FactoryPart(factory()));
    let mut g = updater();
    let Some(u) = g.as_mut() else { return J::Null };
    settle(u);
    let install = u.progress().map(|p| {
        json!({"pass": p.pass.as_str(), "done": p.done, "total": p.total, "version": p.version, "release": p.release, "keys": p.keys})
    });
    json!({
        "state": u.state(),
        "message": u.message(),
        "install": install,
        "chunk": factory::CHUNK_MAX,
        "passes": 2,
        "factory_size": size,
    })
}

/// This chip, as the bootloader checks an image against it.
fn target() -> factory::Target {
    // ESP-IDF's hal (components/hal/efuse_hal.c), as the bootloader reads it.
    unsafe extern "C" {
        fn efuse_hal_chip_revision() -> u32;
    }
    factory::Target { chip: sys::CONFIG_IDF_FIRMWARE_CHIP_ID as u16, revision: unsafe { efuse_hal_chip_revision() } as u16 }
}

/// `firmware/updater/begin {size, sha256?, release: {statement, signature}}`:
/// an install of the updater from the release statement of the board's
/// updater file (its `image-signatures.json`), checked against this
/// image's release keys. The file then goes up twice through
/// `firmware/updater/chunk` and `firmware/updater/end`.
#[inline(never)]
fn updater_begin(req: &J) -> Result<J, ApiError> {
    if !safeboot_present() {
        return Err(api("unsupported", NO_UPDATER));
    }
    let size = req["size"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| api("invalid_format", "size (bytes) missing"))?;
    let sha256 = match req["sha256"].as_str() {
        Some(h) => Some(hub_update::unhex32(h).ok_or_else(|| api("invalid_value", "sha256: 64 hex digits"))?),
        None => None,
    };
    let r = &req["release"];
    let statement = r["statement"]
        .as_str()
        .ok_or_else(|| api("invalid_format", "release.statement missing: an updater installs only from a signed release statement"))?;
    let signature = match &r["signature"] {
        J::Object(_) => r["signature"].to_string(),
        J::String(s) => s.clone(),
        _ => return Err(api("invalid_format", "release.signature (the statement's detached signature) missing")),
    };
    // The updater's state first, held through begin: the update lock's
    // reclaim (run by any taker) skips it meanwhile, so the lock taken here
    // is not given away before the install holds it.
    let mut g = updater();
    let Some(u) = g.as_mut() else { return Err(api("failed", "the updater's state is unavailable")) };
    if let Err(h) = hub_app::selfupdate::LOCK.take(UPDATER_INSTALL) {
        return Err(api("busy", format!("{h} is running")));
    }
    let keys = hub_update::release::release_keys();
    let part = FactoryPart(factory());
    let board = board();
    let t = target();
    let ctx = factory::Context {
        board,
        chip: t.chip,
        keys: &keys,
        running_ota0: safeboot_present(),
        trial: ota::trial(true),
        revision: t.revision,
    };
    match u.begin(&ctx, &part, &mut *journal(), factory::Flash::size(&part), statement, signature.as_bytes(), size, sha256, now_ms()) {
        Ok(b) => {
            warn!("firmware: installing the updater from {} (key {}), {size} B; installed now: {}", b.tag, hub_update::hex(&b.key_id), b.current.as_deref().unwrap_or("none"));
            Ok(json!({"install": b.install, "chunk": factory::CHUNK_MAX, "pass": "verify", "release": b.tag, "key_id": hub_update::hex(&b.key_id), "current": b.current}))
        }
        Err(e) => {
            settle(u);
            // The lock stays with another client's install under way.
            if !u.busy() {
                hub_app::selfupdate::LOCK.give(UPDATER_INSTALL);
            }
            Err(api(e.code, e.message))
        }
    }
}

/// The `install` id of a `firmware/updater/*` request (begin's answer).
fn install_id(req: &J) -> Result<u32, ApiError> {
    req["install"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| api("invalid_format", "install (the id firmware/updater/begin answered) missing"))
}

/// `firmware/updater/chunk {install, offset, data}` (base64, 4 KiB but the last).
#[inline(never)]
fn updater_chunk(req: &J) -> Result<J, ApiError> {
    let install = install_id(req)?;
    let offset = req["offset"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| api("invalid_format", "offset missing"))?;
    let data = req["data"]
        .as_str()
        .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
        .ok_or_else(|| api("invalid_format", "data: base64"))?;
    let mut g = updater();
    let Some(u) = g.as_mut() else { return Err(api("invalid_value", "no updater install begun")) };
    let r = u.chunk(install, &mut FactoryPart(factory()), &mut *journal(), offset, &data, now_ms());
    let pass = u.progress().map(|p| p.pass.as_str());
    settle(u);
    match r {
        Ok(done) => Ok(json!({"done": done, "pass": pass})),
        Err(e) => {
            warn!("firmware: the updater install: {e}");
            Err(api(e.code, e.message))
        }
    }
}

/// `firmware/updater/end`: the first pass checked (send the file again),
/// or the second written and read back.
#[inline(never)]
fn updater_end(req: &J) -> Result<J, ApiError> {
    let install = install_id(req)?;
    let mut g = updater();
    let Some(u) = g.as_mut() else { return Err(api("invalid_value", "no updater install begun")) };
    let r = u.end(install, &mut FactoryPart(factory()), &mut *journal(), now_ms());
    settle(u);
    match r {
        Ok(End::Verified { version }) => {
            warn!("firmware: {version} checked: writing it into factory once it is sent again");
            Ok(json!({"pass": "write", "verified": version}))
        }
        Ok(End::Installed { version, authenticity }) => {
            warn!("firmware: updater {version} installed");
            let mut out = hub_app::provenance::json(&authenticity);
            out["installed"] = version.into();
            out["state"] = u.state().into();
            Ok(out)
        }
        Err(e) => {
            error!("firmware: the updater install: {e} (the updater: {})", u.state());
            Err(api(e.code, e.message))
        }
    }
}

/// `firmware/updater/abort {install}`: drops that install (the updater is
/// broken if its second pass had written anything); another client's is
/// refused.
#[inline(never)]
fn updater_abort(req: &J) -> Result<J, ApiError> {
    let install = install_id(req)?;
    let mut g = updater();
    let Some(u) = g.as_mut() else { return Err(api("invalid_value", "no updater install begun")) };
    let r = u.cancel(install, now_ms());
    settle(u);
    r.map_err(|e| api(e.code, e.message))?;
    Ok(json!({"state": u.state(), "message": u.message()}))
}

fn api(code: &str, m: impl Into<String>) -> ApiError {
    ApiError::new(code, m)
}

/// `firmware/safeboot {for: upload|online|idle, tag?}`: the request, then
/// the reboot into the updater (`failed`, nothing changed, when it cannot
/// be armed).
pub fn request_safeboot(req: &J) -> Result<J, ApiError> {
    if !safeboot_present() {
        return Err(api("unsupported", NO_UPDATER));
    }
    // First: it drops an idle install of the updater (and its lock).
    if let Some(why) = updater_blocked() {
        return Err(api("updater_broken", why));
    }
    if let Some(h) = hub_app::selfupdate::LOCK.holder() {
        return Err(api("busy", format!("{h} is running")));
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
            "firmware/updater/begin" => updater_begin(req),
            "firmware/updater/chunk" => updater_chunk(req),
            "firmware/updater/end" => updater_end(req),
            "firmware/updater/abort" => updater_abort(req),
            "firmware/begin" | "firmware/chunk" | "firmware/end" | "firmware/abort" => Err(api(
                "unsupported",
                "this hub installs its firmware in its updater: firmware/safeboot {\"for\": \"upload\"}, then POST the image to \
                 http://<hub>/upload (Authorization: Bearer <token>)",
            )),
            _ => Err(api("invalid_format", format!("unknown request {ty}"))),
        }
    }
}
