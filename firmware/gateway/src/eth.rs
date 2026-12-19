//! Ethernet on the classic ESP32: internal EMAC, RMII PHY from the board
//! profile (Dongle-M: IP101 at MDIO address 1, MDC GPIO23, MDIO GPIO18,
//! 50 MHz reference clock from the board's oscillator into GPIO0, PHY
//! power on GPIO5; data pins fixed: TXD0 19, TX_EN 21, TXD1 22, RXD0 25,
//! RXD1 26, CRS_DV 27; SLZB-06: LAN8720 at address 1, its oscillator
//! powered by GPIO16; HMG-01 Plus and AVATTO GW90-TI: LAN8720 at address
//! 0, its nRST on GPIO5, its 50 MHz clock from the ESP32's APLL out on
//! GPIO17; eWeLink ZB-GW03: LAN8720 at address 1 powered by GPIO16, its
//! clock out on GPIO17, as Tasmota and ESPHome power it before the EMAC;
//! LilyGO T-ETH-Lite: RTL8201 at address 0, it and its oscillator (into
//! GPIO0) powered by GPIO12).
//!
//! A power line is switched off and on right before the EMAC starts. A
//! reset line is pulsed there too (the GW90-TI's vendor firmware does so
//! for a LAN8720 that fails after a software restart otherwise), and is
//! ESP-IDF's PHY reset pin: `esp_eth_driver_install` pulses it again
//! (150 µs, the LAN87xx driver's) once the EMAC drives the RMII clock
//! (esp-idf-svc creates the MAC, which starts the clock on GPIO17, before
//! it installs the driver), so a PHY clocked from the ESP32 never leaves
//! reset without its clock. Power lines (the Dongle Max's GPIO5, the
//! SLZB-06's GPIO16: the PHY's oscillator; the ZB-GW03's GPIO16; the
//! T-ETH-Lite's GPIO12) never go to ESP-IDF; our own
//! writes go through `lines::set_level` (a power line on an unused
//! in-package PSRAM's chip select falls only with the flash bus idle), and
//! a reset line there is refused by the profile check (ESP-IDF's pulse is
//! a plain write).
//!
//! GPIO0 is also the ESP32's download-mode strap. The PHY power line is
//! driven high only here, after boot, as in SONOFF's ESPHome configuration.
//! The T-ETH-Lite's power line GPIO12 is the MTDI (flash-voltage) strap:
//! high only after boot, so it never selects the flash voltage; its pad
//! keeps the pull-down and never gets a pull-up (`lines::configure_phy_line`,
//! and `lines::init` pulls it down first at every boot).
//!
//! The Ethernet interface gets a higher route priority than the Wi-Fi
//! station, so it is the default route whenever it has an address.
//!
//! [`install`] and [`state`] are the pieces the network thread uses
//! (`net`).

use std::time::Duration;

use esp_idf_svc::eth::{EthConfiguration, EthDriver, RmiiClockConfig, RmiiEth, RmiiEthChipset};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::gpio::{AnyIOPin, AnyOutputPin, Gpio0, Gpio17, Gpio19, Gpio21, Gpio22, Gpio25, Gpio26, Gpio27};
use esp_idf_svc::hal::mac::MAC;
use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::netif::{EspNetif, NetifConfiguration};
use esp_idf_svc::sys::{self, EspError, esp};
use hub_core::profile::{Ethernet, Output, Phy, RmiiClock};

/// Route priority of the Ethernet interface (ESP-IDF defaults: Wi-Fi
/// station 100, Ethernet 50).
const ROUTE_PRIORITY: u32 = 150;

/// RMII fixed pins: TXD0, TX_EN, TXD1, RXD0, RXD1, CRS_DV.
pub type RmiiPins = (Gpio19<'static>, Gpio21<'static>, Gpio22<'static>, Gpio25<'static>, Gpio26<'static>, Gpio27<'static>);

