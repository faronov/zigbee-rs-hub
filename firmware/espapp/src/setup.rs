//! The setup access point's side of the HTTP server and of the Wi-Fi
//! driver, shared by the gateway firmware and the S3
//! (`hub_core::setup`: when it opens, the press that guards it).
//!
//! While the firmware's network thread keeps the access point open
//! ([`opened`] … [`closed`]):
//!
//! - `/setup` (the page, `hub_web::SETUP_HTML_GZ`), `/setup/state`
//!   (networks in range, the hub's Ethernet and Wi-Fi, where the page
//!   stands), and the POSTs `/setup/confirm` (the change, Wi-Fi
//!   credentials or Ethernet only, with the request for its confirmation:
//!   `hub_core::setup::Proof`, bound to the page and the station that
//!   asked, `hub_core::setup::Peer`) and `/setup/scan` (at most every
//!   30 s) answer only requests to the access point's own address (a
//!   POST's body is not read otherwise, and refused unparsed when it nests
//!   deeper than the page's, [`BODY_DEPTH`]). None returns the API token:
//!   it never crosses the open access point (the USB console's `token`,
//!   the web UI on the LAN);
//! - the web UI and the WebSocket API refuse requests through the access
//!   point ([`via_ap`]): the page would send a browser's stored API token
//!   over an open network. `/` sends them to `/setup`, `/api` closes the
//!   socket before `auth_required`;
//! - the **captive portal**: the access point's DHCP names the access
//!   point as the DNS server ([`wifi`] builds its netif so, [`opened`]
//!   checks), every DNS name is the access point (`crate::names`), and any
//!   other request through it (the phones'
//!   connectivity checks, `hub_core::setup::probe`) gets a `302` to the
//!   page (the server's 404 handler, [`register`]): the phone shows its
//!   "sign in to network" notification, which opens the page.
//!
//! The confirmation: [`hold`] from the board's button held 3–10 s
//! (`hub_core::setup::gesture`: a short press stays permit join) or the
//! console's `setup confirm` ([`press`]) takes exactly the waiting change;
//! the network thread applies it ([`apply_confirmed`]: the button's thread
//! has a small stack, the settings' writes want more). The same hold
//! answers the link button's request (`hub/link/start` on the LAN,
//! `hub_app::LinkButton`, [`set_link`]); with both waiting it answers
//! neither.
//!
//! After a Wi-Fi change the page shows where the hub is then: the
//! station's address, `http://<host>.local/` (`crate::names`), and when
//! the access point closes (`hub_core::setup::ApPolicy::closes_in`, two
//! minutes after the station's address).

use std::ffi::{CStr, CString};
use std::sync::{Arc, Mutex, OnceLock};

use embedded_svc::wifi::{AccessPointConfiguration, AuthMethod};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::modem::WifiModemPeripheral;
use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::http::server::EspHttpServer;
use esp_idf_svc::netif::{EspNetif, NetifStack};
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys::{self, EspError};
use esp_idf_svc::wifi::{EspWifi, WifiDriver};
use hub_core::setup::{Peer, Proof, ProofState, ScanLimit, parse_session};
use log::{info, warn};
use hub_devices::json;
use serde_json::Value as J;

/// What the page needs of the firmware.
pub struct Host {
    /// The board's name (the page's title).
    pub board: &'static str,
    /// How to confirm (`the hub's button`, `the S3's BOOT button`), held
    /// 3–10 s.
    pub press: &'static str,
    /// What the LED does meanwhile, for the page (none: no LED).
    pub led: Option<&'static str>,
    /// Store Wi-Fi credentials and use them now.
    pub set_wifi: fn(&str, &str) -> Result<(), String>,
    /// Ethernet only: no Wi-Fi, the access point closed for good (boards
    /// with Ethernet).
    pub ethernet_only: Option<fn() -> Result<(), String>>,
    /// `{"eth": {...}, "wifi": {...}}` as `hub/system` has them.
    pub net: fn() -> J,
}

/// A change the page asks for: it waits for the confirmation.
#[derive(Clone, PartialEq)]
enum Change {
    Wifi { ssid: String, pass: String },
    EthernetOnly,
}

