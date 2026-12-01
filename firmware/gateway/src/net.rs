//! Network: Ethernet first, the Wi-Fi station as the fallback.
//!
//! - Ethernet (when the board has it) starts at boot and is the default
//!   route whenever it has an address ([`eth`](crate::eth)).
//! - The Wi-Fi station (credentials from `wifi set` on the console or
//!   `hub/wifi/set`, NVS `zrh`) starts when Ethernet has had no address
//!   for [`FALLBACK_AFTER`] (at boot or later) and then stays up. New
//!   credentials take effect at once: the station reconnects with them, or
//!   starts if it had none. Wi-Fi keeps its configuration in RAM only
//!   (SONOFF's NVS stays as it is).
//! - Whenever some interface has an address or none has any more, the
//!   callback given to [`start`] runs (the hub's HTTP server, SNTP).
//!
//! **Without PSRAM** (the no-PSRAM profile, the lite edition) one thread
//! ([`exclusive`]) runs both, one at a time: the station would not fit
//! next to the hub with Ethernet in use (25–54 KiB of internal RAM,
//! measured, by sdkconfig). Ethernet is preferred. On a board with
//! Ethernet the station is the fallback only where the image's limits
//! name the heap it needs (`Resources::wifi_fallback_min_free`: the lite
//! edition's 68 KiB; the SLZB-06's full Wi-Fi stays Ethernet-only): it
//! starts after [`FALLBACK_AFTER`] without an Ethernet address and only
//! with that much internal heap free (`wifi` says otherwise why not);
//! once Ethernet has had an address for [`RETURN_AFTER`] the station is
//! stopped and its driver de-initialised (`esp_wifi_deinit`: its RAM back
//! to the heap, the RNG back to its SAR-ADC source, `entropy`). The
//! Ethernet driver stays installed, so a cable plugged in again is seen.
//! Without an Ethernet driver (none on the board, the setting `eth` =
//! `off`: console `net eth off`) the station is the uplink and starts at
//! once. `wifi` = `off` (console `wifi off`) keeps the station off.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use embedded_svc::wifi::{AuthMethod, ClientConfiguration, Configuration};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::sys::{EspError, esp};
use esp_idf_svc::wifi::{BlockingWifi, EspWifi};
use log::{info, warn};
use serde_json::{Value as J, json};

use crate::settings;

/// Ethernet without an address this long starts the Wi-Fi station.
pub const FALLBACK_AFTER: Duration = Duration::from_secs(10);
/// Without PSRAM: Ethernet with an address this long stops the station.
pub const RETURN_AFTER: Duration = Duration::from_secs(5);
/// Without PSRAM: a station that could not start is tried again after
/// this long.
const WIFI_RETRY: Duration = Duration::from_secs(30);
/// Without PSRAM: a connection attempt that has not come up is made again
/// after this long.
const CONNECT_RETRY: Duration = Duration::from_secs(10);
/// Without PSRAM: a station stopped less than [`FLAP_WINDOW`] ago starts
/// again only after this long without Ethernet (a flapping link does not
/// start and stop the Wi-Fi driver every few seconds).
const FLAP_FALLBACK: Duration = Duration::from_secs(60);
const FLAP_WINDOW: Duration = Duration::from_secs(120);

/// Network state for the console, the LED and `hub/system`.
#[derive(Debug, Default, Clone)]
pub struct NetState {
    /// Ethernet: `-` (none on the board), `down (no link)`, `up 192.0.2.10`.
    pub eth: String,
    /// Wi-Fi state text.
    pub wifi: String,
    /// Ethernet has an address.
    pub eth_up: bool,
    /// The station has an address.
    pub wifi_up: bool,
    /// Ethernet's address.
    pub eth_ip: String,
    /// The station's SSID and address.
    pub wifi_ssid: String,
    pub wifi_ip: String,
}

impl NetState {
    /// Some interface has an address.
    pub fn up(&self) -> bool {
        self.eth_up || self.wifi_up
    }
}

