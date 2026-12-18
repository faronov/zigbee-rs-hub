//! The classic ESP32 boards with the UZG-01 design's pins: the lite
//! edition's HamGeek HMG-01 Plus (`zrh-lite`, `zrh-lite-znp`; 4 MB flash,
//! no PSRAM; docs/lite-edition.md) and, with the feature `board-gw90`, the
//! AVATTO GW90-TI (`zrh-gw90`; 16 MB flash, its PSRAM unused;
//! docs/avatto-gw90.md), with the feature `board-gw03` the eWeLink ZB-GW03
//! (`zrh-gw03`; 4 MB flash, no PSRAM; docs/zb-gw03.md), with the feature
//! `board-teth` the LilyGO T-ETH-Lite ESP32 (`zrh-teth`; 16 MB flash, its
//! PSRAM unused here; docs/lilygo-t-eth.md), with `board-tipoe` the LilyGO
//! T-Internet-POE (`zrh-tipoe`; 4 MB flash, no PSRAM), their pins from the
//! hub's own board profiles (`hub_core::profile::HMG01_PLUS`,
//! `AVATTO_GW90`: the same wiring; `ZB_GW03`: the LAN8720 at address 1,
//! powered by GPIO16, no reset line; `T_ETH_LITE`: an RTL8201 at address 0
//! powered by GPIO12, its oscillator's clock into GPIO0; `T_INTERNET_POE`:
//! the HMG-01 Plus's Ethernet wiring). An updater each:
//! they take their own images only (name and flash size) and report their
//! own board id.
//!
//! Its wired network is the PHY on the internal EMAC (RMII; data pins
//! fixed: TXD0 19, TX_EN 21, TXD1 22, RXD0 25, RXD1 26, CRS_DV 27) with the
//! profile's MDC, MDIO, PHY address, PHY power (the ZB-GW03's GPIO16, the
//! T-ETH-Lite's GPIO12: switched off and on), PHY reset (GPIO5, the
//! LAN8720's nRST: pulsed right before the EMAC starts, and again by
//! ESP-IDF once the EMAC drives the clock) and 50 MHz reference clock (the
//! ESP32's APLL out on GPIO17, the LAN8720A has no oscillator of its own;
//! the T-ETH-Lite's oscillator into GPIO0), as the hub's
//! `firmware/gateway` `eth.rs` sets it up. The UART switch
//! (GPIO33) is driven as the hub drives it, so the updater's log reaches
//! the USB bridge.

use std::time::Duration;

use esp_idf_svc::eth::{BlockingEth, EspEth, EthConfiguration, EthDriver, RmiiClockConfig, RmiiEthChipset};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::gpio::{AnyIOPin, AnyOutputPin, Gpio0, Gpio17, Gpio19, Gpio21, Gpio22, Gpio25, Gpio26, Gpio27};
use esp_idf_svc::hal::mac::MAC;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::sys;
use hub_core::espimage::chip;
use hub_core::profile::{BoardProfile, Ethernet, Output, Phy, RmiiClock};
use hub_update::image::Rules;
use log::{info, warn};

/// The board.
#[cfg(not(any(feature = "board-gw90", feature = "board-gw03", feature = "board-teth", feature = "board-tipoe")))]
const PROFILE: &BoardProfile = &hub_core::profile::HMG01_PLUS;
#[cfg(feature = "board-gw90")]
const PROFILE: &BoardProfile = &hub_core::profile::AVATTO_GW90;
#[cfg(feature = "board-gw03")]
const PROFILE: &BoardProfile = &hub_core::profile::ZB_GW03;
#[cfg(feature = "board-teth")]
const PROFILE: &BoardProfile = &hub_core::profile::T_ETH_LITE;
#[cfg(feature = "board-tipoe")]
const PROFILE: &BoardProfile = &hub_core::profile::T_INTERNET_POE;

/// The lite hub's settings in NVS (Wi-Fi, the API token).
pub const SETTINGS_NS: &str = "zrh";

/// The release manifest's board id (`zrh-lite`, `zrh-gw90`, `zrh-gw03`,
/// `zrh-teth`, `zrh-tipoe`;
/// `hmg01-plus-znp` comes from the hub's request or last good release).
pub const BOARD: &str = PROFILE.id;

/// The classic ESP32's MTDI, the flash-voltage strap (low at reset: 3.3 V).
const MTDI: u8 = 12;

