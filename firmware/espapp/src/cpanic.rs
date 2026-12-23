//! The crash recorder: the last ESP-IDF panic (exception, watchdog,
//! abort), the last Rust panic message and failed heap allocations, in
//! RTC memory, and how this boot's reset came about.
//!
//! `esp_panic_handler` is wrapped (`--wrap`, the firmwares' build.rs): the
//! wrapper stores the crashed boot (its boot count and ID, uptime and wall
//! time), the firmware (`esp_app_desc_t` version and ELF SHA-256, the git
//! commit), the exception, the PC, A0 (the caller), SP, EXCCAUSE/EXCVADDR,
//! the core, the task, the reason or abort/assert text and a backtrace (the
//! stack walk of ESP-IDF's panic output), then runs ESP-IDF's handler
//! (print, core dump, reboot). A fault in the stack walk re-enters the
//! handler with the record already whole.
//!
//! [`init`] (once, first thing at boot) reads what the previous boot left
//! and classifies this boot's reset ([`reset_kind`]): only a boot whose
//! panic handler ran (its record is the previous boot's) or an
//! `ESP_RST_PANIC` counts as a crash ([`crashed_last_boot`]); a watchdog
//! reset without one is a debugger, a flash tool or a reset line, as are
//! the external resets; brownouts are their own kind. With the application
//! ([`take_report`]) a crash becomes a `hub_app::crash::Report` with the
//! log lines kept across the reset (`logs`) and the core dump it wrote
//! (`coredump`, the S3's `coredump` partition).
//!
//! The Rust panic hook keeps the message (Rust panics abort, so ESP-IDF
//! only sees `abort()`); the failed-allocation callback counts failed heap
//! allocations (an `abort()` from Rust's allocation error handler leaves
//! no panic message).

use core::ffi::{c_char, c_void};
use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;

use esp_idf_svc::sys;

#[repr(C)]
struct PanicInfo {
    core: i32,
    exception: u32,
    reason: *const c_char,
    description: *const c_char,
    details: *const c_void,
    state: *const c_void,
    addr: *const c_void,
    frame: *const u32,
    pseudo_excause: bool,
}

#[repr(C)]
#[cfg_attr(target_arch = "riscv32", allow(dead_code))] struct CacheErr {
    err_str: *const c_char,
    vaddr: u32,
    size: u32,
}

unsafe extern "C" {
    fn __real_esp_panic_handler(info: *mut PanicInfo);
    #[cfg_attr(target_arch = "riscv32", allow(dead_code))] fn esp_cache_err_get_panic_info(err: *mut CacheErr);
    static g_panic_abort: bool;
    static g_panic_abort_details: *const c_char;
}

/// The git commit the image was built from (`-dirty`: with uncommitted
/// changes; empty outside a git tree).
pub const COMMIT: &str = env!("ZRH_GIT_COMMIT");
/// Built by the release workflow (`ZRH_RELEASE=1`): the release publishes
/// its ELF.
pub const RELEASE: bool = cfg!(zrh_release);

const MAGIC: u32 = u32::from_le_bytes(*b"CPN7");
const BOOTS_MAGIC: u32 = u32::from_le_bytes(*b"BTC2");
/// Frames kept: a Rust panic's abort takes about 12 of them (abort, the
/// panic machinery, the failed `unwrap`) before the code that panicked.
const BACKTRACE: usize = 32;

/// Boots since the RTC memory was last cleared (power-on): magic, count,
/// this boot's ID.
#[unsafe(link_section = ".rtc_noinit")]
static mut BOOTS: [u32; 3] = [0; 3];

