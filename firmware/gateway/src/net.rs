//! Network: Ethernet first, the Wi-Fi station as the fallback, the setup
//! access point when neither comes up.
//!
//! One thread ([`start`]) owns both drivers:
//!
//! - Ethernet (when the board has it) starts at boot and is the default
//!   route whenever it has an address ([`eth`](crate::eth)).
//! - The Wi-Fi station (credentials from `wifi set` on the console,
//!   `hub/wifi/set`, the setup page or Improv Serial; NVS `zrh`) starts when
//!   Ethernet has had no address for [`FALLBACK_AFTER`] (at boot or later);
//!   with PSRAM it then stays up. New credentials take effect at once: the
//!   station reconnects with them, or starts if it had none. Wi-Fi keeps its
//!   configuration in RAM only (SONOFF's NVS stays as it is).
//! - Whenever some interface has an address or none has any more, the
//!   callback given to [`start`] runs (the hub's HTTP server, SNTP).
//! - **The setup access point** (`hub_core::setup`, `zrh_espapp::setup`):
//!   when no interface has had an address since boot for 30 s (2 min with
//!   Wi-Fi credentials stored), an open access point `zrh-<board>-XXXX`
//!   with the setup page (Wi-Fi or Ethernet only, each after a hold of the
//!   button; never the API token) and a captive portal (every name its
//!   address: the phone offers to sign in); next to the station when it
//!   has credentials (the station keeps trying, more rarely). It closes a
//!   minute after an interface got an address (two after the page's Wi-Fi
//!   change: the page shows the new address meanwhile), or for good with
//!   Ethernet only (setting `setup_ap` = `off`, console `setup off`;
//!   `setup on` undoes it).
//! - Between its turns the thread answers DNS (`zrh_espapp::names`): the
//!   access point's captive DNS, and the hub's `zrh-<board>-xxxx.local`
//!   by mDNS on the interfaces with an address (also the DHCP clients'
//!   host name).
//!
//! **Without PSRAM** (the no-PSRAM profile, the lite edition) Ethernet and
//! Wi-Fi run one at a time: the Wi-Fi driver would not fit next to the hub
//! with Ethernet in use (25–54 KiB of internal RAM, measured, by
//! sdkconfig). Ethernet is preferred. On a board with Ethernet the station
//! (and the setup access point) are the fallback only where the image's
//! limits name the heap they need (`Resources::wifi_fallback_min_free`: the
//! lite edition's 68 KiB; the SLZB-06's full Wi-Fi stays Ethernet-only):
//! the station starts after [`FALLBACK_AFTER`] without an Ethernet address
//! and only with that much internal heap free (`wifi` says otherwise why
//! not); once Ethernet has had an address for [`RETURN_AFTER`] the Wi-Fi
//! driver is stopped, the access point with it, and de-initialised
//! (`esp_wifi_deinit`: its RAM back to the heap, the RNG back to its
//! SAR-ADC source, `entropy`). The Ethernet driver stays installed, so a
//! cable plugged in again is seen. Without an Ethernet driver (none on the
//! board, the setting `eth` = `off`: console `net eth off`) the station is
//! the uplink and starts at once. `wifi` = `off` (console `wifi off`)
//! keeps the station off.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use embedded_svc::wifi::{AuthMethod, ClientConfiguration, Configuration};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::sys::{EspError, esp};
use esp_idf_svc::wifi::EspWifi;
use hub_core::setup::{ApAction, ApPolicy, Net};
use log::{info, warn};
use hub_devices::json;
use serde_json::Value as J;

use crate::settings;

