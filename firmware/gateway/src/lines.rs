//! NCP reset and serial-loader lines from the board profile.
//!
//! [`init`] configures every line released before anything else runs (a
//! PHY line on MTDI, the T-ETH-Lite's power, pulled down: [`configure_phy_line`]); on
//! the Dongle-M that drives GPIO12 (MG24 bootloader entry, the ESP32's MTDI
//! flash-voltage strap) low and keeps GPIO15 (MG24 nRESET) high. GPIO12 is
//! high only inside [`enter_bootloader`], never across an ESP32 reset the
//! firmware starts. Open-drain lines only ever pull low and release to the
//! target's pull-up. A board's UART switch (SLZB-06: GPIO4) is driven to
//! connect the NCP to the host, a buzzer (the Zigbee Bridge Pro's GPIO4)
//! to its silent level.
//!
//! On an ESP32-D0WDR2-V3 without its PSRAM in use, GPIO16 is also the
//! in-package PSRAM's chip select, on the flash's clock and data lines
//! (`hub_core::profile::BoardProfile::psram_cs_line`: the AVATTO GW90-TI's
//! radio reset). [`set_level`] drives that line low only with the flash bus
//! idle ([`quiet_low`]), so the PSRAM is never selected in the middle of a
//! flash transfer; its rising edge needs nothing.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::sleep;
use std::time::Duration;

use esp_idf_svc::sys::{self, EspError, esp};
use hub_core::profile::{BoardProfile, Ethernet, NcpControl, NcpLoader, Output};

static LINES: OnceLock<Mutex<NcpControl>> = OnceLock::new();

/// The GPIO that is also the unused in-package PSRAM's chip select
/// ([`NO_LINE`]: none on this board and chip).
static PSRAM_CS: AtomicU8 = AtomicU8::new(NO_LINE);
const NO_LINE: u8 = u8::MAX;

/// Drives `gpio` to `level`; low on the in-package PSRAM's chip select only
/// with the flash bus idle ([`quiet_low`]). Also the Ethernet PHY's lines
/// (`eth`).
pub fn set_level(gpio: u8, level: bool) {
    if !level && gpio == PSRAM_CS.load(Ordering::Relaxed) {
        quiet_low(gpio);
    } else {
        unsafe { sys::gpio_set_level(gpio.into(), level.into()) };
    }
}

/// The flash operation hooks of ESP-IDF's `esp_flash`
/// (`esp_flash_os_functions_t`): `start` takes the operation's flags since
/// ESP-IDF v5.5.2 (`ESP_FLASH_START_FLAG_*`).
type StartHook = unsafe extern "C" fn(*mut core::ffi::c_void, u32) -> sys::esp_err_t;
type EndHook = unsafe extern "C" fn(*mut core::ffi::c_void) -> sys::esp_err_t;

/// Drives `gpio` (an output of GPIO0–31) low between two flash transfers:
/// inside the default flash chip's `start`/`end` hooks, the guard every
/// `esp_flash` operation takes (two cores: the flash operation lock, both
/// CPUs' caches off, the other CPU stalled, this one's interrupts off; one
/// core, docs/iram-heap.md: the scheduler stopped, its interrupts and cache
/// off), so neither a cache nor another task's flash operation is on the bus
/// at the falling edge. Without the hooks, an ordinary write.
fn quiet_low(gpio: u8) {
    unsafe {
        let chip = sys::esp_flash_default_chip;
        let os = if chip.is_null() { None } else { (*chip).os_func.as_ref() };
        match os.map(|f| (f.start, f.end)) {
            Some((Some(start), Some(end))) if gpio < 32 => {
                // Opaque, so the address stays an argument and is not made
                // a constant of the function (a literal, which CI refuses).
                let reg = core::hint::black_box(sys::GPIO_OUT_W1TC_REG as *mut u32);
                write_with_flash_idle(start, end, (*chip).os_func_data, reg, 1 << gpio)
            }
            _ => {
                sys::gpio_set_level(gpio.into(), 0);
            }
        }
    }
}

