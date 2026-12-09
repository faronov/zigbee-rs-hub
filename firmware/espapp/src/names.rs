//! The hub's DNS on its own interfaces (`hub_core::dns`), served by the
//! network thread between its turns ([`wait`]: every 50 ms, no thread of
//! its own, no stack of its own):
//!
//! - while the setup access point is open ([`captive_open`] …
//!   [`captive_close`], from `crate::setup`), its **captive DNS**: a UDP
//!   socket on the access point's own address, port 53, answering only its
//!   subnet (the DNS server the access point's DHCP offers: its netif is
//!   built so, `crate::setup::wifi`, and checked when it opens; ESP-IDF's
//!   default through `EspWifi::new` offered 8.8.8.8): every A question is
//!   the access point, so the phones'
//!   connectivity checks reach the setup page (`crate::setup`, the HTTP
//!   server's 404 handler) and the phone shows its sign-in notification;
//! - while a LAN interface (Ethernet, the Wi-Fi station) has an address
//!   ([`lan`]), the hub's **own name** by multicast DNS: `<host>.local`
//!   ([`host`]: `zrh-<board id>-xxxx`, the setup access point's SSID in
//!   lower case) and the web UI as `<host>._http._tcp.local`, port 5353,
//!   the group joined on each LAN interface (never the access point's),
//!   announced twice when the set of addresses changes; a record is
//!   multicast at most once a second per interface (RFC 6762 6). The DHCP
//!   clients send the same name (`set_hostname`), so routers list it.
//!
//! A flood cannot hold the network thread: each turn answers at most
//! [`PER_TURN`] datagrams per socket (the rest wait in lwIP's mailbox,
//! which drops what does not fit), and the thread goes on with the access
//! point, the station and the button.
//!
//! RAM: two lwIP UDP sockets at most (about 200 bytes of heap each), and
//! 912 bytes of buffers on the network thread's stack while it answers
//! (`tools/check-gateway-stacks.sh` checks that thread's deepest path).

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::os::fd::AsRawFd;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use esp_idf_svc::sys;
use hub_core::dns::{MDNS_GROUP, MDNS_PORT, Mdns, Recent, captive_reply, on_link};
use log::{info, warn};

/// A LAN interface: its address and prefix length.
pub type Iface = ([u8; 4], u8);

struct Lan {
    sock: UdpSocket,
    /// The interfaces and what each multicast last.
    ifaces: Vec<(Iface, Recent)>,
    /// The second announcement is due then.
    again: Option<Instant>,
}

/// Datagrams each socket answers per turn (every 50 ms).
pub const PER_TURN: usize = 4;

#[derive(Default)]
struct State {
    /// The captive DNS's socket and the access point's address.
    captive: Option<(UdpSocket, [u8; 4])>,
    lan: Option<Lan>,
    /// The LAN interfaces as last given (also while the socket failed).
    ifaces: Vec<Iface>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static HOST: OnceLock<String> = OnceLock::new();

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(STATE.lock().unwrap().get_or_insert_with(State::default))
}

/// The hub's host label for `board_id` (from the soft-AP MAC, as the setup
/// access point's SSID); at the network's start.
pub fn init(board_id: &str) {
    let mut mac = [0u8; 6];
    unsafe { sys::esp_read_mac(mac.as_mut_ptr(), sys::esp_mac_type_t_ESP_MAC_WIFI_SOFTAP) };
    let mut buf = [0u8; 63];
    let _ = HOST.set(hub_core::dns::host_label(board_id, mac, &mut buf).to_string());
}

/// The host label (`zrh-<board id>-xxxx`; `.local` on the LAN, the DHCP
/// clients' host name), once [`init`] ran.
pub fn host() -> Option<&'static str> {
    HOST.get().map(String::as_str)
}

/// `http://<host>.local/`, once [`init`] ran.
pub fn url() -> Option<String> {
    host().map(|h| format!("http://{h}.local/"))
}

