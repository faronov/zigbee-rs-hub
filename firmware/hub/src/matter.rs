//! The Matter bridge (feature `matter-bridge`, `hub_matter`,
//! docs/matter-bridge.md) on the S3: the rs-matter stack on its own
//! thread over the hub's Wi-Fi station (an "Ethernet" node to Matter: the
//! network is the hub's, commissioning is on the network), its state in
//! NVS (`matter` the bridge's settings: setup code, endpoint map, on/off;
//! `matter_stack` the stack's: fabrics, ACLs, …, rs-matter-espidf's
//! store), the mDNS responder of rs-matter beside the hub's own on port
//! 5353 (both sockets `SO_REUSEADDR`, lwIP hands every multicast to both).
//!
//! The stack, its bump arena and the bridge's state are on the heap (PSRAM
//! on this board); the thread's stack is internal RAM.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket as StdUdpSocket};
use std::os::fd::{AsRawFd, FromRawFd};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use async_io_mini::Async;
use esp_idf_svc::nvs::{EspNvs, NvsDefault};
use esp_idf_svc::sys;
use hub_matter::dm::Stack;
use hub_matter::rs_matter::DevCommData;
use hub_matter::rs_matter::dm::clusters::basic_info::BasicInfoConfig;
use hub_matter::rs_matter::dm::clusters::gen_diag::{InterfaceTypeEnum, NetifDiag, NetifInfo};
use hub_matter::rs_matter::dm::devices::test::{DAC_PRIVKEY, TEST_DEV_ATT};
use hub_matter::rs_matter::dm::networks::NetChangeNotif;
use hub_matter::rs_matter::error::Error;
use hub_matter::rs_matter::stack::net::{NetSocket, NetStack};
use hub_matter::rs_matter::transport::network::mdns::builtin::BuiltinMdns;
use hub_matter::rs_matter::transport::network::{Address, NetworkMulticast, NetworkReceive, NetworkSend};
use hub_matter::rs_matter::utils::init::InitMaybeUninit;
use hub_matter::service::{self, Service, Store};
use log::{error, info, warn};
use rs_matter_espidf::persist::EspKvBlobStore;

/// The stack's bump arena (its futures), bytes: rs-matter-stack's Ethernet
/// examples need about 17 000.
const BUMP: usize = 20 * 1024;

/// Stack of the Matter thread (internal RAM; the futures themselves are on
/// the heap). `tools/stack-check.py` finds 16.5 KB on its deepest static
/// path; commissioning from Home Assistant reached 17.3 KB on the board
/// (calls through trait objects the checker does not follow), hence the
/// margin.
pub const MATTER_STACK: usize = 24 * 1024;

/// The bridge's settings: NVS `matter` (blobs: the endpoint map grows with
/// the network beyond NVS's 4000-byte strings).
struct NvsStore(Mutex<Option<EspNvs<NvsDefault>>>);

impl NvsStore {
    fn open(ns: &str) -> Option<EspNvs<NvsDefault>> {
        let p = crate::mode::partition()?;
        EspNvs::new(p, ns, true).map_err(|e| warn!("matter: NVS {ns}: {e}")).ok()
    }
}

impl Store for NvsStore {
    fn get(&self, key: &str) -> Option<String> {
        let g = self.0.lock().unwrap();
        let nvs = g.as_ref()?;
        let len = nvs.blob_len(key).ok().flatten()?;
        let mut buf = vec![0u8; len];
        let b = nvs.get_blob(key, &mut buf).ok().flatten()?;
        String::from_utf8(b.to_vec()).ok()
    }

    fn set(&self, key: &str, value: Option<&str>) -> Result<(), String> {
        let mut g = self.0.lock().unwrap();
        let nvs = g.as_mut().ok_or("NVS unavailable")?;
        match value {
            Some(v) => nvs.set_blob(key, v.as_bytes()).map_err(|e| e.to_string()),
            None => nvs.remove(key).map(|_| ()).map_err(|e| e.to_string()),
        }
    }

    /// The stack's namespace (`matter_stack`) erased: no Matter thread
    /// holds it then (the bridge is off or its stack failed).
    fn erase_stack(&self) -> Result<(), String> {
        let p = crate::mode::partition().ok_or("NVS unavailable")?;
        EspNvs::<NvsDefault>::new(p, KV_NS, true)
            .and_then(|n| n.erase_all())
            .map_err(|e| format!("NVS {KV_NS}: {e}"))
    }
}