/// The network thread's stack (`tools/check-gateway-stacks.sh` reads it):
/// its deepest path takes 4.9 KB (a captive DNS answer lwIP has no memory
/// for, and its log line), with 1 KiB kept for the interrupt frame, the
/// coprocessor area and the canary.
pub const NET_STACK: usize = 6 * 1024;
/// Ethernet without an address this long starts the Wi-Fi station.
pub const FALLBACK_AFTER: Duration = Duration::from_secs(10);
/// Without PSRAM: Ethernet with an address this long stops the Wi-Fi.
pub const RETURN_AFTER: Duration = Duration::from_secs(5);
/// A Wi-Fi driver that could not start is tried again after this long.
const WIFI_RETRY: Duration = Duration::from_secs(30);
/// A connection attempt that has not come up is made again after this
/// long.
const CONNECT_RETRY: Duration = Duration::from_secs(10);
/// ... while the setup access point is open (each attempt hops channels,
/// which the access point's clients notice).
const CONNECT_RETRY_AP: Duration = Duration::from_secs(30);
/// A connection attempt this recent may still run: no scan for the setup
/// page before (it would end the attempt).
const SCAN_AFTER_CONNECT: Duration = Duration::from_secs(12);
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
    /// The open setup access point's SSID and address.
    pub setup_ap: Option<(String, String)>,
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
    setup_ap: None,
});

/// Runs when the network comes up (some address) or goes down (none).
type OnUp = Box<dyn Fn(bool) + Send + Sync>;
static ON_UP: OnceLock<OnUp> = OnceLock::new();
/// Runs when the setup access point opens (the HTTP server must run).
static ON_AP: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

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
    /// Ethernet (Dongle-M; the Dongle-MP10's CH390).
    #[cfg(any(esp32, feature = "eth-ch390"))]
    pub eth: Option<crate::eth::EthParts>,
}

/// New credentials (`Some`) or none any more (`None`) for the network
/// thread.
static SWITCH: Mutex<Option<Option<(String, String)>>> = Mutex::new(None);

/// Starts Ethernet, the Wi-Fi fallback and the setup access point (their
/// thread); `on_up` runs when the network comes up or goes down, `on_ap`
/// when the setup access point opens.
pub fn start(parts: NetParts, on_up: impl Fn(bool) + Send + Sync + 'static, on_ap: impl Fn() + Send + Sync + 'static) {
    let _ = ON_UP.set(Box::new(on_up));
    let _ = ON_AP.set(Box::new(on_ap));
    let sys_loop = match EspSystemEventLoop::take() {
        Ok(l) => l,
        Err(e) => {
            warn!("event loop: {e}");
            return;
        }
    };
    update(|s| s.eth = "-".into());
    run(parts, sys_loop);
}

/// Stores new credentials and uses them now: the station reconnects, or
/// starts (after the Ethernet fallback wait) if it had none.
pub fn configure(ssid: &str, pass: &str) -> Result<(), String> {
    if ssid.is_empty() || ssid.len() > 32 || pass.len() > 64 {
        return Err("SSID 1–32 bytes, password up to 64".into());
    }
    settings::set("wifi_ssid", Some(ssid))?;
    settings::set("wifi_pass", Some(pass))?;
    *SWITCH.lock().unwrap() = Some(Some((ssid.to_string(), pass.to_string())));
    Ok(())
}

/// Removes the credentials (console `wifi clear`): the station stops.
pub fn clear() -> Result<(), String> {
    settings::set("wifi_ssid", None)?;
    settings::set("wifi_pass", None)?;
    *SWITCH.lock().unwrap() = Some(None);
    Ok(())
}

/// `hub/system` `network_mode`: `exclusive` (no PSRAM: Ethernet or the
/// Wi-Fi station, one at a time) or `fallback` (the station after
/// Ethernet, both kept up).
pub fn mode() -> &'static str {
    if exclusive() { "exclusive" } else { "fallback" }
}

fn exclusive() -> bool {
    cfg!(not(esp_idf_spiram))
}

/// The station is off (setting `wifi` = `off`).
static WIFI_OFF: AtomicBool = AtomicBool::new(false);
/// The setup access point never opens (setting `setup_ap` = `off`).
static SETUP_OFF: AtomicBool = AtomicBool::new(false);

