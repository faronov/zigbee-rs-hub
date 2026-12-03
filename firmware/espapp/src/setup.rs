//! The setup access point's side of the HTTP server and of the Wi-Fi
//! driver, shared by the gateway firmware and the S3
//! (`hub_core::setup`: when it opens, the press that guards it).
//!
//! While the firmware's network thread keeps the access point open
//! ([`opened`] … [`closed`]):
//!
//! - `/setup` (the page, `hub_web::SETUP_HTML_GZ`), `/setup/state`
//!   (networks in range, the hub's Ethernet and Wi-Fi, where the page
//!   stands), and the POSTs `/setup/confirm` (ask for the confirmation),
//!   `/setup/wifi`, `/setup/ethernet` (one change per confirmation, for the
//!   page and the station that asked: `hub_core::setup::Peer`, its address
//!   and the MAC holding that address's DHCP lease) and `/setup/scan` (at
//!   most every 30 s) answer only requests to the access point's own
//!   address. None returns the API token: it never crosses the open
//!   access point (the USB console's `token`, the web UI on the LAN);
//! - the web UI and the WebSocket API refuse requests through the access
//!   point ([`via_ap`]): the page would send a browser's stored API token
//!   over an open network. `/` sends them to `/setup`, `/api` closes the
//!   socket before `auth_required`.
//!
//! The confirmation: [`press`] from the board's button held 3–10 s
//! (`hub_core::setup::gesture`: a short press stays permit join) or the
//! console's `setup confirm`.

use std::ffi::{CStr, CString};
use std::sync::{Mutex, OnceLock};

use embedded_svc::wifi::{AccessPointConfiguration, AuthMethod};
use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::http::server::EspHttpServer;
use esp_idf_svc::sys::{self, EspError};
use hub_core::setup::{Peer, Proof, ProofState, ScanLimit, parse_session};
use log::{info, warn};
use serde_json::{Value as J, json};

/// What the page needs of the firmware.
pub struct Host {
    /// The board's name (the page's title).
    pub board: &'static str,
    /// How to confirm (`the hub's button`, `the S3's BOOT button`), held
    /// 3–10 s.
    pub press: &'static str,
    /// Store Wi-Fi credentials and use them now.
    pub set_wifi: fn(&str, &str) -> Result<(), String>,
    /// Ethernet only: no Wi-Fi, the access point closed for good (boards
    /// with Ethernet).
    pub ethernet_only: Option<fn() -> Result<(), String>>,
    /// `{"eth": {...}, "wifi": {...}}` as `hub/system` has them.
    pub net: fn() -> J,
}

#[derive(Default)]
struct Shared {
    open: bool,
    ap_ip: [u8; 4],
    proof: Proof,
    /// SSID, RSSI, open.
    networks: Vec<(String, i8, bool)>,
    scan: bool,
    scans: ScanLimit,
}

static SHARED: Mutex<Option<Shared>> = Mutex::new(None);
static HOST: OnceLock<Host> = OnceLock::new();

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

/// The access point's configuration: open (module docs), two clients.
pub fn ap_configuration(ssid: &str) -> AccessPointConfiguration {
    AccessPointConfiguration { ssid: ssid.try_into().unwrap_or_default(), auth_method: AuthMethod::None, max_connections: 2, ..Default::default() }
}

/// The network thread opened the access point at `ap_ip`.
pub fn opened(ssid: &str, ap_ip: [u8; 4]) {
    with(|s| {
        s.open = true;
        s.ap_ip = ap_ip;
        s.scan = s.scans.allow(now_ms()).is_ok();
    });
    let ip = std::net::Ipv4Addr::from(ap_ip);
    warn!(
        "setup: access point {ssid:?} open (no password): join it and open http://{ip}/ (a change needs the button held 3-10 s, or `setup confirm` here)"
    );
}

/// The network thread closed it.
pub fn closed() {
    with(|s| *s = Shared::default());
    info!("setup: access point closed");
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

/// The confirmation (the button held 3–10 s, `setup confirm`): grants the
/// waiting page one change; true when it did.
pub fn press() -> bool {
    let (was, granted) = with(|s| {
        let now = now_ms();
        let was = s.open && s.proof.waiting(now);
        (was, was && s.proof.press(now))
    });
    if granted {
        warn!("setup: confirmed: the setup page may make one change within 2 minutes");
    } else if was {
        warn!("setup: the confirmation ended a conflict (two pages asked): ask again on the page");
    }
    granted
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
fn sock_ip(req: *mut sys::httpd_req_t, peer: bool) -> Option<[u8; 4]> {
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
    let (proof, networks) = with(|sh| {
        let proof = p.map_or(ProofState::None, |p| sh.proof.state(now_ms(), p));
        (proof, sh.networks.iter().map(|(n, r, o)| json!([n, r, o])).collect::<Vec<_>>())
    });
    let mut v = (h.net)();
    let d = unsafe { &*sys::esp_app_get_description() };
    v["version"] = unsafe { CStr::from_ptr(d.version.as_ptr()) }.to_string_lossy().into();
    v["board"] = h.board.into();
    v["press"] = h.press.into();
    v["ethernet"] = h.ethernet_only.is_some().into();
    v["networks"] = networks.into();
    v["proof"] = proof.as_str().into();
    v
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

fn post_json(req: *mut sys::httpd_req_t) -> J {
    let mut body = [0u8; 256];
    let want = unsafe { (*req).content_len }.min(body.len());
    let mut n = 0;
    while n < want {
        match unsafe { sys::httpd_req_recv(req, body[n..].as_mut_ptr().cast(), want - n) } {
            k if k > 0 => n += k as usize,
            _ => break,
        }
    }
    serde_json::from_slice(&body[..n]).unwrap_or(J::Null)
}

unsafe extern "C" fn post(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    let uri = uri(req);
    let v = post_json(req);
    if !to_ap(req) {
        return reply(req, c"403 Forbidden", &json!({"error": "setup is closed"}));
    }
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
    if uri == "/setup/confirm" {
        let st = with(|sh| sh.proof.request(now, p));
        if st == ProofState::Waiting {
            warn!("setup: the setup page asks for the confirmation: hold {} for 3-10 s (or `setup confirm` on the console)", h.press);
        }
        return reply(req, c"200 OK", &json!({"proof": st.as_str()}));
    }
    if !matches!(uri.as_str(), "/setup/wifi" | "/setup/ethernet") {
        return reply(req, c"404 Not Found", &json!({"error": "not found"}));
    }
    // One confirmation, one change, for this page from this device.
    if !with(|sh| sh.proof.take(now, p)) {
        return reply(req, c"403 Forbidden", &json!({"error": format!("hold {} for 3-10 s first", h.press)}));
    }
    let r: Result<(), String> = if uri == "/setup/wifi" {
        let (ssid, pass) = (v["ssid"].as_str().unwrap_or(""), v["pass"].as_str().unwrap_or(""));
        if ssid.is_empty() || ssid.len() > 32 || (!pass.is_empty() && !(8..=64).contains(&pass.len())) {
            Err("a network name of 1–32 bytes and a password of 8–64 characters (or none)".into())
        } else {
            info!("setup: Wi-Fi {ssid:?} from the setup page");
            (h.set_wifi)(ssid, pass)
        }
    } else {
        match h.ethernet_only {
            Some(f) => {
                info!("setup: Ethernet only, from the setup page");
                f()
            }
            None => Err("this hub has no Ethernet".into()),
        }
    };
    match r {
        Ok(()) => reply(req, c"200 OK", &json!({})),
        Err(e) => reply(req, c"400 Bad Request", &json!({"error": e})),
    }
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
    Ok(())
}