/// Current network state.
pub static STATE: Mutex<NetState> = Mutex::new(NetState {
    eth: String::new(),
    wifi: String::new(),
    eth_up: false,
    wifi_up: false,
    eth_ip: String::new(),
    wifi_ssid: String::new(),
    wifi_ip: String::new(),
});

/// Runs when the network comes up (some address) or goes down (none).
type OnUp = Box<dyn Fn(bool) + Send + Sync>;
static ON_UP: OnceLock<OnUp> = OnceLock::new();

fn update(f: impl FnOnce(&mut NetState)) {
    let (before, after) = {
        let mut s = STATE.lock().unwrap();
        let before = s.up();
        f(&mut s);
        (before, s.up())
    };
    if before != after
        && let Some(cb) = ON_UP.get()
    {
        cb(after);
    }
}

/// Some interface has an address.
pub fn up() -> bool {
    STATE.lock().unwrap().up()
}

/// What the network needs.
pub struct NetParts {
    /// Wi-Fi radio.
    pub modem: Modem<'static>,
    /// Ethernet (Dongle-M).
    #[cfg(esp32)]
    pub eth: Option<crate::eth::EthParts>,
}

/// What the station needs until it starts (no credentials at boot).
struct Pending {
    modem: Modem<'static>,
    sys_loop: EspSystemEventLoop,
    has_eth: bool,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);
/// Credentials to switch to (the station runs).
static SWITCH: Mutex<Option<(String, String)>> = Mutex::new(None);

/// Starts Ethernet and the Wi-Fi fallback (own threads); `on_up` runs
/// when the network comes up or goes down.
pub fn start(parts: NetParts, on_up: impl Fn(bool) + Send + Sync + 'static) {
    let _ = ON_UP.set(Box::new(on_up));
    let sys_loop = match EspSystemEventLoop::take() {
        Ok(l) => l,
        Err(e) => {
            warn!("event loop: {e}");
            return;
        }
    };
    update(|s| s.eth = "-".into());
    if cfg!(not(esp_idf_spiram)) {
        exclusive(parts, sys_loop);
        return;
    }
    #[allow(unused_mut)]
    let mut has_eth = false;
    #[cfg(esp32)]
    if let Some(eth) = parts.eth {
        has_eth = true;
        crate::eth::start(eth, sys_loop.clone(), |text: String, up, ip: String| {
            update(|s| {
                s.eth = text;
                s.eth_up = up;
                s.eth_ip = ip;
            })
        });
        info!("ethernet started; {}", crate::esp::memory_report());
    }
    let pending = Pending { modem: parts.modem, sys_loop, has_eth };
    match settings::get("wifi_ssid") {
        Some(ssid) => spawn(pending, ssid, settings::get("wifi_pass").unwrap_or_default()),
        None => {
            update(|s| s.wifi = "not configured (console: wifi set <ssid> <password>, or Settings in the web UI)".into());
            *PENDING.lock().unwrap() = Some(pending);
        }
    }
}

/// Stores new credentials and uses them now: the station reconnects, or
/// starts (after the Ethernet fallback wait) if it had none.
pub fn configure(ssid: &str, pass: &str) -> Result<(), String> {
    if ssid.is_empty() || ssid.len() > 32 || pass.len() > 64 {
        return Err("SSID 1–32 bytes, password up to 64".into());
    }
    settings::set("wifi_ssid", Some(ssid))?;
    settings::set("wifi_pass", Some(pass))?;
    if cfg!(not(esp_idf_spiram)) {
        // The network thread picks them up.
        *SWITCH.lock().unwrap() = Some((ssid.to_string(), pass.to_string()));
        return Ok(());
    }
    let pending = PENDING.lock().unwrap().take();
    match pending {
        Some(p) => spawn(p, ssid.to_string(), pass.to_string()),
        None => *SWITCH.lock().unwrap() = Some((ssid.to_string(), pass.to_string())),
    }
    Ok(())
}