/// Keep the station off (`false`), or let it run when Ethernet has no
/// address (`true`, the default); stored, applied now.
pub fn set_wifi_enabled(on: bool) -> Result<(), String> {
    settings::set("wifi", (!on).then_some("off"))?;
    WIFI_OFF.store(!on, Ordering::Relaxed);
    Ok(())
}

/// Ethernet only (`true`: the station off, the setup access point closed
/// for good), or both back (`false`); stored, applied now.
pub fn set_ethernet_only(on: bool) -> Result<(), String> {
    settings::set("setup_ap", on.then_some("off"))?;
    SETUP_OFF.store(on, Ordering::Relaxed);
    set_wifi_enabled(!on)
}

/// Whether the board's Ethernet driver runs (setting `eth`, default on).
pub fn eth_enabled() -> bool {
    settings::get("eth").as_deref() != Some("off")
}

fn now_ms() -> u64 {
    (unsafe { esp_idf_svc::sys::esp_timer_get_time() } / 1000) as u64
}

/// The network thread: Ethernet, the station, the setup access point
/// (module docs).
fn run(parts: NetParts, sys_loop: EspSystemEventLoop) {
    #[cfg(any(esp32, feature = "eth-ch390"))]
    let eth = parts.eth.filter(|_| {
        let on = eth_enabled();
        if !on {
            info!("ethernet: off (setting eth=off): Wi-Fi only");
            update(|s| s.eth = "off (setting)".into());
        }
        on
    });
    let modem = parts.modem;
    zrh_espapp::names::init(crate::board().id);
    WIFI_OFF.store(settings::get("wifi").as_deref() == Some("off"), Ordering::Relaxed);
    SETUP_OFF.store(settings::get("setup_ap").as_deref() == Some("off"), Ordering::Relaxed);
    #[cfg(not(any(esp32, feature = "eth-ch390")))]
    let eth: Option<()> = None;
    let spawned = hub_coord::thread::spawn("net", NET_STACK, move || net_thread(eth, modem, sys_loop));
    if let Err(e) = spawned {
        warn!("network thread: {e}");
        update(|s| s.wifi = format!("thread: {e}"));
    }
}

#[cfg(any(esp32, feature = "eth-ch390"))]
type EthIn = Option<crate::eth::EthParts>;
#[cfg(not(any(esp32, feature = "eth-ch390")))]
type EthIn = Option<()>;

/// The network thread's body, named (not inlined into its closure):
/// `tools/check-gateway-stacks.sh` checks its deepest path, the DNS
/// answered between its turns included, against [`NET_STACK`].
#[inline(never)]
fn net_thread(eth: EthIn, modem: Modem<'static>, sys_loop: EspSystemEventLoop) -> ! {
    #[cfg(any(esp32, feature = "eth-ch390"))]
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
    // The modem is the Wi-Fi driver's whenever it runs (one at a time).
    std::mem::forget(modem);
    let creds = settings::get("wifi_ssid").map(|s| (s, settings::get("wifi_pass").unwrap_or_default()));
    let mut n = Network {
        has_eth: eth.is_some(),
        creds,
        // Images without soft-AP support (the SLZB-06's no-PSRAM
        // profile: Ethernet only) never open it.
        no_ap: !zrh_espapp::setup::available() || cfg!(not(esp_idf_esp_wifi_softap_support)),
        ap: ApPolicy::new(SETUP_OFF.load(Ordering::Relaxed)),
        ap_ssid: zrh_espapp::setup::ssid(crate::board().id),
        ..Network::default()
    };
    if n.has_eth {
        update(|s| s.wifi = "standby (waiting for Ethernet)".into());
    }
    loop {
        #[cfg(any(esp32, feature = "eth-ch390"))]
        if let Some(d) = &eth {
            n.ethernet(crate::eth::state(d));
        }
        n.tick(&sys_loop);
        // The hub's `.local` name where it has an address.
        #[cfg(any(esp32, feature = "eth-ch390"))]
        let mut lan: Vec<zrh_espapp::names::Iface> = eth.as_ref().and_then(crate::eth::iface).into_iter().collect();
        #[cfg(not(any(esp32, feature = "eth-ch390")))]
        let mut lan: Vec<zrh_espapp::names::Iface> = Vec::new();
        lan.extend(n.radio.as_ref().filter(|r| r.up).and_then(|r| r.wifi.sta_netif().get_ip_info().ok()).map(|i| (i.ip.octets(), i.subnet.mask.0)));
        zrh_espapp::names::lan(&lan);
        zrh_espapp::names::wait(Duration::from_millis(500));
    }
}

