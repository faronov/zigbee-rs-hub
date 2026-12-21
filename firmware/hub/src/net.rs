//! Hub-mode network: the Wi-Fi station (credentials in NVS `hub/wifi_ssid`,
//! `hub/wifi_pass`, set from the console, `hub/wifi/set` or the setup page)
//! and the WebSocket JSON API on `ws://<ip>/api` (esp_http_server,
//! `zrh_espapp::http`), one API session per socket.
//!
//! New credentials take effect at once: the station reconnects with them,
//! or starts if the hub had none.
//!
//! **The setup access point** (`hub_core::setup`, `zrh_espapp::setup`):
//! when the station has had no address since boot for 30 s (no
//! credentials) or 2 min (credentials stored), an open access point
//! `zrh-thread-br-XXXX` with the setup page (Wi-Fi credentials, sent with
//! the request for a confirmation that applies exactly them: the S3's BOOT
//! button held 3–10 s, or `setup confirm` on the console; never the API
//! token) and its captive portal, next to the station; it closes a minute
//! after the station got an address, two after the page's change (the
//! page shows the new address meanwhile). The network thread applies a
//! confirmed change (`zrh_espapp::setup::apply_confirmed`).
//! Not in the wrong-image mode (no app, no page).
//!
//! The BOOT button held 3–10 s also answers the link button's request
//! (`hub/link/start` from the LAN: the client gets the API token;
//! `zrh_espapp::setup::hold`). On a board whose profile has it as its
//! button (the ZBBridge-PR2's pinhole button) a short press opens joining
//! for [`BUTTON_PERMIT_S`] s, as the gateways' button does. Between its
//! turns the thread answers DNS (`zrh_espapp::names`: the captive DNS,
//! `zrh-<board>-xxxx.local`).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use embedded_svc::wifi::{AuthMethod, ClientConfiguration, Configuration};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::http::server::EspHttpServer;
use esp_idf_svc::sys::{self, EspError, esp};
use esp_idf_svc::wifi::EspWifi;
use hub_app::App;
use hub_core::setup::{ApAction, ApPolicy, Gesture, Net, gesture};
use log::{info, warn};

use crate::mode;

/// Wi-Fi state for `hub status`.
pub static STATE: Mutex<String> = Mutex::new(String::new());

/// New credentials (`Some`) or none any more (`None`) for the Wi-Fi thread.
static SWITCH: Mutex<Option<Option<(String, String)>>> = Mutex::new(None);
/// SSID and IP address of the running station.
static LINK: Mutex<(String, String)> = Mutex::new((String::new(), String::new()));
/// The open setup access point's SSID and address.
static SETUP_AP: Mutex<Option<(String, String)>> = Mutex::new(None);

/// A connection attempt that has not come up is made again after this
/// long; while the setup access point is open, more rarely (each attempt
/// hops channels, which its clients notice).
const CONNECT_RETRY: Duration = Duration::from_secs(10);
const CONNECT_RETRY_AP: Duration = Duration::from_secs(30);
/// A connection attempt this recent may still run: no scan for the setup
/// page before (it would end the attempt).
const SCAN_AFTER_CONNECT: Duration = Duration::from_secs(12);

/// The S3's BOOT button (GPIO0, pulled up, low while pressed): the setup
/// page's and the link button's hold; the ZBBridge-PR2's pinhole button.
const BUTTON: sys::gpio_num_t = 0;

/// Joining a short press opens (seconds), as the gateways' button.
const BUTTON_PERMIT_S: u32 = 180;

/// Since when the button is held (the PR2's LED shows a hold long enough).
#[cfg(feature = "board-pr2")]
static HELD_SINCE: Mutex<Option<Instant>> = Mutex::new(None);

/// How long the button has been held, if it is (the PR2's LEDs).
#[cfg(feature = "board-pr2")]
pub fn held_ms() -> Option<u64> {
    HELD_SINCE.lock().unwrap().map(|s| s.elapsed().as_millis() as u64)
}

