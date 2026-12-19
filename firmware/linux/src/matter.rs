//! The Matter bridge on Linux (feature `matter`, `hub_matter`,
//! docs/matter-bridge.md): the rs-matter stack on its own thread over the
//! host's network, an "Ethernet" node to Matter (commissioned on the
//! network with the setup code: no BLE, no Wi-Fi or Thread provisioning).
//!
//! - **Network:** UDP on `[::]:<matter_port>` (5540 by default) for IPv6
//!   and IPv4, and rs-matter's own mDNS responder on `[::]:5353` beside
//!   the host's (Avahi, systemd-resolved, Home Assistant's zeroconf):
//!   every socket on 5353 has `SO_REUSEADDR` (`SO_REUSEPORT` too on the
//!   BSDs and macOS, whose responder asks for it), and the kernel hands
//!   each multicast to all of them. Its records name the bridge (its
//!   hostname is made of the interface's MAC address), never the host, so
//!   they do not conflict with the host's own. A container needs the
//!   host's network (`--network host`, the add-on's `host_network`).
//! - **Interface:** the one `matter_interface` names, else the one
//!   rs-matter ranks best (IPv4 and an IPv6 link-local address, up) among
//!   the host's LAN ones, the default route's first (OpenWrt: `br-lan`):
//!   loopback, Docker's bridges, veths, VPN tunnels and WAN-named
//!   interfaces are skipped. Multicast leaves through it.
//! - **State:** `<data dir>/matter/`: the bridge's settings (`code`: the
//!   setup code, `epmap`: endpoint IDs, `enabled`, `serial`) and the
//!   stack's blobs in `kv/` (fabrics, ACLs, …), each file replaced
//!   atomically.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_io::Async;
use hub_matter::dm::Stack;
use hub_matter::rs_matter::DevCommData;
use hub_matter::rs_matter::dm::clusters::basic_info::BasicInfoConfig;
use hub_matter::rs_matter::dm::clusters::gen_diag::{NetifDiag, NetifInfo};
use hub_matter::rs_matter::dm::devices::test::{DAC_PRIVKEY, TEST_DEV_ATT};
use hub_matter::rs_matter::dm::networks::NetChangeNotif;
use hub_matter::rs_matter::error::{Error, ErrorCode};
use hub_matter::rs_matter::persist::KvBlobStore;
use hub_matter::rs_matter::stack::net::{NetSocket, NetStack};
use hub_matter::rs_matter::transport::network::mdns::builtin::BuiltinMdns;
use hub_matter::rs_matter::transport::network::{
    Address, NetworkMulticast, NetworkReceive, NetworkSend,
};
use hub_matter::rs_matter::utils::init::InitMaybeUninit;
use hub_matter::service::{self, Service, Store};
use log::{error, info, warn};
use rs_matter::dm::networks::unix::UnixNetifs;
use socket2::{Domain, Protocol, Socket, Type};

use crate::data::write_atomic;

const MDNS_PORT: u16 = 5353;

/// The stack's bump arena (its futures), bytes: the node takes about
/// 28 KiB of it on a host; room to spare.
const BUMP: usize = 64 * 1024;

/// The Matter thread's stack: the stack and its futures are on the heap.
const THREAD_STACK: usize = 1 << 20;

/// The bridge's settings (`docs/linux.md`, Configuration).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The Matter UDP port (`matter_port`).
    pub port: u16,
    /// The interface Matter runs on (`matter_interface`; `None`: the best
    /// of the host's).
    pub interface: Option<String>,
}

/// The bridge's settings, one file each in `matter/`.
struct Files(PathBuf);

impl Store for Files {
    fn get(&self, key: &str) -> Option<String> {
        std::fs::read_to_string(self.0.join(key)).ok()
    }

    fn set(&self, key: &str, value: Option<&str>) -> Result<(), String> {
        let p = self.0.join(key);
        match value {
            Some(v) => write_atomic(&p, v.as_bytes(), 0o600),
            None => match std::fs::remove_file(&p) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
        }
        .map_err(|e| format!("{}: {e}", p.display()))
    }