/// The running Wi-Fi driver: the station, the setup access point, or both.
struct Radio {
    wifi: EspWifi<'static>,
    /// The station's network (`None`: the access point only).
    ssid: Option<String>,
    /// The last connection attempt (`None`: make one now).
    tried: Option<Instant>,
    up: bool,
    /// The setup access point is open.
    ap: bool,
}

/// The network thread's state.
#[derive(Default)]
struct Network {
    has_eth: bool,
    #[cfg(any(esp32, feature = "eth-ch390"))]
    eth_text: String,
    /// Ethernet has had an address since.
    eth_up_since: Option<Instant>,
    /// Ethernet has had no address since (`None`: up, or never checked).
    eth_down_since: Option<Instant>,
    radio: Option<Radio>,
    /// The stored credentials.
    creds: Option<(String, String)>,
    /// No Wi-Fi driver start before this (a start that failed or did not
    /// fit).
    wait_until: Option<Instant>,
    /// The last Wi-Fi text (logged when it changes).
    wifi_text: String,
    /// The station was stopped for Ethernet then.
    stopped: Option<Instant>,
    /// When the setup access point opens and closes.
    ap: ApPolicy,
    /// No setup page here (the app did not start): no access point.
    no_ap: bool,
    ap_ssid: String,
    /// `wifiguard::timer_skips` when last looked at.
    timer_skips: u32,
}

impl Network {
    /// The Ethernet driver's state (the classic ESP32's EMAC, an S3
    /// board's CH390).
    #[cfg(any(esp32, feature = "eth-ch390"))]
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
            // Losing the link or the address after the first report: a
            // warning (kept in the crash report's log of a `log-warn` image
            // too).
            let rank = |t: &str| if t.starts_with("up") { 2 } else if t.starts_with("link up") { 1 } else { 0 };
            let level = if !self.eth_text.is_empty() && rank(&text) < rank(&self.eth_text) { log::Level::Warn } else { log::Level::Info };
            log::log!(level, "ethernet: {text}");
            if up && !self.eth_text.starts_with("up") {
                online("Ethernet", &ip);
            }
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

    /// Without PSRAM, next to the Ethernet driver: the internal heap a
    /// Wi-Fi driver needs (`Err`: none fits at all, the board stays
    /// Ethernet-only).
    fn wifi_min_free(&self) -> Result<Option<usize>, ()> {
        if !exclusive() || !self.has_eth {
            return Ok(None);
        }
        zrh_espapp::resources::get().wifi_fallback_min_free.map(Some).ok_or(())
    }

    /// Whether a Wi-Fi driver may start now (else why not, retried later).
    fn may_start(&mut self) -> bool {
        if self.wait_until.is_some_and(|t| Instant::now() < t) {
            return false;
        }
        let (free, _) = zrh_espapp::logs::dram_heap();
        match self.wifi_min_free() {
            Ok(Some(min)) if free < min => {
                self.wifi_state(format!(
                    "off: {} KiB of internal RAM free, Wi-Fi needs {} KiB (fewer devices, or Ethernet)",
                    free / 1024,
                    min / 1024
                ));
                self.wait_until = Some(Instant::now() + WIFI_RETRY);
                false
            }
            Ok(_) => true,
            Err(()) => false,
        }
    }