impl Change {
    /// What it is, for the log and the console (never the password).
    fn describe(&self) -> String {
        match self {
            Change::Wifi { ssid, .. } => format!("Wi-Fi {ssid:?}"),
            Change::EthernetOnly => "Ethernet only".into(),
        }
    }

    /// The page's request's change (`wifi` {`ssid`, `pass`} or `ethernet`).
    fn parse(v: &J, h: &Host) -> Result<Change, String> {
        if v["ethernet"] == true {
            return match h.ethernet_only {
                Some(_) => Ok(Change::EthernetOnly),
                None => Err("this hub has no Ethernet".into()),
            };
        }
        let (ssid, pass) = (v["wifi"]["ssid"].as_str().unwrap_or(""), v["wifi"]["pass"].as_str().unwrap_or(""));
        if ssid.is_empty() || ssid.len() > 32 || (!pass.is_empty() && !(8..=64).contains(&pass.len())) {
            return Err("a network name of 1–32 bytes and a password of 8–64 characters (or none)".into());
        }
        Ok(Change::Wifi { ssid: ssid.into(), pass: pass.into() })
    }
}

#[derive(Default)]
struct Shared {
    open: bool,
    ap_ip: [u8; 4],
    proof: Proof<Change>,
    /// Confirmed, for the network thread to apply.
    confirmed: Option<Change>,
    /// Why the confirmed change failed (shown to its page).
    failed: Option<String>,
    /// SSID, RSSI, open.
    networks: Vec<(String, i8, bool)>,
    scan: bool,
    scans: ScanLimit,
    /// The access point closes in (ms, from when it was told), once an
    /// interface has an address.
    closes: Option<(u64, u64)>,
    /// The connectivity checks named in the log (`hub_core::setup::Probe`).
    probes_seen: u8,
}

static SHARED: Mutex<Option<Shared>> = Mutex::new(None);
static HOST: OnceLock<Host> = OnceLock::new();
/// The app's link button, which the same hold answers.
static LINK: OnceLock<Arc<hub_app::LinkButton>> = OnceLock::new();

fn with<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
    f(SHARED.lock().unwrap().get_or_insert_with(Shared::default))
}

fn now_ms() -> u64 {
    (unsafe { sys::esp_timer_get_time() } / 1000) as u64
}

/// The firmware's facts; at the app's start.
pub fn init(host: Host) {
    let _ = HOST.set(host);
}

/// Whether the page can run (the app started): without it the access
/// point stays closed.
pub fn available() -> bool {
    HOST.get().is_some()
}

/// The access point's name: `zrh-<board id>-XXXX`.
pub fn ssid(board_id: &str) -> String {
    let mut mac = [0u8; 6];
    unsafe { sys::esp_read_mac(mac.as_mut_ptr(), sys::esp_mac_type_t_ESP_MAC_WIFI_SOFTAP) };
    let mut buf = [0u8; 32];
    hub_core::setup::ap_ssid(board_id, mac, &mut buf).to_string()
}

/// The Wi-Fi driver of a firmware with the setup access point: the station's
/// netif as ESP-IDF's default, the access point's with its DHCP server
/// naming the access point's own address as the DNS server. `EspWifi::new`
/// builds the latter from embedded-svc's `RouterConfiguration::default()`,
/// which offers 8.8.8.8 (and 8.8.4.4): phones would never ask the captive
/// DNS (`crate::names`), and show "no internet" instead of the sign-in
/// notification. [`opened`] checks what the DHCP server offers.
pub fn wifi<M: WifiModemPeripheral + 'static>(
    modem: M,
    sysloop: EspSystemEventLoop,
    nvs: Option<EspDefaultNvsPartition>,
) -> Result<EspWifi<'static>, EspError> {
    let driver = WifiDriver::new(modem, sysloop, nvs)?;
    EspWifi::wrap_all(
        driver,
        EspNetif::new(NetifStack::Sta)?,
        #[cfg(esp_idf_esp_wifi_softap_support)]
        EspNetif::new_with_conf(&ap_netif())?,
    )
}

