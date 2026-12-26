//! `hub cpu [ms]`: CPU use per FreeRTOS task over a window (run-time
//! stats, `CONFIG_FREERTOS_GENERATE_RUN_TIME_STATS`), and FreeRTOS names
//! for the Rust threads, which are otherwise all `pthread` ([`task_name`]
//! for `hub_coord::thread`, [`named`] for whole subsystems).

use std::ffi::CStr;
use std::time::Duration;

use esp_idf_svc::sys;
use hub_vecmap::VecMap;

struct Task {
    name: String,
    prio: u32,
    runtime: u32,
    stack_free: u32,
}

fn sample() -> (VecMap<usize, Task>, u32) {
    let mut total = 0u32;
    let mut out = VecMap::new();
    unsafe {
        let n = sys::uxTaskGetNumberOfTasks() as usize;
        let mut tasks: Vec<sys::TaskStatus_t> = vec![core::mem::zeroed(); n + 4];
        let got =
            sys::uxTaskGetSystemState(tasks.as_mut_ptr(), tasks.len() as u32, &mut total) as usize;
        for t in &tasks[..got] {
            out.insert(
                t.xHandle as usize,
                Task {
                    name: CStr::from_ptr(t.pcTaskName).to_string_lossy().into_owned(),
                    prio: t.uxCurrentPriority,
                    runtime: t.ulRunTimeCounter,
                    stack_free: t.usStackHighWaterMark,
                },
            );
        }
    }
    (out, total)
}

/// Busiest tasks over `window`, in % of one core (two cores: 200 % total).
pub fn report(window: Duration) -> String {
    let (a, t0) = sample();
    std::thread::sleep(window);
    let (b, t1) = sample();
    let elapsed = t1.wrapping_sub(t0).max(1) as u64;
    let mut rows: Vec<(u64, &Task)> = b
        .iter()
        .map(|(h, t)| {
            (
                a.get(h).map_or(0, |p| t.runtime.wrapping_sub(p.runtime)) as u64,
                t,
            )
        })
        .collect();
    hub_vecmap::sort::sort_by(&mut rows, |x, y| x.0 > y.0);
    let mut s = format!(
        "cpu over {} ms (% of one core; IDLE0/IDLE1 = free):\r\n",
        window.as_millis()
    );
    for (d, t) in rows.iter().filter(|(d, _)| *d > 0) {
        // hundredths of a percent, rounded, in integers: no float formatter
        let c = (d.saturating_mul(20_000) / elapsed).div_ceil(2);
        s += &format!(
            "  {:<16} prio {:>2} {:>6} %  stack free {}\r\n",
            t.name,
            t.prio,
            format!("{}.{:02}", c / 100, c % 100),
            t.stack_free
        );
    }
    s
}

/// Every task's least free stack since it started (bytes), the least
/// first: `stacks` on the gateway console.
pub fn stacks() -> String {
    let (tasks, _) = sample();
    let mut rows: Vec<&Task> = tasks.values().collect();
    hub_vecmap::sort::sort_by(&mut rows, |x, y| x.stack_free < y.stack_free);
    let mut s = String::from("least free stack since the task started:\r\n");
    for t in rows {
        s += &format!("  {:<16} prio {:>2}  stack free {}\r\n", t.name, t.prio, t.stack_free);
    }
    s
}

/// Links no image without `firmware/components/thread_exit` (an ended thread
/// would keep about 190 bytes again).
#[used]
static THREAD_EXIT: unsafe extern "C" fn(sys::TaskHandle_t) = __wrap_pthread_internal_local_storage_destructor_callback;

unsafe extern "C" {
    fn __wrap_pthread_internal_local_storage_destructor_callback(task: sys::TaskHandle_t);
}

/// `hub_coord::thread`'s namer: the threads the caller spawns next get
/// `name` as their FreeRTOS task name (15 characters at most); the returned
/// function restores the caller's pthread configuration.
pub fn task_name(name: &str) -> Box<dyn FnOnce()> {
    // pthread_create copies the name into the task.
    let mut buf = Box::new([0u8; 16]);
    let n = name.len().min(buf.len() - 1);
    buf[..n].copy_from_slice(&name.as_bytes()[..n]);
    let prev = unsafe {
        let mut prev = sys::esp_pthread_get_default_config();
        // Without a configuration of its own (ESP_ERR_NOT_FOUND) the
        // thread gets the default one, not the zeroed `prev`.
        if sys::esp_pthread_get_cfg(&mut prev) != sys::ESP_OK {
            prev = sys::esp_pthread_get_default_config();
        }
        let mut cfg = prev;
        cfg.thread_name = buf.as_ptr().cast();
        sys::esp_pthread_set_cfg(&cfg);
        prev
    };
    Box::new(move || unsafe {
        sys::esp_pthread_set_cfg(&prev);
        drop(buf);
    })
}