#[repr(C)]
#[derive(Clone, Copy)]
struct Record {
    magic: u32,
    boot: u32,
    boot_id: u32,
    uptime_s: u32,
    /// Unix time, 0: the clock was not set.
    wall: u32,
    /// The application keeps it in its store ([`report_stored`]).
    stored: u32,
    core: u32,
    exception: u32,
    pc: u32,
    a0: u32,
    a1: u32,
    exccause: u32,
    excvaddr: u32,
    cache_vaddr: u32,
    cache_size: u32,
    depth: u32,
    corrupted: u32,
    release: u32,
    backtrace: [u32; BACKTRACE],
    elf_sha256: [u8; 32],
    version: [u8; 32],
    commit: [u8; 48],
    task: [u8; 16],
    text: [u8; 160],
}

const EMPTY: Record = Record {
    magic: 0,
    boot: 0,
    boot_id: 0,
    uptime_s: 0,
    wall: 0,
    stored: 0,
    core: 0,
    exception: 0,
    pc: 0,
    a0: 0,
    a1: 0,
    exccause: 0,
    excvaddr: 0,
    cache_vaddr: 0,
    cache_size: 0,
    depth: 0,
    corrupted: 0,
    release: 0,
    backtrace: [0; BACKTRACE],
    elf_sha256: [0; 32],
    version: [0; 32],
    commit: [0; 48],
    task: [0; 16],
    text: [0; 160],
};

#[unsafe(link_section = ".rtc_noinit")]
static mut RECORD: Record = EMPTY;

/// Unix time at uptime 0 once the clock is known (0: not yet); the panic
/// record's wall time.
static WALL_AT_BOOT: AtomicU32 = AtomicU32::new(0);

/// The wall clock is known: `unix_s` now.
pub fn note_wall(unix_s: i64) {
    let up = unsafe { sys::esp_timer_get_time() } / 1_000_000;
    WALL_AT_BOOT.store(u32::try_from(unix_s - up).unwrap_or(0), Ordering::Relaxed);
}

fn copy_c(dst: &mut [u8], src: *const c_char) {
    dst.fill(0);
    if src.is_null() {
        return;
    }
    let n = dst.len() - 1;
    for (i, d) in dst.iter_mut().take(n).enumerate() {
        // SAFETY: a NUL-terminated string from the panic path; read up to the buffer.
        let b = unsafe { *src.add(i) } as u8;
        if b == 0 {
            break;
        }
        *d = b;
    }
}

fn copy_str(dst: &mut [u8], src: &str) {
    dst.fill(0);
    let n = src.len().min(dst.len() - 1);
    dst[..n].copy_from_slice(&src.as_bytes()[..n]);
}

/// A return address as ESP-IDF's backtrace prints it (`esp_cpu_process_stack_pc`):
/// the window bits replaced by the code region's, minus 3 (the call).
#[cfg(not(target_arch = "riscv32"))] fn stack_pc(pc: u32) -> u32 {
    let pc = if pc & 0x8000_0000 != 0 { (pc & 0x3fff_ffff) | 0x4000_0000 } else { pc };
    pc.wrapping_sub(3)
}

/// A stack pointer the walk may read below (`esp_stack_ptr_is_sane`).
#[cfg(not(target_arch = "riscv32"))] fn sane_sp(sp: u32) -> bool {
    sp & 0xF == 0 && ((sys::SOC_DRAM_LOW..sys::SOC_DRAM_HIGH).contains(&sp) || (sys::SOC_EXTRAM_DATA_LOW..sys::SOC_EXTRAM_DATA_HIGH).contains(&sp))
}

/// Set by the first panic of a boot (`.bss`, cleared at every boot): a
/// fault inside the handler itself (core dump, backtrace) re-enters it and
/// must not replace the original record.
static RECORDED: AtomicBool = AtomicBool::new(false);