/// The access point's netif: embedded-svc's default subnet (192.168.71.1/24,
/// DHCP), its own address as the only DNS server it offers.
#[cfg(esp_idf_esp_wifi_softap_support)]
fn ap_netif() -> esp_idf_svc::netif::NetifConfiguration {
    use esp_idf_svc::ipv4::{Configuration, RouterConfiguration};
    let router = RouterConfiguration::default();
    esp_idf_svc::netif::NetifConfiguration {
        ip_configuration: Some(Configuration::Router(RouterConfiguration { dns: Some(router.subnet.gateway), secondary_dns: None, ..router })),
        ..esp_idf_svc::netif::NetifConfiguration::wifi_default_router()
    }
}

/// What the access point's DHCP server offers as the DNS server
/// (`hub_core::dns::dhcp_dns`); when it is not the access point itself, an
/// error and the DNS option set to it (the DHCP server restarted).
#[cfg(esp_idf_esp_wifi_softap_support)]
fn check_dhcp_dns(ap_ip: [u8; 4]) {
    let netif = unsafe { sys::esp_netif_get_handle_from_ifkey(c"WIFI_AP_DEF".as_ptr()) };
    if netif.is_null() {
        return;
    }
    let mut offer: u8 = 0;
    let mut dns: sys::esp_netif_dns_info_t = unsafe { core::mem::zeroed() };
    let read = unsafe {
        sys::esp_netif_dhcps_option(
            netif,
            sys::esp_netif_dhcp_option_mode_t_ESP_NETIF_OP_GET,
            sys::esp_netif_dhcp_option_id_t_ESP_NETIF_DOMAIN_NAME_SERVER,
            (&raw mut offer).cast(),
            1,
        ) == sys::ESP_OK
            && sys::esp_netif_get_dns_info(netif, sys::esp_netif_dns_type_t_ESP_NETIF_DNS_MAIN, &mut dns) == sys::ESP_OK
    };
    // `offer`: 1 or 0 as ESP-IDF's GET writes it (`hub_core::dns::dhcp_dns`).
    let server = unsafe { dns.ip.u_addr.ip4.addr }.to_ne_bytes();
    let offered = hub_core::dns::dhcp_dns(offer, server, cfg!(esp_idf_lwip_dhcps_add_dns), ap_ip);
    if read && offered == Some(ap_ip) {
        return;
    }
    log::error!("setup: the access point's DHCP offers {offered:?} as DNS, not itself: set to {}", std::net::Ipv4Addr::from(ap_ip));
    unsafe {
        // SET takes any value but 0 as the offer on.
        let mut on: u8 = 1;
        dns.ip.u_addr.ip4.addr = u32::from_ne_bytes(ap_ip);
        dns.ip.type_ = sys::ESP_IPADDR_TYPE_V4 as u8;
        sys::esp_netif_dhcps_stop(netif);
        sys::esp_netif_set_dns_info(netif, sys::esp_netif_dns_type_t_ESP_NETIF_DNS_MAIN, &mut dns);
        sys::esp_netif_dhcps_option(
            netif,
            sys::esp_netif_dhcp_option_mode_t_ESP_NETIF_OP_SET,
            sys::esp_netif_dhcp_option_id_t_ESP_NETIF_DOMAIN_NAME_SERVER,
            (&raw mut on).cast(),
            1,
        );
        sys::esp_netif_dhcps_start(netif);
    }
}

#[cfg(not(esp_idf_esp_wifi_softap_support))]
fn check_dhcp_dns(_: [u8; 4]) {}

/// The access point's configuration: open (module docs), two clients.
pub fn ap_configuration(ssid: &str) -> AccessPointConfiguration {
    AccessPointConfiguration { ssid: ssid.try_into().unwrap_or_default(), auth_method: AuthMethod::None, max_connections: 2, ..Default::default() }
}

/// The app's link button: the hold answers its request too ([`hold`]).
pub fn set_link(link: Arc<hub_app::LinkButton>) {
    let _ = LINK.set(link);
}

/// The network thread opened the access point at `ap_ip`.
pub fn opened(ssid: &str, ap_ip: [u8; 4]) {
    with(|s| {
        s.open = true;
        s.ap_ip = ap_ip;
        s.scan = s.scans.allow(now_ms()).is_ok();
    });
    check_dhcp_dns(ap_ip);
    crate::names::captive_open(ap_ip);
    let ip = std::net::Ipv4Addr::from(ap_ip);
    warn!(
        "setup: access point {ssid:?} open (no password): join it, the phone offers to sign in to it, or open http://{ip}/ (a change needs the button held 3-10 s, or `setup confirm` here)"
    );
}