/// Store new credentials and use them now: reconnect, or start the
/// station if the hub booted without any.
pub fn configure(ssid: &str, pass: &str) -> Result<(), String> {
    mode::set_str("wifi_ssid", Some(ssid))?;
    mode::set_str("wifi_pass", Some(pass))?;
    *SWITCH.lock().unwrap() = Some(Some((ssid.to_string(), pass.to_string())));
    Ok(())
}

/// Forget the credentials (console `wifi clear`): the station stops.
pub fn clear() -> Result<(), String> {
    mode::set_str("wifi_ssid", None)?;
    mode::set_str("wifi_pass", None)?;
    *SWITCH.lock().unwrap() = Some(None);
    Ok(())
}

/// `hub/system` `wifi`: SSID, state, IP, the AP's RSSI and channel while
/// connected, the open setup access point (`setup_ap`: SSID, IP), and the
/// driver's timer arms the guard skipped (`timer_skips`, when any).
pub fn info() -> serde_json::Value {
    let (ssid, ip) = LINK.lock().unwrap().clone();
    let mut v = hub_devices::json!({"state": STATE.lock().unwrap().clone()});
    if !ssid.is_empty() {
        v["ssid"] = ssid.into();
    }
    if !ip.is_empty() {
        v["ip"] = ip.into();
    }
    if let Some((channel, rssi)) = ap() {
        v["channel"] = channel.into();
        v["rssi"] = rssi.into();
    }
    if let Some((ssid, ip)) = SETUP_AP.lock().unwrap().clone() {
        v["setup_ap"] = hub_devices::json!({"ssid": ssid, "ip": ip});
    }
    let skips = zrh_espapp::wifiguard::timer_skips();
    if skips > 0 {
        v["timer_skips"] = skips.into();
    }
    v
}

/// The station has an address (the ZBBridge-PR2's LED).
#[cfg(feature = "board-pr2")]
pub fn up() -> bool {
    !LINK.lock().unwrap().1.is_empty()
}

/// The open setup access point, for the console.
pub fn setup_ap() -> Option<(String, String)> {
    SETUP_AP.lock().unwrap().clone()
}

/// Primary channel and RSSI of the access point, while associated.
pub fn ap() -> Option<(u8, i8)> {
    let mut rec: sys::wifi_ap_record_t = unsafe { core::mem::zeroed() };
    (unsafe { sys::esp_wifi_sta_get_ap_info(&mut rec) } == sys::ESP_OK).then_some((rec.primary, rec.rssi))
}

fn set_state(s: String) {
    let mut st = STATE.lock().unwrap();
    if *st != s {
        info!("wifi: {s}");
        *st = s;
    }
}

/// [`set_state`] of a lost or failed station: a warning (kept in the
/// crash report's log of a `log-warn` image too).
fn set_failed(s: String) {
    warn!("wifi: {s}");
    *STATE.lock().unwrap() = s;
}

/// Starts the Wi-Fi thread (station, setup access point, the API server
/// once either is up); without an app (no PSRAM) only the wrong-image page.
pub fn start(app: Option<App>, modem: Modem<'static>, on_up: impl Fn(bool) + Send + 'static) {
    if mode::get_str("wifi_ssid").is_none() {
        set_state("not configured (console: wifi set <ssid> <password>, hub/wifi/set, or the setup access point)".into());
    }
    let spawned = hub_coord::thread::spawn("wifi", 8192, move || {
        if let Err(e) = run(app, modem, Box::new(on_up)) {
            set_failed(format!("error: {e}"));
        }
    });
    if let Err(e) = spawned {
        set_failed(format!("thread: {e}"));
    }
}

fn client(creds: &Option<(String, String)>) -> ClientConfiguration {
    match creds {
        Some((ssid, pass)) => ClientConfiguration {
            ssid: ssid.as_str().try_into().unwrap_or_default(),
            password: pass.as_str().try_into().unwrap_or_default(),
            auth_method: if pass.is_empty() { AuthMethod::None } else { AuthMethod::WPA2Personal },
            ..Default::default()
        },
        None => ClientConfiguration::default(),
    }
}