/// Runs in the panic handler (cache already re-enabled, other core stalled).
#[unsafe(no_mangle)]
unsafe extern "C" fn __wrap_esp_panic_handler(info: *mut PanicInfo) {
    if RECORDED.swap(true, Ordering::Relaxed) {
        // SAFETY: ESP-IDF's handler with its own info.
        unsafe { __real_esp_panic_handler(info) };
        return;
    }
    // SAFETY: ESP-IDF's panic info; RECORD is only read at the next boot.
    unsafe {
        let r = &mut *(&raw mut RECORD);
        // A record cut short by a fault in here fails the magic check.
        r.magic = 0;
        let i = &*info;
        let f = i.frame;
        let word = |n: usize| if f.is_null() { 0 } else { *f.add(n) };
        let boots = *(&raw const BOOTS);
        let counted = boots[0] == BOOTS_MAGIC;
        r.boot = if counted { boots[1] } else { 0 };
        r.boot_id = if counted { boots[2] } else { 0 };
        let up_s = (sys::esp_timer_get_time() / 1_000_000) as u32;
        r.uptime_s = up_s;
        let wall = WALL_AT_BOOT.load(Ordering::Relaxed);
        r.wall = if wall == 0 { 0 } else { wall.wrapping_add(up_s) };
        r.core = i.core as u32;
        r.exception = if g_panic_abort { 3 } else { i.exception };
        // XtExcFrame: exit, pc, ps, a0, a1, …, sar (19), exccause (20), excvaddr (21).
        #[cfg(not(target_arch = "riscv32"))] { r.pc = word(1); r.a0 = word(3); }
        #[cfg(not(target_arch = "riscv32"))] { r.a1 = word(4); r.exccause = word(20); }
        #[cfg(not(target_arch = "riscv32"))] { r.excvaddr = word(21); }
        // RvExcFrame (RISC-V, the ESP32-S31): `rv_frame` at the end of the file.
        #[cfg(target_arch = "riscv32")] rv_frame(r, &word);
        // No task yet early in start-up: pcTaskGetName(NULL) would assert.
        let task = sys::xTaskGetCurrentTaskHandle();
        let name = if task.is_null() { c"-".as_ptr() } else { sys::pcTaskGetName(task) };
        copy_c(&mut r.task, name);
        #[cfg_attr(target_arch = "riscv32", allow(unused_mut))] let mut text = if g_panic_abort && !g_panic_abort_details.is_null() { g_panic_abort_details } else { i.reason };
        (r.cache_vaddr, r.cache_size) = (0, 0);
        // EXCCAUSE 7 with the pseudo cause: the cache error interrupt (Xtensa; RISC-V: ESP-IDF's reason).
        #[cfg(not(target_arch = "riscv32"))] if i.pseudo_excause && r.exccause == 7 {
            let mut e = CacheErr { err_str: core::ptr::null(), vaddr: 0, size: 0 };
            esp_cache_err_get_panic_info(&mut e);
            text = if e.err_str.is_null() { c"Cache disabled but cached memory region accessed".as_ptr() } else { e.err_str };
            (r.cache_vaddr, r.cache_size) = (e.vaddr, e.size);
        }
        copy_c(&mut r.text, text);
        let d = &*sys::esp_app_get_description();
        r.elf_sha256 = d.app_elf_sha256;
        copy_c(&mut r.version, d.version.as_ptr());
        copy_str(&mut r.commit, COMMIT);
        r.release = u32::from(RELEASE);
        r.stored = 0;
        (r.depth, r.corrupted) = (0, 0);
        r.magic = MAGIC;
        if !f.is_null() {
            backtrace(r, f);
        }
        __real_esp_panic_handler(info);
    }
}

/// ESP-IDF's backtrace (`esp_backtrace_print_from_frame`) into the record.
#[cfg(not(target_arch = "riscv32"))] unsafe fn backtrace(r: &mut Record, frame: *const u32) {
    let mut f = sys::esp_backtrace_frame_t { pc: r.pc, sp: r.a1, next_pc: r.a0, exc_frame: frame.cast() };
    r.backtrace[0] = stack_pc(f.pc);
    r.depth = 1;
    let mut ok = sane_sp(f.sp);
    while ok && (r.depth as usize) < BACKTRACE && f.next_pc != 0 {
        // SAFETY: reads the base save area below a sane SP (ESP-IDF's walk).
        ok = unsafe { sys::esp_backtrace_get_next_frame(&mut f) };
        r.backtrace[r.depth as usize] = stack_pc(f.pc);
        r.depth += 1;
    }
    r.corrupted = u32::from(!ok);
}

