//! The lite edition's classic ESP32: the HamGeek HMG-01 Plus (`zrh-lite`,
//! 4 MB flash, no PSRAM; the zigbee-rs-hub lite edition's
//! `hub_core::profile::HMG01_PLUS`, docs/lite-edition.md). Build-only: no
//! board has run it.
//!
//! Its wired network is the LAN8720 on the internal EMAC (RMII, PHY address
//! 0, MDC GPIO23, MDIO GPIO18, PHY power on GPIO5, the 50 MHz reference
//! clock from the ESP32's APLL out on GPIO17; data pins fixed: TXD0 19,
//! TX_EN 21, TXD1 22, RXD0 25, RXD1 26, CRS_DV 27), as the lite hub's
//! `firmware/gateway` `eth.rs` sets it up. The clock is unconfirmed on
//! hardware (it may be a 50 MHz oscillator into GPIO0 instead: then
//! [`CLOCK_IN_GPIO0`]).

use std::time::Duration;

use esp_idf_svc::eth::{BlockingEth, EspEth, EthDriver, RmiiClockConfig, RmiiEthChipset};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::gpio::{AnyIOPin, AnyOutputPin, Gpio0, Gpio17, Gpio19, Gpio21, Gpio22, Gpio25, Gpio26, Gpio27};
use esp_idf_svc::hal::mac::MAC;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::sys;
use hub_core::espimage::chip;
use hub_update::image::Rules;
use log::{info, warn};

/// The lite hub's settings in NVS (Wi-Fi, the API token).
pub const SETTINGS_NS: &str = "zrh";

/// The release manifest's board id.
pub const BOARD: &str = "hmg01-plus";

/// The 50 MHz RMII clock comes from an oscillator into GPIO0 (else the
/// ESP32 drives it out on GPIO17).
const CLOCK_IN_GPIO0: bool = false;
const MDC: u8 = 23;
const MDIO: u8 = 18;
const PHY_POWER: i32 = 5;
const PHY_ADDR: u32 = 0;

/// No USB of its own (the CH340C on UART0 is the console).
pub fn start_usb() -> bool {
    false
}

/// The release manifest's board id (`known`, else the HMG-01 Plus).
pub fn board(known: Option<&str>) -> String {
    known.filter(|b| !b.is_empty()).unwrap_or(BOARD).into()
}

/// What a hub image for this board is: a classic ESP32 `zrh-lite` image for
/// 4 MB flash (no PSRAM build marker: the lite edition has one build).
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
    unsafe {
        sys::gpio_reset_pin(PHY_POWER);
        sys::gpio_set_direction(PHY_POWER, sys::gpio_mode_t_GPIO_MODE_OUTPUT);
        sys::gpio_set_level(PHY_POWER, 1);
    }
    std::thread::sleep(Duration::from_millis(20));
    let (txd0, tx_en, txd1, rxd0, rxd1, crs_dv) = w.pins;
    let driver = EthDriver::new_rmii(
        w.mac,
        rxd0,
        rxd1,
        crs_dv,
        unsafe { AnyOutputPin::steal(MDC) },
        txd1,
        tx_en,
        txd0,
        unsafe { AnyIOPin::steal(MDIO) },
        if CLOCK_IN_GPIO0 { RmiiClockConfig::Input(w.gpio0) } else { RmiiClockConfig::OutputInvertedGpio17(w.gpio17) },
        None::<AnyOutputPin>,
        RmiiEthChipset::LAN87XX,
        Some(PHY_ADDR),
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
