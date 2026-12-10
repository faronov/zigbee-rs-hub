//! The zigbee-rs ZRHP NCP **in process** (step H4 of the hosted S31 track,
//! docs/esp32-s31.md): the NCP firmware's coordinator runs inside this
//! image on the S31's own IEEE 802.15.4 radio, and the hub's normal ZRHP
//! host (`hub_ncp`, `BackendKind::Zrhp`) talks to it through an in-memory
//! pipe (`hub_ncp::transport::pipe`) instead of a UART.
//!
//! - [`stack`]: the composition (`ncp_coordinator_app::setup`) and the NCP
//!   loop (`ncp_coordinator_app::serve`), the composed objects in PSRAM;
//! - [`nv`]: the NV journals on `zbnv` (zigbee-rs's ESP32 NCP layout);
//! - [`link`]: the pipe as the NCP's `HostTransport`, the executor;
//! - here: the NCP thread (pinned to core 1, above the hub's tasks), its
//!   state for `hub/system` and the console, the hub's [`Control`].
//!
//! A reset (the hub's `NcpControl::reset`: its NCP watchdog, `ncp reset`;
//! or `SYS_RESET`) restarts the NCP **in process**: the session ends, the
//! composition is torn down (the radio with it) and composed again on the
//! same thread in the same slots ([`stack::run`]). The chip restarts only
//! when that fails ([`restart_chip`]). A firmware update of the NCP is
//! unsupported: there is no NCP image, the NCP is updated with the hub
//! image.

pub mod link;
pub mod nv;
mod stack;

use std::ffi::c_void;
use std::io;
use std::sync::atomic::{AtomicI32, AtomicPtr, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Mutex, OnceLock};
use std::thread::Thread;
use std::time::Duration;

use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::hal::task::thread::{MallocCap, ThreadSpawnConfiguration};
use esp_idf_svc::sys;
use hub_ncp::transport::NcpControl;
use hub_ncp::transport::pipe::{self, Rx, Tx};
use log::{error, info, warn};
use ncp_coordinator_app::platform::StackUsage;
use serde_json::{Value as J, json};

/// Basic cluster `ManufacturerName` of the coordinator.
pub const MANUFACTURER: &str = "Zigbee-RS";
/// Basic cluster `ModelIdentifier` of the coordinator.
pub const MODEL: &str = "ESP32-S31-Hub";
/// `SYS_GET_INFO.fw_version`: the NCP is part of this image.
pub const FW_VERSION: &str = env!("CARGO_PKG_VERSION");
/// `SYS_NEGOTIATE.chip`: 13, the ESP32-S31 (as zigbee-rs's S31 NCP image).
pub const CHIP: u8 = 13;
/// `SYS_GET_INFO.board`.
pub const BOARD: &str = "esp32-s31-function-coreboard-1";
/// `SYS_GET_INFO.product`: in process, not the NCP image.
pub const PRODUCT: &str = "zigbee-rs-ncp in-process";
const _: () = assert!(MODEL.len() <= 32 && BOARD.len() <= 32 && PRODUCT.len() <= 32);

/// The NCP thread's core: the hub's network, Wi-Fi and ESP-IDF's own tasks
/// default to core 0; the radio interrupt is allocated on core 1 too
/// (`esp_ieee802154_enable` from the NCP thread).
pub const CORE: Core = Core::Core1;
/// Above the hub's threads (ESP-IDF's pthread default 5: the application,
/// the ZRHP host's driver and lifecycle, the HTTP server), below lwIP (18),
/// `esp_timer` (22, the NCP's wake-ups) and Wi-Fi (23).
pub const PRIORITY: u8 = 10;
/// The NCP thread's stack (internal RAM: it runs flash operations): the
/// composition (zigbee-rs's ESP32 NCP stack gate: about 34 KiB at worst on
/// the H2) and the loop's futures, with margin. `radio` and `stacks` show
/// what it left; a hardware gate sizes it.
pub const STACK: usize = 48 * 1024;
/// How long the hub's start waits for the NCP (radio, journals opened).
const READY_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a reset of the hub's may take (teardown and a new composition)
/// before the chip restarts instead ([`Control::reset`]).
const RESET_TIMEOUT: Duration = Duration::from_secs(10);