fn text(b: &[u8]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..n]).into_owned()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The last Rust panic message, kept in RTC memory across the panic reset:
/// magic, the boot (count), length, text.
#[unsafe(link_section = ".rtc_noinit")]
static mut PANIC_MSG: [u8; 300] = [0; 300];
const PANIC_MAGIC: &[u8; 4] = b"PNC2";

/// What [`init`] found.
struct Boot {
    /// `esp_reset_reason()`.
    reason: u32,
    /// [`reset_kind`].
    kind: &'static str,
    /// The previous boot's panic record (on the heap: PSRAM where there is).
    record: Option<Box<Record>>,
    /// The previous boot's Rust panic message.
    panic: Option<String>,
    /// The previous boot's failed allocations (as `ALLOC_FAIL`).
    alloc: [u32; 5],
}

static BOOT: OnceLock<Boot> = OnceLock::new();

/// Reads what the previous boot left, counts this boot (and gives it an
/// ID), classifies the reset, then records this boot's Rust panics and
/// failed allocations. Call once, first thing at boot.
pub fn init() {
    // SAFETY: start-up, before any other thread or panic of this boot.
    let (boots, rec, msg) = unsafe { (*(&raw const BOOTS), *(&raw const RECORD), &mut *(&raw mut PANIC_MSG)) };
    let prev = if boots[0] == BOOTS_MAGIC { Some((boots[1], boots[2])) } else { None };
    let mut b = [0u8; 4];
    crate::fill_random(&mut b);
    let (count, id) = match prev {
        Some((n, id)) => (n.wrapping_add(1), id.rotate_left(13)),
        None => (0, 0),
    };
    // Without the radio the RNG may repeat after a reset: mixed with the count and the last ID.
    let id = u32::from_le_bytes(b) ^ id ^ count.wrapping_mul(0x9E37_79B9) ^ unsafe { sys::esp_timer_get_time() } as u32;
    unsafe { (&raw mut BOOTS).write([BOOTS_MAGIC, count, id]) };
    let fresh = |boot: u32| prev.is_some() && count.wrapping_sub(boot) == 1;
    let record = (rec.magic == MAGIC && fresh(rec.boot)).then(|| Box::new(rec));
    let panic = (&msg[..4] == PANIC_MAGIC && fresh(u32::from_le_bytes(msg[4..8].try_into().unwrap()))).then(|| {
        let n = (u16::from_le_bytes([msg[8], msg[9]]) as usize).min(msg.len() - 10);
        String::from_utf8_lossy(&msg[10..10 + n]).into_owned()
    });
    // The message stays: a boot that does not start the application (a crash
    // loop on its way to the updater) leaves it for `take_report`.
    let reason = unsafe { sys::esp_reset_reason() };
    let kind = classify(reason, record.is_some());
    let alloc = unsafe { (&raw const ALLOC_FAIL).read() };
    let _ = BOOT.set(Boot { reason, kind, record, panic, alloc: if alloc[0] == ALLOC_MAGIC { alloc } else { [0; 5] } });
    record_panics();
    record_alloc_failures();
    // Whether the core dump in flash is new: the previous boot's crash wrote it.
    #[cfg(feature = "app")]
    crate::coredump::note_boot();
}