/// The DHCP client of `netif` sends the host label (before it starts).
pub fn set_hostname(netif: *mut sys::esp_netif_t) {
    let Some(h) = host() else { return };
    let Ok(c) = std::ffi::CString::new(h) else { return };
    // esp_netif copies the name.
    let e = unsafe { sys::esp_netif_set_hostname(netif, c.as_ptr()) };
    if e != sys::ESP_OK {
        warn!("netif: host name {h:?}: error {e}");
    }
}

/// The setup access point opened at `ap_ip`: its captive DNS.
pub fn captive_open(ap_ip: [u8; 4]) {
    match UdpSocket::bind(SocketAddrV4::new(ap_ip.into(), 53)).and_then(|s| s.set_nonblocking(true).map(|()| s)) {
        Ok(s) => with(|st| st.captive = Some((s, ap_ip))),
        Err(e) => warn!("setup: captive DNS: {e} (no sign-in notification: open http://{}/ by hand)", Ipv4Addr::from(ap_ip)),
    }
}

/// The setup access point closed.
pub fn captive_close() {
    with(|st| st.captive = None);
}

/// The LAN interfaces with an address now (the network thread, each turn):
/// the mDNS socket follows them, and announces the hub when they change.
/// Not inlined: its buffer is not in the caller's frame.
#[inline(never)]
pub fn lan(ifaces: &[Iface]) {
    let Some(host) = host() else { return };
    with(|st| {
        if st.ifaces == ifaces {
            return;
        }
        st.ifaces = ifaces.to_vec();
        st.lan = None;
        if ifaces.is_empty() {
            return;
        }
        match open_mdns(ifaces) {
            Ok(sock) => {
                let with_recent = ifaces.iter().map(|i| (*i, Recent::default())).collect();
                let mut l = Lan { sock, ifaces: with_recent, again: Some(Instant::now() + Duration::from_secs(1)) };
                announce(&mut l, host, &mut [0u8; OUT]);
                let list: Vec<String> = ifaces.iter().map(|(ip, _)| Ipv4Addr::from(*ip).to_string()).collect();
                info!("mdns: {host}.local ({}), web UI as _http._tcp", list.join(", "));
                st.lan = Some(l);
            }
            Err(e) => warn!("mdns: {e}: no {host}.local"),
        }
    });
}

fn open_mdns(ifaces: &[Iface]) -> std::io::Result<UdpSocket> {
    let s = bind_shared(MDNS_PORT)?;
    s.set_nonblocking(true)?;
    s.set_multicast_ttl_v4(255)?;
    let _ = s.set_multicast_loop_v4(false);
    for (ip, _) in ifaces {
        s.join_multicast_v4(&MDNS_GROUP.into(), &(*ip).into())?;
    }
    Ok(s)
}