/// Runs from IRAM (the caches are off between `start` and `end`) and takes
/// everything it needs as arguments: no call but the two hooks, no constant
/// loaded (CI checks its code: `tools/check-iram-fn.py`).
#[unsafe(link_section = ".iram1.zrh_write_with_flash_idle")]
#[inline(never)]
unsafe extern "C" fn write_with_flash_idle(start: StartHook, end: EndHook, arg: *mut core::ffi::c_void, reg: *mut u32, value: u32) {
    unsafe {
        // No flags: the classic ESP32's `spi1_start` disables both caches
        // whatever they say.
        start(arg, 0);
        reg.write_volatile(value);
        end(arg);
    }
}

fn configure(o: &Output) -> Result<(), EspError> {
    unsafe {
        // Level first, so the pin never glitches to the active level.
        esp!(sys::gpio_set_level(o.gpio.into(), o.level(false).into()))?;
        let mut cfg: sys::gpio_config_t = core::mem::zeroed();
        cfg.pin_bit_mask = 1u64 << o.gpio;
        cfg.mode = if o.open_drain { sys::gpio_mode_t_GPIO_MODE_INPUT_OUTPUT_OD } else { sys::gpio_mode_t_GPIO_MODE_INPUT_OUTPUT };
        cfg.pull_up_en = if o.open_drain && !o.active_high {
            sys::gpio_pullup_t_GPIO_PULLUP_ENABLE
        } else {
            sys::gpio_pullup_t_GPIO_PULLUP_DISABLE
        };
        cfg.pull_down_en = sys::gpio_pulldown_t_GPIO_PULLDOWN_DISABLE;
        cfg.intr_type = sys::gpio_int_type_t_GPIO_INTR_DISABLE;
        esp!(sys::gpio_config(&cfg))?;
        esp!(sys::gpio_set_level(o.gpio.into(), o.level(false).into()))
    }
}

fn drive(o: &Output, asserted: bool) {
    set_level(o.gpio, o.level(asserted));
}

/// The classic ESP32's MTDI, the flash-voltage strap (low at reset: 3.3 V).
const MTDI: u8 = 12;

/// An Ethernet PHY's power or reset line as a push-pull output at `level`:
/// the level first, then the pad, with its pull-up off and, on the MTDI
/// strap, its pull-down on (as after a power-on reset). Never
/// `gpio_reset_pin`: it enables the pull-up, and on the ESP32's RTC pads
/// (GPIO12 among them) that pull-up is an RTC IO register bit that outlives
/// the core-level resets (watchdogs, a software restart): MTDI would then
/// fight the board's pull-down at the next boot, with the T-ETH-Lite's PHY
/// (and its 50 MHz clock into GPIO0) powered and the flash voltage at risk.
pub fn configure_phy_line(gpio: u8, level: bool) -> Result<(), EspError> {
    unsafe {
        esp!(sys::gpio_set_level(gpio.into(), level.into()))?;
        let mut cfg: sys::gpio_config_t = core::mem::zeroed();
        cfg.pin_bit_mask = 1u64 << gpio;
        cfg.mode = sys::gpio_mode_t_GPIO_MODE_OUTPUT;
        cfg.pull_up_en = sys::gpio_pullup_t_GPIO_PULLUP_DISABLE;
        cfg.pull_down_en = if gpio == MTDI {
            sys::gpio_pulldown_t_GPIO_PULLDOWN_ENABLE
        } else {
            sys::gpio_pulldown_t_GPIO_PULLDOWN_DISABLE
        };
        cfg.intr_type = sys::gpio_int_type_t_GPIO_INTR_DISABLE;
        esp!(sys::gpio_config(&cfg))?;
        esp!(sys::gpio_set_level(gpio.into(), level.into()))
    }
}

/// A PHY line on MTDI (the T-ETH-Lite's power line) back to its reset
/// state before anything else: pull-up off, pull-down on (on the ESP32's
/// RTC pad, `gpio_pullup_dis`/`gpio_pulldown_en` write the RTC IO
/// register), so the PHY stays off until Ethernet starts even after a
/// core-level reset that left an earlier pull-up set.
fn release_mtdi(board: &BoardProfile) {
    if let Ethernet::Rmii { power, reset, .. } = board.ethernet
        && [power, reset].into_iter().flatten().any(|o| o.gpio == MTDI)
    {
        unsafe {
            sys::gpio_pullup_dis(MTDI.into());
            sys::gpio_pulldown_en(MTDI.into());
        }
    }
}

