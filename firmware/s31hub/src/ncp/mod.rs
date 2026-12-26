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
//! `SYS_RESET`; or the NCP's own, when its stack has failed for a minute)
//! restarts the NCP **in process**: the session ends, the
//! composition is torn down (the radio with it) and composed again on the
//! same thread in the same slots ([`stack::run`]). The chip restarts only
//! when that fails, with a crash report ([`restart_chip`]). A firmware update of the NCP is
//! unsupported: there is no NCP image, the NCP is updated with the hub
//! image.

pub mod link;
pub mod nv;
mod stack;

use std::ffi::c_void;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Mutex, OnceLock};
use std::thread::Thread;
use std::time::Duration;

use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::hal::task::thread::{MallocCap, ThreadSpawnConfiguration};
use esp_idf_svc::sys;
use hub_ncp::inproc::{Phase, ResetPlan, ResetWatch, Verdict};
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
/// The reset guard's stack ([`guard`]).
const GUARD_STACK: usize = 3 * 1024;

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

/// A session serves the host. The count and the state change under the
/// state's lock, so [`reset`] reads them as one ([`phase`]).
fn session_started() {
    let mut state = STATE.lock().unwrap_or_else(|p| p.into_inner());
    SESSIONS.fetch_add(1, Relaxed);
    *state = State::Running;
}

/// The phase and the sessions started so far, read together.
fn phase() -> (Phase, u32) {
    let state = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let phase = match *state {
        State::Running => Phase::Running,
        State::Starting => Phase::Starting,
        State::Failed(_) => Phase::Failed,
    };
    (phase, SESSIONS.load(Relaxed))
}

/// The session's loop stopped (the hub's reset or a host `SYS_RESET`):
/// the guard watches the teardown and the next composition from here, so
/// one that hangs restarts the chip ([`guard`]).
fn session_ending() {
    WATCH.lock().unwrap_or_else(|p| p.into_inner()).arm(sessions(), now_us());
    if let Some(guard) = GUARD.get() {
        guard.unpark();
    }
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
    // The loop sees it at its next pass: end an idle receive window now.
    // Stored first, signalled after: the loop clears `host_wake` before
    // `Hooks::poll` takes the reset, so a reset stored after that look
    // still ends the coming window.
    ncp_coordinator_app::host_wake::signal();
    if let Some(t) = THREAD.get() {
        t.unpark();
    }
}

fn take_reset() -> Option<String> {
    RESET.lock().unwrap_or_else(|p| p.into_inner()).take()
}

/// The fallback when the NCP cannot restart in process: the chip restarts
/// (the hub with it: its records are journaled; the network resumes from
/// `zbnv` and `hubdata`). As an abort, not `esp_restart`: the next boot has a
/// crash report that says why, so a hub that restarts again and again for it
/// does not do so unseen. (A Rust panic needs more stack than [`guard`] has.)
fn restart_chip(why: &str) -> ! {
    error!("ncp: {why}: restarting the chip");
    let details = std::ffi::CString::new(format!("ncp: {why}")).unwrap_or_default();
    // The logs, and a SYS_RESET's response to the host, go out first.
    std::thread::sleep(Duration::from_millis(200));
    unsafe { sys::esp_system_abort(details.as_ptr()) }
}

/// The hub's reset line for the in-process NCP.
pub struct Control;