/// Where the NCP is.
#[derive(Debug, Clone)]
enum State {
    Starting,
    Running,
    Failed(String),
}

static STATE: Mutex<State> = Mutex::new(State::Starting);
static THREAD: OnceLock<Thread> = OnceLock::new();
static TASK: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
static RUN_CORE: AtomicI32 = AtomicI32::new(-1);
static PASSES: AtomicU32 = AtomicU32::new(0);
static IDLES: AtomicU32 = AtomicU32::new(0);
/// Sessions started since boot (1 after the first composition).
static SESSIONS: AtomicU32 = AtomicU32::new(0);
/// The hub's start waiting for the first session ([`start`]).
static READY: Mutex<Option<SyncSender<Result<(), String>>>> = Mutex::new(None);
/// A reset to carry out at the end of the current pass, and why.
static RESET: Mutex<Option<String>> = Mutex::new(None);

/// µs since boot (`esp_timer`).
pub fn now_us() -> u64 {
    unsafe { sys::esp_timer_get_time() }.max(0) as u64
}

fn set_state(s: State) {
    *STATE.lock().unwrap_or_else(|p| p.into_inner()) = s;
}

fn failed(why: &str) {
    error!("ncp: {why}");
    set_state(State::Failed(why.to_string()));
}

/// The session ended; the next one is being composed.
fn session_ended() {
    set_state(State::Starting);
}

/// A session serves the host.
fn session_started() {
    SESSIONS.fetch_add(1, Relaxed);
    set_state(State::Running);
}

/// Tells the hub's start how the first session started (once).
fn report(result: Result<(), String>) {
    if let Some(ready) = READY.lock().unwrap_or_else(|p| p.into_inner()).take() {
        let _ = ready.send(result);
    }
}

/// Sessions started since boot.
pub fn sessions() -> u32 {
    SESSIONS.load(Relaxed)
}

/// The NCP thread, on its start.
fn note_thread() {
    let _ = THREAD.set(std::thread::current());
    unsafe {
        TASK.store(sys::xTaskGetCurrentTaskHandle().cast(), Relaxed);
        RUN_CORE.store(sys::xTaskGetCoreID(core::ptr::null_mut()), Relaxed);
    }
}

/// The core the NCP thread runs on (-1: not started).
pub fn running_core() -> i32 {
    RUN_CORE.load(Relaxed)
}

fn count_pass() {
    PASSES.fetch_add(1, Relaxed);
}

fn count_idle() {
    IDLES.fetch_add(1, Relaxed);
}

/// The NCP thread's stack: its size and its deepest use since it started.
pub fn stack_usage() -> StackUsage {
    let task = TASK.load(Relaxed);
    let free = if task.is_null() { STACK } else { (unsafe { sys::uxTaskGetStackHighWaterMark(task.cast()) }) as usize };
    StackUsage { high_water: STACK.saturating_sub(free) as u32, size: STACK as u32 }
}

/// Ends the session after the current pass with a reset (`why`).
fn request_reset(why: String) {
    *RESET.lock().unwrap_or_else(|p| p.into_inner()) = Some(why);
    if let Some(t) = THREAD.get() {
        t.unpark();
    }
}

fn take_reset() -> Option<String> {
    RESET.lock().unwrap_or_else(|p| p.into_inner()).take()
}

/// The fallback when the NCP cannot restart in process: the chip restarts
/// (the hub with it: its records are journaled; the network resumes from
/// `zbnv` and `hubdata`).
fn restart_chip(why: &str) -> ! {
    error!("ncp: {why}: restarting the chip");
    // The logs, and a SYS_RESET's response to the host, go out first.
    std::thread::sleep(Duration::from_millis(200));
    unsafe { sys::esp_restart() }
}

