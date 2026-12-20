//! The WCH CH390 (10/100 MAC and PHY on SPI) as the board's Ethernet: the
//! SONOFF Dongle-MP10's (`hub_core::profile::Ethernet::Ch390`: SCLK 42,
//! MOSI 41, MISO 39, CS 2, INT 38; no reset line). Espressif's driver from
//! esp-eth-drivers, vendored as the local component
//! `firmware/components/ch390` (with the PHY's polarity recovery SONOFF's
//! ESPHome build uses), on SPI2 at 40 MHz (SONOFF's ESPHome configuration),
//! its interrupt on the INT line; the MAC address the S3's own Ethernet
//! address (`esp_read_mac`, `ESP_MAC_ETH`); a DHCP client netif attached
//! through ESP-IDF's glue (esp-idf-svc's typed driver knows the DM9051,
//! W5500 and KSZ8851SNL only).
//!
//! Used by the gateway firmware (`firmware/gateway`, feature `eth-ch390`:
//! `zrh-mp10`) and the updater (`firmware/safeboot`, feature `board-mp10`).

use core::ffi::c_void;

use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::netif::{EspNetif, NetifConfiguration};
use esp_idf_svc::sys::{self, EspError, esp};

/// SONOFF's ESPHome configuration: `clock_speed: 40MHz`.
pub const SPI_HZ: i32 = 40_000_000;

/// `eth_ch390_config_t` (`include/esp_eth_mac_ch390.h`).
#[repr(C)]
struct Ch390Config {
    int_gpio_num: i32,
    poll_period_ms: u32,
    spi_host_id: sys::spi_host_device_t,
    spi_devcfg: *mut sys::spi_device_interface_config_t,
    custom_spi_driver: sys::eth_spi_custom_driver_config_t,
}

unsafe extern "C" {
    fn esp_eth_mac_new_ch390(ch390: *const Ch390Config, mac: *const sys::eth_mac_config_t) -> *mut sys::esp_eth_mac_t;
    fn esp_eth_phy_new_ch390(phy: *const sys::eth_phy_config_t) -> *mut sys::esp_eth_phy_t;
}

/// The running interface (for the rest of the boot).
pub struct Ch390 {
    handle: sys::esp_eth_handle_t,
    netif: EspNetif,
}

// SAFETY: the driver handle is ESP-IDF's, used through its thread-safe
// calls only.
unsafe impl Send for Ch390 {}

fn fail() -> EspError {
    EspError::from_infallible::<{ sys::ESP_FAIL }>()
}