/// The network thread closed it.
pub fn closed() {
    crate::names::captive_close();
    with(|s| *s = Shared::default());
    info!("setup: access point closed");
}

/// The network thread, each turn: when the open access point closes (ms
/// from now, once an interface has an address; `ApPolicy::closes_in`).
pub fn closes_in(ms: Option<u64>) {
    with(|s| s.closes = ms.map(|ms| (now_ms(), ms)));
}

/// Whether the access point is open.
pub fn is_open() -> bool {
    with(|s| s.open)
}

/// Whether a page waits for the confirmation (the LED shows it while the
/// button is held).
pub fn waiting() -> bool {
    with(|s| s.open && s.proof.waiting(now_ms()))
}

/// The confirmation, released `held_ms` after the hold began (the button
/// held 3–10 s; 0 for `setup confirm`): takes the waiting change for the
/// network thread ([`apply_confirmed`]) if it was waiting when the hold
/// began; what it is, or None (nothing waits, two requests voided each
/// other, or the change was asked for during the hold: voided).
pub fn press(held_ms: u64) -> Option<String> {
    let (what, void, late) = with(|s| {
        let now = now_ms();
        let void = s.open && s.proof.waiting(now) && s.proof.pending(now).is_none();
        let had = s.open && s.proof.pending(now).is_some();
        let c = if s.open { s.proof.press(now, held_ms) } else { None };
        let what = c.as_ref().map(Change::describe);
        if c.is_some() {
            s.confirmed = c;
            s.failed = None;
        }
        let late = had && what.is_none();
        (what, void, late)
    });
    match &what {
        Some(w) => warn!("setup: confirmed: {w}"),
        None if late => warn!("setup: the change waiting was asked for after the hold began: voided, not applied (2 minutes)"),
        None if void => warn!("setup: two requests voided each other: nothing to confirm until their window passes"),
        None => {}
    }
    what
}

/// What a hold of the button confirmed ([`hold`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hold {
    /// The setup page's change (what it is).
    Setup(String),
    /// The link button's request: its client gets the API token.
    Link,
    /// The request waiting was asked for during the hold, or both a change
    /// and a link waited: none applied.
    Voided,
    /// Nothing waited.
    Nothing,
}

/// Whether a hold would confirm something (the LED blinks fast while the
/// button is held long enough).
pub fn hold_waiting() -> bool {
    waiting() || LINK.get().is_some_and(|l| l.waiting())
}

/// The board's button held 3–10 s, released `held_ms` after the hold began:
/// the setup page's change ([`press`]) or the link button's request
/// (`hub_app::LinkButton::press`), whichever waits. With both in play
/// (waiting, or voided by a second request), neither: one hold answers
/// one request, and the owner may stand at either (a stranger's on the
/// open access point or on the LAN must not ride on the owner's hold);
/// both are voided for their window.
pub fn hold(held_ms: u64) -> Hold {
    use hub_core::link::Press;
    let link = LINK.get().filter(|l| l.active());
    let setup = with(|s| s.open && s.proof.waiting(now_ms()));
    match (setup, link) {
        (true, Some(l)) => {
            with(|s| s.proof.void(now_ms()));
            l.void();
            warn!("button: held while both the setup page's change and a request for the API token waited: neither applied (2 minutes)");
            Hold::Voided
        }
        (false, Some(l)) => match l.press(held_ms) {
            Press::Granted => {
                warn!("button: held for {held_ms} ms: the waiting request gets the API token");
                Hold::Link
            }
            Press::Voided => {
                warn!("button: the request for the API token came during the hold: voided, not answered with it");
                Hold::Voided
            }
            Press::Nothing => Hold::Nothing,
        },
        _ => match press(held_ms) {
            Some(what) => Hold::Setup(what),
            None if waiting() => Hold::Voided,
            None => Hold::Nothing,
        },
    }
}