    fn tick(&mut self, sys_loop: &EspSystemEventLoop) {
        if zrh_espapp::setup::apply_confirmed() {
            self.ap.page_change();
        }
        if let Some(creds) = SWITCH.lock().unwrap().take() {
            // From the settings: the next start now.
            self.wait_until = None;
            self.creds = creds.clone();
            let mut orphan = false;
            if let Some(r) = self.radio.as_mut() {
                let _ = r.wifi.disconnect();
                r.up = false;
                r.tried = None;
                match creds {
                    Some((ssid, _)) if r.ssid.is_some() || r.ap => {
                        info!("wifi: switching to {ssid:?}");
                        r.ssid = Some(ssid.clone());
                        update(|s| s.wifi_ssid = ssid);
                    }
                    _ => r.ssid = None,
                }
                if let Err(e) = configure_radio(r, &self.creds, &self.ap_ssid) {
                    warn!("wifi: {e}");
                }
                update(|s| {
                    s.wifi_up = false;
                    s.wifi_ip.clear();
                });
                orphan = !r.ap && r.ssid.is_none();
            }
            if orphan {
                self.stop("no credentials");
            }
        }
        let off = WIFI_OFF.load(Ordering::Relaxed);
        self.ap.set_off(self.no_ap || SETUP_OFF.load(Ordering::Relaxed));
        // Without PSRAM, Ethernet back for RETURN_AFTER: Wi-Fi goes, with its
        // driver (and the access point).
        if exclusive() && self.radio.is_some() && self.eth_up_since.is_some_and(|t| t.elapsed() >= RETURN_AFTER) {
            self.stop("Ethernet is up");
            self.stopped = Some(Instant::now());
        }
        if off && self.radio.as_ref().is_some_and(|r| r.ssid.is_some()) {
            self.stop_station("setting wifi=off");
        }
        let net = Net {
            eth_up: self.eth_up_since.is_some(),
            wifi_up: self.radio.as_ref().is_some_and(|r| r.up),
            wifi_configured: self.creds.is_some() && !off,
        };
        match self.ap.tick(now_ms(), net) {
            ApAction::Open => self.open_ap(sys_loop),
            ApAction::Close => self.close_ap(),
            ApAction::Keep => {}
        }
        zrh_espapp::setup::closes_in(self.ap.closes_in(now_ms()));
        self.scan();
        if self.radio.as_ref().is_none_or(|r| r.ssid.is_none()) {
            self.start_station(sys_loop, off);
            return;
        }
        let Some(r) = self.radio.as_mut() else { return };
        let ssid = r.ssid.clone().unwrap_or_default();
        let up = r.wifi.is_connected().unwrap_or(false) && r.wifi.sta_netif().is_up().unwrap_or(false);
        // The driver armed a timer the guard skipped (`zrh_espapp::wifiguard`):
        // it may be the one that notices a lost access point, so the station
        // could stay "connected" without a link. Connected: reconnect now, as
        // the assert's restart did.
        let skips = zrh_espapp::wifiguard::timer_skips();
        if skips != self.timer_skips {
            self.timer_skips = skips;
            if up && r.up {
                warn!("wifi: the driver armed a timer not set up ({skips} since boot): reconnecting");
                r.up = false;
                r.tried = Some(Instant::now());
                let _ = r.wifi.disconnect();
                let connected = r.wifi.connect();
                update(|s| {
                    s.wifi_up = false;
                    s.wifi_ip.clear();
                });
                self.wifi_state(match connected {
                    Ok(()) => format!("connecting to {ssid:?}"),
                    Err(e) => format!("connect failed: {e}"),
                });
                return;
            }
        }
        if up != r.up {
            r.up = up;
            let ip = if up { r.wifi.sta_netif().get_ip_info().map(|i| i.ip.to_string()).unwrap_or_default() } else { String::new() };
            update(|s| {
                s.wifi_up = up;
                s.wifi_ip = ip.clone();
            });
            self.wifi_state(if up { format!("up {ip}") } else { "disconnected".into() });
            if up {
                online(&format!("Wi-Fi {ssid:?}"), &ip);
            }
            return;
        }
        let retry = if r.ap { CONNECT_RETRY_AP } else { CONNECT_RETRY };
        if !up && r.tried.is_none_or(|t| t.elapsed() >= retry) {
            r.tried = Some(Instant::now());
            let _ = r.wifi.disconnect();
            match r.wifi.connect() {
                Ok(()) => self.wifi_state(format!("connecting to {ssid:?}")),
                Err(e) => self.wifi_state(format!("connect failed: {e}")),
            }
        }
    }

