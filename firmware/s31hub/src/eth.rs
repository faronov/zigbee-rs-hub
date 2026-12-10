//! Gigabit Ethernet: the ESP32-S31's internal EMAC in RGMII mode to the
//! board's Motorcomm YT8531 (`board::ethernet`), with ESP-IDF's driver
//! (`esp_eth`) and the YT8531 driver of esp-eth-drivers (managed component
//! `espressif/yt8531`). esp-idf-svc's typed Ethernet driver knows the RMII
//! of the ESP32 and ESP32-P4 only, so the driver is built from ESP-IDF's
//! calls here and attached to an esp-idf-svc netif (DHCP client, the
//! hub's host name).
//!
//! RGMII timing: the PHY's straps (RX clock delay on, TX off), as
//! esp-eth-drivers' YT8531 test app on the ESP32-S31; no delay tuning
//! (`YT8531_ETH_CMD_S_RGMII_CLK_DELAY`) until a link on the board says it
//! is needed (docs/esp32-s31.md, hardware gates).

use core::ffi::c_void;

use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::netif::{EspNetif, NetifStack};
use esp_idf_svc::sys::{self, EspError, esp};
use log::info;

use crate::board::ethernet as pins;

/// The running Ethernet interface.
pub struct Eth {
    handle: sys::esp_eth_handle_t,
    netif: EspNetif,
}

// SAFETY: the driver handle is ESP-IDF's, used through its thread-safe
// calls only.
unsafe impl Send for Eth {}

impl Eth {
    /// The netif (its address, the mDNS interface list).
    pub fn netif(&self) -> &EspNetif {
        &self.netif
    }

    /// The link is up (the glue sets the netif up on ETHERNET_EVENT_CONNECTED).
    pub fn link_up(&self) -> bool {
        unsafe { sys::esp_netif_is_netif_up(self.netif.handle()) }
    }

    /// The link's speed (Mbit/s) and duplex, while it is up.
    pub fn link(&self) -> Option<(u32, bool)> {
        if !self.link_up() {
            return None;
        }
        let mut speed: sys::eth_speed_t = 0;
        let mut duplex: sys::eth_duplex_t = 0;
        unsafe {
            esp!(sys::esp_eth_ioctl(self.handle, sys::esp_eth_io_cmd_t_ETH_CMD_G_SPEED, (&raw mut speed).cast()))
                .ok()?;
            esp!(sys::esp_eth_ioctl(
                self.handle,
                sys::esp_eth_io_cmd_t_ETH_CMD_G_DUPLEX_MODE,
                (&raw mut duplex).cast()
            ))
            .ok()?;
        }
        let mbps = match speed {
            sys::eth_speed_t_ETH_SPEED_10M => 10,
            sys::eth_speed_t_ETH_SPEED_100M => 100,
            _ => 1000,
        };
        Some((mbps, duplex == sys::eth_duplex_t_ETH_DUPLEX_FULL))
    }
}

/// The EMAC's configuration: RGMII on the board's pins (ESP-IDF's
/// `ETH_ESP32_EMAC_DEFAULT_CONFIG()` for the ESP32-S31 has the same).
fn emac_config() -> sys::eth_esp32_emac_config_t {
    let mut c = sys::eth_esp32_emac_config_t::default();
    c.smi_gpio.mdc_num = pins::MDC;
    c.smi_gpio.mdio_num = pins::MDIO;
    c.interface = sys::eth_data_interface_t_EMAC_DATA_INTERFACE_RGMII;
    c.clock_config.rgmii.clock_rx_gpio = pins::RX_CLK;
    c.clock_config.rgmii.clock_tx_gpio = pins::TX_CLK;
    // The PHY has its own 25 MHz crystal.
    c.clock_config.rgmii.clock_phy_ref_gpio = -1;
    c.clock_config_out_in.rgmii.clock_rx_gpio = -1;
    c.clock_config_out_in.rgmii.clock_tx_gpio = -1;
    c.clock_config_out_in.rgmii.clock_phy_ref_gpio = -1;
    c.dma_burst_len = sys::eth_mac_dma_burst_len_t_ETH_DMA_BURST_LEN_16;
    c.intr_priority = 0;
    // SAFETY: the union's RGMII member, written whole (plain integers).
    let d = unsafe { &mut c.emac_dataif_gpio.rgmii };
    d.tx_ctl_num = pins::TX_CTL;
    [d.txd0_num, d.txd1_num, d.txd2_num, d.txd3_num] = pins::TXD;
    d.rx_ctl_num = pins::RX_CTL;
    [d.rxd0_num, d.rxd1_num, d.rxd2_num, d.rxd3_num] = pins::RXD;
    c.mdc_freq_hz = 0;
    c
}

/// Installs the driver, attaches it to a DHCP client netif named after the
/// hub, and starts it (the link comes up in the background).
pub fn start() -> Result<Eth, EspError> {
    let mac_cfg =
        sys::eth_mac_config_t { sw_reset_timeout_ms: 100, rx_task_stack_size: 4096, rx_task_prio: 15, flags: 0 };
    let emac = emac_config();
    let phy_cfg = sys::eth_phy_config_t {
        phy_addr: pins::PHY_ADDR,
        reset_timeout_ms: 100,
        autonego_timeout_ms: 4000,
        reset_gpio_num: pins::RESET,
        hw_reset_assert_time_us: 0,
        post_hw_reset_delay_ms: 0,
    };
    unsafe {
        let mac = sys::esp_eth_mac_new_esp32(&emac, &mac_cfg);
        if mac.is_null() {
            return Err(EspError::from_infallible::<{ sys::ESP_FAIL }>());
        }
        let phy = sys::esp_eth_phy_new_yt8531(&phy_cfg);
        if phy.is_null() {
            return Err(EspError::from_infallible::<{ sys::ESP_FAIL }>());
        }
        let cfg = sys::esp_eth_config_t { mac, phy, check_link_period_ms: 2000, ..Default::default() };
        let mut handle: sys::esp_eth_handle_t = core::ptr::null_mut();
        esp!(sys::esp_eth_driver_install(&cfg, &mut handle))?;
        let netif = EspNetif::new(NetifStack::Eth)?;
        zrh_espapp::names::set_hostname(netif.handle());
        let glue = sys::esp_eth_new_netif_glue(handle);
        esp!(sys::esp_netif_attach(netif.handle(), glue as *mut c_void))?;
        esp!(sys::esp_eth_start(handle))?;
        info!(
            "Ethernet: RGMII EMAC, {} at MDIO address {} (MDC {}, MDIO {}, reset GPIO{}), waiting for the link",
            pins::PHY,
            pins::PHY_ADDR,
            pins::MDC,
            pins::MDIO,
            pins::RESET
        );
        Ok(Eth { handle, netif })
    }
}
