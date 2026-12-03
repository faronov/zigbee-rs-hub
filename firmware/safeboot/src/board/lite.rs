//! The lite edition's classic ESP32: the HamGeek HMG-01 Plus (`zrh-lite`,
//! `zrh-lite-znp`; 4 MB flash, no PSRAM; docs/lite-edition.md), its pins
//! from the hub's own board profile (`hub_core::profile::HMG01_PLUS`).
//!
//! Its wired network is the LAN8720 on the internal EMAC (RMII; data pins
//! fixed: TXD0 19, TX_EN 21, TXD1 22, RXD0 25, RXD1 26, CRS_DV 27) with the
//! profile's MDC, MDIO, PHY address, PHY power and 50 MHz reference clock
//! (the HMG-01 Plus: the ESP32's APLL out on GPIO17; its LAN8720A has no
//! oscillator of its own), as the lite hub's `firmware/gateway` `eth.rs`
//! sets it up. The UART switch (GPIO33) is driven as the hub drives it, so
//! the updater's log reaches the CH340C.

use std::time::Duration;

use esp_idf_svc::eth::{BlockingEth, EspEth, EthDriver, RmiiClockConfig, RmiiEthChipset};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::gpio::{AnyIOPin, AnyOutputPin, Gpio0, Gpio17, Gpio19, Gpio21, Gpio22, Gpio25, Gpio26, Gpio27};
use esp_idf_svc::hal::mac::MAC;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::sys;
use hub_core::espimage::chip;
use hub_core::profile::{BoardProfile, Ethernet, HMG01_PLUS, Output, Phy, RmiiClock};
use hub_update::image::Rules;
use log::{info, warn};

/// The board.
const PROFILE: &BoardProfile = &HMG01_PLUS;

/// The lite hub's settings in NVS (Wi-Fi, the API token).
pub const SETTINGS_NS: &str = "zrh";

/// The release manifest's board id (`zrh-lite`; `hmg01-plus-znp` comes
/// from the hub's request or last good release).
pub const BOARD: &str = PROFILE.id;

fn drive(o: &Output, asserted: bool) {
    let g = i32::from(o.gpio);
    unsafe {
        sys::gpio_reset_pin(g);
        sys::gpio_set_direction(g, sys::gpio_mode_t_GPIO_MODE_OUTPUT);
        sys::gpio_set_level(g, o.level(asserted).into());
    }
}

/// No USB of its own (the CH340C on UART0 is the console): the UART
/// switch towards the ESP32, as the hub has it.
pub fn start_usb() -> bool {
    if let Some(m) = &PROFILE.uart_mux {
        drive(m, true);
    }
    false
}

/// The release manifest's board id (`known`, else the HMG-01 Plus's).
pub fn board(known: Option<&str>) -> String {
    known.filter(|b| !b.is_empty()).unwrap_or(BOARD).into()
}

/// What a hub image for this board is: a classic ESP32 `zrh-lite` or
/// `zrh-lite-znp` image for 4 MB flash (no PSRAM build marker: the lite
/// edition has one build per backend).
pub fn rules() -> Rules {
    Rules { image: "zrh-lite-", chip: chip::ESP32, flash_size: Some(2), needle: None }
}

/// What the Ethernet takes.
pub struct Wired {
    mac: MAC<'static>,
    pins: (Gpio19<'static>, Gpio21<'static>, Gpio22<'static>, Gpio25<'static>, Gpio26<'static>, Gpio27<'static>),
    gpio0: Gpio0<'static>,
    gpio17: Gpio17<'static>,
}

/// The Wi-Fi modem and the Ethernet's peripherals.
pub fn split(p: Peripherals) -> (Modem<'static>, Wired) {
    let g = p.pins;
    let wired = Wired { mac: p.mac, pins: (g.gpio19, g.gpio21, g.gpio22, g.gpio25, g.gpio26, g.gpio27), gpio0: g.gpio0, gpio17: g.gpio17 };
    (p.modem, wired)
}

fn eth(w: Wired, sys_loop: EspSystemEventLoop) -> Result<BlockingEth<EspEth<'static, esp_idf_svc::eth::RmiiEth>>, sys::EspError> {
    let Ethernet::Rmii { phy, mdc, mdio, clock, power, phy_addr } = PROFILE.ethernet else {
        return Err(sys::EspError::from_infallible::<{ sys::ESP_ERR_NOT_SUPPORTED }>());
    };
    if let Some(p) = &power {
        drive(p, false);
        std::thread::sleep(Duration::from_millis(10));
        drive(p, true);
        std::thread::sleep(Duration::from_millis(20));
    }
    let (txd0, tx_en, txd1, rxd0, rxd1, crs_dv) = w.pins;
    let driver = EthDriver::new_rmii(
        w.mac,
        rxd0,
        rxd1,
        crs_dv,
        unsafe { AnyOutputPin::steal(mdc) },
        txd1,
        tx_en,
        txd0,
        unsafe { AnyIOPin::steal(mdio) },
        match clock {
            RmiiClock::InGpio0 => RmiiClockConfig::Input(w.gpio0),
            RmiiClock::OutGpio17 => RmiiClockConfig::OutputInvertedGpio17(w.gpio17),
        },
        None::<AnyOutputPin>,
        match phy {
            Phy::Ip101 => RmiiEthChipset::IP101,
            Phy::Lan8720 => RmiiEthChipset::LAN87XX,
        },
        Some(phy_addr.into()),
        sys_loop.clone(),
    )?;
    let mut eth = BlockingEth::wrap(EspEth::wrap(driver)?, sys_loop)?;
    eth.start()?;
    Ok(eth)
}

/// Starts the Ethernet on its own thread: DHCP, the address in the
/// updater's state; the Wi-Fi station runs besides it.
pub fn start_wired(w: Wired, sys_loop: EspSystemEventLoop) {
    let spawned = std::thread::Builder::new().stack_size(6144).spawn(move || {
        let eth = match eth(w, sys_loop) {
            Ok(e) => Box::leak(Box::new(e)),
            Err(e) => return warn!("network: Ethernet: {e}"),
        };
        loop {
            if eth.wait_netif_up().is_ok() {
                let ip = eth.eth().netif().get_ip_info().map(|i| i.ip.to_string()).unwrap_or_default();
                info!("network: eth {ip}");
                crate::net::wired_up(&ip);
                while eth.is_connected().unwrap_or(false) {
                    std::thread::sleep(Duration::from_secs(2));
                }
                warn!("network: Ethernet link lost");
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
    if let Err(e) = spawned {
        warn!("network: Ethernet thread: {e}");
    }
}