/// Runs `f` so that the threads it spawns (and theirs) are named `name`.
pub fn named<R>(name: &'static CStr, f: impl FnOnce() -> R) -> R {
    unsafe {
        let mut cfg = sys::esp_pthread_get_default_config();
        cfg.thread_name = name.as_ptr();
        cfg.inherit_cfg = true;
        sys::esp_pthread_set_cfg(&cfg);
    }
    let r = f();
    unsafe {
        let cfg = sys::esp_pthread_get_default_config();
        sys::esp_pthread_set_cfg(&cfg);
    }
    r
}

/// Runs `f` so that the threads it spawns run as the caller does: on its
/// core (or any, when the caller is not pinned) and at its priority, not
/// at ESP-IDF's pthread defaults (any core, priority 5). For work moved
/// off a task that keeps its place (the gateway's hub start, off the
/// main task: core 0, priority 1).
pub fn like_caller<R>(f: impl FnOnce() -> R) -> R {
    let prev = unsafe {
        let mut prev = sys::esp_pthread_get_default_config();
        if sys::esp_pthread_get_cfg(&mut prev) != sys::ESP_OK {
            prev = sys::esp_pthread_get_default_config();
        }
        let mut cfg = prev;
        cfg.pin_to_core = sys::xTaskGetCoreID(core::ptr::null_mut()) as i32;
        cfg.prio = sys::uxTaskPriorityGet(core::ptr::null_mut()) as usize;
        cfg.inherit_cfg = false;
        sys::esp_pthread_set_cfg(&cfg);
        prev
    };
    let r = f();
    unsafe { sys::esp_pthread_set_cfg(&prev) };
    r
}

/// `hub bench`: thread hand-over latency of the hub's channels (round trips
/// between two threads), plain and with the timeouts the ZRHP driver uses.
pub fn bench() -> String {
    use hub_coord::mpsc::channel;
    use std::time::Instant;
    let mut s = String::new();
    for (label, timeout) in [
        ("recv", None),
        ("recv_timeout 200 ms", Some(Duration::from_millis(200))),
    ] {
        let (to_b, b_rx) = channel::<u32>();
        let (to_a, a_rx) = channel::<u32>();
        let peer = std::thread::Builder::new()
            .stack_size(4096)
            .spawn(move || {
                loop {
                    let v = match timeout {
                        None => b_rx.recv().ok(),
                        Some(t) => match b_rx.recv_timeout(t) {
                            Ok(v) => Some(v),
                            Err(hub_coord::mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(_) => None,
                        },
                    };
                    match v {
                        Some(v) if to_a.send(v).is_ok() => {}
                        _ => break,
                    }
                }
            })
            .expect("bench thread");
        let n = 200u32;
        let t = Instant::now();
        let mut worst = Duration::ZERO;
        for i in 0..n {
            let r = Instant::now();
            let _ = to_b.send(i);
            let _ = match timeout {
                None => a_rx.recv().ok(),
                Some(t) => a_rx.recv_timeout(t).ok(),
            };
            worst = worst.max(r.elapsed());
        }
        let mean = t.elapsed() / n;
        drop(to_b);
        let _ = peer.join();
        s += &format!("{label}: round trip mean {mean:?} worst {worst:?}\r\n");
    }
    s
}

#[cfg(all(esp_idf_spiram, not(target_arch = "riscv32")))]
unsafe extern "C" {
    /// ESP-IDF's plain S32C1I fetch-add (newlib; its `__atomic_*` functions
    /// use it for internal RAM only).
    fn __atomic_s32c1i_fetch_add_4(ptr: *mut u32, value: u32, memorder: i32) -> u32;
}

/// Runs `f` on its own thread pinned to `core`.
fn on_core(
    core: i32,
    f: impl FnOnce() + Send + 'static,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    unsafe {
        let mut cfg = sys::esp_pthread_get_default_config();
        cfg.pin_to_core = core;
        sys::esp_pthread_set_cfg(&cfg);
    }
    let h = std::thread::Builder::new().stack_size(3072).spawn(f);
    unsafe {
        let cfg = sys::esp_pthread_get_default_config();
        sys::esp_pthread_set_cfg(&cfg);
    }
    h
}