    /// `kv/` renamed away in one step (a power cut leaves the old state or
    /// none), an empty one made, the old one removed.
    fn erase_stack(&self) -> Result<(), String> {
        let kv = self.0.join("kv");
        let old = self.0.join(ERASED_KV);
        let e = |e: io::Error| format!("{}: {e}", kv.display());
        let _ = std::fs::remove_dir_all(&old);
        match std::fs::rename(&kv, &old) {
            Err(x) if x.kind() != io::ErrorKind::NotFound => return Err(e(x)),
            _ => {}
        }
        make_dir(&kv).map_err(e)?;
        std::fs::File::open(&self.0)
            .and_then(|d| d.sync_all())
            .map_err(e)?;
        std::fs::remove_dir_all(&old).or_else(|x| {
            if x.kind() == io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(e(x))
            }
        })
    }
}

/// Where [`Files::erase_stack`] moves `kv/` before removing it (removed
/// at the next start if a power cut came first).
const ERASED_KV: &str = ".kv.erased";

/// A directory of the daemon's (mode 0700), with its parents.
fn make_dir(p: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)
}

/// The stack's blobs, `matter/kv/k_<key>` (rs-matter's `DirKvBlobStore`
/// layout), replaced atomically: a power cut leaves the old fabric or the
/// new one.
struct Kv(PathBuf);

impl Kv {
    fn path(&self, key: u16) -> PathBuf {
        self.0.join(format!("k_{key:04x}"))
    }
}