fn ms(n: u32) {
    sleep(Duration::from_millis(n.into()));
}

/// Configure the NCP lines released (boot line first), the board's UART
/// switch towards the host and its buzzer silent. Call first in `main`;
/// again if overrides changed them.
pub fn init(board: &BoardProfile) -> Result<(), EspError> {
    release_mtdi(board);
    let cs = board.psram_cs_line(unsafe { sys::esp_efuse_get_pkg_ver() });
    PSRAM_CS.store(cs.unwrap_or(NO_LINE), Ordering::Relaxed);
    let c = board.control;
    configure(&c.boot())?;
    if let Some(r) = &c.reset {
        configure(r)?;
    }
    if let Some(m) = &board.uart_mux {
        configure(m)?;
        drive(m, true);
    }
    if let Some(b) = &board.buzzer {
        configure(b)?;
    }
    match LINES.get() {
        Some(m) => *m.lock().unwrap() = c,
        None => {
            let _ = LINES.set(Mutex::new(c));
        }
    }
    Ok(())
}

fn with<R>(f: impl FnOnce(&NcpControl) -> R) -> Option<R> {
    LINES.get().map(|m| f(&m.lock().unwrap()))
}

fn pulse(c: &NcpControl) {
    if let Some(r) = &c.reset {
        drive(r, true);
        ms(c.reset_ms);
        drive(r, false);
    }
}

/// Hold the NCP in reset (loader line released): idle while the hub runs
/// on a remote radio.
#[cfg(feature = "remote-radio")]
pub fn hold_in_reset() {
    with(|c| {
        drive(&c.boot(), false);
        if let Some(r) = &c.reset {
            drive(r, true);
        }
    });
}

/// Reset the NCP into its application: loader line released, reset pulse.
pub fn reset_to_app() {
    with(|c| {
        drive(&c.boot(), false);
        ms(10);
        pulse(c);
    });
}

/// Reset the NCP into its serial loader. Gecko: boot asserted, reset
/// pulse, boot released `release_ms` after the reset release (SONOFF's
/// sequence: boot high 100 ms before a 100 ms GPIO15 pulse). TI ROM: the
/// backdoor line low across the reset pulse.
pub fn enter_bootloader() -> Result<(), &'static str> {
    with(|c| match c.loader {
        NcpLoader::GeckoUart { boot, setup_ms, release_ms, .. } => {
            drive(&boot, true);
            ms(setup_ms);
            pulse(c);
            ms(release_ms);
            drive(&boot, false);
            Ok(())
        }
        NcpLoader::EspRom { boot, hold_ms } => {
            drive(&boot, true);
            pulse(c);
            ms(hold_ms);
            drive(&boot, false);
            Ok(())
        }
        // The CC26xx boot ROM samples the backdoor pin right after the
        // reset release.
        NcpLoader::TiRom { boot, hold_ms, .. } => {
            drive(&boot, true);
            ms(10);
            pulse(c);
            ms(hold_ms);
            drive(&boot, false);
            Ok(())
        }
    })
    .unwrap_or(Err("NCP lines not configured"))
}

/// The in-package PSRAM's chip select among the board's lines, driven low
/// with the flash bus idle (the boot report).
pub fn psram_cs() -> Option<u8> {
    Some(PSRAM_CS.load(Ordering::Relaxed)).filter(|&g| g != NO_LINE)
}

/// Current levels of the reset and boot lines (`(reset, boot)`, `true` =
/// high), for the console.
pub fn levels() -> Option<(Option<bool>, bool)> {
    let level = |g: u8| unsafe { sys::gpio_get_level(g.into()) } != 0;
    with(|c| (c.reset.map(|r| level(r.gpio)), level(c.boot().gpio)))
}