/// The console's `link confirm`: the link button's waiting request gets
/// the token.
pub fn link_confirm() -> bool {
    LINK.get().is_some_and(|l| l.press(0) == hub_core::link::Press::Granted)
}

/// The change waiting for the confirmation (the console's `setup`).
pub fn pending() -> Option<String> {
    with(|s| s.proof.pending(now_ms()).map(Change::describe))
}

/// The network thread, each turn: applies a confirmed change; whether it
/// was Wi-Fi credentials (the access point then stays two minutes after
/// the station's address: `ApPolicy::page_change`).
pub fn apply_confirmed() -> bool {
    let Some(c) = with(|s| s.confirmed.take()) else { return false };
    let Some(h) = HOST.get() else { return false };
    let r = match &c {
        Change::Wifi { ssid, pass } => (h.set_wifi)(ssid, pass),
        Change::EthernetOnly => h.ethernet_only.map_or_else(|| Err("this hub has no Ethernet".into()), |f| f()),
    };
    match &r {
        Ok(()) => info!("setup: {} applied", c.describe()),
        Err(e) => warn!("setup: {}: {e}", c.describe()),
    }
    let wifi = r.is_ok() && matches!(c, Change::Wifi { .. });
    with(|s| s.failed = r.err());
    wifi
}

/// The network thread: a scan was asked for (taken).
pub fn take_scan() -> bool {
    with(|s| std::mem::take(&mut s.scan))
}

/// The network thread could not scan now (its station connects): the scan
/// waits for the next turn (not counted again).
pub fn scan_later() {
    with(|s| s.scan = true);
}

/// Networks the page lists at most.
const MAX_NETWORKS: usize = 20;

/// The scan's result: one entry per SSID (its strongest signal), the
/// strongest [`MAX_NETWORKS`]; the page sorts them (no sort here: its code
/// would cost the image some 4 KB).
pub fn scanned(found: Vec<(String, i8, bool)>) {
    let mut nets: Vec<(String, i8, bool)> = Vec::with_capacity(MAX_NETWORKS);
    for (ssid, rssi, open) in found {
        if let Some(n) = nets.iter_mut().find(|n| n.0 == ssid) {
            n.1 = n.1.max(rssi);
        } else if nets.len() < MAX_NETWORKS {
            nets.push((ssid, rssi, open));
        } else if let Some(weakest) = nets.iter_mut().min_by_key(|n| n.1).filter(|w| w.1 < rssi) {
            *weakest = (ssid, rssi, open);
        }
    }
    with(|s| s.networks = nets);
}

/// The local (`peer` false) or remote IPv4 address of the request's
/// connection (also an IPv4-mapped IPv6 one).
pub(crate) fn sock_ip(req: *mut sys::httpd_req_t, peer: bool) -> Option<[u8; 4]> {
    let fd = unsafe { sys::httpd_req_to_sockfd(req) };
    let mut ss: sys::sockaddr_storage = unsafe { core::mem::zeroed() };
    let mut len = core::mem::size_of::<sys::sockaddr_storage>() as sys::socklen_t;
    let r = unsafe {
        if peer {
            sys::lwip_getpeername(fd, (&raw mut ss).cast(), &mut len)
        } else {
            sys::lwip_getsockname(fd, (&raw mut ss).cast(), &mut len)
        }
    };
    if r != 0 {
        return None;
    }
    let b: &[u8] = unsafe { core::slice::from_raw_parts((&raw const ss).cast(), core::mem::size_of::<sys::sockaddr_storage>()) };
    match u32::from(b[1]) {
        sys::AF_INET => b.get(4..8)?.try_into().ok(),
        // Without IPv6 lwIP defines AF_INET6 as AF_UNSPEC (0).
        f if f != 0 && f == sys::AF_INET6 && b.get(8..18)?.iter().all(|&x| x == 0) && b.get(18..20)? == [0xFF, 0xFF] => {
            b.get(20..24)?.try_into().ok()
        }
        _ => None,
    }
}

/// Whether the request came through the open access point: to its address,
/// or from its subnet (lwIP takes a packet for another interface's address
/// on any interface). Unknown while it is open: through it.
pub fn via_ap(req: *mut sys::httpd_req_t) -> bool {
    let Some((true, ap)) = SHARED.lock().unwrap().as_ref().map(|s| (s.open, s.ap_ip)) else { return false };
    match (sock_ip(req, false), sock_ip(req, true)) {
        (Some(local), Some(peer)) => local == ap || peer[..3] == ap[..3],
        _ => true,
    }
}