/// The hub's reset line for the in-process NCP.
pub struct Control;

impl NcpControl for Control {
    /// The NCP ends its session at its next pass, is torn down and
    /// composed again (a new session, `EVT_NCP_READY` with reset reason 7).
    /// An NCP stuck inside a pass (the NCP watchdog's case) cannot see
    /// that: without a new session within [`RESET_TIMEOUT`] the chip
    /// restarts.
    fn reset(&mut self) -> io::Result<()> {
        reset("the hub reset the NCP")
    }

    /// No ROM loader and no NCP image in process: the NCP is updated with
    /// the hub image.
    fn enter_rom_loader(&mut self) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the NCP runs in process (zrh-s31hub): no NCP ROM loader or image; it is updated with the hub image",
        ))
    }
}

/// Restarts the NCP in process (`why`), with the chip restart as the
/// fallback ([`Control::reset`]).
pub fn reset(why: &str) -> io::Result<()> {
    if !matches!(state(), State::Running) {
        return Err(io::Error::other(format!("the in-process NCP is not running ({})", summary())));
    }
    let before = sessions();
    request_reset(why.into());
    hub_coord::thread::spawn("ncp-reset", 3072, move || {
        let deadline = std::time::Instant::now() + RESET_TIMEOUT;
        while sessions() == before {
            if std::time::Instant::now() >= deadline {
                restart_chip(&format!("no new NCP session within {} s of a reset", RESET_TIMEOUT.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    })
    .map(drop)
    .map_err(|e| io::Error::other(format!("ncp reset: {e}")))
}

/// Starts the NCP thread (core 1) and waits until the NCP serves (radio
/// started, RNG checked, journals opened, coordinator composed). `Ok`: the
/// host's end of the pipe, for `hub_ncp::Hub::start`. `Err`: why there is
/// no NCP (the hub then runs on the absent-radio stub, `radio`).
pub fn start() -> Result<(Rx, Tx), String> {
    match spawn() {
        Ok(ends) => Ok(ends),
        Err(why) => {
            failed(&why);
            Err(why)
        }
    }
}

fn spawn() -> Result<(Rx, Tx), String> {
    nv::open()?;
    let (host, ncp) = pipe::pair();
    let (ready, wait) = mpsc::sync_channel(1);
    *READY.lock().unwrap_or_else(|p| p.into_inner()) = Some(ready);
    let previous = ThreadSpawnConfiguration::get().unwrap_or_default();
    ThreadSpawnConfiguration {
        name: Some(c"zrhp-ncp"),
        stack_size: STACK,
        priority: PRIORITY,
        inherit: false,
        pin_to_core: Some(CORE),
        stack_alloc_caps: MallocCap::Internal | MallocCap::Cap8bit,
    }
    .set()
    .map_err(|e| format!("NCP thread configuration: {e}"))?;
    let spawned = std::thread::Builder::new().stack_size(STACK).spawn(move || stack::run(ncp));
    if let Err(e) = previous.set() {
        warn!("ncp: the previous thread configuration was not restored: {e}");
    }
    spawned.map_err(|e| format!("NCP thread: {e}"))?;
    match wait.recv_timeout(READY_TIMEOUT) {
        Ok(Ok(())) => {
            info!("ncp: in-process NCP ready on core {}", running_core());
            Ok(host.split())
        }
        Ok(Err(why)) => Err(why),
        Err(_) => Err(format!("the NCP did not start within {} s", READY_TIMEOUT.as_secs())),
    }
}

fn state() -> State {
    STATE.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// `hub/system` `radio`.
pub fn status_json() -> J {
    let (state, reason) = match state() {
        State::Starting => ("starting", None),
        State::Running => ("running", None),
        State::Failed(why) => ("error", Some(why)),
    };
    let r = esp_idf_radio::radio_stats();
    let nv = nv::stats();
    let stack = stack_usage();
    json!({
        "state": state,
        "reason": reason,
        "mode": "in-process",
        "ncp": PRODUCT,
        "core": running_core(),
        "priority": PRIORITY,
        "stack": {"size": stack.size, "used": stack.high_water},
        "sessions": sessions(),
        "passes": PASSES.load(Relaxed),
        "idles": IDLES.load(Relaxed),
        "stats": {
            "rx_frames": r.rx_frames,
            "rx_ring_full": r.rx_ring_full,
            "rx_invalid": r.rx_invalid,
            "handle_done_failed": r.handle_done_failed,
            "tx_started": r.tx_started,
            "tx_done": r.tx_done,
            "tx_failed": r.tx_failed,
            "tx_timeouts": r.tx_timeouts,
            "ed_timeouts": r.ed_timeouts,
        },
        "nv": {
            "erases": nv.erases,
            "erase_max_us": nv.erase_max_us,
            "writes": nv.writes,
            "write_max_us": nv.write_max_us,
            "errors": nv.errors,
        },
    })
}

/// One line for the console's `hub`.
pub fn summary() -> String {
    match state() {
        State::Starting => "in-process NCP starting".into(),
        State::Running => format!("in-process NCP running on core {}, session {}", running_core(), sessions()),
        State::Failed(why) => format!("error: {why}"),
    }
}

/// The console's `radio`: the radio's counters (esp-idf-radio), the NCP
/// thread's, and the journals' flash operations.
pub fn radio_text() -> String {
    let r = esp_idf_radio::radio_stats();
    let nv = nv::stats();
    let stack = stack_usage();
    let mut s = format!("radio: {}\r\n", summary());
    s += &format!(
        "  rx: frames {} ring-full {} invalid {} handle-done-failed {}\r\n",
        r.rx_frames, r.rx_ring_full, r.rx_invalid, r.handle_done_failed
    );
    s += &format!(
        "  tx: started {} done {} failed {} timeouts {}; ed timeouts {}\r\n",
        r.tx_started, r.tx_done, r.tx_failed, r.tx_timeouts, r.ed_timeouts
    );
    s += &format!(
        "  ncp: core {} prio {} passes {} idles {} stack {} of {} B used\r\n",
        running_core(),
        PRIORITY,
        PASSES.load(Relaxed),
        IDLES.load(Relaxed),
        stack.high_water,
        stack.size
    );
    s += &format!(
        "  zbnv: erases {} (max {} us) writes {} (max {} us) errors {}\r\n",
        nv.erases, nv.erase_max_us, nv.writes, nv.write_max_us, nv.errors
    );
    s
}

/// The console's `ncp restart [n]`: `n` in-process restarts one after the
/// other, each waited for (a new session), timed, with the heaps before
/// and after (a teardown that leaked would show). The on-target test of the
/// restart loop (docs/esp32-s31.md, hardware gates).
pub fn restart_test(n: u32) -> String {
    let heaps = || unsafe {
        (
            sys::heap_caps_get_free_size(sys::MALLOC_CAP_INTERNAL) / 1024,
            sys::heap_caps_get_free_size(sys::MALLOC_CAP_SPIRAM) / 1024,
        )
    };
    let (internal0, psram0) = heaps();
    let mut s = String::new();
    for i in 1..=n {
        let before = sessions();
        let t0 = now_us();
        if let Err(e) = reset("console `ncp restart`") {
            s += &format!("restart {i}: {e}\r\n");
            return s;
        }
        while sessions() == before {
            if now_us() - t0 > RESET_TIMEOUT.as_micros() as u64 {
                s += &format!("restart {i}: no new session within {} s\r\n", RESET_TIMEOUT.as_secs());
                return s;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        s += &format!("restart {i}: session {} serving after {} ms\r\n", sessions(), (now_us() - t0) / 1000);
    }
    let (internal1, psram1) = heaps();
    s += &format!(
        "heap free: internal {internal0} -> {internal1} KiB, PSRAM {psram0} -> {psram1} KiB; radio: {}\r\n",
        summary()
    );
    s
}