fn classify(reason: u32, recorded: bool) -> &'static str {
    match reason {
        sys::esp_reset_reason_t_ESP_RST_PANIC => "panic",
        sys::esp_reset_reason_t_ESP_RST_INT_WDT if recorded => "interrupt_watchdog",
        sys::esp_reset_reason_t_ESP_RST_TASK_WDT if recorded => "task_watchdog",
        sys::esp_reset_reason_t_ESP_RST_WDT if recorded => "watchdog",
        // A watchdog reset the panic handler never saw: a debugger (JTAG),
        // a flash tool or the bootloader's watchdog, not this firmware.
        sys::esp_reset_reason_t_ESP_RST_INT_WDT
        | sys::esp_reset_reason_t_ESP_RST_TASK_WDT
        | sys::esp_reset_reason_t_ESP_RST_WDT
        | sys::esp_reset_reason_t_ESP_RST_EXT
        | sys::esp_reset_reason_t_ESP_RST_JTAG
        | sys::esp_reset_reason_t_ESP_RST_USB
        | sys::esp_reset_reason_t_ESP_RST_SDIO => "external",
        sys::esp_reset_reason_t_ESP_RST_BROWNOUT | sys::esp_reset_reason_t_ESP_RST_PWR_GLITCH => "brownout",
        sys::esp_reset_reason_t_ESP_RST_SW => "software",
        sys::esp_reset_reason_t_ESP_RST_POWERON => "power_on",
        sys::esp_reset_reason_t_ESP_RST_DEEPSLEEP => "deep_sleep",
        _ => "other",
    }
}

/// How this boot's reset came about: `panic`, `interrupt_watchdog`,
/// `task_watchdog`, `watchdog` (crashes: the panic handler ran),
/// `external` (reset line, debugger, flash tool, also a watchdog reset
/// without a panic record), `brownout`, `software`, `power_on`,
/// `deep_sleep`, `other`.
pub fn reset_kind() -> &'static str {
    BOOT.get().map_or("other", |b| b.kind)
}

/// The previous boot crashed (see [`reset_kind`]): the crash guards count
/// only these.
pub fn crashed_last_boot() -> bool {
    matches!(reset_kind(), "panic" | "interrupt_watchdog" | "task_watchdog" | "watchdog")
}

/// The boot line's level: Warn after a crash, a brownout or an unknown
/// reset (kept in the crash report's log of a `log-warn` image too), Info
/// after a power-on, a software restart or an external reset.
pub fn boot_log_level() -> log::Level {
    if crashed_last_boot() || matches!(reset_kind(), "brownout" | "other") { log::Level::Warn } else { log::Level::Info }
}

/// This boot's ID (`hub/system` `boot_id`).
pub fn boot_id() -> u32 {
    // SAFETY: written once by `init`.
    unsafe { (*(&raw const BOOTS))[2] }
}

/// The running firmware: `esp_app_desc_t` version and ELF SHA-256, the
/// commit.
pub fn firmware() -> (String, String, String) {
    let d = unsafe { &*sys::esp_app_get_description() };
    (text(&d.version.map(|c| c as u8)), COMMIT.to_string(), hex(&d.app_elf_sha256))
}

const KINDS: [&str; 5] = ["debug", "interrupt watchdog", "task watchdog", "abort", "fault"];

/// The last recorded panic and how many boots ago it happened (console).
pub fn last() -> Option<String> {
    // SAFETY: plain reads of RTC memory written only by the panic handler.
    let (r, now) = unsafe { (*(&raw const RECORD), (*(&raw const BOOTS))[1]) };
    if r.magic != MAGIC {
        return None;
    }
    let kind = KINDS.get(r.exception as usize).copied().unwrap_or("?");
    let core = if r.core < 2 { r.core.to_string() } else { "-".into() };
    let bt: String = r.backtrace[..(r.depth as usize).min(BACKTRACE)].iter().map(|p| format!(" 0x{p:08x}")).collect();
    Some(format!(
        "{} boot(s) ago: {} core {core} {kind} \"{}\" task {} PC 0x{:08x} A0 0x{:08x} SP 0x{:08x} EXCCAUSE {} EXCVADDR 0x{:08x}{} backtrace{bt}{}",
        now.wrapping_sub(r.boot),
        text(&r.version),
        text(&r.text),
        text(&r.task),
        r.pc,
        r.a0,
        r.a1,
        r.exccause,
        r.excvaddr,
        if r.cache_vaddr != 0 || r.cache_size != 0 { format!(" cache address 0x{:08x} size {}", r.cache_vaddr, r.cache_size) } else { String::new() },
        if r.corrupted != 0 { " (corrupted)" } else { "" }
    ))
}