impl Ch390 {
    /// Installs the driver on SPI2 with `pins` (SCLK, MOSI, MISO, CS,
    /// INT), attaches it to a netif made with `conf` and starts it (the
    /// link comes up in the background). `hostname` is called with the
    /// netif before it starts (the DHCP client's name).
    pub fn start(pins: [u8; 5], conf: &NetifConfiguration, hostname: impl FnOnce(*mut sys::esp_netif_t)) -> Result<Ch390, EspError> {
        let [sclk, mosi, miso, cs, int] = pins.map(i32::from);
        unsafe {
            // Already installed (the GPIO driver of another user) is fine.
            let e = sys::gpio_install_isr_service(0);
            if e != sys::ESP_OK && e != sys::ESP_ERR_INVALID_STATE {
                esp!(e)?;
            }
            // Unused data lines -1, not 0 (GPIO0 is the button).
            let bus = sys::spi_bus_config_t {
                flags: sys::SPICOMMON_BUSFLAG_MASTER,
                data4_io_num: -1,
                data5_io_num: -1,
                data6_io_num: -1,
                data7_io_num: -1,
                __bindgen_anon_1: sys::spi_bus_config_t__bindgen_ty_1 { mosi_io_num: mosi },
                __bindgen_anon_2: sys::spi_bus_config_t__bindgen_ty_2 { miso_io_num: miso },
                sclk_io_num: sclk,
                __bindgen_anon_3: sys::spi_bus_config_t__bindgen_ty_3 { quadwp_io_num: -1 },
                __bindgen_anon_4: sys::spi_bus_config_t__bindgen_ty_4 { quadhd_io_num: -1 },
                ..Default::default()
            };
            esp!(sys::spi_bus_initialize(sys::spi_host_device_t_SPI2_HOST, &bus, sys::spi_common_dma_t_SPI_DMA_CH_AUTO))?;
            // The driver sets the CH390's frame format (1 command bit, 7
            // address bits) itself.
            let mut dev = sys::spi_device_interface_config_t {
                mode: 0,
                clock_speed_hz: SPI_HZ,
                spics_io_num: cs,
                queue_size: 20,
                ..Default::default()
            };
            let ch390 = Ch390Config {
                int_gpio_num: int,
                poll_period_ms: 0,
                spi_host_id: sys::spi_host_device_t_SPI2_HOST,
                spi_devcfg: &mut dev,
                custom_spi_driver: Default::default(),
            };
            let mac_cfg = sys::eth_mac_config_t { sw_reset_timeout_ms: 100, rx_task_stack_size: 4096, rx_task_prio: 15, flags: 0 };
            let mac = esp_eth_mac_new_ch390(&ch390, &mac_cfg);
            if mac.is_null() {
                return Err(fail());
            }
            let phy_cfg = sys::eth_phy_config_t {
                // The CH390's PHY answers through its MAC whatever the
                // address.
                phy_addr: 1,
                reset_timeout_ms: 100,
                autonego_timeout_ms: 4000,
                reset_gpio_num: -1,
                hw_reset_assert_time_us: 0,
                post_hw_reset_delay_ms: 0,
            };
            let phy = esp_eth_phy_new_ch390(&phy_cfg);
            if phy.is_null() {
                if let Some(del) = (*mac).del {
                    del(mac);
                }
                return Err(fail());
            }
            let cfg = sys::esp_eth_config_t { mac, phy, check_link_period_ms: 2000, ..Default::default() };
            let mut handle: sys::esp_eth_handle_t = core::ptr::null_mut();
            esp!(sys::esp_eth_driver_install(&cfg, &mut handle))?;
            let mut addr = [0u8; 6];
            if sys::esp_read_mac(addr.as_mut_ptr(), sys::esp_mac_type_t_ESP_MAC_ETH) == sys::ESP_OK {
                esp!(sys::esp_eth_ioctl(handle, sys::esp_eth_io_cmd_t_ETH_CMD_S_MAC_ADDR, addr.as_mut_ptr().cast()))?;
            }
            let netif = EspNetif::new_with_conf(conf)?;
            hostname(netif.handle());
            let glue = sys::esp_eth_new_netif_glue(handle);
            if glue.is_null() {
                return Err(EspError::from_infallible::<{ sys::ESP_ERR_NO_MEM }>());
            }
            esp!(sys::esp_netif_attach(netif.handle(), glue as *mut c_void))?;
            esp!(sys::esp_eth_start(handle))?;
            log::info!("Ethernet: CH390 on SPI2 (SCLK {sclk}, MOSI {mosi}, MISO {miso}, CS {cs}, INT {int}, {} MHz), waiting for the link", SPI_HZ / 1_000_000);
            Ok(Ch390 { handle, netif })
        }
    }

    /// The netif.
    pub fn netif(&self) -> &EspNetif {
        &self.netif
    }

    /// The PHY reports a link (the glue sets the netif up on
    /// `ETHERNET_EVENT_CONNECTED`, down on `ETHERNET_EVENT_DISCONNECTED`).
    pub fn is_connected(&self) -> bool {
        unsafe { sys::esp_netif_is_netif_up(self.netif.handle()) }
    }

    /// The link is up and the interface has an address.
    pub fn is_up(&self) -> bool {
        self.is_connected() && self.netif.get_ip_info().is_ok_and(|i| !i.ip.is_unspecified())
    }

    /// The link's speed (Mbit/s) and duplex, while it is up.
    pub fn link(&self) -> Option<(u32, bool)> {
        if !self.is_connected() {
            return None;
        }
        let mut speed: sys::eth_speed_t = 0;
        let mut duplex: sys::eth_duplex_t = 0;
        unsafe {
            esp!(sys::esp_eth_ioctl(self.handle, sys::esp_eth_io_cmd_t_ETH_CMD_G_SPEED, (&raw mut speed).cast())).ok()?;
            esp!(sys::esp_eth_ioctl(self.handle, sys::esp_eth_io_cmd_t_ETH_CMD_G_DUPLEX_MODE, (&raw mut duplex).cast())).ok()?;
        }
        Some((if speed == sys::eth_speed_t_ETH_SPEED_100M { 100 } else { 10 }, duplex == sys::eth_duplex_t_ETH_DUPLEX_FULL))
    }
}