/// Where `/` sends a request through the access point.
pub fn redirect_target() -> String {
    let ip = with(|s| s.ap_ip);
    format!("http://{}/setup", std::net::Ipv4Addr::from(ip))
}

/// To the open access point's own address (the page answers only there).
fn to_ap(req: *mut sys::httpd_req_t) -> bool {
    let Some((true, ap)) = SHARED.lock().unwrap().as_ref().map(|s| (s.open, s.ap_ip)) else { return false };
    sock_ip(req, false) == Some(ap)
}

fn send(req: *mut sys::httpd_req_t, status: &CStr, ctype: &CStr, headers: &[(&CStr, &str)], body: &[u8]) -> sys::esp_err_t {
    crate::http::close_after(req);
    // esp_http_server keeps the pointers until the response is sent.
    let values: Vec<CString> = headers.iter().map(|(_, v)| CString::new(*v).unwrap_or_default()).collect();
    unsafe {
        sys::httpd_resp_set_status(req, status.as_ptr());
        sys::httpd_resp_set_type(req, ctype.as_ptr());
        for ((k, _), v) in headers.iter().zip(&values) {
            sys::httpd_resp_set_hdr(req, k.as_ptr(), v.as_ptr());
        }
        sys::httpd_resp_set_hdr(req, c"Cache-Control".as_ptr(), c"no-store".as_ptr());
        sys::httpd_resp_set_hdr(req, c"Connection".as_ptr(), c"close".as_ptr());
        sys::httpd_resp_send(req, body.as_ptr().cast(), body.len() as isize)
    }
}

fn reply(req: *mut sys::httpd_req_t, status: &CStr, body: &J) -> sys::esp_err_t {
    send(req, status, c"application/json", &[], body.to_string().as_bytes())
}

/// A `302` to `to`.
pub fn redirect(req: *mut sys::httpd_req_t, to: &str) -> sys::esp_err_t {
    send(req, c"302 Found", c"text/plain", &[(c"Location", to)], b"")
}

fn uri(req: *mut sys::httpd_req_t) -> String {
    unsafe { CStr::from_ptr((*req).uri.as_ptr()) }.to_string_lossy().into_owned()
}

/// The MAC that holds `ip`'s DHCP lease on the access point (its stations
/// and the DHCP server's leases).
#[cfg(esp_idf_esp_wifi_softap_support)]
fn lease_mac(ip: [u8; 4]) -> Option<[u8; 6]> {
    let mut list: sys::wifi_sta_list_t = unsafe { core::mem::zeroed() };
    if unsafe { sys::esp_wifi_ap_get_sta_list(&mut list) } != sys::ESP_OK {
        return None;
    }
    let netif = unsafe { sys::esp_netif_get_handle_from_ifkey(c"WIFI_AP_DEF".as_ptr()) };
    let n = usize::try_from(list.num).unwrap_or(0).min(list.sta.len());
    if netif.is_null() || n == 0 {
        return None;
    }
    let mut pairs: Vec<sys::esp_netif_pair_mac_ip_t> = list.sta[..n]
        .iter()
        .map(|st| {
            let mut p: sys::esp_netif_pair_mac_ip_t = unsafe { core::mem::zeroed() };
            p.mac = st.mac;
            p
        })
        .collect();
    if unsafe { sys::esp_netif_dhcps_get_clients_by_mac(netif, n as i32, pairs.as_mut_ptr()) } != sys::ESP_OK {
        return None;
    }
    // In memory in network byte order: the address's octets.
    pairs.iter().find(|p| p.ip.addr == u32::from_ne_bytes(ip)).map(|p| p.mac)
}

#[cfg(not(esp_idf_esp_wifi_softap_support))]
fn lease_mac(_: [u8; 4]) -> Option<[u8; 6]> {
    None
}