/// The Wi-Fi thread's state.
struct Wifi {
    app: Option<App>,
    sys_loop: EspSystemEventLoop,
    modem: Option<Modem<'static>>,
    wifi: Option<EspWifi<'static>>,
    creds: Option<(String, String)>,
    up: bool,
    tried: Option<Instant>,
    on_up: Box<dyn Fn(bool) + Send>,
    server_up: bool,
    ap: ApPolicy,
    ap_open: bool,
    ap_ssid: String,
    /// The BOOT button down since.
    down_since: Option<Instant>,
    /// `wifiguard::timer_skips` when last looked at.
    timer_skips: u32,
}

fn run(app: Option<App>, modem: Modem<'static>, on_up: Box<dyn Fn(bool) + Send>) -> Result<(), EspError> {
    zrh_espapp::names::init(crate::board::BOARD.id);
    unsafe {
        sys::gpio_reset_pin(BUTTON);
        sys::gpio_set_direction(BUTTON, sys::gpio_mode_t_GPIO_MODE_INPUT);
        sys::gpio_set_pull_mode(BUTTON, sys::gpio_pull_mode_t_GPIO_PULLUP_ONLY);
    }
    let creds = mode::get_str("wifi_ssid").map(|s| (s, mode::get_str("wifi_pass").unwrap_or_default()));
    let mut w = Wifi {
        ap: ApPolicy::new(app.is_none() || !zrh_espapp::setup::available()),
        app,
        sys_loop: EspSystemEventLoop::take()?,
        modem: Some(modem),
        wifi: None,
        creds,
        up: false,
        tried: None,
        on_up,
        server_up: false,
        ap_open: false,
        ap_ssid: zrh_espapp::setup::ssid(crate::board::BOARD.id),
        down_since: None,
        timer_skips: 0,
    };
    loop {
        w.tick()?;
        // The BOOT button every 50 ms: held 3-10 s it confirms the setup
        // page's change or a request for the API token (`gesture`); a short
        // press opens joining on a board with it as its button (the PR2),
        // else does nothing, as before. DNS meanwhile.
        for _ in 0..10 {
            let down = unsafe { sys::gpio_get_level(BUTTON) } == 0;
            match (down, w.down_since) {
                (true, None) => {
                    w.down_since = Some(Instant::now());
                    #[cfg(feature = "board-pr2")]
                    {
                        *HELD_SINCE.lock().unwrap() = w.down_since;
                    }
                }
                (false, Some(since)) => {
                    w.down_since = None;
                    #[cfg(feature = "board-pr2")]
                    {
                        *HELD_SINCE.lock().unwrap() = None;
                    }
                    let ms = since.elapsed().as_millis() as u64;
                    match gesture(ms) {
                        Gesture::SetupConfirm if zrh_espapp::setup::hold(ms) == zrh_espapp::setup::Hold::Nothing => {
                            info!("BOOT held for {ms} ms: nothing waits for a confirmation (setup page, API token)");
                        }
                        Gesture::PermitJoin if crate::board::BOARD.button.is_some() => press_permit_join(w.app.clone(), ms),
                        _ => {}
                    }
                }
                _ => {}
            }
            zrh_espapp::names::wait(Duration::from_millis(50));
        }
    }
}

/// A short press of the board's button: joining open for
/// [`BUTTON_PERMIT_S`] s (`network/permit_join`, as the web UI's), on a
/// thread of its own so the network loop does not wait for the NCP.
fn press_permit_join(app: Option<App>, ms: u64) {
    let Some(app) = app else { return };
    let spawned = hub_coord::thread::spawn("btn-join", 6144, move || {
        let r = zrh_espapp::local::Local::open(&app)
            .and_then(|mut l| l.call("network/permit_join", hub_devices::json!({"duration_s": BUTTON_PERMIT_S}), Duration::from_secs(10)));
        match r {
            Ok(_) => info!("button: pressed for {ms} ms: joining open for {BUTTON_PERMIT_S} s"),
            Err(e) => warn!("button: pressed for {ms} ms: permit join: {e}"),
        }
    });
    if let Err(e) = spawned {
        warn!("button: permit join thread: {e}");
    }
}

