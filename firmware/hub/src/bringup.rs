//! The ZBBridge-PR2's bring-up console commands (`pins`, `led test`), in
//! hub and bridge mode, to find what the stock firmware's registers did not
//! tell (they found the green LED on GPIO6 and the pinhole button on
//! GPIO0).
//!
//! - `pins` reads the GPIO input registers (`GPIO_IN`, `GPIO_IN1`) and each
//!   pad's IO_MUX word: read only, nothing driven or reconfigured. A `*`
//!   marks a level that changed since the previous `pins`, so `pins`, then
//!   `pins` again while the button is held, names the button's pin.
//! - `pins watch [s]` samples the levels every 5 ms for `s` seconds (10 by
//!   default) and lists each pin that changed: press the button meanwhile.
//!   It says at once that it runs, and keeps the console's breadcrumb fresh
//!   (`tbr_bridge::diag`: the supervisor restarts the S3 when the console
//!   loop stalls for 15 s).
//! - `pins ie` turns on the input buffer (IO_MUX `FUN_IE`, nothing else) of
//!   the unused pads that have it off, so `pins` can read them; it drives
//!   nothing either.
//! - `led test [gpio]` blinks the two LEDs, GPIO5 (blue) and GPIO6
//!   (green), one at a time for [`BLINK`], naming each on the console first;
//!   `CANDIDATES` holds the only pins it touches, each ends at its earlier
//!   level.

use std::fmt::Write as _;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use esp_idf_svc::sys;
use hub_core::board::pr2;
use tbr_bridge::diag::{self, Site};

/// ESP32-S3 register addresses (TRM, GPIO matrix and IO MUX chapters); the
/// `…1` words hold GPIO32 and up (masked to GPIO48).
const GPIO_OUT: usize = 0x6000_4004;
const GPIO_OUT1: usize = 0x6000_4010;
const GPIO_ENABLE: usize = 0x6000_4020;
const GPIO_ENABLE1: usize = 0x6000_402C;
const GPIO_IN: usize = 0x6000_403C;
const GPIO_IN1: usize = 0x6000_4040;
/// `IO_MUX_GPIOn_REG`: `0x6000_9004 + 4 n`.
const IO_MUX_GPIO0: usize = 0x6000_9004;

/// The pads `pins` lists: GPIO0-21 and GPIO38-48. GPIO22-25 do not exist,
/// GPIO26-32 are the SPI flash's, GPIO33-37 the octal PSRAM's.
const LISTED: [u8; 33] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48,
];

/// The pins `led test` may drive, with what is known of each.
const CANDIDATES: [(u8, &str); 2] = [
    (pr2::WIFI_LED as u8, "the blue Wi-Fi LED, LED2"),
    (pr2::ZIGBEE_LED as u8, "the green Zigbee LED, LED1"),
];

/// How long `led test` blinks each pin.
const BLINK: Duration = Duration::from_secs(5);

/// The levels at the previous `pins` (`*` marks a change).
static LAST: Mutex<Option<u64>> = Mutex::new(None);

fn read(addr: usize) -> u32 {
    // SAFETY: an aligned read of a GPIO/IO_MUX register, no side effects.
    unsafe { core::ptr::read_volatile(addr as *const u32) }
}

fn levels() -> u64 {
    u64::from(read(GPIO_IN)) | u64::from(read(GPIO_IN1) & 0x1_FFFF) << 32
}

fn bit(word: u64, gpio: u8) -> bool {
    word >> gpio & 1 == 1
}

fn mux(gpio: u8) -> u32 {
    read(IO_MUX_GPIO0 + 4 * usize::from(gpio))
}

fn input_enabled(gpio: u8) -> bool {
    mux(gpio) >> 9 & 1 == 1
}

fn outputs() -> u64 {
    u64::from(read(GPIO_ENABLE)) | u64::from(read(GPIO_ENABLE1) & 0x1_FFFF) << 32
}

fn out_levels() -> u64 {
    u64::from(read(GPIO_OUT)) | u64::from(read(GPIO_OUT1) & 0x1_FFFF) << 32
}

/// What each pad is on the PR2, as far as known.
fn note(gpio: u8) -> &'static str {
    match gpio {
        0 => "pinhole button (KEY), BOOT strap",
        1 => "input with pull-up in SONOFF's firmware",
        2 => "I2C1 SCL (BL8563 RTC)",
        3 => "I2C1 SDA (BL8563 RTC); strap",
        5 => "blue Wi-Fi LED",
        6 => "green Zigbee LED",
        7 => "H2 EN",
        8 => "H2 BOOT",
        14 => "buzzer",
        15 => "UART1 RTS to the H2 (its GPIO12, CTS)",
        16 => "UART1 CTS from the H2 (its GPIO11, RTS)",
        17 => "UART1 TX to the H2",
        18 => "UART1 RX from the H2",
        19 | 20 => "USB",
        43 | 44 => "UART0",
        45 | 46 => "strap",
        47 | 48 => "input without pull, low in SONOFF's firmware",
        _ => "",
    }
}

/// Pads `pins ie` leaves alone: in use (the H2's lines, USB, I2C), straps.
fn reserved(gpio: u8) -> bool {
    matches!(gpio, 2 | 3 | 7 | 8 | 15 | 16 | 17 | 18 | 19 | 20 | 43 | 44 | 45 | 46)
}

