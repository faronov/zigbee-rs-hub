//! The network, on the main task after the start: Ethernet first (RGMII,
//! DHCP), the Wi-Fi station when one is stored (feature `wifi`). Each turn
//! (500 ms) the state is read, the mDNS interfaces follow it
//! (`zrh_espapp::names`, answered between the turns, with the BOOT button
//! read every 50 ms: `button`), and at the first address the HTTP server
//! starts (web UI, `/api`) for the rest of the boot.

use std::sync::Mutex;
#[cfg(feature = "wifi")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
#[cfg(feature = "wifi")]
use std::time::Instant;

use esp_idf_svc::eventloop::EspSystemEventLoop;
#[cfg(feature = "wifi")]
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::netif::EspNetif;
use log::{info, warn};
use serde_json::{Value as J, json};
use zrh_espapp::names::{self, Iface};

use crate::eth;

/// What `hub/system` reports of an interface.
#[derive(Clone, Default, PartialEq)]
struct IfState {
    link: bool,
    ip: Option<Iface>,
    detail: String,
}

#[derive(Default)]
struct State {
    eth: IfState,
    eth_error: Option<String>,
    wifi: IfState,
    wifi_ssid: Option<String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// `hub/wifi/set` stored new credentials: the loop (re)joins.
#[cfg(feature = "wifi")]
static WIFI_CHANGED: AtomicBool = AtomicBool::new(false);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(STATE.lock().unwrap().get_or_insert_with(State::default))
}

fn ip_of(netif: &EspNetif) -> Option<Iface> {
    let i = netif.get_ip_info().ok()?;
    let ip = i.ip.octets();
    (ip != [0; 4]).then_some((ip, i.subnet.mask.0))
}

fn text(ip: Option<Iface>) -> Option<String> {
    ip.map(|(a, p)| format!("{}.{}.{}.{}/{p}", a[0], a[1], a[2], a[3]))
}

/// `hub/system` `ethernet`.
pub fn eth_info() -> J {
    with(|s| {
        json!({
            "phy": crate::board::ethernet::PHY,
            "link": s.eth.link,
            "ip": text(s.eth.ip),
            "detail": s.eth.detail,
            "error": s.eth_error,
        })
    })
}

/// `hub/system` `wifi`; `timer_skips`: the driver's timer arms the guard
/// skipped (`zrh_espapp::wifiguard`), when any.
pub fn wifi_info() -> J {
    let mut v = with(|s| {
        json!({
            "built": cfg!(feature = "wifi"),
            "experimental": true,
            "ssid": s.wifi_ssid,
            "connected": s.wifi.link,
            "ip": text(s.wifi.ip),
            "setup_ap": false,
        })
    });
    let skips = zrh_espapp::wifiguard::timer_skips();
    if skips > 0 {
        v["timer_skips"] = skips.into();
    }
    v
}

/// Stores the station's network (`hub/wifi/set`); the network loop joins
/// it at once.
#[cfg(feature = "wifi")]
pub fn configure(ssid: &str, pass: &str) -> Result<(), String> {
    crate::settings::set("wifi_ssid", Some(ssid))?;
    crate::settings::set("wifi_pass", Some(pass))?;
    WIFI_CHANGED.store(true, Ordering::Relaxed);
    Ok(())
}

/// Forgets the station's network (`wifi clear`); the station stops at the
/// next boot.
#[cfg(feature = "wifi")]
pub fn clear() -> Result<(), String> {
    crate::settings::set("wifi_ssid", None)?;
    crate::settings::set("wifi_pass", None)
}

/// The network loop's parts.
pub struct Parts {
    /// The default event loop: Ethernet's and Wi-Fi's events (it lives as
    /// long as a handle to it).
    pub sys_loop: EspSystemEventLoop,
    #[cfg(feature = "wifi")]
    pub modem: Option<Modem<'static>>,
}