/// Records the message of a Rust panic (with its thread) and prints it on
/// the console, without the heap: a panic of an empty heap (0.5.0 HIL on
/// the Dongle Max: a FreeRTOS semaphore of 92 B for a std `Mutex`) must
/// not panic again in here. std's default hook is not called: it takes
/// std's backtrace lock, a `Mutex` created at its first use (a semaphore
/// from internal RAM); there it failed too and panicked inside the hook,
/// so std aborted at once: the message kept was the first panic's, the
/// record's backtrace the second's (16 frames of panic code).
/// The thread's name is its task's (`hub_coord::thread` names both):
/// `thread::current()` creates a handle for a thread std did not start.
fn record_panics() {
    std::panic::set_hook(Box::new(|info| {
        let mut task = [0u8; 16];
        // No task yet early in start-up: pcTaskGetName(NULL) would assert.
        if !unsafe { sys::xTaskGetCurrentTaskHandle() }.is_null() {
            copy_c(&mut task, unsafe { sys::pcTaskGetName(core::ptr::null_mut()) });
        }
        let name = core::str::from_utf8(&task[..task.iter().position(|&c| c == 0).unwrap_or(task.len())]).unwrap_or("?");
        let p = &raw mut PANIC_MSG;
        // SAFETY: written once by the panicking thread right before the reset.
        let buf = unsafe { &mut *p };
        let mut w = Fixed { buf: &mut buf[10..], len: 0 };
        let _ = write!(w, "thread '{name}' {info}");
        let n = w.len;
        buf[4..8].copy_from_slice(&unsafe { (*(&raw const BOOTS))[1] }.to_le_bytes());
        buf[8..10].copy_from_slice(&(n as u16).to_le_bytes());
        buf[..4].copy_from_slice(PANIC_MAGIC);
        // As std prints it (the console's lock exists since its first line).
        unsafe {
            sys::write(2, buf[10..].as_ptr().cast(), n);
            sys::write(2, c"\n".as_ptr().cast(), 1);
        }
    }));
}

/// A `fmt::Write` into a fixed buffer: what fits (whole characters), the
/// rest dropped.
struct Fixed<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl core::fmt::Write for Fixed<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let mut n = s.len().min(self.buf.len() - self.len);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// The previous boot's Rust panic message (with its thread).
pub fn last_panic() -> Option<String> {
    BOOT.get()?.panic.clone()
}

/// Failed heap allocations (also ones the caller survives) in RTC memory:
/// magic, count, last size, last caps, time (ms) of the last one.
#[unsafe(link_section = ".rtc_noinit")]
static mut ALLOC_FAIL: [u32; 5] = [0; 5];
const ALLOC_MAGIC: u32 = 0x414C_4331;

unsafe extern "C" fn alloc_failed(size: usize, caps: u32, _function: *const c_char) {
    // A block the IRAM heap could not take goes to DRAM (`crate::iram`).
    #[cfg(esp_idf_esp32_iram_as_8bit_accessible_memory)]
    if caps & sys::MALLOC_CAP_IRAM_8BIT != 0 {
        return;
    }
    // SAFETY: plain word stores; a lost update between threads only miscounts.
    let a = unsafe { &mut *(&raw mut ALLOC_FAIL) };
    a[1] = a[1].wrapping_add(1);
    a[2] = size as u32;
    a[3] = caps;
    a[4] = (unsafe { sys::esp_timer_get_time() } / 1000) as u32;
}

