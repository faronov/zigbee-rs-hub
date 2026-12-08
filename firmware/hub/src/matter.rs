//! The Matter bridge (feature `matter-bridge`, `hub_matter`,
//! docs/matter-bridge.md) on the S3: the rs-matter stack on its own
//! thread over the hub's Wi-Fi station (an "Ethernet" node to Matter: the
//! network is the hub's, commissioning is on the network), its state in
//! NVS (`matter` the bridge's settings: setup code, endpoint map, on/off;
//! `matter_kv` the stack's: fabrics, ACLs, …), the mDNS responder of
//! rs-matter beside the hub's own on port 5353 (both sockets
//! `SO_REUSEADDR`, lwIP hands every multicast to both).
//!
//! The stack, its bump arena and the bridge's state are on the heap (PSRAM
//! on this board); the thread's stack is internal RAM.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket as StdUdpSocket};
use std::os::fd::FromRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use async_io_mini::Async;
use edge_nal::{MulticastV4, MulticastV6, Readable, UdpBind, UdpReceive, UdpSend, UdpSplit, UdpSplitMulticast};
use embedded_io_async::ErrorType;
use esp_idf_svc::nvs::{EspNvs, NvsDefault};
use esp_idf_svc::sys;
use hub_matter::dm::Stack;
use hub_matter::rs_matter::dm::clusters::basic_info::BasicInfoConfig;
use hub_matter::rs_matter::dm::clusters::gen_diag::{InterfaceTypeEnum, NetifDiag, NetifInfo};
use hub_matter::rs_matter::dm::devices::test::{DAC_PRIVKEY, TEST_DEV_ATT};
use hub_matter::rs_matter::dm::networks::NetChangeNotif;
use hub_matter::rs_matter::error::{Error, ErrorCode};
use hub_matter::rs_matter::persist::KvBlobStore;
use hub_matter::rs_matter::transport::network::mdns::builtin::BuiltinMdns;
use hub_matter::rs_matter::utils::init::InitMaybeUninit;
use hub_matter::rs_matter::utils::sync::DynBase;
use hub_matter::rs_matter_stack::nal::NetStack;
use hub_matter::service::{self, Service, Store};
use log::{error, info, warn};
use std::sync::Mutex;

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
}

/// The stack's blobs: NVS `matter_kv`, key `k<hex>`.
struct NvsKv(EspNvs<NvsDefault>);

fn kv_key(key: u16, buf: &mut [u8; 6]) -> &str {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    buf[0] = b'k';
    for i in 0..4 {
        buf[1 + i] = HEX[((key >> (12 - 4 * i)) & 0xF) as usize];
    }
    core::str::from_utf8(&buf[..5]).unwrap_or("k")
}

fn persist_err(e: sys::EspError) -> Error {
    warn!("matter: NVS: {e}");
    ErrorCode::StdIoError.into()
}

impl KvBlobStore for NvsKv {
    fn load<'a>(&mut self, key: u16, buf: &'a mut [u8]) -> Result<Option<&'a [u8]>, Error> {
        let mut k = [0u8; 6];
        self.0.get_blob(kv_key(key, &mut k), buf).map_err(persist_err)
    }

    fn store(&mut self, key: u16, data: &[u8], _buf: &mut [u8]) -> Result<(), Error> {
        let mut k = [0u8; 6];
        self.0.set_blob(kv_key(key, &mut k), data).map_err(persist_err)
    }

    fn remove(&mut self, key: u16, _buf: &mut [u8]) -> Result<(), Error> {
        let mut k = [0u8; 6];
        self.0.remove(kv_key(key, &mut k)).map(|_| ()).map_err(persist_err)
    }
}

/// The Wi-Fi station as Matter's network interface, read through
/// ESP-IDF's netif (the hub's `net` thread owns the driver). Its IPv6
/// link-local address is made here once the station is up: Matter needs
/// IPv6, the hub itself none.
struct StaNetif;

/// When the station's link-local address was last asked for (s since
/// boot, plus 10).
static LINK_LOCAL: AtomicU32 = AtomicU32::new(0);

impl DynBase for StaNetif {}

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
/// too), over the std stack and async-io-mini.
struct NetReuse(edge_nal_std::Stack);

impl UdpBind for NetReuse {
    type Error = std::io::Error;
    type Socket<'a>
        = Udp
    where
        Self: 'a;

    async fn bind(&self, local: SocketAddr) -> Result<Self::Socket<'_>, Self::Error> {
        let s = reuse_socket(local)?;
        s.set_broadcast(true)?;
        Ok(Udp {
            s: edge_nal_std::UdpSocket::new(Async::new(s)?),
            rx: Arc::new(RxReady::default()),
        })
    }
}