impl NcpControl for Control {
    /// The NCP ends its session at its next pass, is torn down and
    /// composed again (a new session, `EVT_NCP_READY` with reset reason 7).
    /// An NCP stuck inside a pass (the NCP watchdog's case) cannot see
    /// that: without a new session within [`RESET_TIMEOUT`] the chip
    /// restarts. Between sessions (after a `SYS_RESET`, a composition that
    /// may hang) the reset is accepted and only watched ([`reset`]).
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

/// A reset waiting for its new session: the sessions before it and the
/// deadline of the chip-restart fallback ([`guard`]). Armed at the end of
/// every session ([`session_ending`]) and by the hub's reset ([`reset`]).
static WATCH: Mutex<ResetWatch> = Mutex::new(ResetWatch::new(RESET_TIMEOUT.as_micros() as u64));
/// The reset guard's thread ([`guard`]), started with the NCP.
static GUARD: OnceLock<Thread> = OnceLock::new();

/// Restarts the NCP in process (`why`), with the chip restart as the
/// fallback ([`Control::reset`], [`guard`]). A running session is asked to
/// end. Between sessions (torn down after a `SYS_RESET`, the next one being
/// composed) there is nothing to end: the reset is accepted and the guard
/// restarts the chip if that composition never serves (the hub's NCP
/// watchdog has only this line). `Err` when the NCP did not start this
/// boot, or without the guard.
pub fn reset(why: &str) -> io::Result<()> {
    let guard = GUARD.get().ok_or_else(|| io::Error::other("the NCP's reset guard is not running"))?;
    let (phase, sessions) = phase();
    let plan = WATCH
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .on_reset(phase, sessions, now_us())
        .map_err(|e| io::Error::other(format!("{e} ({})", summary())))?;
    match plan {
        ResetPlan::EndSession => request_reset(why.into()),
        ResetPlan::Watch => warn!("ncp: {why} between sessions: watching the composition"),
    }
    guard.unpark();
    Ok(())
}

/// The reset guard: one thread for the boot (a thread per reset would cost
/// a thread's creation and teardown every time). Parked until a reset
/// waits; then the chip restarts if no new session serves by its deadline
/// (an NCP stuck inside a pass cannot end its session).
fn guard() {
    loop {
        let verdict = WATCH.lock().unwrap_or_else(|p| p.into_inner()).poll(sessions(), now_us());
        match verdict {
            Verdict::Idle => std::thread::park(),
            Verdict::Served => {}
            Verdict::Restart => {
                restart_chip(&format!("no new NCP session within {} s of a reset", RESET_TIMEOUT.as_secs()))
            }
            Verdict::Wait(_) => std::thread::park_timeout(Duration::from_millis(50)),
        }
    }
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
    match hub_coord::thread::spawn("ncp-guard", GUARD_STACK, guard) {
        Ok(handle) => {
            let _ = GUARD.set(handle.thread().clone());
        }
        // Resets are refused then (`reset`); the NCP itself runs.
        Err(e) => error!("ncp: no reset guard thread ({e}): the hub cannot reset the NCP"),
    }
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
    s += &format!("  wakes: {} errors {}\r\n", r.wakes, r.wake_errors);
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

/// The hub's ZRHP host on the pipe (for the restart tests: when the hub
/// has resumed after an NCP restart).
static HUB: OnceLock<hub_ncp::Hub> = OnceLock::new();

/// Remembers the hub's ZRHP host ([`restart_test`], [`restart_probe`]).
pub fn set_hub(hub: hub_ncp::Hub) {
    let _ = HUB.set(hub);
}

/// `ncp echo [n] [gap_ms]`: `n` `SYS_ECHO` round trips (32 bytes) from the
/// hub's ZRHP host through the pipe to the in-process NCP, `gap_ms` apart
/// (default 37 ms, so each request finds the NCP in an idle receive window
/// rather than right after the previous one): the host's request latency.
pub fn echo_test(n: u32, gap_ms: u64) -> String {
    use hub_ncp::zrhp::codec::Rest;
    use hub_ncp::zrhp::msg::system::SysEcho;
    let Some(hub) = HUB.get() else {
        return "no hub ZRHP host (the in-process NCP did not start)\r\n".into();
    };
    let mut rtts = Vec::with_capacity(n as usize);
    for i in 0..n {
        std::thread::sleep(Duration::from_millis(gap_ms));
        let data = [i as u8; 32];
        let t0 = now_us();
        match hub.client().call(&SysEcho { data: Rest(&data) }, hub_ncp::CallOpts::timeout(Duration::from_secs(2))) {
            Ok(rsp) if rsp.payload.get(1..) == Some(&data[..]) => rtts.push(now_us() - t0),
            Ok(_) => return format!("echo {i}: mismatch\r\n"),
            Err(e) => return format!("echo {i}: {e}\r\n"),
        }
    }
    rtts.sort_unstable();
    let pct = |p: usize| rtts[(rtts.len() * p / 100).min(rtts.len() - 1)];
    let mean = rtts.iter().sum::<u64>() / u64::from(n.max(1));
    format!(
        "echo x{n} ({gap_ms} ms apart): min {} us, median {} us, mean {mean} us, p95 {} us, max {} us\r\n",
        rtts[0],
        pct(50),
        pct(95),
        rtts[rtts.len() - 1]
    )
}

/// Completed resumes of the hub's ZRHP host (0 without one).
fn hub_resumes() -> u32 {
    HUB.get().map_or(0, |h| h.status().resumes)
}

/// Waits until a new session serves (`before`: the sessions before the
/// reset) and then until the hub resumed on it (`resumes`: its resumes
/// before); the ms of each, or why not.
fn wait_restart(before: u32, resumes: u32, t0: u64) -> Result<(u64, u64), String> {
    let limit = RESET_TIMEOUT.as_micros() as u64;
    while sessions() == before {
        if now_us() - t0 > limit {
            return Err(format!("no new NCP session within {} s", RESET_TIMEOUT.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let ncp = (now_us() - t0) / 1000;
    if HUB.get().is_none() {
        return Ok((ncp, 0));
    }
    while hub_resumes() == resumes {
        if now_us() - t0 > 2 * limit {
            return Err(format!(
                "the NCP serves (after {ncp} ms) but the hub did not resume within {} s",
                2 * RESET_TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok((ncp, (now_us() - t0) / 1000))
}

/// Internal RAM and PSRAM: free and largest free block (bytes).
#[derive(Debug, Clone, Copy)]
pub struct Heaps {
    internal: usize,
    internal_block: usize,
    psram: usize,
    psram_block: usize,
}

impl Heaps {
    pub fn now() -> Self {
        unsafe {
            Self {
                internal: sys::heap_caps_get_free_size(sys::MALLOC_CAP_INTERNAL),
                internal_block: sys::heap_caps_get_largest_free_block(sys::MALLOC_CAP_INTERNAL),
                psram: sys::heap_caps_get_free_size(sys::MALLOC_CAP_SPIRAM),
                psram_block: sys::heap_caps_get_largest_free_block(sys::MALLOC_CAP_SPIRAM),
            }
        }
    }

    /// `self` against `before`: what the step between them took (negative:
    /// gave back).
    fn delta(&self, before: &Heaps) -> String {
        let d = |a: usize, b: usize| a as i64 - b as i64;
        format!(
            "internal {:+} B (block {:+}), PSRAM {:+} B (block {:+})",
            d(before.internal, self.internal),
            d(before.internal_block, self.internal_block),
            d(before.psram, self.psram),
            d(before.psram_block, self.psram_block)
        )
    }
}

/// One step of a restart probe.
struct Mark {
    label: &'static str,
    heaps: Heaps,
    at_us: u64,
}

/// Marks most of a probe has (room reserved before it runs, so recording
/// one allocates nothing).
const PROBE_MARKS: usize = 16;
/// The running restart probe's marks ([`restart_probe`], [`mark`]).
static PROBE: Mutex<Option<Vec<Mark>>> = Mutex::new(None);

/// Records the heaps after a step of a restart, when a probe runs.
fn mark(label: &'static str) {
    let mut probe = PROBE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(marks) = probe.as_mut().filter(|m| m.len() < m.capacity()) {
        marks.push(Mark { label, heaps: Heaps::now(), at_us: now_us() });
    }
}

/// A probe runs: the NCP thread adds its steps ([`stack::run`]).
fn probing() -> bool {
    PROBE.lock().unwrap_or_else(|p| p.into_inner()).is_some()
}

/// The console's `ncp restart [n]`: `n` in-process restarts one after the
/// other, each waited for (a new session, then the hub's resume on it),
/// timed, with the heaps before and after (a teardown that leaked would
/// show). The on-target test of the restart loop (docs/esp32-s31.md,
/// hardware gates). The timings go into room reserved before the first
/// heap reading and the report is written after the last, so the test's
/// own output is not counted as a leak (the first version's growing report
/// was: about 70 B of PSRAM per restart).
pub fn restart_test(n: u32) -> String {
    let mut times: Vec<(u32, u64, u64)> = Vec::with_capacity(n as usize);
    let mut failure = None;
    let start = Heaps::now();
    for _ in 0..n {
        let (before, resumes, t0) = (sessions(), hub_resumes(), now_us());
        let waited =
            reset("console `ncp restart`").map_err(|e| e.to_string()).and_then(|()| wait_restart(before, resumes, t0));
        match waited {
            Ok((ncp, hub)) => times.push((sessions(), ncp, hub)),
            Err(e) => {
                failure = Some(e);
                break;
            }
        }
    }
    let end = Heaps::now();
    let mut s = String::new();
    for (i, (session, ncp, hub)) in times.iter().enumerate() {
        s += &format!("restart {}: session {session} serving after {ncp} ms, hub resumed after {hub} ms\r\n", i + 1);
    }
    if let Some(e) = failure {
        s += &format!("restart {}: {e}\r\n", times.len() + 1);
    }
    s += &format!(
        "heaps: internal {} -> {} B (block {} -> {}), PSRAM {} -> {} B (block {} -> {}); over the {}: {}\r\nradio: {}\r\n",
        start.internal,
        end.internal,
        start.internal_block,
        end.internal_block,
        start.psram,
        end.psram,
        start.psram_block,
        end.psram_block,
        times.len(),
        end.delta(&start),
        summary()
    );
    s
}

/// The console's `ncp restart-probe [n]`: `n` restarts (default 2; the
/// first may include one-time allocations), each with the heaps after every
/// step, so a leak can be localised on the board:
///
/// 1. the hook's `Break` (the loop stopped, the session future done);
/// 2. `compose_scoped`'s teardown (port, app with its stores, GP store,
///    security journal, device with the MAC and the `IdfRadioPhy`:
///    `esp_ieee802154_disable`, callbacks unregistered; profile);
/// 3. an extra `IdfRadioPhy::new` (`esp_ieee802154_enable`: interrupt,
///    PHY, baseband; the AES KATs; the RNG test) and
/// 4. its drop, both isolated from the composition;
/// 5. the session's `IdfRadioPhy::new`;
/// 6. the composition (profile, device and MAC, journals, app, port);
/// 7. the new dispatcher (`new_ncp`), the session serving;
/// 8. the hub's ZRHP host resumed on the new session (driver, pipe,
///    session state).
///
/// Each line is what that step took (negative: gave back) from internal
/// RAM and PSRAM, and its largest free blocks; the total is the sum. Steps
/// on other threads (the hub's) overlap 1–7.
pub fn restart_probe(n: u32) -> String {
    let mut s = String::new();
    for run in 1..=n {
        {
            let mut probe = PROBE.lock().unwrap_or_else(|p| p.into_inner());
            let mut marks = Vec::with_capacity(PROBE_MARKS);
            marks.push(Mark { label: "before the reset", heaps: Heaps::now(), at_us: now_us() });
            *probe = Some(marks);
        }
        let (before, resumes, t0) = (sessions(), hub_resumes(), now_us());
        let waited = reset("console `ncp restart-probe`")
            .map_err(|e| e.to_string())
            .and_then(|()| wait_restart(before, resumes, t0));
        if waited.is_ok() {
            mark("hub ZRHP host resumed on the new session (driver, pipe, session state)");
        }
        let marks = PROBE.lock().unwrap_or_else(|p| p.into_inner()).take().unwrap_or_default();
        s += &format!("probe {run}:\r\n");
        for pair in marks.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            s += &format!("  {:>6} ms  {}: {}\r\n", (b.at_us - a.at_us) / 1000, b.label, b.heaps.delta(&a.heaps));
        }
        if let (Some(first), Some(last)) = (marks.first(), marks.last()) {
            s += &format!("  total: {}\r\n", last.heaps.delta(&first.heaps));
        }
        if let Err(e) = waited {
            s += &format!("  stopped: {e}\r\n");
            break;
        }
    }
    s
}

/// The next composition hangs ([`hang_test`]).
static HANG_NEXT: AtomicBool = AtomicBool::new(false);

/// Whether the session being started must hang ([`hang_test`]; once).
fn take_hang() -> bool {
    HANG_NEXT.swap(false, Relaxed)
}

/// The console's `ncp hang-test`: the on-target test of the reset guard
/// with a composition that hangs (hub-ncp `inproc`'s host tests model it).
///
/// 1. The next composition is set to hang (the NCP thread parks before its
///    radio starts).
/// 2. The hub sends a host `SYS_RESET` (`reset_ncp(false)`): the session
///    ends (the guard is armed at its `Break`), the next one hangs.
/// 3. The hub's reset line ([`reset`], what its NCP watchdog uses) is
///    called between sessions: it must be accepted, not refused.
///
/// The chip then restarts about [`RESET_TIMEOUT`] after the `Break` ("no
/// new NCP session within …"), and the network resumes after the boot.
pub fn hang_test() -> String {
    let Some(hub) = HUB.get() else {
        return "error: the hub's ZRHP host is not running\r\n".into();
    };
    if !matches!(phase().0, Phase::Running) {
        return format!("error: the NCP is not serving ({})\r\n", summary());
    }
    let before = sessions();
    HANG_NEXT.store(true, Relaxed);
    let t0 = now_us();
    let mut s = match hub.reset_ncp(false) {
        Ok(()) => format!("SYS_RESET: answered after {} ms\r\n", (now_us() - t0) / 1000),
        // The session may end before the response is read.
        Err(e) => format!("SYS_RESET: {e} (after {} ms)\r\n", (now_us() - t0) / 1000),
    };
    while !matches!(phase().0, Phase::Starting) && now_us() - t0 < 2_000_000 {
        std::thread::sleep(Duration::from_millis(5));
    }
    let (phase, now) = phase();
    s += &format!(
        "session {before} ended: {:?} after {} ms; guard armed: {}\r\n",
        phase,
        (now_us() - t0) / 1000,
        WATCH.lock().unwrap_or_else(|p| p.into_inner()).armed()
    );
    s += &match reset("console `ncp hang-test`: the hub's reset line") {
        Ok(()) => "reset line between sessions: accepted (watching the composition)\r\n".into(),
        Err(e) => format!("reset line between sessions: REFUSED: {e}\r\n"),
    };
    s += &format!(
        "sessions {now}; the composition hangs: the chip restarts {} s after the session's end\r\n",
        RESET_TIMEOUT.as_secs()
    );
    s
}