    /// No station runs: start one if it is wanted and may.
    fn start_station(&mut self, sys_loop: &EspSystemEventLoop, off: bool) {
        let ap = self.radio.as_ref().is_some_and(|r| r.ap);
        if off {
            self.wifi_state("off (setting wifi=off; console: wifi on)".into());
            return;
        }
        if self.ethernet_wanted() {
            self.wifi_state(if self.eth_up_since.is_some() { "off (Ethernet up)".into() } else { "standby (waiting for Ethernet)".into() });
            return;
        }
        if self.wifi_min_free().is_err() {
            self.wifi_state("off (no PSRAM: Ethernet only; `net eth off` for Wi-Fi only)".into());
            return;
        }
        let Some((ssid, pass)) = self.creds.clone() else {
            let how = if ap { "on the setup access point" } else { "console: wifi set <ssid> <password>, or Settings in the web UI" };
            self.wifi_state(format!("not configured ({how})"));
            return;
        };
        if let Some(r) = self.radio.as_mut() {
            // The access point runs: the station joins it on its driver.
            r.ssid = Some(ssid.clone());
            r.tried = None;
            if let Err(e) = configure_radio(r, &self.creds, &self.ap_ssid) {
                warn!("wifi: {e}");
            }
            update(|s| s.wifi_ssid = ssid.clone());
            self.wifi_state(format!("connecting to {ssid:?}"));
            return;
        }
        if !self.may_start() {
            return;
        }
        match driver(sys_loop, &Configuration::Client(client(&ssid, &pass)), true) {
            Ok(wifi) => {
                info!("wifi: station started; {}", crate::esp::memory_report());
                self.radio = Some(Radio { wifi, ssid: Some(ssid.clone()), tried: Some(Instant::now()), up: false, ap: false });
                self.wifi_state(format!("connecting to {ssid:?}"));
                update(|s| s.wifi_ssid = ssid);
            }
            Err(e) => {
                warn!("wifi: {e}; {}", crate::esp::memory_report());
                self.wifi_state(format!("error: {e} (again in {} s)", WIFI_RETRY.as_secs()));
                self.wait_until = Some(Instant::now() + WIFI_RETRY);
            }
        }
    }

    /// Opens the setup access point: on the running driver, or on one of
    /// its own.
    fn open_ap(&mut self, sys_loop: &EspSystemEventLoop) {
        if self.wifi_min_free().is_err() {
            // This image has no room for Wi-Fi next to Ethernet at all.
            self.ap.set_off(true);
            SETUP_OFF.store(true, Ordering::Relaxed);
            info!("setup: no access point (no PSRAM: Ethernet only)");
            return;
        }
        let opened = if let Some(r) = self.radio.as_mut() {
            r.ap = true;
            configure_radio(r, &self.creds, &self.ap_ssid)
        } else if self.may_start() {
            let conf = Configuration::Mixed(ClientConfiguration::default(), zrh_espapp::setup::ap_configuration(&self.ap_ssid));
            driver(sys_loop, &conf, false).map(|wifi| {
                info!("wifi: driver started for the setup access point; {}", crate::esp::memory_report());
                self.radio = Some(Radio { wifi, ssid: None, tried: None, up: false, ap: true });
            })
        } else {
            self.ap.mark_closed();
            return;
        };
        let ip = self.radio.as_ref().and_then(|r| ap_ip(&r.wifi));
        match (opened, ip) {
            (Ok(()), Some(ip)) => {
                zrh_espapp::setup::opened(&self.ap_ssid, ip.octets());
                let ssid = self.ap_ssid.clone();
                update(|s| s.setup_ap = Some((ssid, ip.to_string())));
                if let Some(cb) = ON_AP.get() {
                    cb();
                }
            }
            (r, _) => {
                warn!("setup: the access point did not open: {:?}", r.err());
                if let Some(r) = self.radio.as_mut() {
                    r.ap = false;
                }
                self.ap.mark_closed();
                self.wait_until = Some(Instant::now() + WIFI_RETRY);
                if self.radio.as_ref().is_some_and(|r| r.ssid.is_none()) {
                    self.stop("setup access point failed");
                }
            }
        }
    }