fn spawn(p: Pending, ssid: String, pass: String) {
    let spawned = hub_coord::thread::spawn("wifi", 6144, move || {
        if p.has_eth {
            wait_for_fallback();
        }
        if let Err(e) = wifi(p.modem, p.sys_loop, ssid, &pass) {
            warn!("wifi: {e}");
            update(|s| {
                s.wifi = format!("error: {e}");
                s.wifi_up = false;
            });
        }
    });
    if let Err(e) = spawned {
        warn!("wifi: thread: {e}");
        update(|s| s.wifi = format!("thread: {e}"));
    }
}

/// Returns once Ethernet has had no address for [`FALLBACK_AFTER`].
fn wait_for_fallback() {
    let mut down_since = Instant::now();
    loop {
        if STATE.lock().unwrap().eth_up {
            down_since = Instant::now();
            update(|s| s.wifi = "standby (Ethernet up)".into());
        } else if down_since.elapsed() >= FALLBACK_AFTER {
            info!("wifi: no Ethernet address for {} s, starting the station", FALLBACK_AFTER.as_secs());
            return;
        } else {
            update(|s| s.wifi = "standby (waiting for Ethernet)".into());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn client(ssid: &str, pass: &str) -> Configuration {
    Configuration::Client(ClientConfiguration {
        ssid: ssid.try_into().unwrap_or_default(),
        password: pass.try_into().unwrap_or_default(),
        auth_method: if pass.is_empty() { AuthMethod::None } else { AuthMethod::WPA2Personal },
        ..Default::default()
    })
}

fn wifi(modem: Modem<'static>, sys_loop: EspSystemEventLoop, ssid: String, pass: &str) -> Result<(), EspError> {
    // The radio starts: not while `entropy::fill` has its ADC source on.
    let mut wifi = crate::entropy::radio_start(|| {
        let mut wifi = BlockingWifi::wrap(EspWifi::new(modem, sys_loop.clone(), None)?, sys_loop)?;
        wifi.set_configuration(&client(&ssid, pass))?;
        wifi.start()?;
        Ok::<_, EspError>(wifi)
    })?;
    info!("wifi: station started; {}", crate::esp::memory_report());
    let e = run_station(&mut wifi, ssid);
    // The driver goes with an error: the RNG back to its SAR-ADC source.
    crate::entropy::radio_stop(|| drop(wifi));
    Err(e)
}

/// The station's connect loop; returns only with an error.
fn run_station(wifi: &mut BlockingWifi<EspWifi<'static>>, mut ssid: String) -> EspError {
    // Mains powered: modem sleep (the default) holds frames to the hub
    // until the next DTIM beacon, adding 100-300 ms and lost pings.
    if let Err(e) = esp!(unsafe { esp_idf_svc::sys::esp_wifi_set_ps(esp_idf_svc::sys::wifi_ps_type_t_WIFI_PS_NONE) }) {
        return e;
    }
    loop {
        if let Some((s, p)) = SWITCH.lock().unwrap().take() {
            info!("wifi: switching to {s:?}");
            let _ = wifi.disconnect();
            if let Err(e) = wifi.set_configuration(&client(&s, &p)) {
                return e;
            }
            ssid = s;
        }
        update(|s| {
            s.wifi = format!("connecting to {ssid:?}");
            s.wifi_ssid = ssid.clone();
        });
        match wifi.connect().and_then(|_| wifi.wait_netif_up()) {
            Ok(()) => {
                let ip = wifi.wifi().sta_netif().get_ip_info().map(|i| i.ip.to_string()).unwrap_or_default();
                info!("wifi: up {ip}");
                update(|s| {
                    s.wifi = format!("up {ip}");
                    s.wifi_ip = ip;
                    s.wifi_up = true;
                });
                while wifi.is_connected().unwrap_or(false) && SWITCH.lock().unwrap().is_none() {
                    std::thread::sleep(Duration::from_secs(1));
                }
                warn!("wifi: disconnected");
                update(|s| {
                    s.wifi = "disconnected".into();
                    s.wifi_ip.clear();
                    s.wifi_up = false;
                });
            }
            Err(e) => {
                warn!("wifi: connect failed: {e}");
                update(|s| s.wifi = format!("connect failed: {e}"));
            }
        }
        let _ = wifi.disconnect();
        if SWITCH.lock().unwrap().is_none() {
            std::thread::sleep(Duration::from_secs(5));
        }
    }
}

/// `hub/system` `network_mode`: `exclusive` (no PSRAM: Ethernet or the
/// Wi-Fi station, one at a time) or `fallback` (the station after
/// Ethernet, both kept up).
pub fn mode() -> &'static str {
    if cfg!(esp_idf_spiram) { "fallback" } else { "exclusive" }
}

/// Without PSRAM: the station is off (setting `wifi` = `off`).
static WIFI_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Without PSRAM: keep the station off (`false`), or let it run when
/// Ethernet has no address (`true`, the default); stored, applied now.
pub fn set_wifi_enabled(on: bool) -> Result<(), String> {
    settings::set("wifi", (!on).then_some("off"))?;
    WIFI_OFF.store(!on, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

/// Without PSRAM: whether the board's Ethernet driver runs (setting `eth`,
/// default on).
pub fn eth_enabled() -> bool {
    settings::get("eth").as_deref() != Some("off")
}

/// The no-PSRAM network thread: Ethernet, else the Wi-Fi station, never
/// both (module docs).
fn exclusive(parts: NetParts, sys_loop: EspSystemEventLoop) {
    #[cfg(esp32)]
    let eth = parts.eth.filter(|_| {
        let on = eth_enabled();
        if !on {
            info!("ethernet: off (setting eth=off): Wi-Fi only");
            update(|s| s.eth = "off (setting)".into());
        }
        on
    });
    let modem = parts.modem;
    WIFI_OFF.store(settings::get("wifi").as_deref() == Some("off"), std::sync::atomic::Ordering::Relaxed);
    let spawned = hub_coord::thread::spawn("net", 6144, move || {
        #[cfg(esp32)]
        let eth = eth.and_then(|p| match crate::eth::install(p, sys_loop.clone()) {
            Ok(d) => {
                info!("ethernet started; {}", crate::esp::memory_report());
                Some(d)
            }
            Err(e) => {
                warn!("ethernet: {e}");
                update(|s| s.eth = format!("error: {e}"));
                None
            }
        });
        #[cfg(not(esp32))]
        let eth: Option<()> = None;
        // The modem is the station's whenever it runs (one at a time).
        std::mem::forget(modem);
        let mut n = Exclusive { has_eth: eth.is_some(), ..Exclusive::default() };
        if n.has_eth {
            update(|s| s.wifi = "standby (waiting for Ethernet)".into());
        }
        loop {
            #[cfg(esp32)]
            if let Some(d) = &eth {
                n.ethernet(crate::eth::state(d));
            }
            n.tick(&sys_loop);
            std::thread::sleep(Duration::from_millis(500));
        }
    });
    if let Err(e) = spawned {
        warn!("network thread: {e}");
        update(|s| s.wifi = format!("thread: {e}"));
    }
}

/// The station of the no-PSRAM network thread.
struct Station {
    wifi: EspWifi<'static>,
    ssid: String,
    /// The last connection attempt (`None`: make one now).
    tried: Option<Instant>,
    up: bool,
}

/// The no-PSRAM network thread's state.
#[derive(Default)]
struct Exclusive {
    has_eth: bool,
    eth_text: String,
    /// Ethernet has had an address since.
    eth_up_since: Option<Instant>,
    /// Ethernet has had no address since (`None`: up, or never checked).
    eth_down_since: Option<Instant>,
    station: Option<Station>,
    /// No station before this (a start that failed or did not fit).
    wait_until: Option<Instant>,
    /// The last Wi-Fi text (logged when it changes).
    wifi_text: String,
    /// The station was stopped for Ethernet then.
    stopped: Option<Instant>,
}

impl Exclusive {
    fn ethernet(&mut self, (text, up, ip): (String, bool, String)) {
        let now = Instant::now();
        if up {
            self.eth_up_since.get_or_insert(now);
            self.eth_down_since = None;
        } else {
            self.eth_up_since = None;
            self.eth_down_since.get_or_insert(now);
        }
        if text != self.eth_text {
            info!("ethernet: {text}");
            self.eth_text = text.clone();
            update(|s| {
                s.eth = text;
                s.eth_up = up;
                s.eth_ip = ip;
            });
        }
    }

    fn wifi_state(&mut self, text: String) {
        if text != self.wifi_text {
            info!("wifi: {text}");
            self.wifi_text = text.clone();
            update(|s| s.wifi = text);
        }
    }

    /// Ethernet is the uplink now (or will be in a moment).
    fn ethernet_wanted(&self) -> bool {
        let wait = if self.stopped.is_some_and(|t| t.elapsed() < FLAP_WINDOW) { FLAP_FALLBACK } else { FALLBACK_AFTER };
        self.has_eth && self.eth_down_since.is_none_or(|t| t.elapsed() < wait)
    }

    fn tick(&mut self, sys_loop: &EspSystemEventLoop) {
        let switch = SWITCH.lock().unwrap().take();
        let off = WIFI_OFF.load(std::sync::atomic::Ordering::Relaxed);
        // Ethernet back for RETURN_AFTER: the station goes, with its driver.
        if self.station.is_some() && self.eth_up_since.is_some_and(|t| t.elapsed() >= RETURN_AFTER) {
            self.stop("Ethernet is up");
            self.stopped = Some(Instant::now());
        }
        if self.station.is_some() && off {
            self.stop("setting wifi=off");
        }
        if self.station.is_none() {
            if switch.is_some() {
                // New credentials (from the settings): the next start now.
                self.wait_until = None;
            }
            if off {
                self.wifi_state("off (setting wifi=off; console: wifi on)".into());
                return;
            }
            if self.ethernet_wanted() {
                self.wifi_state(if self.eth_up_since.is_some() { "off (Ethernet up)".into() } else { "standby (waiting for Ethernet)".into() });
                return;
            }
            // The fallback where the image's limits allow one (with the
            // board's Ethernet driver running); the uplink without it.
            let min_free = zrh_espapp::resources::get().wifi_fallback_min_free;
            if self.has_eth && min_free.is_none() {
                self.wifi_state("off (no PSRAM: Ethernet only; `net eth off` for Wi-Fi only)".into());
                return;
            }
            let Some(ssid) = settings::get("wifi_ssid") else {
                self.wifi_state("not configured (console: wifi set <ssid> <password>, or Settings in the web UI)".into());
                return;
            };
            if self.wait_until.is_some_and(|t| Instant::now() < t) {
                return;
            }
            let (free, _) = zrh_espapp::logs::internal_heap();
            if let Some(min) = min_free.filter(|&m| self.has_eth && free < m) {
                self.wifi_state(format!(
                    "off: {} KiB of internal RAM free, the station needs {} KiB (fewer devices, or Ethernet)",
                    free / 1024,
                    min / 1024
                ));
                self.wait_until = Some(Instant::now() + WIFI_RETRY);
                return;
            }
            let pass = settings::get("wifi_pass").unwrap_or_default();
            match station(sys_loop, &ssid, &pass) {
                Ok(wifi) => {
                    info!("wifi: station started; {}", crate::esp::memory_report());
                    self.station = Some(Station { wifi, ssid: ssid.clone(), tried: Some(Instant::now()), up: false });
                    self.wifi_state(format!("connecting to {ssid:?}"));
                    update(|s| s.wifi_ssid = ssid);
                }
                Err(e) => {
                    warn!("wifi: {e}; {}", crate::esp::memory_report());
                    self.wifi_state(format!("error: {e} (again in {} s)", WIFI_RETRY.as_secs()));
                    self.wait_until = Some(Instant::now() + WIFI_RETRY);
                }
            }
            return;
        }
        let Some(st) = self.station.as_mut() else { return };
        if let Some((ssid, pass)) = switch {
            info!("wifi: switching to {ssid:?}");
            let _ = st.wifi.disconnect();
            if let Err(e) = st.wifi.set_configuration(&client(&ssid, &pass)) {
                warn!("wifi: {e}");
            }
            st.ssid = ssid.clone();
            st.tried = None;
            update(|s| s.wifi_ssid = ssid);
        }
        let up = st.wifi.is_connected().unwrap_or(false) && st.wifi.sta_netif().is_up().unwrap_or(false);
        let ssid = st.ssid.clone();
        if up != st.up {
            st.up = up;
            let ip = if up { st.wifi.sta_netif().get_ip_info().map(|i| i.ip.to_string()).unwrap_or_default() } else { String::new() };
            update(|s| {
                s.wifi_up = up;
                s.wifi_ip = ip.clone();
            });
            self.wifi_state(if up { format!("up {ip}") } else { "disconnected".into() });
            return;
        }
        if !up && st.tried.is_none_or(|t| t.elapsed() >= CONNECT_RETRY) {
            st.tried = Some(Instant::now());
            let _ = st.wifi.disconnect();
            match st.wifi.connect() {
                Ok(()) => self.wifi_state(format!("connecting to {ssid:?}")),
                Err(e) => self.wifi_state(format!("connect failed: {e}")),
            }
        }
    }

    /// Stop the station and de-initialise its driver.
    fn stop(&mut self, why: &str) {
        if let Some(st) = self.station.take() {
            // De-initialised with the entropy source's lock held: the RNG
            // goes back to the SAR-ADC source, not left without one.
            crate::entropy::radio_stop(|| drop(st));
            update(|s| {
                s.wifi_up = false;
                s.wifi_ip.clear();
            });
            info!("wifi: station stopped ({why}); {}", crate::esp::memory_report());
        }
    }
}

/// A started station connecting to `ssid` (connect issued, not waited for).
fn station(sys_loop: &EspSystemEventLoop, ssid: &str, pass: &str) -> Result<EspWifi<'static>, EspError> {
    // The radio starts: not while `entropy::fill` has its ADC source on.
    crate::entropy::radio_start(|| {
        // One station at a time: the previous one was dropped (its driver
        // de-initialised) before this one.
        let modem = unsafe { Modem::steal() };
        let mut wifi = EspWifi::new(modem, sys_loop.clone(), None)?;
        wifi.set_configuration(&client(ssid, pass))?;
        wifi.start()?;
        // Mains powered: no modem sleep (see `wifi`).
        esp!(unsafe { esp_idf_svc::sys::esp_wifi_set_ps(esp_idf_svc::sys::wifi_ps_type_t_WIFI_PS_NONE) })?;
        wifi.connect()?;
        Ok(wifi)
    })
}

/// Primary channel and RSSI of the access point, while associated.
pub fn ap() -> Option<(u8, i8)> {
    let mut rec: esp_idf_svc::sys::wifi_ap_record_t = unsafe { core::mem::zeroed() };
    (unsafe { esp_idf_svc::sys::esp_wifi_sta_get_ap_info(&mut rec) } == esp_idf_svc::sys::ESP_OK).then_some((rec.primary, rec.rssi))
}

/// `hub/system` `wifi`: state, SSID, IP, and the AP's RSSI and channel
/// while associated.
pub fn wifi_info() -> J {
    let s = STATE.lock().unwrap().clone();
    let mut v = json!({"state": s.wifi});
    if !s.wifi_ssid.is_empty() {
        v["ssid"] = s.wifi_ssid.into();
    }
    if !s.wifi_ip.is_empty() {
        v["ip"] = s.wifi_ip.into();
    }
    if s.wifi_up
        && let Some((channel, rssi)) = ap()
    {
        v["channel"] = channel.into();
        v["rssi"] = rssi.into();
    }
    v
}

/// `hub/system` `ethernet`: state and IP.
pub fn eth_info() -> J {
    let s = STATE.lock().unwrap().clone();
    let mut v = json!({"state": s.eth});
    if !s.eth_ip.is_empty() {
        v["ip"] = s.eth_ip.into();
    }
    v
}