/// The stack's blobs (rs-matter-espidf's store, keys `<hex>`); the
/// rs-matter 0.4 bridge's were in `matter_kv` (another format: erased).
const KV_NS: &str = "matter_stack";
const KV_NS_04: &str = "matter_kv";

/// The Wi-Fi station as Matter's network interface, read through
/// ESP-IDF's netif (the hub's `net` thread owns the driver). Its IPv6
/// link-local address is made here once the station is up: Matter needs
/// IPv6, the hub itself none.
struct StaNetif;

/// When the station's link-local address was last asked for (s since
/// boot, plus 10).
static LINK_LOCAL: AtomicU32 = AtomicU32::new(0);

fn sta() -> *mut sys::esp_netif_t {
    unsafe { sys::esp_netif_get_handle_from_ifkey(c"WIFI_STA_DEF".as_ptr()) }
}

impl NetifDiag for StaNetif {
    fn netifs(&self, f: &mut dyn FnMut(&NetifInfo) -> Result<(), Error>) -> Result<(), Error> {
        let n = sta();
        if n.is_null() {
            return Ok(());
        }
        let up = unsafe { sys::esp_netif_is_netif_up(n) };
        let mut ip = sys::esp_netif_ip_info_t::default();
        let v4 = (unsafe { sys::esp_netif_get_ip_info(n, &mut ip) } == sys::ESP_OK && ip.ip.addr != 0)
            .then(|| Ipv4Addr::from(u32::from_be(ip.ip.addr)));
        let mut ip6 = [sys::esp_ip6_addr_t::default(); 4];
        let count = if up { unsafe { sys::esp_netif_get_all_ip6(n, ip6.as_mut_ptr()) }.max(0) as usize } else { 0 };
        // At most every 10 s: a second call while the address is
        // tentative would restart its duplicate address detection.
        let now_s = (unsafe { sys::esp_timer_get_time() } / 1_000_000) as u32 + 10;
        if up && count == 0 && now_s.saturating_sub(LINK_LOCAL.load(Ordering::Relaxed)) >= 10 {
            LINK_LOCAL.store(now_s, Ordering::Relaxed);
            let e = unsafe { sys::esp_netif_create_ip6_linklocal(n) };
            info!("matter: IPv6 link-local address asked for ({e})");
        }
        let v6: Vec<Ipv6Addr> = ip6[..count.min(4)]
            .iter()
            .map(|a| {
                let mut b = [0u8; 16];
                for (i, w) in a.addr.iter().enumerate() {
                    b[i * 4..i * 4 + 4].copy_from_slice(&w.to_ne_bytes());
                }
                Ipv6Addr::from(b)
            })
            .collect();
        let mut mac = [0u8; 6];
        unsafe { sys::esp_netif_get_mac(n, mac.as_mut_ptr()) };
        let mut hw = [0u8; 8];
        hw[2..].copy_from_slice(&mac);
        let v4s: Vec<Ipv4Addr> = v4.into_iter().collect();
        f(&NetifInfo {
            name: "wlan",
            operational: up && !v6.is_empty(),
            offprem_svc_reachable_ipv4: None,
            offprem_svc_reachable_ipv6: None,
            hw_addr: &hw,
            ipv4_addrs: &v4s,
            ipv6_addrs: &v6,
            netif_type: InterfaceTypeEnum::WiFi,
            netif_index: unsafe { sys::esp_netif_get_netif_impl_index(n) } as u32,
        })
    }
}

impl NetChangeNotif for StaNetif {
    async fn wait_changed(&self) {
        // The stack compares what it reads: polling is enough.
        embassy_time::Timer::after(embassy_time::Duration::from_secs(2)).await;
    }
}

/// UDP sockets with `SO_REUSEADDR` (the hub's mDNS responder has 5353
/// too), on async-io-mini.
struct NetReuse;

impl NetStack for NetReuse {
    type Socket<'a>
        = Udp
    where
        Self: 'a;

    async fn bind(&self, addr: SocketAddr, ipv4_interface: Ipv4Addr, ipv6_interface: u32) -> Result<Udp, Error> {
        let s = reuse_socket(addr)?;
        s.set_broadcast(true)?;
        Ok(Udp {
            s: Async::new(s)?,
            rx: Arc::new(RxReady::default()),
            v6: addr.is_ipv6(),
            v4_if: ipv4_interface,
            v6_if: ipv6_interface,
        })
    }
}