/// A UDP socket on async-io-mini that asks its reactor only when the socket
/// would block. Every reactor call is a round trip to its thread (an
/// eventfd write, a select() turn, a condition variable: 1.2 ms on the S3),
/// and rs-matter polls all of its sockets whenever any of its futures
/// wakes, tens of times a second. Instead the reactor holds a waker of ours
/// until the socket is readable, and polls in between only update the
/// task's waker.
struct Udp {
    s: edge_nal_std::UdpSocket,
    rx: Arc<RxReady>,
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
        core::future::poll_fn(|cx| loop {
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
        .await
    }

    async fn send_to(&self, remote: SocketAddr, data: &[u8]) -> std::io::Result<()> {
        loop {
            match self.s.get_ref().send_to(data, remote) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => self.s.writable().await?,
                r => return r.map(|_| ()),
            }
        }
    }
}

impl ErrorType for Udp {
    type Error = std::io::Error;
}

impl ErrorType for &Udp {
    type Error = std::io::Error;
}

impl UdpReceive for &Udp {
    async fn receive(&mut self, buf: &mut [u8]) -> Result<(usize, SocketAddr), Self::Error> {
        self.recv_from(buf).await
    }
}

impl UdpReceive for Udp {
    async fn receive(&mut self, buf: &mut [u8]) -> Result<(usize, SocketAddr), Self::Error> {
        self.recv_from(buf).await
    }
}

impl UdpSend for &Udp {
    async fn send(&mut self, remote: SocketAddr, data: &[u8]) -> Result<(), Self::Error> {
        self.send_to(remote, data).await
    }
}

impl UdpSend for Udp {
    async fn send(&mut self, remote: SocketAddr, data: &[u8]) -> Result<(), Self::Error> {
        self.send_to(remote, data).await
    }
}

impl Readable for &Udp {
    async fn readable(&mut self) -> Result<(), Self::Error> {
        core::future::poll_fn(|cx| self.poll_readable(cx)).await
    }
}

impl Readable for Udp {
    async fn readable(&mut self) -> Result<(), Self::Error> {
        core::future::poll_fn(|cx| self.poll_readable(cx)).await
    }
}

impl MulticastV4 for &Udp {
    async fn join_v4(&mut self, addr: Ipv4Addr, interface: Ipv4Addr) -> Result<(), Self::Error> {
        self.s.join_multicast_v4(&addr, &interface)
    }
    async fn leave_v4(&mut self, addr: Ipv4Addr, interface: Ipv4Addr) -> Result<(), Self::Error> {
        self.s.leave_multicast_v4(&addr, &interface)
    }
}

impl MulticastV4 for Udp {
    async fn join_v4(&mut self, addr: Ipv4Addr, interface: Ipv4Addr) -> Result<(), Self::Error> {
        self.s.join_multicast_v4(&addr, &interface)
    }
    async fn leave_v4(&mut self, addr: Ipv4Addr, interface: Ipv4Addr) -> Result<(), Self::Error> {
        self.s.leave_multicast_v4(&addr, &interface)
    }
}

impl MulticastV6 for &Udp {
    async fn join_v6(&mut self, addr: Ipv6Addr, interface: u32) -> Result<(), Self::Error> {
        self.s.get_ref().join_multicast_v6(&addr, interface)
    }
    async fn leave_v6(&mut self, addr: Ipv6Addr, interface: u32) -> Result<(), Self::Error> {
        self.s.get_ref().leave_multicast_v6(&addr, interface)
    }
}

impl MulticastV6 for Udp {
    async fn join_v6(&mut self, addr: Ipv6Addr, interface: u32) -> Result<(), Self::Error> {
        self.s.get_ref().join_multicast_v6(&addr, interface)
    }
    async fn leave_v6(&mut self, addr: Ipv6Addr, interface: u32) -> Result<(), Self::Error> {
        self.s.get_ref().leave_multicast_v6(&addr, interface)
    }
}

impl UdpSplit for Udp {
    type Receive<'a>
        = &'a Udp
    where
        Self: 'a;
    type Send<'a>
        = &'a Udp
    where
        Self: 'a;

    fn split(&mut self) -> (Self::Receive<'_>, Self::Send<'_>) {
        (&*self, &*self)
    }
}

impl UdpSplitMulticast for Udp {
    type MulticastV4<'a>
        = &'a Udp
    where
        Self: 'a;
    type MulticastV6<'a>
        = &'a Udp
    where
        Self: 'a;