/// `o` as a push-pull output at its `asserted` level: the level first, then
/// the pad, pull-up off, and on MTDI the pull-down on (as the hub's
/// `lines::configure_phy_line`). No `gpio_reset_pin`: it enables the
/// pull-up, which on the ESP32's RTC pads (GPIO12 among them) outlives a
/// core-level reset and would hold the T-ETH-Lite's PHY on and MTDI high
/// against the board's pull-down at the next boot.
fn drive(o: &Output, asserted: bool) {
    let g = i32::from(o.gpio);
    let level = o.level(asserted).into();
    unsafe {
        sys::gpio_set_level(g, level);
        let mut cfg: sys::gpio_config_t = core::mem::zeroed();
        cfg.pin_bit_mask = 1u64 << o.gpio;
        cfg.mode = sys::gpio_mode_t_GPIO_MODE_OUTPUT;
        cfg.pull_up_en = sys::gpio_pullup_t_GPIO_PULLUP_DISABLE;
        cfg.pull_down_en = if o.gpio == MTDI {
            sys::gpio_pulldown_t_GPIO_PULLDOWN_ENABLE
        } else {
            sys::gpio_pulldown_t_GPIO_PULLDOWN_DISABLE
        };
        cfg.intr_type = sys::gpio_int_type_t_GPIO_INTR_DISABLE;
        sys::gpio_config(&cfg);
        sys::gpio_set_level(g, level);
    }
}

/// A PHY line on MTDI (the T-ETH-Lite's power) back to its reset state at
/// the updater's start: pull-up off, pull-down on (RTC IO register).
fn release_mtdi() {
    if let Ethernet::Rmii { power, reset, .. } = PROFILE.ethernet
        && [power, reset].into_iter().flatten().any(|o| o.gpio == MTDI)
    {
        unsafe {
            sys::gpio_pullup_dis(MTDI.into());
            sys::gpio_pulldown_en(MTDI.into());
        }
    }
}

/// No USB of its own (the CH340C on UART0 is the console): the UART
/// switch towards the ESP32, as the hub has it. First, a PHY line on MTDI
/// pulled down again.
pub fn start_usb() -> bool {
    release_mtdi();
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
/// edition has one build per backend); on the GW90-TI a `zrh-gw90` image
/// for 16 MB (header code 4), on the ZB-GW03 a `zrh-gw03` image for 4 MB,
/// on the T-ETH-Lite a `zrh-teth` image for 16 MB, on the T-Internet-POE a
/// `zrh-tipoe` image for 4 MB.
pub fn rules() -> Rules {
    #[cfg(not(any(feature = "board-gw90", feature = "board-gw03", feature = "board-teth", feature = "board-tipoe")))]
    let (image, flash_size) = ("zrh-lite-", 2);
    #[cfg(feature = "board-gw90")]
    let (image, flash_size) = ("zrh-gw90-", 4);
    #[cfg(feature = "board-gw03")]
    let (image, flash_size) = ("zrh-gw03-", 2);
    #[cfg(feature = "board-teth")]
    let (image, flash_size) = ("zrh-teth-", 4);
    #[cfg(feature = "board-tipoe")]
    let (image, flash_size) = ("zrh-tipoe-", 2);
    Rules { image, chip: chip::ESP32, flash_size: Some(flash_size), needle: None }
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
    let Ethernet::Rmii { phy, mdc, mdio, clock, power, reset, phy_addr } = PROFILE.ethernet else {
        return Err(sys::EspError::from_infallible::<{ sys::ESP_ERR_NOT_SUPPORTED }>());
    };
    // The RTL8201's driver only in the T-ETH-Lite's updater.
    let chipset = match phy {
        Phy::Ip101 => RmiiEthChipset::IP101,
        Phy::Lan8720 => RmiiEthChipset::LAN87XX,
        #[cfg(feature = "board-teth")]
        Phy::Rtl8201 => RmiiEthChipset::RTL8201,
        #[cfg(not(feature = "board-teth"))]
        Phy::Rtl8201 => return Err(sys::EspError::from_infallible::<{ sys::ESP_ERR_NOT_SUPPORTED }>()),
    };
    // A power line off then on, a reset line asserted then released; the
    // reset line is also ESP-IDF's PHY reset, pulsed again with the clock
    // running (firmware/gateway eth.rs).
    for (o, first) in [(power, false), (reset, true)] {
        if let Some(o) = &o {
            drive(o, first);
            std::thread::sleep(Duration::from_millis(10));
            drive(o, !first);
            std::thread::sleep(Duration::from_millis(20));
        }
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
            RmiiClock::OutGpio0 => RmiiClockConfig::OutputGpio0(w.gpio0),
        },
        reset.map(|r| unsafe { AnyOutputPin::steal(r.gpio) }),
        chipset,
        Some(phy_addr.into()),
        &EthConfiguration::new(),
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