/// A UDP socket on async-io-mini that asks its reactor only when the socket
/// would block. Every reactor call is a round trip to its thread (an
/// eventfd write, a select() turn, a condition variable: 1.2 ms on the S3),
/// and rs-matter polls its sockets whenever any of its futures wakes.
/// Instead the reactor holds a waker of ours until the socket is readable,
/// and polls in between only update the task's waker.
///
/// rs-matter binds `[::]` (lwIP's dual stack): IPv4 peers come as
/// IPv4-mapped addresses, which it is given unmapped, and IPv4
/// destinations go out mapped.
struct Udp {
    s: Async<StdUdpSocket>,
    rx: Arc<RxReady>,
    v6: bool,
    v4_if: Ipv4Addr,
    v6_if: u32,
}

/// The read side's registration with the reactor.
#[derive(Default)]
struct RxReady {
    /// The reactor has our waker.
    armed: AtomicBool,
    /// It has used it: ask again.
    fired: AtomicBool,
    task: Mutex<Option<Waker>>,
}

impl Wake for RxReady {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.fired.store(true, Ordering::SeqCst);
        if let Some(w) = self.task.lock().unwrap().take() {
            w.wake();
        }
    }
}

impl Udp {
    fn poll_readable(&self, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let rx = &self.rx;
        *rx.task.lock().unwrap() = Some(cx.waker().clone());
        if rx.armed.load(Ordering::SeqCst) && !rx.fired.load(Ordering::SeqCst) {
            return Poll::Pending;
        }
        rx.armed.store(false, Ordering::SeqCst);
        rx.fired.store(false, Ordering::SeqCst);
        let ours = Waker::from(rx.clone());
        match self.s.poll_readable(&mut Context::from_waker(&ours)) {
            Poll::Pending => {
                rx.armed.store(true, Ordering::SeqCst);
                Poll::Pending
            }
            ready => ready,
        }
    }

    async fn recv_from(&self, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
        let (n, from) = core::future::poll_fn(|cx| loop {
            match self.s.get_ref().recv_from(buf) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                r => return Poll::Ready(r),
            }
            match self.poll_readable(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {}
            }
        })
        .await?;
        let from = match from {
            SocketAddr::V6(a) => match a.ip().to_ipv4_mapped() {
                Some(v4) => SocketAddr::new(IpAddr::V4(v4), a.port()),
                None => from,
            },
            v4 => v4,
        };
        Ok((n, from))
    }

    async fn send_to(&self, remote: SocketAddr, data: &[u8]) -> std::io::Result<()> {
        let remote = match remote {
            SocketAddr::V4(a) if self.v6 => SocketAddr::V6(SocketAddrV6::new(a.ip().to_ipv6_mapped(), a.port(), 0, 0)),
            r => r,
        };
        loop {
            match self.s.get_ref().send_to(data, remote) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => self.s.writable().await?,
                r => return r.map(|_| ()),
            }
        }
    }

    /// IPv4 group membership: `UdpSocket::join_multicast_v4` passes the
    /// libc crate's option numbers, not lwIP's.
    fn ipv4_membership(&self, option: u32, group: Ipv4Addr) -> std::io::Result<()> {
        let mreq = sys::ip_mreq {
            imr_multiaddr: sys::in_addr { s_addr: u32::from_ne_bytes(group.octets()) },
            imr_interface: sys::in_addr { s_addr: u32::from_ne_bytes(self.v4_if.octets()) },
        };
        let r = unsafe {
            sys::lwip_setsockopt(
                self.s.as_raw_fd(),
                sys::IPPROTO_IP as _,
                option as _,
                (&mreq as *const sys::ip_mreq).cast(),
                core::mem::size_of::<sys::ip_mreq>() as _,
            )
        };
        if r == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
    }
}

/// A half of a split [`Udp`].
struct UdpRef<'a>(&'a Udp);

impl NetSocket for Udp {
    type Send<'a>
        = UdpRef<'a>
    where
        Self: 'a;
    type Receive<'a>
        = UdpRef<'a>
    where
        Self: 'a;
    type Multicast<'a>
        = UdpRef<'a>
    where
        Self: 'a;

    fn split(&mut self) -> (UdpRef<'_>, UdpRef<'_>, UdpRef<'_>) {
        (UdpRef(self), UdpRef(self), UdpRef(self))
    }
}

impl NetworkSend for UdpRef<'_> {
    async fn send_to(&mut self, data: &[u8], addr: Address) -> Result<(), Error> {
        let Address::Udp(remote) = addr else {
            return Err(hub_matter::rs_matter::error::ErrorCode::NoNetworkInterface.into());
        };
        Ok(self.0.send_to(remote, data).await?)
    }
}