impl KvBlobStore for Kv {
    fn load<'a>(&mut self, key: u16, buf: &'a mut [u8]) -> Result<Option<&'a [u8]>, Error> {
        match std::fs::read(self.path(key)) {
            Ok(d) if d.len() > buf.len() => Err(ErrorCode::BufferTooSmall.into()),
            Ok(d) => {
                buf[..d.len()].copy_from_slice(&d);
                Ok(Some(&buf[..d.len()]))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn store(&mut self, key: u16, data: &[u8], _buf: &mut [u8]) -> Result<(), Error> {
        Ok(write_atomic(&self.path(key), data, 0o600)?)
    }

    fn remove(&mut self, key: u16, _buf: &mut [u8]) -> Result<(), Error> {
        match std::fs::remove_file(self.path(key)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

/// Docker's bridges of user-defined networks: `br-` and 12 hex digits
/// (not OpenWrt's `br-lan`, `br-guest`).
fn docker_bridge(name: &str) -> bool {
    name.strip_prefix("br-")
        .is_some_and(|h| h.len() == 12 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Interfaces that are not the LAN: loopback, container and VM bridges,
/// veths, VPN tunnels, Apple's peer-to-peer links.
pub fn virtual_interface(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "lo",
        "docker",
        "veth",
        "virbr",
        "hassio",
        "cni",
        "flannel",
        "cali",
        "kube",
        "podman",
        "lxc",
        "lxd",
        "vmnet",
        "vboxnet",
        "tun",
        "tap",
        "wg",
        "tailscale",
        "zt",
        "utun",
        "ipsec",
        "ppp",
        "awdl",
        "llw",
        "anpi",
        "gif",
        "stf",
        "bridge",
    ];
    docker_bridge(name) || PREFIXES.iter().any(|p| name.starts_with(p))
}

/// A router's WAN side by its usual names (OpenWrt's `wan`/`wan6`, PPPoE
/// sessions, mobile modems): the bridge never runs there unless
/// `matter_interface` names it.
pub fn wan_interface(name: &str) -> bool {
    const PREFIXES: &[&str] = &["wan", "pppoe-", "wwan", "wwp", "rmnet", "lte"];
    PREFIXES.iter().any(|p| name.starts_with(p))
}

/// OpenWrt's LAN bridge, the bridge's interface on an OpenWrt router (its
/// default route is the WAN's).
pub const OPENWRT_LAN: &str = "br-lan";

/// The interface of the IPv4 default route with the lowest metric in
/// `/proc/net/route`'s text.
pub fn default_route(table: &str) -> Option<String> {
    table
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            // Iface Destination Gateway Flags RefCnt Use Metric Mask …
            let flags = u16::from_str_radix(f.get(3)?, 16).ok()?;
            // RTF_UP, destination and mask 0.0.0.0.
            let default = *f.get(1)? == "00000000" && *f.get(7)? == "00000000" && flags & 1 != 0;
            default.then_some(())?;
            Some((f.get(6)?.parse::<u32>().ok()?, f[0].to_string()))
        })
        .min()
        .map(|(_, name)| name)
}

/// The host's interfaces, as rs-matter's `UnixNetifs` reads them: only
/// `only` when configured, else those that are neither virtual nor a
/// WAN, the preferred one first (rs-matter takes the first of the best
/// ranked).
struct Netifs {
    only: Option<String>,
    /// An OpenWrt router: `br-lan` preferred, not the default route's.
    openwrt: bool,
}

impl Netifs {
    fn new(only: Option<String>) -> Self {
        Self {
            only,
            openwrt: Path::new("/etc/openwrt_release").exists(),
        }
    }

    /// The interface to put first: OpenWrt's LAN bridge, or the default
    /// route's.
    fn preferred(&self) -> Option<String> {
        if self.openwrt {
            return Some(OPENWRT_LAN.into());
        }
        default_route(&std::fs::read_to_string("/proc/net/route").ok()?)
    }
}

/// `names` the bridge may run on, in the order it should look at them.
pub fn arrange<T>(
    items: Vec<T>,
    name: impl Fn(&T) -> &str,
    only: Option<&str>,
    preferred: Option<&str>,
) -> Vec<T> {
    let mut v: Vec<T> = items
        .into_iter()
        .filter(|i| match only {
            Some(o) => name(i) == o,
            None => !virtual_interface(name(i)) && !wan_interface(name(i)),
        })
        .collect();
    v.sort_by_key(|i| Some(name(i)) != preferred);
    v
}

impl NetifDiag for Netifs {
    fn netifs(&self, f: &mut dyn FnMut(&NetifInfo) -> Result<(), Error>) -> Result<(), Error> {
        let preferred = if self.only.is_none() {
            self.preferred()
        } else {
            None
        };
        let all = arrange(
            UnixNetifs.get()?,
            |n| n.name.as_str(),
            self.only.as_deref(),
            preferred.as_deref(),
        );
        for n in &all {
            f(&n.to_netif_info())?;
        }
        Ok(())
    }
}

impl NetChangeNotif for Netifs {
    async fn wait_changed(&self) {
        UnixNetifs.wait_changed().await
    }
}

/// UDP sockets on async-io: dual-stack, the mDNS port shared.
struct Net;

impl NetStack for Net {
    type Socket<'a>
        = Udp
    where
        Self: 'a;

    async fn bind(
        &self,
        addr: SocketAddr,
        ipv4_interface: Ipv4Addr,
        ipv6_interface: u32,
    ) -> Result<Udp, Error> {
        let (s, addr) = match bind(addr, ipv4_interface, ipv6_interface) {
            Ok(s) => (s, addr),
            // A host without IPv6 (`ipv6.disable=1`): IPv4 only, which
            // some controllers reach (Matter itself wants IPv6).
            Err(e) if addr.is_ipv6() && addr.ip().is_unspecified() => {
                let v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), addr.port());
                warn!("matter: UDP {addr}: {e}; IPv4 only");
                (bind(v4, ipv4_interface, 0)?, v4)
            }
            Err(e) => {
                error!("matter: UDP {addr}: {e}");
                return Err(e.into());
            }
        };
        Ok(Udp {
            s: Async::new_nonblocking(s)?,
            v6: addr.is_ipv6(),
            v4_if: ipv4_interface,
            v6_if: ipv6_interface,
        })
    }
}

/// A UDP socket bound to `addr`; the mDNS port shared with the host's
/// responders. Its multicast leaves through the bridge's interface
/// (`v4_if`, `v6_if`; unspecified, 0: the routing table's choice), not
/// the default route's: mDNS announcements stay on the LAN the bridge is
/// on.
pub fn bind(addr: SocketAddr, v4_if: Ipv4Addr, v6_if: u32) -> io::Result<UdpSocket> {
    let s = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    if !v4_if.is_unspecified() {
        match s.set_multicast_if_v4(&v4_if) {
            // macOS: no IPv4 multicast from an IPv6 socket at all (`send_to`).
            Err(e) if addr.is_ipv6() && !cfg!(target_os = "linux") => {
                log::debug!("matter: IPv4 multicast interface of {addr}: {e}")
            }
            r => r?,
        }
    }
    if addr.is_ipv6() && v6_if != 0 {
        s.set_multicast_if_v6(v6_if)?;
    }
    if addr.port() == MDNS_PORT {
        s.set_reuse_address(true)?;
        // Linux shares the port through SO_REUSEADDR alone; SO_REUSEPORT
        // there would also spread unicast among the host's responders.
        #[cfg(not(target_os = "linux"))]
        s.set_reuse_port(true)?;
    }
    if addr.is_ipv6() {
        s.set_only_v6(false)?;
    }
    s.bind(&addr.into())?;
    s.set_nonblocking(true)?;
    Ok(s.into())
}

/// The socket: IPv4 peers of the dual-stack socket come as IPv4-mapped
/// addresses, which rs-matter is given unmapped.
struct Udp {
    s: Async<UdpSocket>,
    v6: bool,
    v4_if: Ipv4Addr,
    v6_if: u32,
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

/// `remote` as the socket takes it: Linux sends to an IPv4 address from
/// a dual-stack socket, the BSDs and macOS only to its IPv4-mapped form.
fn destination(v6_socket: bool, remote: SocketAddr) -> SocketAddr {
    match remote {
        SocketAddr::V4(a) if v6_socket && !cfg!(target_os = "linux") => {
            SocketAddr::new(IpAddr::V6(a.ip().to_ipv6_mapped()), a.port())
        }
        r => r,
    }
}

/// A peer's address as rs-matter sees it.
pub fn unmapped(from: SocketAddr) -> SocketAddr {
    match from {
        SocketAddr::V6(a) => match a.ip().to_ipv4_mapped() {
            Some(v4) => SocketAddr::new(IpAddr::V4(v4), a.port()),
            None => from,
        },
        v4 => v4,
    }
}

impl NetworkSend for UdpRef<'_> {
    async fn send_to(&mut self, data: &[u8], addr: Address) -> Result<(), Error> {
        let Address::Udp(remote) = addr else {
            return Err(ErrorCode::NoNetworkInterface.into());
        };
        let to = destination(self.0.v6, remote);
        match self.0.s.send_to(data, to).await {
            Ok(_) => Ok(()),
            // macOS has no IPv4 multicast from an IPv6 socket: mDNS goes
            // out over IPv6 there.
            Err(_)
                if !cfg!(target_os = "linux") && remote.ip().is_multicast() && remote.is_ipv4() =>
            {
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }
}

impl NetworkReceive for UdpRef<'_> {
    async fn wait_available(&mut self) -> Result<(), Error> {
        Ok(self.0.s.readable().await?)
    }

    async fn recv_from(&mut self, buffer: &mut [u8]) -> Result<(usize, Address), Error> {
        let (n, from) = self.0.s.recv_from(buffer).await?;
        Ok((n, Address::Udp(unmapped(from))))
    }
}

impl NetworkMulticast for UdpRef<'_> {
    async fn join(&mut self, group: IpAddr) -> Result<(), Error> {
        let s = self.0.s.get_ref();
        let r = match group {
            IpAddr::V6(g) => s.join_multicast_v6(&g, self.0.v6_if),
            IpAddr::V4(g) => s.join_multicast_v4(&g, &self.0.v4_if),
        };
        match r {
            // As in `send_to`: IPv6 only on macOS.
            Err(e) if group.is_ipv4() && !cfg!(target_os = "linux") => {
                warn!("matter: IPv4 group {group}: {e} (mDNS over IPv6 only)");
                Ok(())
            }
            r => Ok(r?),
        }
    }

    async fn leave(&mut self, group: IpAddr) -> Result<(), Error> {
        let s = self.0.s.get_ref();
        let _ = match group {
            IpAddr::V6(g) => s.leave_multicast_v6(&g, self.0.v6_if),
            IpAddr::V4(g) => s.leave_multicast_v4(&g, &self.0.v4_if),
        };
        Ok(())
    }
}

/// `0.7.1` as Matter's SoftwareVersion (major << 16 | minor << 8 | patch).
pub fn sw_ver(v: &str) -> u32 {
    let mut it = v.split('.').map(|p| {
        p.split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|d| d.parse::<u32>().ok())
            .unwrap_or(0)
    });
    let (a, b, c) = (
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
    );
    ((a & 0xff) << 16) | ((b & 0xff) << 8) | (c & 0xff)
}

