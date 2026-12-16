//! The network, on the main task after the start: the Wi-Fi station (the
//! C5's only network) when one is stored. Each turn (500 ms) the state is
//! read, the mDNS interface follows it (`zrh_espapp::names`, answered
//! between the turns, with the BOOT button read every 50 ms: `button`), and
//! at the first address the HTTP server starts (web UI, `/api`) for the rest
//! of the boot. firmware/s31hub's loop without Ethernet.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::netif::EspNetif;
use log::{info, warn};
use serde_json::{Value as J, json};
use zrh_espapp::names::{self, Iface};

use crate::wifi::Station;

#[derive(Clone, Default, PartialEq)]
struct IfState {
    link: bool,
    ip: Option<Iface>,
}

#[derive(Default)]
struct State {
    wifi: IfState,
    stored: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// The station, once started (the console's `wifi scan` uses it too).
static STATION: Mutex<Option<Station>> = Mutex::new(None);
/// `hub/wifi/set` or `wifi set` stored new credentials: the loop (re)joins.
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

/// `hub/system` `wifi` (no network name: the console's `hub` prints it).
pub fn wifi_info() -> J {
    with(|s| {
        json!({
            "built": true,
            "stored": s.stored,
            "connected": s.wifi.link,
            "ip": text(s.wifi.ip),
            "setup_ap": false,
            "coex": crate::coex::status_json(),
        })
    })
}

/// Stores the station's network (`hub/wifi/set`, `wifi set`); the network
/// loop joins it at once.
pub fn configure(ssid: &str, pass: &str) -> Result<(), String> {
    crate::settings::set("wifi_ssid", Some(ssid))?;
    crate::settings::set("wifi_pass", Some(pass))?;
    WIFI_CHANGED.store(true, Ordering::Relaxed);
    Ok(())
}

/// Forgets the station's network (`wifi clear`); the station stops at the
/// next boot.
pub fn clear() -> Result<(), String> {
    crate::settings::set("wifi_ssid", None)?;
    crate::settings::set("wifi_pass", None)
}

/// One Wi-Fi scan (console `wifi scan`): the access points' count and the
/// time, while the in-process NCP keeps receiving (a coexistence gate).
pub fn scan() -> Result<String, String> {
    let mut g = STATION.lock().unwrap();
    let s = g.as_mut().ok_or("the Wi-Fi station is not running (`wifi set` first)")?;
    let (n, ms) = s.scan().map_err(|e| e.to_string())?;
    Ok(format!("Wi-Fi scan: {n} access points in {ms} ms"))
}

/// The network loop's parts.
pub struct Parts {
    /// The default event loop (it lives as long as a handle to it).
    pub sys_loop: EspSystemEventLoop,
    pub modem: Option<Modem<'static>>,
}

/// Runs the network for the rest of the boot (never returns).
pub fn run(parts: Parts) -> ! {
    names::init(crate::board::ID);
    #[cfg(feature = "boot-trace")]
    crate::trace::step(b'K');
    let events = parts.sys_loop;
    let mut modem = parts.modem;
    let stored = crate::wifi::stored().is_some();
    with(|s| s.stored = stored);
    WIFI_CHANGED.store(stored, Ordering::Relaxed);
    if !stored {
        warn!("Wi-Fi: no network stored: `wifi set <ssid> <password>` on the console");
    }
    let mut last_retry = Instant::now();
    let mut was_up = false;
    let mut button = crate::button::Button::new();
    loop {
        if WIFI_CHANGED.swap(false, Ordering::Relaxed)
            && let Some((ssid, pass)) = crate::wifi::stored()
        {
            with(|s| s.stored = true);
            let mut sta = STATION.lock().unwrap();
            let r = match (sta.as_mut(), modem.take()) {
                (Some(s), _) => s.join(&ssid, &pass),
                (None, Some(m)) => {
                    crate::entropy::radio_start(|| Station::start(m, events.clone(), &ssid, &pass)).map(|s| {
                        *sta = Some(s);
                    })
                }
                (None, None) => Ok(()),
            };
            if let Err(e) = r {
                warn!("Wi-Fi: {e}");
            }
        }
        let w = STATION.lock().unwrap().as_mut().map(|s| {
            let link = s.connected();
            if !link && last_retry.elapsed() > Duration::from_secs(30) {
                last_retry = Instant::now();
                s.retry();
            }
            IfState { link, ip: link.then(|| ip_of(s.netif())).flatten() }
        });
        if let Some(w) = w {
            changed(&w, with(|st| std::mem::replace(&mut st.wifi, w.clone())));
        }
        let lan: Vec<Iface> = with(|s| s.wifi.ip.into_iter().collect());
        names::lan(&lan);
        let up = !lan.is_empty();
        if up != was_up {
            was_up = up;
            zrh_espapp::logs::network_changed(up);
            if up {
                crate::start_server();
            }
        }
        for _ in 0..10 {
            button.poll();
            names::wait(Duration::from_millis(50));
        }
    }
}

/// Logs a change of the station.
fn changed(now: &IfState, before: IfState) {
    if *now == before {
        return;
    }
    match (now.link, text(now.ip)) {
        (true, Some(ip)) => {
            let url = names::url().map(|u| format!(", {u}")).unwrap_or_default();
            info!("Wi-Fi: up, {ip}: http://{}/{url}", ip.split('/').next().unwrap_or_default());
        }
        (true, None) => info!("Wi-Fi: associated, waiting for DHCP"),
        (false, _) if before.link => warn!("Wi-Fi: link down"),
        _ => {}
    }
}