impl NetworkReceive for UdpRef<'_> {
    async fn wait_available(&mut self) -> Result<(), Error> {
        Ok(core::future::poll_fn(|cx| self.0.poll_readable(cx)).await?)
    }

    async fn recv_from(&mut self, buffer: &mut [u8]) -> Result<(usize, Address), Error> {
        let (n, from) = self.0.recv_from(buffer).await?;
        Ok((n, Address::Udp(from)))
    }
}

impl NetworkMulticast for UdpRef<'_> {
    async fn join(&mut self, group: IpAddr) -> Result<(), Error> {
        match group {
            IpAddr::V6(g) => self.0.s.get_ref().join_multicast_v6(&g, self.0.v6_if)?,
            IpAddr::V4(g) => self.0.ipv4_membership(sys::IP_ADD_MEMBERSHIP, g)?,
        }
        Ok(())
    }

    async fn leave(&mut self, group: IpAddr) -> Result<(), Error> {
        match group {
            IpAddr::V6(g) => self.0.s.get_ref().leave_multicast_v6(&g, self.0.v6_if)?,
            IpAddr::V4(g) => self.0.ipv4_membership(sys::IP_DROP_MEMBERSHIP, g)?,
        }
        Ok(())
    }
}

/// A UDP socket bound to `local` with `SO_REUSEADDR`.
pub fn reuse_socket(local: SocketAddr) -> std::io::Result<StdUdpSocket> {
    let (fam, addr, len): (i32, Vec<u8>, u32) = match local {
        SocketAddr::V4(a) => {
            let s = sys::sockaddr_in {
                sin_len: core::mem::size_of::<sys::sockaddr_in>() as u8,
                sin_family: sys::AF_INET as u8,
                sin_port: a.port().to_be(),
                sin_addr: sys::in_addr { s_addr: u32::from(*a.ip()).to_be() },
                sin_zero: [0; 8],
            };
            let b = unsafe { core::slice::from_raw_parts((&s as *const sys::sockaddr_in).cast::<u8>(), core::mem::size_of_val(&s)) };
            (sys::AF_INET as i32, b.to_vec(), core::mem::size_of_val(&s) as u32)
        }
        SocketAddr::V6(a) => {
            let mut s: sys::sockaddr_in6 = unsafe { core::mem::zeroed() };
            s.sin6_len = core::mem::size_of::<sys::sockaddr_in6>() as u8;
            s.sin6_family = sys::AF_INET6 as u8;
            s.sin6_port = a.port().to_be();
            s.sin6_addr.un.u8_addr = a.ip().octets();
            s.sin6_scope_id = a.scope_id();
            let b = unsafe { core::slice::from_raw_parts((&s as *const sys::sockaddr_in6).cast::<u8>(), core::mem::size_of_val(&s)) };
            (sys::AF_INET6 as i32, b.to_vec(), core::mem::size_of_val(&s) as u32)
        }
    };
    unsafe {
        let fd = sys::lwip_socket(fam, sys::SOCK_DGRAM as i32, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let one: i32 = 1;
        sys::lwip_setsockopt(fd, sys::SOL_SOCKET as i32, sys::SO_REUSEADDR as i32, (&one as *const i32).cast(), 4);
        if sys::lwip_bind(fd, addr.as_ptr().cast(), len) != 0 {
            let e = std::io::Error::last_os_error();
            sys::lwip_close(fd);
            return Err(e);
        }
        Ok(StdUdpSocket::from_raw_fd(fd))
    }
}

fn stack_free() -> usize {
    unsafe { sys::uxTaskGetStackHighWaterMark(core::ptr::null_mut()) as usize }
}

fn random() -> u32 {
    unsafe { sys::esp_random() }
}

/// Starts the bridge: the `matter/*` requests always, the Matter thread
/// when enabled.
pub fn start(app: &hub_app::App) -> Option<Service> {
    let store: Arc<dyn Store> = Arc::new(NvsStore(Mutex::new(NvsStore::open("matter"))));
    let svc = Service::new(app, store, random);
    svc.log_pairing();
    if !svc.enabled() {
        info!("matter: the bridge is off (matter/config/set)");
        return Some(svc);
    }
    let kv = match crate::mode::partition().map(|p| EspKvBlobStore::new(p, KV_NS)) {
        Some(Ok(kv)) => kv,
        r => {
            if let Some(Err(e)) = r {
                warn!("matter: NVS {KV_NS}: {e}");
            }
            svc.link.status.lock().unwrap().state = "failed";
            return Some(svc);
        }
    };
    erase_04_blobs();
    // async-io-mini wakes its select() through an eventfd.
    let cfg = sys::esp_vfs_eventfd_config_t { max_fds: 2 };
    let e = unsafe { sys::esp_vfs_eventfd_register(&cfg) };
    if e != sys::ESP_OK && e != sys::ESP_ERR_INVALID_STATE {
        error!("matter: eventfd: {e}");
    }
    let mut hub = svc.hub_side(app.clone());
    hub.stack_free = Some(stack_free);
    let det: &'static BasicInfoConfig<'static> = Box::leak(Box::new(BasicInfoConfig {
        vid: service::VID,
        pid: service::PID,
        hw_ver: 1,
        hw_ver_str: "1",
        sw_ver: sw_ver(env!("CARGO_PKG_VERSION")),
        sw_ver_str: env!("CARGO_PKG_VERSION"),
        serial_no: Box::leak(serial().into_boxed_str()),
        manufacturing_date: "20261207",
        product_name: "Zigbee bridge (dev)",
        vendor_name: "zigbee-rs-hub",
        device_name: "zigbee-rs-hub",
        ..BasicInfoConfig::new()
    }));
    let comm = svc.code().comm_data();
    let link = svc.link.clone();
    let spawned = hub_coord::thread::spawn("matter", MATTER_STACK, move || matter_thread(det, comm, link, hub, kv));
    if let Err(e) = spawned {
        error!("matter: thread: {e}");
        svc.link.status.lock().unwrap().state = "failed";
    }
    Some(svc)
}

/// The Matter thread: the stack until it fails (its root for
/// `tools/stack-check.py`).
#[inline(never)]
fn matter_thread(
    det: &'static BasicInfoConfig<'static>,
    comm: hub_matter::rs_matter::BasicCommData,
    link: Arc<hub_matter::dm::Link>,
    hub: service::AppSide,
    kv: EspKvBlobStore<NvsDefault>,
) {
    // In place on the heap (PSRAM): the stack is tens of KiB.
    let stack: &'static mut Stack<'static, BUMP> = Box::leak(Box::<Stack<'static, BUMP>>::new_uninit())
        .init_with(Stack::init(det, DevCommData::Passcode(comm), &TEST_DEV_ATT));
    info!("matter: stack {} B on the heap", core::mem::size_of::<Stack<'static, BUMP>>());
    let crypto = hub_matter::rs_matter::crypto::default_crypto(rand::rng(), DAC_PRIVKEY);
    // On the heap too: the future holds the node's state machines.
    let fut = Box::pin(service::run(
        stack,
        link.clone(),
        hub,
        NetReuse,
        StaNetif,
        BuiltinMdns::new(),
        &crypto,
        kv,
    ));
    let r = esp_idf_svc::hal::task::block_on(fut);
    error!("matter: the stack stopped: {r:?}");
    let mut st = link.status.lock().unwrap();
    st.state = "failed";
    st.last_error = Some(format!("{r:?}"));
}

/// The station MAC as hex: the bridge's serial number.
fn serial() -> String {
    let mut mac = [0u8; 6];
    unsafe { sys::esp_read_mac(mac.as_mut_ptr(), sys::esp_mac_type_t_ESP_MAC_WIFI_STA) };
    mac.iter().map(|b| format!("{b:02X}")).collect()
}

/// `0.6.0` as Matter's SoftwareVersion (major << 16 | minor << 8 | patch).
fn sw_ver(v: &str) -> u32 {
    let mut it = v.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let (a, b, c) = (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0));
    (a << 16) | (b << 8) | c
}

/// The rs-matter 0.4 bridge's blobs (NVS `matter_kv`): another format,
/// erased once; the bridge starts uncommissioned.
fn erase_04_blobs() {
    let Some(p) = crate::mode::partition() else {
        return;
    };
    // Read-only first: opening it writable would make the namespace.
    let empty = EspNvs::<NvsDefault>::new(p.clone(), KV_NS_04, false)
        .and_then(|n| Ok(n.keys(None)?.next_key().is_none()))
        .unwrap_or(true);
    if empty {
        return;
    }
    match EspNvs::<NvsDefault>::new(p, KV_NS_04, true).and_then(|n| n.erase_all()) {
        Ok(()) => info!("matter: the rs-matter 0.4 state erased (commission the bridge again)"),
        Err(e) => warn!("matter: NVS {KV_NS_04}: {e}"),
    }
}