/// Who asks: the page's session (`?s=` or the body's `s`), the request's
/// source address and the MAC holding that address's DHCP lease. None for
/// a station without a lease.
fn peer(req: *mut sys::httpd_req_t, session: Option<&str>) -> Option<Peer> {
    let session = parse_session(session?)?;
    let ip = sock_ip(req, true)?;
    Some(Peer { session, ip, mac: lease_mac(ip)? })
}

/// `/setup/state`: never the token.
fn state(p: Option<Peer>) -> J {
    let Some(h) = HOST.get() else { return json!({}) };
    let now = now_ms();
    let (proof, left, failed, networks, closes) = with(|sh| {
        let proof = p.map_or(ProofState::None, |p| sh.proof.state(now, p));
        let left = p.and_then(|p| sh.proof.left_ms(now, p));
        let failed = sh.failed.clone().filter(|_| proof == ProofState::Done);
        let closes = sh.closes.map(|(at, ms)| (at + ms).saturating_sub(now));
        (proof, left, failed, sh.networks.iter().map(|(n, r, o)| json!([n, r, o])).collect::<Vec<_>>(), closes)
    });
    let mut v = (h.net)();
    let d = unsafe { &*sys::esp_app_get_description() };
    v["version"] = unsafe { CStr::from_ptr(d.version.as_ptr()) }.to_string_lossy().into();
    v["board"] = h.board.into();
    v["press"] = h.press.into();
    v["ethernet"] = h.ethernet_only.is_some().into();
    v["networks"] = networks.into();
    v["proof"] = proof.as_str().into();
    if let Some(ms) = left {
        v["left_s"] = ms.div_ceil(1000).into();
    }
    if let Some(led) = h.led {
        v["led"] = led.into();
    }
    if let Some(host) = crate::names::host() {
        v["host"] = format!("{host}.local").into();
    }
    if let Some(ms) = closes {
        v["closes_s"] = ms.div_ceil(1000).into();
    }
    if let Some(e) = failed {
        v["error"] = e.into();
    }
    v
}

/// Any other request (the 404 handler): through the open access point,
/// a `302` to the page (the phones' connectivity checks: the sign-in
/// notification; each system named in the log once while it is open);
/// elsewhere the server's `404`.
unsafe extern "C" fn not_found(req: *mut sys::httpd_req_t, err: sys::httpd_err_code_t) -> sys::esp_err_t {
    if !via_ap(req) {
        unsafe { sys::httpd_resp_send_err(req, err, core::ptr::null()) };
        return sys::ESP_FAIL;
    }
    let uri = uri(req);
    let mut buf = [0u8; 64];
    let got = unsafe { sys::httpd_req_get_hdr_value_str(req, c"Host".as_ptr(), buf.as_mut_ptr().cast(), buf.len()) } == sys::ESP_OK;
    let host = if got { CStr::from_bytes_until_nul(&buf).ok().and_then(|c| c.to_str().ok()).unwrap_or("") } else { "" };
    if let Some(p) = hub_core::setup::probe(host, &uri) {
        let bit = 1u8 << (p as u8);
        let first = with(|s| {
            let seen = s.probes_seen & bit != 0;
            s.probes_seen |= bit;
            !seen
        });
        if first {
            info!("setup: {}'s connectivity check ({host}{uri}): sent to the setup page (sign-in notification)", p.name());
        }
    }
    redirect(req, &redirect_target())
}

unsafe extern "C" fn get(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    let uri = uri(req);
    if !to_ap(req) {
        return redirect(req, "/");
    }
    if let Some(q) = uri.strip_prefix("/setup/state") {
        let s = q.split_once("s=").and_then(|(_, v)| v.get(..16));
        return reply(req, c"200 OK", &state(peer(req, s)));
    }
    send(req, c"200 OK", c"text/html; charset=utf-8", &[(c"Content-Encoding", "gzip")], hub_web::SETUP_HTML_GZ)
}

/// How deep the page's request bodies nest (`hub_web::SETUP_BODY_DEPTH`,
/// tested against the page): deeper is refused unparsed. serde_json takes
/// a few hundred bytes of stack per level, and this runs on the HTTP
/// server's task (5 KiB on the lite edition), on requests without a token.
const BODY_DEPTH: usize = hub_web::SETUP_BODY_DEPTH;