/// The RMII reference clock's pin.
enum ClockPin {
    In0(Gpio0<'static>),
    Out17(Gpio17<'static>),
    Out0(Gpio0<'static>),
}

/// The running driver: the EMAC driver and its interface, joined by
/// ESP-IDF's netif glue here rather than by esp-idf-svc's
/// `EspEth::wrap_all`, which stops the driver before it attaches the glue
/// (at boot it was never started: ESP-IDF logs `esp_eth_stop(…): driver
/// not started yet` as an error).
pub struct Driver {
    driver: EthDriver<'static, RmiiEth>,
    netif: EspNetif,
    glue: sys::esp_eth_netif_glue_handle_t,
}

// The glue handle is only passed back to ESP-IDF (drop).
unsafe impl Send for Driver {}

impl Driver {
    fn attach(driver: EthDriver<'static, RmiiEth>, netif: EspNetif) -> Result<Self, EspError> {
        let glue = unsafe { sys::esp_eth_new_netif_glue(driver.handle()) };
        if glue.is_null() {
            return Err(EspError::from_infallible::<{ sys::ESP_ERR_NO_MEM }>());
        }
        // From here on dropping it detaches the glue again.
        let d = Self { driver, netif, glue };
        esp!(unsafe { sys::esp_netif_attach(d.netif.handle(), d.glue.cast()) })?;
        Ok(d)
    }

    /// The PHY reports a link.
    pub fn is_connected(&self) -> bool {
        self.driver.is_connected().unwrap_or(false)
    }

    /// The link is up and the interface has an address.
    pub fn is_up(&self) -> bool {
        self.is_connected() && self.netif.is_up().unwrap_or(false)
    }

    /// The interface.
    pub fn netif(&self) -> &EspNetif {
        &self.netif
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        // Only an install that failed after the attach gets here (the
        // driver runs for the rest of the boot otherwise).
        let _ = self.driver.stop();
        unsafe { sys::esp_eth_del_netif_glue(self.glue) };
    }
}

/// The peripherals Ethernet takes.
pub struct EthParts {
    mac: MAC<'static>,
    pins: RmiiPins,
    clk: ClockPin,
    mdc: u8,
    mdio: u8,
    phy_addr: u8,
    power: Option<Output>,
    reset: Option<Output>,
    phy: Phy,
}

impl EthParts {
    /// The board's RMII Ethernet, if any.
    pub fn from_profile(eth: &Ethernet, mac: MAC<'static>, pins: RmiiPins, gpio0: Gpio0<'static>, gpio17: Gpio17<'static>) -> Option<Self> {
        match *eth {
            Ethernet::Rmii { phy, mdc, mdio, clock, power, reset, phy_addr } => {
                let clk = match clock {
                    RmiiClock::InGpio0 => ClockPin::In0(gpio0),
                    RmiiClock::OutGpio17 => ClockPin::Out17(gpio17),
                    RmiiClock::OutGpio0 => ClockPin::Out0(gpio0),
                };
                Some(Self { mac, pins, clk, mdc, mdio, phy_addr, power, reset, phy })
            }
            _ => None,
        }
    }
}

/// `o` at `first` (asserted or not) for 10 ms, then the other way: a power
/// line off then on, a reset line asserted then released. Then 20 ms for
/// the oscillator to start and the PHY to leave reset (IP101: 10 ms). The
/// output starts at the idle level (`!first`, latched before the pin
/// drives), so its only edges are the two written through
/// `lines::set_level`. The pad is configured by `lines::configure_phy_line`
/// (no `gpio_reset_pin`: its pull-up would outlive a reset on MTDI).
fn toggle(o: &Output, first: bool) {
    let _ = crate::lines::configure_phy_line(o.gpio, o.level(!first));
    crate::lines::set_level(o.gpio, o.level(first));
    std::thread::sleep(Duration::from_millis(10));
    crate::lines::set_level(o.gpio, o.level(!first));
    std::thread::sleep(Duration::from_millis(20));
}

/// ESP-IDF's driver for the PHY. The RTL8201's only with the feature
/// `phy-rtl8201` (`zrh-teth`): the other images do not link it.
fn chipset(phy: Phy) -> Result<RmiiEthChipset, EspError> {
    Ok(match phy {
        Phy::Ip101 => RmiiEthChipset::IP101,
        Phy::Lan8720 => RmiiEthChipset::LAN87XX,
        #[cfg(feature = "phy-rtl8201")]
        Phy::Rtl8201 => RmiiEthChipset::RTL8201,
        #[cfg(not(feature = "phy-rtl8201"))]
        Phy::Rtl8201 => return Err(EspError::from_infallible::<{ sys::ESP_ERR_NOT_SUPPORTED }>()),
    })
}

/// Power the PHY, reset it and start the EMAC (and ESP-IDF resets the PHY
/// again once the clock runs: module docs).
pub fn install(parts: EthParts, sys_loop: EspSystemEventLoop) -> Result<Driver, EspError> {
    let chipset = chipset(parts.phy)?;
    if let Some(p) = &parts.power {
        toggle(p, false);
    }
    if let Some(r) = &parts.reset {
        toggle(r, true);
    }
    (|| -> Result<Driver, EspError> {
        let (txd0, tx_en, txd1, rxd0, rxd1, crs_dv) = parts.pins;
        let driver = EthDriver::new_rmii(
            parts.mac,
            rxd0,
            rxd1,
            crs_dv,
            unsafe { AnyOutputPin::steal(parts.mdc) },
            txd1,
            tx_en,
            txd0,
            unsafe { AnyIOPin::steal(parts.mdio) },
            match parts.clk {
                ClockPin::In0(p) => RmiiClockConfig::Input(p),
                ClockPin::Out17(p) => RmiiClockConfig::OutputInvertedGpio17(p),
                ClockPin::Out0(p) => RmiiClockConfig::OutputGpio0(p),
            },
            parts.reset.map(|r| unsafe { AnyOutputPin::steal(r.gpio) }),
            chipset,
            Some(parts.phy_addr.into()),
            &EthConfiguration::new(),
            sys_loop,
        )?;
        let conf = NetifConfiguration { route_priority: ROUTE_PRIORITY, ..NetifConfiguration::eth_default_client() };
        let mut eth = Driver::attach(driver, EspNetif::new_with_conf(&conf)?)?;
        // The DHCP client sends the hub's name (`zrh-<board>-xxxx`).
        zrh_espapp::names::set_hostname(eth.netif.handle());
        eth.driver.start()?;
        Ok(eth)
    })()
}

/// The interface's address and prefix length while it has one (the
/// hub's `.local` name answers there: `zrh_espapp::names`).
pub fn iface(eth: &Driver) -> Option<zrh_espapp::names::Iface> {
    let i = eth.netif().get_ip_info().ok().filter(|_| eth.is_up())?;
    Some((i.ip.octets(), i.subnet.mask.0))
}

/// The link state: text (`up 192.0.2.10`, `link up, waiting for DHCP`,
/// `down (no link)`), whether the interface has an address, the address.
pub fn state(eth: &Driver) -> (String, bool, String) {
    let up = eth.is_up();
    let ip = if up { eth.netif().get_ip_info().map(|i| i.ip.to_string()).unwrap_or_default() } else { String::new() };
    let text = match (eth.is_connected(), up) {
        (_, true) => format!("up {ip}"),
        (true, false) => "link up, waiting for DHCP".into(),
        (false, _) => "down (no link)".into(),
    };
    (text, up, ip)
}