/// A UDP socket on `0.0.0.0:port` with `SO_REUSEADDR`: another responder
/// that sets it too (the Matter bridge's, firmware/hub `matter-bridge`)
/// may share the port, and lwIP hands each multicast to both.
fn bind_shared(port: u16) -> std::io::Result<UdpSocket> {
    let a = sys::sockaddr_in {
        sin_len: size_of::<sys::sockaddr_in>() as u8,
        sin_family: sys::AF_INET as u8,
        sin_port: port.to_be(),
        sin_addr: sys::in_addr { s_addr: 0 },
        sin_zero: [0; 8],
    };
    let one: i32 = 1;
    unsafe {
        let fd = sys::lwip_socket(sys::AF_INET as i32, sys::SOCK_DGRAM as i32, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        sys::lwip_setsockopt(fd, sys::SOL_SOCKET as i32, sys::SO_REUSEADDR as i32, (&raw const one).cast(), 4);
        if sys::lwip_bind(fd, (&raw const a).cast(), size_of::<sys::sockaddr_in>() as u32) != 0 {
            let e = std::io::Error::last_os_error();
            sys::lwip_close(fd);
            return Err(e);
        }
        Ok(<UdpSocket as std::os::fd::FromRawFd>::from_raw_fd(fd))
    }
}

/// Multicast from the interface `ip`.
fn via(sock: &UdpSocket, ip: [u8; 4]) {
    let a = sys::in_addr { s_addr: u32::from_ne_bytes(ip) };
    unsafe {
        sys::lwip_setsockopt(
            sock.as_raw_fd(),
            sys::IPPROTO_IP as i32,
            sys::IP_MULTICAST_IF as i32,
            (&raw const a).cast(),
            size_of::<sys::in_addr>() as u32,
        )
    };
}

/// An answer's buffer: the announcement of every record takes under 400
/// bytes with the longest host label a board id makes.
const OUT: usize = 400;
/// A query's: a captive DNS query's question takes at most 271 bytes; a
/// longer mDNS query (known answers) is answered from what fits, or not.
const IN: usize = 512;

fn now_ms() -> u64 {
    (unsafe { sys::esp_timer_get_time() } / 1000) as u64
}

/// Whether `peer` is on a subnet of one of the hub's LAN interfaces (the
/// link button's clients without `Origin`: `hub_core::link::may_link`).
pub fn on_lan(peer: [u8; 4]) -> bool {
    with(|st| on_link(&st.ifaces, peer).is_some())
}

fn announce(l: &mut Lan, host: &str, buf: &mut [u8]) {
    let names = Mdns { host, port: 80 };
    let now = now_ms();
    for ((ip, _), recent) in l.ifaces.iter_mut() {
        if let Some(n) = names.announce(*ip, buf, recent, now) {
            via(&l.sock, *ip);
            let _ = l.sock.send_to(&buf[..n], SocketAddrV4::new(MDNS_GROUP.into(), MDNS_PORT));
        }
    }
}

/// Answers what came in on both sockets (and the second announcement when
/// it is due). Not inlined: its buffers are not in the caller's frame (the
/// network thread's deepest path is the Wi-Fi driver's start).
#[inline(never)]
pub fn serve() {
    let mut st = STATE.lock().unwrap();
    let Some(st) = st.as_mut() else { return };
    let mut buf = [0u8; IN];
    if let Some((sock, ap)) = &st.captive {
        for _ in 0..PER_TURN {
            let Ok((n, from)) = sock.recv_from(&mut buf) else { break };
            let std::net::SocketAddr::V4(from) = from else { continue };
            // Its own subnet only (lwIP takes a datagram for the access
            // point's address on any interface).
            if from.ip().octets()[..3] != ap[..3] {
                continue;
            }
            if let Some(len) = captive_reply(&mut buf, n, *ap) {
                let _ = sock.send_to(&buf[..len], from);
            }
        }
    }
    let (Some(l), Some(host)) = (st.lan.as_mut(), host()) else { return };
    let mut out = [0u8; OUT];
    if l.again.is_some_and(|t| Instant::now() >= t) {
        l.again = None;
        announce(l, host, &mut out);
    }
    let names = Mdns { host, port: 80 };
    for _ in 0..PER_TURN {
        let Ok((n, from)) = l.sock.recv_from(&mut buf) else { break };
        let std::net::SocketAddr::V4(from) = from else { continue };
        let peer = from.ip().octets();
        let Some(((ip, _), recent)) = l.ifaces.iter_mut().find(|(i, _)| on_link(&[*i], peer).is_some()) else { continue };
        let ip = *ip;
        let Some(len) = names.reply(&buf[..n], from.port(), ip, &mut out, recent, now_ms()) else { continue };
        if from.port() == MDNS_PORT {
            via(&l.sock, ip);
            let _ = l.sock.send_to(&out[..len], SocketAddrV4::new(MDNS_GROUP.into(), MDNS_PORT));
        } else {
            let _ = l.sock.send_to(&out[..len], from);
        }
    }
}

/// Sleeps `d` (the network thread between its turns), answering DNS every
/// 50 ms meanwhile.
pub fn wait(d: Duration) {
    let end = Instant::now() + d;
    loop {
        serve();
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
}