/// Counts this boot's failures (the previous boot's are in [`init`]'s).
fn record_alloc_failures() {
    unsafe {
        (&raw mut ALLOC_FAIL).write([ALLOC_MAGIC, 0, 0, 0, 0]);
        sys::heap_caps_register_failed_alloc_callback(Some(alloc_failed));
    }
}

/// Failed allocations of the previous boot and of this one (console lines).
pub fn alloc_failures() -> String {
    let line = |what: &str, a: [u32; 5]| {
        if a[1] == 0 {
            String::new()
        } else {
            format!("{what}: {} failed allocations, last {} bytes (caps 0x{:x}) at t={}ms\r\n", a[1], a[2], a[3], a[4])
        }
    };
    let now = unsafe { (&raw const ALLOC_FAIL).read_volatile() };
    line("previous boot", BOOT.get().map_or([0; 5], |b| b.alloc)) + &line("this boot", now)
}

/// `hub/system` `crash`: `crashed` (the previous boot crashed),
/// `reset` ([`reset_kind`]), `reset_reason` (`esp_reset_reason()`),
/// `panic` (the previous boot's Rust panic message), `exception` (the last
/// ESP-IDF panic record, [`last`]).
#[cfg(feature = "app")]
pub fn system_json() -> serde_json::Value {
    hub_devices::json!({
        "crashed": crashed_last_boot(),
        "reset": reset_kind(),
        "reset_reason": BOOT.get().map(|b| b.reason),
        "panic": last_panic(),
        "exception": last(),
    })
}

/// The running firmware for the application (`Platform::firmware`).
#[cfg(feature = "app")]
pub fn firmware_id() -> hub_app::crash::Firmware {
    let (version, commit, elf_sha256) = firmware();
    hub_app::crash::Firmware { version, commit, elf_sha256, release: RELEASE }
}

/// A crash no application has kept yet, though this boot's reset is no
/// crash: the updater ran in between and restarted by software into the
/// image it put back, or the crashed boots never came as far as the store.
#[cfg(feature = "app")]
fn unreported() -> Option<Record> {
    // SAFETY: plain reads of RTC memory written only by the panic handler and `report_stored`.
    let (r, boots) = unsafe { (*(&raw const RECORD), *(&raw const BOOTS)) };
    let known = r.magic == MAGIC && boots[0] == BOOTS_MAGIC && r.boot_id != 0 && (r.exception as usize) < KINDS.len();
    (known && r.stored == 0 && (1..=UNREPORTED_BOOTS).contains(&boots[1].wrapping_sub(r.boot))).then_some(r)
}

/// An [`unreported`] record is at most this many boots old (else RTC memory
/// that only looks like one).
#[cfg(feature = "app")]
const UNREPORTED_BOOTS: u32 = 1000;

/// The Rust panic message of boot `boot`.
#[cfg(feature = "app")]
fn panic_of(boot: u32) -> Option<String> {
    // SAFETY: as in `init`; the hook writes it only while this boot panics.
    let msg = unsafe { *(&raw const PANIC_MSG) };
    (&msg[..4] == PANIC_MAGIC && msg[4..8] == boot.to_le_bytes()).then(|| {
        let n = (u16::from_le_bytes([msg[8], msg[9]]) as usize).min(msg.len() - 10);
        String::from_utf8_lossy(&msg[10..10 + n]).into_owned()
    })
}

/// The application keeps the report of [`take_report`] (`Platform::crash_stored`).
#[cfg(feature = "app")]
pub fn report_stored() {
    // SAFETY: an aligned word of RTC memory; the panic handler writes it only when this boot ends.
    unsafe { (&raw mut RECORD.stored).write_volatile(1) };
}

