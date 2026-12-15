//! The Wi-Fi station, the C5's only network: joins the network stored in
//! NVS (`wifi_ssid`, `wifi_pass`: the console's `wifi set`, or
//! `hub/wifi/set` once the hub is reachable). firmware/s31hub's station
//! with the coexistence set up between its start and its connect
//! ([`crate::coex::wifi_started`]), a scan for the coexistence gates
//! ([`Station::scan`]), and no network name in the log.

use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::sys::{self, ESP_ERR_INVALID_ARG, EspError};
use esp_idf_svc::wifi::{AuthMethod, ClientConfiguration, Configuration, EspWifi};
use log::{info, warn};

use crate::settings;

/// The station.
pub struct Station {
    wifi: EspWifi<'static>,
}

/// The stored network, if any.
pub fn stored() -> Option<(String, String)> {
    let ssid = settings::get("wifi_ssid").filter(|s| !s.is_empty())?;
    Some((ssid, settings::get("wifi_pass").unwrap_or_default()))
}

fn invalid() -> EspError {
    EspError::from_infallible::<ESP_ERR_INVALID_ARG>()
}

impl Station {
    /// Starts the station on `modem` and joins `ssid`.
    pub fn start(
        modem: Modem<'static>,
        sys_loop: EspSystemEventLoop,
        ssid: &str,
        pass: &str,
    ) -> Result<Station, EspError> {
        let wifi = EspWifi::new(modem, sys_loop, settings::partition())?;
        zrh_espapp::names::set_hostname(wifi.sta_netif().handle());
        let mut s = Station { wifi };
        s.join(ssid, pass)?;
        Ok(s)
    }

    /// (Re)joins `ssid` with `pass` (open without one).
    pub fn join(&mut self, ssid: &str, pass: &str) -> Result<(), EspError> {
        let conf = ClientConfiguration {
            ssid: ssid.try_into().map_err(|_| invalid())?,
            password: pass.try_into().map_err(|_| invalid())?,
            auth_method: if pass.is_empty() { AuthMethod::None } else { AuthMethod::WPA2Personal },
            ..Default::default()
        };
        if self.wifi.is_started()? {
            let _ = self.wifi.disconnect();
        }
        self.wifi.set_configuration(&Configuration::Client(conf))?;
        if !self.wifi.is_started()? {
            self.wifi.start()?;
            crate::coex::wifi_started();
        }
        self.wifi.connect()?;
        info!("Wi-Fi: joining the stored network");
        Ok(())
    }

    /// Associated with the access point.
    pub fn connected(&self) -> bool {
        self.wifi.is_connected().unwrap_or(false)
    }

    /// Asks again after a loss (the network loop, now and then).
    pub fn retry(&mut self) {
        if let Err(e) = self.wifi.connect() {
            warn!("Wi-Fi: connect: {e}");
        }
    }

    /// The station's netif.
    pub fn netif(&self) -> &esp_idf_svc::netif::EspNetif {
        self.wifi.sta_netif()
    }

    /// One active scan of every channel of the band (blocking): how many
    /// access points answered and how long it took. No names.
    pub fn scan(&mut self) -> Result<(u16, u64), EspError> {
        let t = std::time::Instant::now();
        sys::esp!(unsafe { sys::esp_wifi_scan_start(core::ptr::null(), true) })?;
        let mut n = 0u16;
        sys::esp!(unsafe { sys::esp_wifi_scan_get_ap_num(&mut n) })?;
        sys::esp!(unsafe { sys::esp_wifi_clear_ap_list() })?;
        Ok((n, t.elapsed().as_millis() as u64))
    }
}