/// `pins …` (module docs); `say` writes to the console at once.
pub fn command(args: &[&str], say: fn(&str)) -> String {
    match args {
        [] => table(),
        ["watch"] => watch(10, say),
        ["watch", s] => match s.parse::<u32>() {
            Ok(s @ 1..=60) => watch(s, say),
            _ => "pins watch [1-60]: seconds to sample\r\n".into(),
        },
        ["ie"] => enable_inputs(),
        _ => "pins | pins watch [s] | pins ie\r\n".into(),
    }
}

fn table() -> String {
    let now = levels();
    let before = LAST.lock().unwrap().replace(now);
    let (oe, out) = (outputs(), out_levels());
    let mut s = String::from("GPIO  in  ie pu pd fn oe out  (* changed since the last `pins`; in - : input off, `pins ie`)\r\n");
    for g in LISTED {
        let m = mux(g);
        let ie = m >> 9 & 1 == 1;
        let changed = ie && before.is_some_and(|b| bit(b, g) != bit(now, g));
        let level = if ie { if bit(now, g) { "1" } else { "0" } } else { "-" };
        let output = bit(oe, g);
        let _ = write!(
            s,
            "{g:>4} {level:>2}{} {:>3} {:>2} {:>2} {:>2} {:>2} {:>3}  {}\r\n",
            if changed { "*" } else { " " },
            u8::from(ie),
            m >> 8 & 1,
            m >> 7 & 1,
            m >> 12 & 7,
            u8::from(output),
            if output { if bit(out, g) { "1" } else { "0" } } else { "-" },
            note(g),
        );
    }
    s += "GPIO26-37: flash and PSRAM, not listed\r\n";
    s
}

fn watch(seconds: u32, say: fn(&str)) -> String {
    let readable: Vec<u8> = LISTED.iter().copied().filter(|&g| input_enabled(g)).collect();
    say(&format!("pins watch: sampling {} pads for {seconds} s now (press the button); the result follows\r\n", readable.len()));
    let start = levels();
    let mut last = start;
    // On the heap: the console thread's stack is small.
    let mut changes = vec![0u32; 49];
    let mut first_ms = vec![None::<u128>; 49];
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(seconds.into()) {
        // The console loop is busy here, not stalled.
        diag::mark(Site::Console, 2);
        let now = levels();
        if now != last {
            for &g in &readable {
                if bit(now, g) != bit(last, g) {
                    changes[usize::from(g)] += 1;
                    first_ms[usize::from(g)].get_or_insert(t0.elapsed().as_millis());
                }
            }
            last = now;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut s = format!("pins watch {seconds} s ({} readable pads, every 5 ms):\r\n", readable.len());
    let mut any = false;
    for &g in &readable {
        let n = changes[usize::from(g)];
        if n > 0 {
            any = true;
            let _ = write!(
                s,
                "  GPIO{g}: {n} change(s), first at {} ms, {} -> {}  {}\r\n",
                first_ms[usize::from(g)].unwrap_or(0),
                u8::from(bit(start, g)),
                u8::from(bit(last, g)),
                note(g)
            );
        }
    }
    if !any {
        s += "  no level changed (a button on a pad with its input off: `pins ie`, then watch again; one that resets the S3 is on EN)\r\n";
    }
    *LAST.lock().unwrap() = Some(last);
    s
}

fn enable_inputs() -> String {
    let oe = outputs();
    let mut done = Vec::new();
    for g in LISTED {
        if reserved(g) || bit(oe, g) || input_enabled(g) {
            continue;
        }
        // Only the input buffer: no pull, no function or output change.
        if unsafe { sys::gpio_input_enable(g.into()) } == sys::ESP_OK {
            done.push(format!("GPIO{g}"));
        }
    }
    if done.is_empty() {
        "every unused pad's input is on already\r\n".into()
    } else {
        format!("input on (nothing else changed): {}\r\n", done.join(" "))
    }
}

/// `led test [gpio]` (module docs). Progress goes to the console as it
/// happens (`say`); the hub's LED thread pauses meanwhile.
pub fn led_test(args: &[&str], say: fn(&str)) -> String {
    let pins: Vec<(u8, &str)> = match args {
        [] => CANDIDATES.to_vec(),
        [g] => match CANDIDATES.iter().find(|(p, _)| g.parse::<u8>().ok() == Some(*p)) {
            Some(c) => vec![*c],
            None => return format!("led test: GPIO{g} is not a candidate (only {})\r\n", candidates()),
        },
        _ => return format!("led test [gpio]: {}\r\n", candidates()),
    };
    crate::board::LED_TEST.store(true, std::sync::atomic::Ordering::SeqCst);
    for (g, what) in &pins {
        say(&format!("led test: GPIO{g} blinks for {} s now ({what})\r\n", BLINK.as_secs()));
        let was = bit(out_levels(), *g);
        let t0 = Instant::now();
        let mut on = true;
        while t0.elapsed() < BLINK {
            diag::mark(Site::Console, 2);
            unsafe { sys::gpio_set_level((*g).into(), on.into()) };
            on = !on;
            std::thread::sleep(Duration::from_millis(250));
        }
        unsafe { sys::gpio_set_level((*g).into(), was.into()) };
        std::thread::sleep(Duration::from_millis(700));
    }
    crate::board::LED_TEST.store(false, std::sync::atomic::Ordering::SeqCst);
    "led test: done (each pin back at its level)\r\n".into()
}

fn candidates() -> String {
    CANDIDATES.iter().map(|(g, _)| format!("GPIO{g}")).collect::<Vec<_>>().join(", ")
}
