//! The SONOFF Zigbee Bridge Pro (`zrh-zbbp`; 4 MB flash, 2 MB PSRAM, Wi-Fi
//! only; docs/zbbridge-pro.md), its pins from the hub's own board profile
//! (`hub_core::profile::ZBBRIDGE_PRO`). The lite edition's safeboot table,
//! no wired network: the Wi-Fi station with the hub's settings (or the
//! updater's access point), the console on UART0 (header J3). Driven from
//! the first instructions: the PSRAM deselected (chip select GPIO18 high,
//! clock GPIO5 low; the updater has no PSRAM support) and the buzzer
//! silent. The radio's lines stay as the ESP32's reset left them.
//!
//! Left alone, the PSRAM's chip select floats (GPIO18 has no pull at a
//! reset) for as long as the updater runs (Wi-Fi up, up to 10 minutes
//! idle), and a hub started from here by a software reset (which does not
//! power the chip off) failed ESP-IDF's PSRAM memory test where every
//! power-on passed it (docs/zbbridge-pro.md, Known issues). The levels
//! stay through that reset until the hub's PSRAM bring-up takes the pins.

use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::sys;
use hub_core::espimage::chip;
use hub_core::profile::{BoardProfile, ZBBRIDGE_PRO};
use hub_update::image::Rules;

/// The board.
const PROFILE: &BoardProfile = &ZBBRIDGE_PRO;

/// The hub's settings in NVS (Wi-Fi, the API token): the gateway's.
pub const SETTINGS_NS: &str = "zrh";

/// The release manifest's board id.
pub const BOARD: &str = PROFILE.id;

/// No USB of its own (UART0 on J3 is the console). First thing at boot:
/// the PSRAM deselected, then the buzzer kept silent.
pub fn start_usb() -> bool {
    if let Some([cs, clk]) = PROFILE.memory.psram_pins {
        hold(cs, true);
        hold(clk, false);
    }
    if let Some(b) = &PROFILE.buzzer {
        let g = i32::from(b.gpio);
        unsafe {
            sys::gpio_reset_pin(g);
            sys::gpio_set_direction(g, sys::gpio_mode_t_GPIO_MODE_OUTPUT);
            sys::gpio_set_level(g, b.level(false).into());
        }
    }
    false
}

/// A plain GPIO output at `high`, its level set before the output is
/// enabled: off the SPI signals a hub that ran before the software reset
/// left routed to the pin (the GPIO matrix keeps them through it).
fn hold(gpio: u8, high: bool) {
    let g = i32::from(gpio);
    unsafe {
        sys::gpio_reset_pin(g);
        sys::gpio_set_level(g, high.into());
        sys::gpio_set_direction(g, sys::gpio_mode_t_GPIO_MODE_OUTPUT);
        if !high {
            sys::gpio_set_pull_mode(g, sys::gpio_pull_mode_t_GPIO_FLOATING);
        }
    }
}

/// The release manifest's board id (`known`, else this board's).
pub fn board(known: Option<&str>) -> String {
    known.filter(|b| !b.is_empty()).unwrap_or(BOARD).into()
}

/// What a hub image for this board is: a classic ESP32 `zrh-zbbp` image
/// for 4 MB flash (`zrh-lite-*`, built for the HMG-01 Plus's pins and no
/// PSRAM, is refused).
pub fn rules() -> Rules {
    Rules { image: "zrh-zbbp-", chip: chip::ESP32, flash_size: Some(2), needle: None }
}

/// The Wi-Fi modem; no wired network.
pub fn split(p: Peripherals) -> (Modem<'static>, ()) {
    (p.modem, ())
}

/// No wired network.
pub fn start_wired(_: (), _: EspSystemEventLoop) {}