/// The last crash as a report for the application, once
/// (`Platform::take_crash`): the previous boot's, or an older one that is
/// [`unreported`]. Only the first counts for the crash guards
/// ([`crashed_last_boot`]).
#[cfg(feature = "app")]
pub fn take_report() -> Option<hub_app::crash::Report> {
    use hub_app::crash::{AllocFailures, Firmware, Report};
    static TAKEN: AtomicBool = AtomicBool::new(false);
    // Taken also without a crash: the previous boot's lines stay in RAM no longer.
    let log = crate::logs::take_previous();
    let b = BOOT.get()?;
    if TAKEN.swap(true, Ordering::Relaxed) {
        return None;
    }
    let crashed = crashed_last_boot();
    let record = if crashed { b.record.as_deref().copied() } else { Some(unreported()?) };
    // What the previous boot left belongs to the crash only if that boot crashed.
    let previous = crashed || b.record.is_some();
    let mut rep = Report {
        reset: if crashed { b.kind } else { hub_app::crash::reset_of(record.map_or("", |r| KINDS[r.exception as usize])) }.into(),
        panic: if previous { b.panic.clone() } else { record.and_then(|r| panic_of(r.boot)) },
        alloc_failures: (previous && b.alloc[1] > 0)
            .then(|| AllocFailures { count: b.alloc[1], last_size: b.alloc[2], last_caps: b.alloc[3], last_ms: b.alloc[4] }),
        coredump: crate::coredump::of_last_crash().filter(|_| previous),
        log: if previous { log } else { Vec::new() },
        ..Report::default()
    };
    // ESP_RST_PANIC without a record: its reset kind (and core dump) only.
    if let Some(r) = &record {
        let (_, _, running_sha) = firmware();
        let sha = hex(&r.elf_sha256);
        // A record of this image whose commit was not set: the running one's.
        let commit = if text(&r.commit).is_empty() && sha == running_sha { COMMIT.into() } else { text(&r.commit) };
        rep.firmware = Firmware { version: text(&r.version), commit, elf_sha256: sha, release: r.release != 0 };
        rep.kind = KINDS.get(r.exception as usize).copied().unwrap_or("?").into();
        rep.reason = text(&r.text);
        if r.cache_vaddr != 0 || r.cache_size != 0 {
            rep.reason += &format!(" (cache address 0x{:08x} size {})", r.cache_vaddr, r.cache_size);
        }
        rep.boot_id = (r.boot_id != 0).then(|| format!("{:08x}", r.boot_id));
        rep.uptime_s = Some(u64::from(r.uptime_s));
        rep.time = (r.wall != 0).then_some(i64::from(r.wall));
        rep.core = (r.core < 2).then_some(r.core as u8);
        rep.task = text(&r.task);
        (rep.pc, rep.a0, rep.sp, rep.exccause, rep.excvaddr) = (r.pc, r.a0, r.a1, r.exccause, r.excvaddr);
        rep.backtrace = r.backtrace[..(r.depth as usize).min(BACKTRACE)].to_vec();
        rep.backtrace_corrupted = r.corrupted != 0;
    }
    Some(rep)
}

// RISC-V (the ESP32-S31), at the end of the file: the Xtensa images' panic
// locations keep their line numbers.

/// The registers of an RvExcFrame: mepc (0), ra (1), sp (2), …, mcause
/// (34), mtval (35); RA stands for A0 (the caller), mcause and mtval for
/// EXCCAUSE and EXCVADDR.
#[cfg(target_arch = "riscv32")]
fn rv_frame(r: &mut Record, word: &dyn Fn(usize) -> u32) {
    r.pc = word(0);
    r.a0 = word(1);
    r.a1 = word(2);
    r.exccause = word(34);
    r.excvaddr = word(35);
}

/// No stack walk on RISC-V without ESP-IDF's eh_frame unwinder: the PC and
/// the return address.
#[cfg(target_arch = "riscv32")]
unsafe fn backtrace(r: &mut Record, _frame: *const u32) {
    r.backtrace[0] = r.pc;
    r.backtrace[1] = r.a0;
    (r.depth, r.corrupted) = (2, 0);
}