/// Runs the network for the rest of the boot (never returns).
pub fn run(parts: Parts) -> ! {
    names::init(crate::board::ID);
    let eth = match eth::start() {
        Ok(e) => Some(e),
        Err(e) => {
            warn!("Ethernet: not started: {e}");
            with(|s| s.eth_error = Some(e.to_string()));
            None
        }
    };
    // Held for the boot (a binding, not `_`).
    let _events = parts.sys_loop;
    #[cfg(feature = "wifi")]
    let (mut modem, mut sta) = (parts.modem, None::<crate::wifi::Station>);
    #[cfg(feature = "wifi")]
    WIFI_CHANGED.store(crate::wifi::stored().is_some(), Ordering::Relaxed);
    #[cfg(feature = "wifi")]
    let mut last_retry = Instant::now();
    let mut was_up = false;
    let mut button = crate::button::Button::new();
    loop {
        let e = eth.as_ref().map(|e| {
            let link = e.link();
            let detail = link.map_or("no link".into(), |(m, full)| {
                format!("{m} Mbit/s {}", if full { "full duplex" } else { "half duplex" })
            });
            IfState { link: link.is_some(), ip: link.and_then(|_| ip_of(e.netif())), detail }
        });
        #[cfg(feature = "wifi")]
        {
            if WIFI_CHANGED.swap(false, Ordering::Relaxed)
                && let Some((ssid, pass)) = crate::wifi::stored()
            {
                let r = match (&mut sta, modem.take()) {
                    (Some(s), _) => s.join(&ssid, &pass),
                    (None, Some(m)) => {
                        crate::entropy::radio_start(|| crate::wifi::Station::start(m, _events.clone(), &ssid, &pass))
                            .map(|s| {
                                sta = Some(s);
                            })
                    }
                    (None, None) => Ok(()),
                };
                if let Err(e) = r {
                    warn!("Wi-Fi: {ssid:?}: {e}");
                }
                // The join's connect is running: the next retry is due 30 s
                // after it, not in this turn (ESP-IDF refuses a second
                // connect with ESP_ERR_WIFI_CONN).
                last_retry = Instant::now();
                with(|s| s.wifi_ssid = Some(ssid));
            }
            if let Some(s) = &mut sta {
                let link = s.connected();
                if !link && last_retry.elapsed() > Duration::from_secs(30) {
                    last_retry = Instant::now();
                    s.retry();
                }
                let w = IfState { link, ip: link.then(|| ip_of(s.netif())).flatten(), detail: s.ssid().to_string() };
                changed("Wi-Fi", &w, with(|st| std::mem::replace(&mut st.wifi, w.clone())));
            }
        }
        if let Some(e) = e {
            changed("Ethernet", &e, with(|st| std::mem::replace(&mut st.eth, e.clone())));
        }
        let lan: Vec<Iface> = with(|s| [s.eth.ip, s.wifi.ip].into_iter().flatten().collect());
        names::lan(&lan);
        let up = !lan.is_empty();
        if up != was_up {
            was_up = up;
            zrh_espapp::logs::network_changed(up);
            if up {
                crate::start_server();
            }
        }
        // The BOOT button every 50 ms; DNS meanwhile.
        for _ in 0..10 {
            button.poll();
            names::wait(Duration::from_millis(50));
        }
    }
}

/// Logs a change of an interface.
fn changed(name: &str, now: &IfState, before: IfState) {
    if *now == before {
        return;
    }
    match (now.link, text(now.ip)) {
        (true, Some(ip)) => {
            let url = names::url().map(|u| format!(", {u}")).unwrap_or_default();
            info!("{name}: {} up, {ip}: http://{}/{url}", now.detail, ip.split('/').next().unwrap_or_default());
        }
        (true, None) => info!("{name}: {} up, waiting for DHCP", now.detail),
        (false, _) if before.link => warn!("{name}: link down"),
        _ => {}
    }
}