/// Starts the bridge in `data_dir/matter`: the `matter/*` requests
/// always, the Matter thread when the bridge is on (`matter/config/set`).
pub fn start(
    app: &hub_app::App,
    data_dir: &Path,
    settings: Settings,
    rng: hub_ncp::lifecycle::Rng,
) -> Result<Service, String> {
    let dir = data_dir.join("matter");
    let kv_dir = dir.join("kv");
    make_dir(&kv_dir).map_err(|e| format!("{}: {e}", kv_dir.display()))?;
    let _ = std::fs::remove_dir_all(dir.join(ERASED_KV));
    let files = Files(dir.clone());
    // The bridge's serial number (Basic Information): random, kept.
    let serial = match files.get("serial").map(|s| s.trim().to_string()) {
        Some(s) if !s.is_empty() => s,
        _ => {
            let mut b = [0u8; 8];
            rng(&mut b);
            let s: String = b.iter().map(|x| format!("{x:02X}")).collect();
            if let Err(e) = files.set("serial", Some(&s)) {
                warn!("matter: {e}");
            }
            s
        }
    };
    let random = {
        let rng = rng.clone();
        move || {
            let mut b = [0u8; 4];
            rng(&mut b);
            u32::from_le_bytes(b)
        }
    };
    let svc = Service::new(app, Arc::new(files), random);
    svc.log_pairing();
    if !svc.enabled() {
        info!("matter: the bridge is off (matter/config/set)");
        return Ok(svc);
    }
    let version = env!("CARGO_PKG_VERSION");
    let det: &'static BasicInfoConfig<'static> = Box::leak(Box::new(BasicInfoConfig {
        vid: service::VID,
        pid: service::PID,
        hw_ver: 1,
        hw_ver_str: "1",
        sw_ver: sw_ver(version),
        sw_ver_str: version,
        serial_no: Box::leak(serial.into_boxed_str()),
        manufacturing_date: "20261218",
        product_name: "Zigbee bridge (Linux, dev)",
        vendor_name: "zigbee-rs-hub",
        device_name: "zigbee-rs-hub",
        ..BasicInfoConfig::new()
    }));
    let comm = svc.code().comm_data();
    let link = svc.link.clone();
    let hub = svc.hub_side(app.clone());
    let netifs = Netifs::new(settings.interface.clone());
    if settings.interface.is_none() {
        info!(
            "matter: interface auto, preferring {}",
            netifs.preferred().as_deref().unwrap_or("none")
        );
    }
    let port = settings.port;
    let spawned = std::thread::Builder::new()
        .name("matter".into())
        .stack_size(THREAD_STACK)
        .spawn(move || matter_thread(det, comm, port, link, hub, netifs, Kv(kv_dir)));
    if let Err(e) = spawned {
        error!("matter: thread: {e}");
        svc.link.status.lock().unwrap().state = "failed";
    }
    info!(
        "matter: UDP port {port}, mDNS on 5353 beside the host's responder, interface {}",
        settings.interface.as_deref().unwrap_or("auto")
    );
    Ok(svc)
}