/// `hub atomics`: a thread on each core adds 1 to one word `N` times, with Rust's atomics
/// and with the bare S32C1I instruction, in PSRAM and in internal RAM. Lost updates mean the
/// add is not atomic between the cores (S32C1I on PSRAM; Rust atomics must stay exact, see
/// `alloc.rs`). An image without PSRAM support has internal RAM only, where Rust's atomics
/// are the S32C1I instruction itself; on RISC-V (the ESP32-S31) they are AMO instructions.
pub fn atomics() -> String {
    use core::sync::atomic::{AtomicU32, Ordering};
    const N: u32 = 100_000;
    let mut s = String::new();
    #[cfg(all(esp_idf_spiram, not(target_arch = "riscv32")))]
    let words = [
        ("Rust AtomicU32, PSRAM", sys::MALLOC_CAP_SPIRAM, false),
        ("Rust AtomicU32, internal", sys::MALLOC_CAP_INTERNAL, false),
        ("bare S32C1I, PSRAM", sys::MALLOC_CAP_SPIRAM, true),
        ("bare S32C1I, internal", sys::MALLOC_CAP_INTERNAL, true),
    ];
    #[cfg(esp_idf_esp32_iram_as_8bit_accessible_memory)]
    let words = [
        ("Rust AtomicU32, DRAM", sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT, false),
        ("Rust AtomicU32, IRAM", crate::iram::CAPS, false),
    ];
    #[cfg(all(not(esp_idf_spiram), not(esp_idf_esp32_iram_as_8bit_accessible_memory)))]
    let words = [("Rust AtomicU32 (S32C1I), internal", sys::MALLOC_CAP_INTERNAL, false)];
    #[cfg(all(esp_idf_spiram, target_arch = "riscv32"))] let words = RISCV_WORDS;
    for (label, caps, bare) in words {
        let word = unsafe { sys::heap_caps_calloc(1, 4, if cfg!(esp_idf_esp32_iram_as_8bit_accessible_memory) { caps } else { caps | sys::MALLOC_CAP_8BIT }) } as usize;
        if word == 0 {
            s += &format!("{label}: no memory\r\n");
            continue;
        }
        let t = std::time::Instant::now();
        let threads: Vec<_> = (0..2)
            .map(|core| {
                on_core(core, move || {
                    for i in 0..N {
                        if bare {
                            #[cfg(all(esp_idf_spiram, not(target_arch = "riscv32")))]
                            unsafe {
                                __atomic_s32c1i_fetch_add_4(word as *mut u32, 1, 0)
                            };
                        } else {
                            unsafe { &*(word as *const AtomicU32) }.fetch_add(1, Ordering::Relaxed);
                        }
                        // Lets the idle tasks run (task watchdog).
                        if i % 8192 == 8191 {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    }
                })
            })
            .collect();
        let mut ok = true;
        for th in threads {
            ok &= th.is_ok_and(|h| h.join().is_ok());
        }
        let got = unsafe { (word as *const u32).read_volatile() };
        unsafe { sys::heap_caps_free(word as *mut core::ffi::c_void) };
        if !ok {
            s += &format!("{label}: thread failed\r\n");
            continue;
        }
        s += &format!(
            "{label}: {got} of {}, {} lost, {:?}\r\n",
            2 * N,
            (2 * N).saturating_sub(got),
            t.elapsed()
        );
    }
    s
}

/// The words of [`atomics`] on RISC-V (the ESP32-S31): Rust's atomics (AMO
/// instructions), in PSRAM and in internal RAM. At the end of the file: the
/// Xtensa images' panic locations keep their line numbers.
#[cfg(all(esp_idf_spiram, target_arch = "riscv32"))]
const RISCV_WORDS: [(&str, u32, bool); 2] = [
    ("Rust AtomicU32 (AMO), PSRAM", sys::MALLOC_CAP_SPIRAM, false),
    ("Rust AtomicU32 (AMO), internal", sys::MALLOC_CAP_INTERNAL, false),
];
