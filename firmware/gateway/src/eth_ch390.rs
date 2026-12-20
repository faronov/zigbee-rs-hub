//! Ethernet on the ESP32-S3 boards with a WCH CH390 on SPI (feature
//! `eth-ch390`; the SONOFF Dongle-MP10: `hub_core::profile::Ethernet::Ch390`,
//! SCLK 42, MOSI 41, MISO 39, CS 2, INT 38, no reset line): the driver of
//! `firmware/ch390` (Espressif's CH390 driver, SPI2 at 40 MHz), the netif
//! a DHCP client named after the hub. The same pieces as the classic
//! ESP32's RMII module (`eth.rs` there) for the network thread (`net`):
//! [`EthParts`], [`install`], [`state`], [`iface`].
//!
//! The Ethernet interface gets a higher route priority than the Wi-Fi
//! station, so it is the default route whenever it has an address.

use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::netif::NetifConfiguration;
use esp_idf_svc::sys::{self, EspError};
use hub_core::profile::Ethernet;
use zrh_ch390::Ch390;

/// Route priority of the Ethernet interface (ESP-IDF defaults: Wi-Fi
/// station 100, Ethernet 50).
const ROUTE_PRIORITY: u32 = 150;

/// The running driver.
pub struct Driver(Ch390);

impl Driver {
    /// The link is up and the interface has an address.
    pub fn is_up(&self) -> bool {
        self.0.is_up()
    }
}

/// The CH390's pins (SCLK, MOSI, MISO, CS, INT).
pub struct EthParts {
    pins: [u8; 5],
}

impl EthParts {
    /// The board's CH390, if it has one.
    pub fn from_profile(eth: &Ethernet) -> Option<Self> {
        match *eth {
            Ethernet::Ch390 { pins } => Some(Self { pins }),
            _ => None,
        }
    }
}

/// Starts the CH390 (the event loop is ESP-IDF's default one, already
/// created: the netif glue posts there).
pub fn install(parts: EthParts, _sys_loop: EspSystemEventLoop) -> Result<Driver, EspError> {
    let conf = NetifConfiguration { route_priority: ROUTE_PRIORITY, ..NetifConfiguration::eth_default_client() };
    // The DHCP client sends the hub's name (`zrh-<board>-xxxx`).
    let hostname = |n: *mut sys::esp_netif_t| zrh_espapp::names::set_hostname(n);
    Ch390::start(parts.pins, &conf, hostname).map(Driver)
}

/// The interface's address and prefix length while it has one (the
/// hub's `.local` name answers there: `zrh_espapp::names`).
pub fn iface(eth: &Driver) -> Option<zrh_espapp::names::Iface> {
    let i = eth.0.netif().get_ip_info().ok().filter(|_| eth.is_up())?;
    Some((i.ip.octets(), i.subnet.mask.0))
}

/// The link state: text (`up 192.0.2.10`, `link up, waiting for DHCP`,
/// `down (no link)`), whether the interface has an address, the address.
pub fn state(eth: &Driver) -> (String, bool, String) {
    let up = eth.is_up();
    let ip = if up { eth.0.netif().get_ip_info().map(|i| i.ip.to_string()).unwrap_or_default() } else { String::new() };
    let speed = eth.0.link().map(|(mbps, full)| format!(" ({mbps} Mbit/s {})", if full { "full" } else { "half" })).unwrap_or_default();
    let text = match (eth.0.is_connected(), up) {
        (_, true) => format!("up {ip}{speed}"),
        (true, false) => format!("link up{speed}, waiting for DHCP"),
        (false, _) => "down (no link)".into(),
    };
    (text, up, ip)
}
