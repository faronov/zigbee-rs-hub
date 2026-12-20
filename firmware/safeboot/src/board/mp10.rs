//! The SONOFF Dongle Max CC2674P10 (Dongle-MP10; `zrh-mp10`: ESP32-S3R8,
//! 16 MB flash, 8 MB octal PSRAM; docs/sonoff-dongle-mp10.md): the S3's
//! 16 MB safeboot table, its own image and board id, the hub's settings in
//! the gateway's NVS namespace, the WCH CH390 SPI Ethernet (`zrh_ch390`, the
//! profile's pins: `hub_core::profile::Ethernet::Ch390`) and Wi-Fi. The
//! console and the upload on the S3's USB-Serial-JTAG (the board's USB-C
//! port), as on the other S3 boards. The updater drives no other pin: the
//! radio's lines stay as the S3's reset left them (inputs).

use std::time::Duration;

use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::netif::NetifConfiguration;
use hub_core::espimage::chip;
use hub_core::profile::{BoardProfile, DONGLE_MP10, Ethernet};
use hub_update::image::Rules;
use log::{info, warn};

/// The board.
const PROFILE: &BoardProfile = &DONGLE_MP10;

/// The hub's settings in NVS (Wi-Fi, the API token): the gateway's.
pub const SETTINGS_NS: &str = "zrh";

/// The release manifest's board id.
pub const BOARD: &str = PROFILE.id;

/// Nothing to take back: the hub (the gateway firmware) never gives the
/// S3's USB PHY to the OTG controller.
pub fn start_usb() -> bool {
    false
}

/// The release manifest's board id (`known`, else this board's).
pub fn board(known: Option<&str>) -> String {
    known.filter(|b| !b.is_empty()).unwrap_or(BOARD).into()
}

/// What a hub image for this board is: an ESP32-S3 `zrh-mp10` image for
/// 16 MB flash (header code 4). A `tbr-hub` or `zrh-pr2` image (an H2
/// radio's pins) is refused; one build only, so no PSRAM build marker.
pub fn rules() -> Rules {
    Rules { image: "zrh-mp10-", chip: chip::ESP32S3, flash_size: Some(4), needle: None }
}

/// The CH390's pins.
pub struct Wired([u8; 5]);

/// The Wi-Fi modem and the CH390.
pub fn split(p: Peripherals) -> (Modem<'static>, Option<Wired>) {
    let wired = match PROFILE.ethernet {
        Ethernet::Ch390 { pins } => Some(Wired(pins)),
        _ => None,
    };
    (p.modem, wired)
}

/// The CH390 on a thread of its own: its address, when it has one, is the
/// updater's network ([`crate::net::wired_up`]); the Wi-Fi station runs as
/// well when the hub's settings have one.
pub fn start_wired(w: Option<Wired>, _sys_loop: EspSystemEventLoop) {
    let Some(Wired(pins)) = w else { return };
    let spawned = std::thread::Builder::new().stack_size(6144).spawn(move || {
        let eth = match zrh_ch390::Ch390::start(pins, &NetifConfiguration::eth_default_client(), |_| {}) {
            Ok(e) => e,
            Err(e) => return warn!("network: Ethernet: {e}"),
        };
        loop {
            if eth.is_up() {
                let ip = eth.netif().get_ip_info().map(|i| i.ip.to_string()).unwrap_or_default();
                info!("network: eth {ip}");
                crate::net::wired_up(&ip);
                while eth.is_connected() {
                    std::thread::sleep(Duration::from_secs(2));
                }
                warn!("network: Ethernet link lost");
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
    if let Err(e) = spawned {
        warn!("network: Ethernet thread: {e}");
    }
}