impl Wifi {
    /// The driver, started (created at the first need; it stays).
    fn driver(&mut self, conf: &Configuration) -> Result<&mut EspWifi<'static>, EspError> {
        if self.wifi.is_none() {
            let Some(modem) = self.modem.take() else { return Err(EspError::from_infallible::<{ sys::ESP_FAIL }>()) };
            let mut wifi = zrh_espapp::setup::wifi(modem, self.sys_loop.clone(), mode::partition())?;
            // The DHCP client sends the hub's name (`zrh-thread-br-xxxx`).
            zrh_espapp::names::set_hostname(wifi.sta_netif().handle());
            wifi.set_configuration(conf)?;
            wifi.start()?;
            // The hub is mains powered: modem sleep (the default) holds frames
            // to the hub until the next DTIM beacon, adding 100-300 ms and
            // lost pings.
            esp!(unsafe { sys::esp_wifi_set_ps(sys::wifi_ps_type_t_WIFI_PS_NONE) })?;
            self.wifi = Some(wifi);
        } else if let Some(w) = self.wifi.as_mut() {
            w.set_configuration(conf)?;
        }
        Ok(self.wifi.as_mut().expect("driver"))
    }

    fn conf(&self) -> Configuration {
        if self.ap_open {
            Configuration::Mixed(client(&self.creds), zrh_espapp::setup::ap_configuration(&self.ap_ssid))
        } else {
            Configuration::Client(client(&self.creds))
        }
    }

    fn start_server(&mut self) {
        if self.server_up {
            return;
        }
        match api_server(self.app.clone()) {
            Ok(s) => {
                // Runs for the rest of the boot.
                std::mem::forget(s);
                self.server_up = true;
            }
            Err(e) => warn!("api server: {e}"),
        }
    }

    fn down(&mut self) {
        if self.up {
            self.up = false;
            LINK.lock().unwrap().1.clear();
            (self.on_up)(false);
        }
    }

    fn tick(&mut self) -> Result<(), EspError> {
        if zrh_espapp::setup::apply_confirmed() {
            self.ap.page_change();
        }
        if let Some(creds) = SWITCH.lock().unwrap().take() {
            self.creds = creds;
            self.tried = None;
            self.down();
            if let Some(w) = self.wifi.as_mut() {
                let _ = w.disconnect();
            }
            if self.wifi.is_some() {
                let conf = self.conf();
                self.driver(&conf)?;
            }
            match &self.creds {
                Some((ssid, _)) => info!("wifi: switching to {ssid:?}"),
                None => set_state("not configured (credentials removed)".into()),
            }
        }
        let net = Net { eth_up: false, wifi_up: self.up, wifi_configured: self.creds.is_some() };
        match self.ap.tick(now_ms(), net) {
            ApAction::Open => self.open_ap(),
            ApAction::Close => self.close_ap(),
            ApAction::Keep => {}
        }
        zrh_espapp::setup::closes_in(self.ap.closes_in(now_ms()));
        // The hub's `.local` name while the station has an address.
        let lan = self.wifi.as_ref().filter(|_| self.up).and_then(|w| w.sta_netif().get_ip_info().ok());
        zrh_espapp::names::lan(&lan.map(|i| (i.ip.octets(), i.subnet.mask.0)).into_iter().collect::<Vec<_>>());
        self.scan();
        let Some((ssid, _)) = self.creds.clone() else { return Ok(()) };
        if self.wifi.is_none() {
            let conf = self.conf();
            self.driver(&conf)?;
        }
        let Some(w) = self.wifi.as_ref() else { return Ok(()) };
        let up = w.is_connected().unwrap_or(false) && w.sta_netif().is_up().unwrap_or(false);
        let ip = if up { w.sta_netif().get_ip_info().map(|i| i.ip.to_string()).unwrap_or_default() } else { String::new() };
        // The driver armed a timer the guard skipped (`zrh_espapp::wifiguard`):
        // it may be the one that notices a lost access point, so the station
        // could stay "connected" without a link. Connected: reconnect now, as
        // the assert's restart did.
        let skips = zrh_espapp::wifiguard::timer_skips();
        if skips != self.timer_skips {
            self.timer_skips = skips;
            if up && self.up {
                warn!("wifi: the driver armed a timer not set up ({skips} since boot): reconnecting");
                self.down();
                self.tried = Some(Instant::now());
                if let Some(w) = self.wifi.as_mut() {
                    let _ = w.disconnect();
                    *LINK.lock().unwrap() = (ssid.clone(), String::new());
                    match w.connect() {
                        Ok(()) => set_state(format!("connecting to {ssid:?}")),
                        Err(e) => set_failed(format!("connect failed: {e}")),
                    }
                }
                return Ok(());
            }
        }
        if up && !self.up {
            self.up = true;
            *LINK.lock().unwrap() = (ssid.clone(), ip.clone());
            set_state(format!("up, ws://{ip}/api"));
            let name = zrh_espapp::names::url().map(|u| format!(" or {u}")).unwrap_or_default();
            if self.ap_open {
                warn!("setup: the hub is on Wi-Fi {ssid:?} at http://{ip}/{name}: join that network and open it (the setup access point closes soon)");
            } else {
                info!("wifi: the hub is at http://{ip}/{name}");
            }
            (self.on_up)(true);
            self.start_server();
            return Ok(());
        }
        if !up && self.up {
            self.down();
            set_failed("disconnected".into());
        }
        let retry = if self.ap_open { CONNECT_RETRY_AP } else { CONNECT_RETRY };
        if !up && self.tried.is_none_or(|t| t.elapsed() >= retry)
            && let Some(w) = self.wifi.as_mut()
        {
            self.tried = Some(Instant::now());
            let _ = w.disconnect();
            *LINK.lock().unwrap() = (ssid.clone(), String::new());
            match w.connect() {
                Ok(()) => set_state(format!("connecting to {ssid:?}")),
                Err(e) => set_failed(format!("connect failed: {e}")),
            }
        }
        Ok(())
    }

    fn open_ap(&mut self) {
        self.ap_open = true;
        let conf = self.conf();
        let ip = self.driver(&conf).and_then(|w| w.ap_netif().get_ip_info());
        match ip {
            Ok(i) => {
                zrh_espapp::setup::opened(&self.ap_ssid, i.ip.octets());
                *SETUP_AP.lock().unwrap() = Some((self.ap_ssid.clone(), i.ip.to_string()));
                self.start_server();
            }
            Err(e) => {
                warn!("setup: the access point did not open: {e}");
                self.ap_open = false;
                self.ap.mark_closed();
            }
        }
    }

    fn close_ap(&mut self) {
        if !self.ap_open {
            return;
        }
        self.ap_open = false;
        let conf = self.conf();
        if let Err(e) = self.driver(&conf) {
            warn!("wifi: {e}");
        }
        zrh_espapp::setup::closed();
        *SETUP_AP.lock().unwrap() = None;
    }

    /// A scan the setup page asked for (rate-limited there). Never at the
    /// cost of the station: not while it connects (the scan waits for its
    /// next turn).
    fn scan(&mut self) {
        let connecting = self.creds.is_some() && !self.up && self.tried.is_none_or(|t| t.elapsed() < SCAN_AFTER_CONNECT);
        if !self.ap_open || connecting || !zrh_espapp::setup::take_scan() {
            return;
        }
        let Some(w) = self.wifi.as_mut() else { return };
        match w.scan() {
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
}

fn now_ms() -> u64 {
    (unsafe { sys::esp_timer_get_time() } / 1000) as u64
}

fn api_server(app: Option<App>) -> Result<EspHttpServer<'static>, EspError> {
    match app {
        Some(app) => zrh_espapp::http::api_server(app),
        None => zrh_espapp::http::wrong_image_server("psram_missing", crate::resources::wrong_image()),
    }
}