/// The request's body (its first 384 B) as JSON (`null` when it is not);
/// `None` when it nests deeper than [`BODY_DEPTH`]. Read into the heap:
/// the lite edition's HTTP task has 5 KiB of stack.
fn post_json(req: *mut sys::httpd_req_t) -> Option<J> {
    let want = unsafe { (*req).content_len }.min(384);
    let mut body = vec![0u8; want];
    let mut n = 0;
    while n < want {
        match unsafe { sys::httpd_req_recv(req, body[n..].as_mut_ptr().cast(), want - n) } {
            k if k > 0 => n += k as usize,
            _ => break,
        }
    }
    if !hub_devices::api::json_nests_within(&body[..n], BODY_DEPTH) {
        return None;
    }
    Some(serde_json::from_slice(&body[..n]).unwrap_or(J::Null))
}

unsafe extern "C" fn post(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    let uri = uri(req);
    // Nothing of the body is read unless the request came through the open
    // access point: the routes are on the hub's one server, every interface.
    if !to_ap(req) {
        return reply(req, c"403 Forbidden", &json!({"error": "setup is closed"}));
    }
    let Some(v) = post_json(req) else {
        return reply(req, c"400 Bad Request", &json!({"error": "the request's body nests too deep"}));
    };
    let Some(h) = HOST.get() else { return reply(req, c"503 Service Unavailable", &json!({"error": "starting"})) };
    let now = now_ms();
    if uri == "/setup/scan" {
        return match with(|sh| sh.scans.allow(now).map(|()| sh.scan = true)) {
            Ok(()) => reply(req, c"200 OK", &json!({})),
            Err(ms) => reply(req, c"200 OK", &json!({"retry_s": ms.div_ceil(1000)})),
        };
    }
    let Some(p) = peer(req, v["s"].as_str()) else {
        return reply(req, c"400 Bad Request", &json!({"error": "no session, or no DHCP lease of this device on the setup network"}));
    };
    if uri != "/setup/confirm" {
        return reply(req, c"404 Not Found", &json!({"error": "not found"}));
    }
    // The change goes with the request: the hold applies exactly it, no
    // request follows it.
    let change = match Change::parse(&v, h) {
        Ok(c) => c,
        Err(e) => return reply(req, c"400 Bad Request", &json!({"error": e})),
    };
    let what = change.describe();
    let st = with(|sh| sh.proof.request(now, p, change));
    match st {
        ProofState::Waiting => {
            warn!("setup: the setup page asks for {what}: hold {} for 3-10 s to apply it (or `setup confirm` on the console)", h.press)
        }
        _ => warn!("setup: another request while one waited: no change counts for 2 minutes"),
    }
    reply(req, c"200 OK", &json!({"proof": st.as_str()}))
}

/// The page and its requests on `server` (`hub_core::setup::POST_ROUTES`:
/// no token among them).
pub fn register(server: &EspHttpServer<'static>) -> Result<(), EspError> {
    let get_fn = get as unsafe extern "C" fn(*mut sys::httpd_req_t) -> sys::esp_err_t;
    let post_fn = post as unsafe extern "C" fn(*mut sys::httpd_req_t) -> sys::esp_err_t;
    let mut routes = vec![(c"/setup".to_owned(), sys::http_method_HTTP_GET, get_fn), (c"/setup/state".to_owned(), sys::http_method_HTTP_GET, get_fn)];
    for r in hub_core::setup::POST_ROUTES {
        routes.push((CString::new(r).expect("a route"), sys::http_method_HTTP_POST, post_fn));
    }
    for (uri, method, handler) in &routes {
        // esp_http_server keeps the URI pointer: the strings live for good.
        let uri: &'static CStr = Box::leak(uri.clone().into_boxed_c_str());
        let u = sys::httpd_uri_t { uri: uri.as_ptr(), method: *method as _, handler: Some(*handler), ..Default::default() };
        sys::esp!(unsafe { sys::httpd_register_uri_handler(server.handle(), &u) })?;
    }
    // The captive portal: what is not found, through the access point, is
    // the page.
    sys::esp!(unsafe { sys::httpd_register_err_handler(server.handle(), sys::httpd_err_code_t_HTTPD_404_NOT_FOUND, Some(not_found)) })
}