    #[allow(clippy::type_complexity)]
    fn split_multicast(
        &mut self,
    ) -> (Self::Receive<'_>, Self::Send<'_>, Self::MulticastV4<'_>, Self::MulticastV6<'_>) {
        (&*self, &*self, &*self, &*self)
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

impl NetStack for NetReuse {
    type UdpBind<'a>
        = &'a NetReuse
    where
        Self: 'a;
    type UdpConnect<'a>
        = &'a edge_nal_std::Stack
    where
        Self: 'a;
    type TcpBind<'a>
        = &'a edge_nal_std::Stack
    where
        Self: 'a;
    type TcpConnect<'a>
        = &'a edge_nal_std::Stack
    where
        Self: 'a;
    type Dns<'a>
        = &'a edge_nal_std::Stack
    where
        Self: 'a;

    fn udp_bind(&self) -> Option<Self::UdpBind<'_>> {
        Some(self)
    }
    fn udp_connect(&self) -> Option<Self::UdpConnect<'_>> {
        Some(&self.0)
    }
    fn tcp_bind(&self) -> Option<Self::TcpBind<'_>> {
        None
    }
    fn tcp_connect(&self) -> Option<Self::TcpConnect<'_>> {
        None
    }
    fn dns(&self) -> Option<Self::Dns<'_>> {
        None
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
    let Some(kv) = NvsStore::open("matter_kv") else {
        svc.link.status.lock().unwrap().state = "failed";
        return Some(svc);
    };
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
    kv: EspNvs<NvsDefault>,
) {
    // In place on the heap (PSRAM): the stack is tens of KiB.
    let stack: &'static mut Stack<'static, BUMP> =
        Box::leak(Box::<Stack<'static, BUMP>>::new_uninit()).init_with(Stack::init(det, comm, &TEST_DEV_ATT));
    info!("matter: stack {} B on the heap", core::mem::size_of::<Stack<'static, BUMP>>());
    let crypto = hub_matter::rs_matter::crypto::default_crypto(rand::rng(), DAC_PRIVKEY);
    // On the heap too: the future holds the node's state machines.
    let fut = Box::pin(service::run(
        stack,
        link.clone(),
        hub,
        NetReuse(edge_nal_std::Stack::new()),
        StaNetif,
        BuiltinMdns::new(),
        &crypto,
        NvsKv(kv),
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

/// Matter's embassy-time driver (only the Matter thread uses embassy-time):
/// esp_timer, every deadline rounded up to a grid of [`GRID_US`]. rs-matter
/// 0.4 wakes all of its futures with 50 ms and 100 ms timers even when idle
/// (0.5 waits for packets instead), and one turn over all of them takes
/// about 2 ms of the S3 (its code from flash, its state in PSRAM): on the
/// grid, the timers that fall due together wake the thread once.
mod time {
    use core::task::Waker;
    use core::time::Duration;
    use std::sync::Mutex;

    use embassy_time_queue_utils::Queue;
    use esp_idf_svc::sys;
    use esp_idf_svc::timer::{EspTaskTimerService, EspTimer};

    /// The grid, µs: Matter's own timers are 200 ms and longer (MRP's
    /// acknowledgements and retransmissions, subscriptions, mDNS).
    const GRID_US: u64 = 100_000;

    struct Inner {
        queue: Queue,
        timer: Option<EspTimer<'static>>,
    }

    struct Driver(Mutex<Inner>);

    fn now() -> u64 {
        unsafe { sys::esp_timer_get_time() as u64 }
    }

    impl Inner {
        /// Wakes what is due and sets the timer for the next deadline.
        fn arm(&mut self) {
            let now = now();
            let next = self.queue.next_expiration(now);
            if next != u64::MAX {
                if let Some(t) = &self.timer {
                    let _ = t.after(Duration::from_micros(next.saturating_sub(now).max(1)));
                }
            }
        }
    }

    impl embassy_time_driver::Driver for Driver {
        fn now(&self) -> u64 {
            now()
        }

        fn schedule_wake(&self, at: u64, waker: &Waker) {
            let at = if at < u64::MAX - GRID_US { at.div_ceil(GRID_US) * GRID_US } else { at };
            let mut inner = self.0.lock().unwrap();
            if inner.timer.is_none() {
                inner.timer = EspTaskTimerService::new()
                    .and_then(|s| s.timer(|| DRIVER.0.lock().unwrap().arm()))
                    .ok();
            }
            if inner.queue.schedule_wake(at, waker) {
                inner.arm();
            }
        }
    }

    embassy_time_driver::time_driver_impl!(static DRIVER: Driver = Driver(Mutex::new(Inner { queue: Queue::new(), timer: None })));
}