/// The Matter thread: the stack until it fails.
fn matter_thread(
    det: &'static BasicInfoConfig<'static>,
    comm: hub_matter::rs_matter::BasicCommData,
    port: u16,
    link: Arc<hub_matter::dm::Link>,
    hub: service::AppSide,
    netifs: Netifs,
    kv: Kv,
) {
    // In place on the heap: the stack is tens of KiB.
    let stack: &'static mut Stack<'static, BUMP> =
        Box::leak(Box::<Stack<'static, BUMP>>::new_uninit()).init_with(Stack::init_with_port(
            det,
            DevCommData::Passcode(comm),
            &TEST_DEV_ATT,
            port,
        ));
    let crypto = hub_matter::rs_matter::crypto::default_crypto(rand::rng(), DAC_PRIVKEY);
    let fut = Box::pin(service::run(
        stack,
        link.clone(),
        hub,
        Net,
        netifs,
        BuiltinMdns::new(),
        &crypto,
        kv,
    ));
    let r = async_io::block_on(fut);
    error!("matter: the stack stopped: {r:?}");
    let mut st = link.status.lock().unwrap();
    st.state = "failed";
    st.last_error = Some(format!("{r:?}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interfaces_skipped_unless_named() {
        for n in [
            "lo",
            "docker0",
            "veth12ab",
            "br-1a2b3c4d5e6f",
            "hassio",
            "tailscale0",
            "wg0",
            "utun3",
            "awdl0",
        ] {
            assert!(virtual_interface(n), "{n}");
        }
        // OpenWrt's bridges are the LAN, not Docker's.
        for n in [
            "eth0", "enp3s0", "wlan0", "wlp2s0", "end0", "en0", "eno1", "br-lan", "br-guest", "br0",
        ] {
            assert!(!virtual_interface(n), "{n}");
        }
        for n in [
            "wan",
            "wan6",
            "pppoe-wan",
            "wwan0",
            "wwp0s20u4",
            "rmnet_data0",
        ] {
            assert!(wan_interface(n), "{n}");
        }
        for n in ["br-lan", "eth0", "wlan0", "lan1"] {
            assert!(!wan_interface(n), "{n}");
        }
    }

    #[test]
    fn the_lan_interface_first_never_the_wan_unless_named() {
        let names = |v: Vec<&'static str>| v;
        // An OpenWrt router: its LAN bridge first, the WAN and Docker's out.
        let router = vec![
            "lo",
            "eth0",
            "wan",
            "pppoe-wan",
            "br-guest",
            "br-lan",
            "br-0123456789ab",
        ];
        assert_eq!(
            names(arrange(router.clone(), |n| n, None, Some(OPENWRT_LAN))),
            ["br-lan", "eth0", "br-guest"]
        );
        // A PC: the default route's interface first.
        let pc = vec!["lo", "wlan0", "eth0", "docker0"];
        assert_eq!(arrange(pc, |n| n, None, Some("eth0")), ["eth0", "wlan0"]);
        // Named: that one only, even the WAN.
        assert_eq!(
            arrange(router, |n| n, Some("wan"), Some(OPENWRT_LAN)),
            ["wan"]
        );
    }

    #[test]
    fn the_default_routes_interface() {
        let table = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
                     wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
                     eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
                     eth0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0\n\
                     tun0\t00000000\t00000000\t0000\t0\t0\t1\t00000000\t0\t0\t0\n";
        assert_eq!(default_route(table).as_deref(), Some("eth0"));
        assert_eq!(default_route("Iface\tDestination\n"), None);
    }

    #[test]
    fn multicast_leaves_through_the_bridges_interface() {
        let lo = ["lo", "lo0"]
            .iter()
            .map(|n| {
                let c = std::ffi::CString::new(*n).unwrap();
                // SAFETY: a NUL-terminated name.
                unsafe { libc::if_nametoindex(c.as_ptr()) }
            })
            .find(|i| *i != 0)
            .expect("a loopback interface");
        let v4 = Socket::from(bind("0.0.0.0:0".parse().unwrap(), Ipv4Addr::LOCALHOST, 0).unwrap());
        assert_eq!(v4.multicast_if_v4().unwrap(), Ipv4Addr::LOCALHOST);
        let v6 = Socket::from(bind("[::]:0".parse().unwrap(), Ipv4Addr::UNSPECIFIED, lo).unwrap());
        assert_eq!(v6.multicast_if_v6().unwrap(), lo);
        // Linux: the dual-stack socket's IPv4 multicast too (mDNS's).
        #[cfg(target_os = "linux")]
        {
            let both =
                Socket::from(bind("[::]:0".parse().unwrap(), Ipv4Addr::LOCALHOST, lo).unwrap());
            assert_eq!(both.multicast_if_v4().unwrap(), Ipv4Addr::LOCALHOST);
            assert_eq!(both.multicast_if_v6().unwrap(), lo);
        }
    }

    #[test]
    fn software_version() {
        assert_eq!(sw_ver("0.7.1"), 0x00_07_01);
        assert_eq!(sw_ver("1.2.3-rc1"), 0x01_02_03);
        assert_eq!(sw_ver("dev"), 0);
    }

    #[test]
    fn ipv4_peers_unmapped_and_mapped_back_off_linux() {
        let mapped: SocketAddr = "[::ffff:192.0.2.7]:5540".parse().unwrap();
        let v4: SocketAddr = "192.0.2.7:5540".parse().unwrap();
        assert_eq!(unmapped(mapped), v4);
        let v6: SocketAddr = "[fe80::1]:5540".parse().unwrap();
        assert_eq!(unmapped(v6), v6);
        assert_eq!(destination(false, v4), v4);
        let expect = if cfg!(target_os = "linux") {
            v4
        } else {
            mapped
        };
        assert_eq!(destination(true, v4), expect);
    }

    #[test]
    fn mdns_port_shared() {
        // Two responders on the same port (the host's and the bridge's):
        // both bind (the test's port stands for 5353, which may be taken
        // by a responder without SO_REUSEADDR on a CI runner).
        let a = bind("[::]:0".parse().unwrap(), Ipv4Addr::UNSPECIFIED, 0).unwrap();
        let port = a.local_addr().unwrap().port();
        drop(a);
        let shared = |p: u16| {
            let s = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP)).unwrap();
            s.set_reuse_address(true).unwrap();
            #[cfg(not(target_os = "linux"))]
            s.set_reuse_port(true).unwrap();
            s.set_only_v6(false).unwrap();
            s.bind(&SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, p)).into())
                .map(|_| s)
        };
        let first = shared(port).unwrap();
        let second = shared(port).expect("a second responder on the port");
        drop((first, second));
    }

    #[test]
    fn blobs_and_settings_in_files() {
        let dir = crate::data::tests::scratch("matter-kv");
        std::fs::create_dir_all(dir.join("kv")).unwrap();
        let mut kv = Kv(dir.join("kv"));
        let mut buf = [0u8; 8];
        assert_eq!(kv.load(3, &mut buf).unwrap(), None);
        kv.store(3, b"fabric", &mut []).unwrap();
        assert_eq!(kv.load(3, &mut buf).unwrap(), Some(&b"fabric"[..]));
        assert!(dir.join("kv/k_0003").exists());
        let mut small = [0u8; 2];
        assert!(kv.load(3, &mut small).is_err());
        kv.remove(3, &mut []).unwrap();
        kv.remove(3, &mut []).unwrap();
        assert_eq!(kv.load(3, &mut buf).unwrap(), None);
        let files = Files(dir.clone());
        assert_eq!(files.get("enabled"), None);
        files.set("enabled", Some("0")).unwrap();
        assert_eq!(files.get("enabled").as_deref(), Some("0"));
        files.set("enabled", None).unwrap();
        files.set("enabled", None).unwrap();
        assert_eq!(files.get("enabled"), None);
        // The stack's state erased without its thread: kv/ empty, kept.
        kv.store(7, b"acl", &mut []).unwrap();
        files.erase_stack().unwrap();
        assert_eq!(kv.load(7, &mut buf).unwrap(), None);
        assert!(dir.join("kv").is_dir() && !dir.join(ERASED_KV).exists());
        std::fs::remove_dir_all(dir.join("kv")).unwrap();
        files.erase_stack().unwrap();
        assert!(dir.join("kv").is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
