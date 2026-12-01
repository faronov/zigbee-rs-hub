//! The updater's network: the board's wired network if it has one
//! (`crate::board::start_wired`: the lite board's Ethernet), the Wi-Fi
//! station with the hub's settings (NVS `wifi_ssid`, `wifi_pass` in the
//! board's settings namespace), and an open access point
//! `zrh-safeboot-XXXX` (192.168.4.1) when neither has an address within
//! [`AP_AFTER_S`] (the station keeps trying). The Wi-Fi driver keeps
//! nothing in NVS.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use embedded_svc::wifi::{AccessPointConfiguration, AuthMethod, ClientConfiguration, Configuration};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::wifi::{BlockingWifi, EspWifi};
use log::{info, warn};

use crate::nvs::Settings;
use crate::state::ST;

/// Seconds without an address before the access point comes up too.
pub const AP_AFTER_S: u64 = 45;

static UP: AtomicBool = AtomicBool::new(false);

/// The station has an address (or the access point is up).
pub fn up() -> bool {
    UP.load(Ordering::Acquire)
}

fn note(s: String) {
    info!("network: {s}");
    ST.lock().unwrap().network = s;
}

/// The wired network has an address.
#[allow(dead_code)]
pub fn wired_up(ip: &str) {
    note(format!("eth {ip}"));
    UP.store(true, Ordering::Release);
}

fn ap_conf() -> AccessPointConfiguration {
    let mut mac = [0u8; 6];
    unsafe { esp_idf_svc::sys::esp_read_mac(mac.as_mut_ptr(), esp_idf_svc::sys::esp_mac_type_t_ESP_MAC_WIFI_SOFTAP) };
    let ssid = format!("zrh-safeboot-{:02X}{:02X}", mac[4], mac[5]);
    AccessPointConfiguration { ssid: ssid.as_str().try_into().unwrap_or_default(), auth_method: AuthMethod::None, ..Default::default() }
}

fn run(settings: &Settings) -> Result<(), esp_idf_svc::sys::EspError> {
    let sys_loop = EspSystemEventLoop::take()?;
    let (modem, wired) = crate::board::split(Peripherals::take()?);
    crate::board::start_wired(wired, sys_loop.clone());
    // No NVS: the driver keeps its settings in RAM only.
    let wifi = Box::leak(Box::new(BlockingWifi::wrap(EspWifi::new(modem, sys_loop.clone(), None)?, sys_loop)?));
    let Some(ssid) = settings.ssid.clone() else {
        // A wired network first, if the board has one.
        let started = crate::state::uptime_s();
        while !up() && crate::state::uptime_s() < started + AP_AFTER_S {
            std::thread::sleep(Duration::from_secs(1));
        }
        if up() {
            return Ok(());
        }
        wifi.set_configuration(&Configuration::AccessPoint(ap_conf()))?;
        wifi.start()?;
        UP.store(true, Ordering::Release);
        note(format!("ap {} (no Wi-Fi settings) 192.168.4.1", ap_conf().ssid));
        return Ok(());
    };
    let client = ClientConfiguration {
        ssid: ssid.as_str().try_into().unwrap_or_default(),
        password: settings.pass.as_str().try_into().unwrap_or_default(),
        auth_method: if settings.pass.is_empty() { AuthMethod::None } else { AuthMethod::WPA2Personal },
        ..Default::default()
    };
    wifi.set_configuration(&Configuration::Client(client.clone()))?;
    wifi.start()?;
    let started = crate::state::uptime_s();
    let mut ap = false;
    loop {
        match wifi.connect().and_then(|()| wifi.wait_netif_up()) {
            Ok(()) => {
                let ip = wifi.wifi().sta_netif().get_ip_info().map(|i| i.ip.to_string()).unwrap_or_default();
                note(format!("sta {ssid} {ip}{}", if ap { " (and ap 192.168.4.1)" } else { "" }));
                UP.store(true, Ordering::Release);
                // Watch the link; reconnect when it drops.
                while wifi.is_connected().unwrap_or(false) {
                    std::thread::sleep(Duration::from_secs(2));
                }
                warn!("network: Wi-Fi lost");
            }
            Err(e) => warn!("network: {ssid}: {e}"),
        }
        if !ap && !up() && crate::state::uptime_s() >= started + AP_AFTER_S {
            ap = true;
            let _ = wifi.disconnect();
            wifi.set_configuration(&Configuration::Mixed(client.clone(), ap_conf()))?;
            UP.store(true, Ordering::Release);
            note(format!("ap {} 192.168.4.1 ({ssid} gives no address yet)", ap_conf().ssid));
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// Starts the network on a thread.
pub fn start(settings: &Settings) {
    let settings = Settings { ssid: settings.ssid.clone(), pass: settings.pass.clone(), ..Default::default() };
    let spawned = std::thread::Builder::new().stack_size(6144).spawn(move || {
        if let Err(e) = run(&settings) {
            note(format!("none: {e}"));
        }
    });
    if let Err(e) = spawned {
        note(format!("none: thread: {e}"));
    }
}