    fn close_ap(&mut self) {
        if let Some(r) = self.radio.as_mut()
            && r.ap
        {
            r.ap = false;
            if r.ssid.is_some() {
                if let Err(e) = configure_radio(r, &self.creds, &self.ap_ssid) {
                    warn!("wifi: {e}");
                }
            } else {
                self.stop("setup access point closed");
            }
        }
        self.ap_closed();
    }

    fn ap_closed(&mut self) {
        if zrh_espapp::setup::is_open() {
            zrh_espapp::setup::closed();
        }
        update(|s| s.setup_ap = None);
    }

    /// A scan the setup page asked for (rate-limited there), on the running
    /// driver. Never at the cost of the station: not while it connects
    /// (the scan waits for its next turn; ESP-IDF refuses one then anyway).
    fn scan(&mut self) {
        let Some(r) = self.radio.as_mut().filter(|r| r.ap) else { return };
        let connecting = r.ssid.is_some() && !r.up && r.tried.is_none_or(|t| t.elapsed() < SCAN_AFTER_CONNECT);
        if connecting || !zrh_espapp::setup::take_scan() {
            return;
        }
        match r.wifi.scan() {
            Ok(found) => zrh_espapp::setup::scanned(
                found
                    .into_iter()
                    .filter(|a| !a.ssid.is_empty())
                    .map(|a| (a.ssid.to_string(), a.signal_strength, a.auth_method == Some(AuthMethod::None)))
                    .collect(),
            ),
            Err(e) => {
                warn!("setup: scan: {e}");
                zrh_espapp::setup::scan_later();
            }
        }
    }

    /// The station goes; the driver too unless the access point runs on it.
    fn stop_station(&mut self, why: &str) {
        match self.radio.as_mut() {
            Some(r) if r.ap => {
                r.ssid = None;
                r.up = false;
                let _ = r.wifi.disconnect();
                if let Err(e) = configure_radio(r, &self.creds, &self.ap_ssid) {
                    warn!("wifi: {e}");
                }
                update(|s| {
                    s.wifi_up = false;
                    s.wifi_ip.clear();
                });
                info!("wifi: station stopped ({why}); the setup access point stays");
            }
            _ => self.stop(why),
        }
    }

    /// Stop Wi-Fi (station and access point) and de-initialise its driver.
    fn stop(&mut self, why: &str) {
        if let Some(r) = self.radio.take() {
            let ap = r.ap;
            // De-initialised with the entropy source's lock held: the RNG
            // goes back to the SAR-ADC source, not left without one.
            crate::entropy::radio_stop(|| drop(r));
            update(|s| {
                s.wifi_up = false;
                s.wifi_ip.clear();
            });
            if ap {
                self.ap.mark_closed();
                self.ap_closed();
            }
            info!("wifi: stopped ({why}); {}", crate::esp::memory_report());
        }
    }
}

/// The console's line when an interface got its address: where the web UI
/// is (a warning while the setup access point is open: the owner sets the
/// hub up and needs it).
fn online(via: &str, ip: &str) {
    let name = zrh_espapp::names::url().map(|u| format!(" or {u}")).unwrap_or_default();
    if zrh_espapp::setup::is_open() {
        warn!("setup: the hub is on {via} at http://{ip}/{name}: join that network and open it (the setup access point closes soon)");
    } else {
        info!("network: the hub is at http://{ip}/{name} ({via})");
    }
}

/// The access point's address.
#[cfg(esp_idf_esp_wifi_softap_support)]
fn ap_ip(w: &EspWifi<'static>) -> Option<std::net::Ipv4Addr> {
    w.ap_netif().get_ip_info().ok().map(|i| i.ip)
}

#[cfg(not(esp_idf_esp_wifi_softap_support))]
fn ap_ip(_: &EspWifi<'static>) -> Option<std::net::Ipv4Addr> {
    None
}

fn client(ssid: &str, pass: &str) -> ClientConfiguration {
    ClientConfiguration {
        ssid: ssid.try_into().unwrap_or_default(),
        password: pass.try_into().unwrap_or_default(),
        auth_method: if pass.is_empty() { AuthMethod::None } else { AuthMethod::WPA2Personal },
        ..Default::default()
    }
}

/// The running driver set to its station and access point.
fn configure_radio(r: &mut Radio, creds: &Option<(String, String)>, ap_ssid: &str) -> Result<(), EspError> {
    let sta = match (&r.ssid, creds) {
        (Some(_), Some((s, p))) => client(s, p),
        _ => ClientConfiguration::default(),
    };
    let conf = if r.ap { Configuration::Mixed(sta, zrh_espapp::setup::ap_configuration(ap_ssid)) } else { Configuration::Client(sta) };
    r.wifi.set_configuration(&conf)
}

/// A started Wi-Fi driver with `conf` (connecting when `connect`).
fn driver(sys_loop: &EspSystemEventLoop, conf: &Configuration, connect: bool) -> Result<EspWifi<'static>, EspError> {
    // The radio starts: not while `entropy::fill` has its ADC source on.
    crate::entropy::radio_start(|| {
        // One driver at a time: the previous one was dropped (de-initialised)
        // before this one.
        let modem = unsafe { Modem::steal() };
        let mut wifi = zrh_espapp::setup::wifi(modem, sys_loop.clone(), None)?;
        // The DHCP client sends the hub's name (`zrh-<board>-xxxx`).
        zrh_espapp::names::set_hostname(wifi.sta_netif().handle());
        wifi.set_configuration(conf)?;
        wifi.start()?;
        // Mains powered: modem sleep (the default) holds frames to the hub
        // until the next DTIM beacon, adding 100-300 ms and lost pings.
        esp!(unsafe { esp_idf_svc::sys::esp_wifi_set_ps(esp_idf_svc::sys::wifi_ps_type_t_WIFI_PS_NONE) })?;
        if connect {
            wifi.connect()?;
        }
        Ok(wifi)
    })
}

/// Primary channel and RSSI of the access point, while associated.
pub fn ap() -> Option<(u8, i8)> {
    let mut rec: esp_idf_svc::sys::wifi_ap_record_t = unsafe { core::mem::zeroed() };
    (unsafe { esp_idf_svc::sys::esp_wifi_sta_get_ap_info(&mut rec) } == esp_idf_svc::sys::ESP_OK).then_some((rec.primary, rec.rssi))
}

/// `hub/system` `wifi`: state, SSID, IP, the AP's RSSI and channel while
/// associated, the open setup access point (`setup_ap`: SSID, IP), and the
/// driver's timer arms the guard skipped (`timer_skips`, when any).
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
    if let Some((ssid, ip)) = s.setup_ap {
        v["setup_ap"] = json!({"ssid": ssid, "ip": ip});
    }
    let skips = zrh_espapp::wifiguard::timer_skips();
    if skips > 0 {
        v["timer_skips"] = skips.into();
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
