//! The zigbee-rs ZRHP NCP of one pinned revision on stdin/stdout, for the
//! hub's version-skew suite (`tools/zrhp-skew/README.md`).
//!
//! The NCP's own code end to end: the ZRHP link and dispatcher
//! (`ncp_coordinator_app::Ncp`) and its coordinator port (`TcPort`) over the
//! Trust Center coordinator (`router_app::TrustCenterCoordinatorApp`) on
//! zigbee-mac's mock MAC, composed as the revision's host simulator
//! (`apps/ncp-coordinator/examples/ncp_sim.rs`) does. Two additions, both
//! outside the NCP: the stack is stepped as the products' loop does
//! (`examples/esp32-ncp`), so deferred confirms, Trust Center decisions and
//! concentrator work run; and `--air router` scripts a neighbourhood: once
//! the host opens joining, a router associates and announces itself, then
//! Route Records arrive through it (alternating paths of one end device),
//! as received frames on the mock MAC.
//!
//! Bytes on stdin/stdout are raw ZRHP; diagnostics go to stderr. `SYS_RESET`
//! ends the process (exit 0): its RAM stores are lost, like a replaced NCP.
//!
//! ```text
//! zrhp-skew-ncp --label master [--air router] [--log info]
//! ```

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::OnceLock;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ncp_coordinator_app::port::{CoordinatorPort, NetworkState};
use ncp_coordinator_app::tc::{TcApp, TcPort};
use ncp_coordinator_app::transport::{HostTransport, TransportInfo, UartChangeError};
use ncp_coordinator_app::{LogRing, Ncp, NcpIdentity};
use router_app::{
    NoDiagnostics, NoStatus, NoSupervisor, PersistentChildren, RouterParts, RouterPolicy,
    TrustCenterCoordinatorApp,
};
use zigbee_aps::PROFILE_HOME_AUTOMATION;
use zigbee_aps::frames::{ApsDeliveryMode, ApsFrameControl, ApsFrameType, ApsHeader};
use zigbee_mac::mock::MockMac;
use zigbee_mac::primitives::{
    AssociationStatus, MacFrame, McpsDataIndication, MlmeAssociateIndication,
};
use zigbee_mac::{CapabilityInfo, MacCommandEvent, PlatformServices};
use zigbee_nwk::frames::{NwkCommandId, NwkFrameControl, NwkFrameType, NwkHeader};
use zigbee_nwk::security::{NwkSecurity, NwkSecurityHeader};
use zigbee_runtime::ZigbeeDevice;
use zigbee_runtime::child_store::RamChildTableStore;
use zigbee_runtime::node::ZigbeeNode;
use zigbee_runtime::power::PowerMode;
use zigbee_runtime::profile::{ApplicationProfile, DeviceProfile, RangeExtender};
use zigbee_runtime::role::Router;
use zigbee_runtime::security_store::RamSecurityStateStore;
use zigbee_runtime::trust_center_store::RamTrustCenterDeviceStore;
use zigbee_types::{ChannelMask, MacAddress, PanId, ShortAddress};
use zigbee_zcl::DeviceId;

// Made-up identifiers (no real device's).
const IEEE: [u8; 8] = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80];
const ROUTER_IEEE: [u8; 8] = [0xB5, 0xB4, 0xB3, 0xB2, 0xB1, 0x38, 0xC1, 0xA4];
/// A router behind the scripted one, and an end device behind both.
const R2: ShortAddress = ShortAddress(0x5D11);
const ED: ShortAddress = ShortAddress(0x6A2E);
/// Route Records the router hands on, one per period (the NCP's own
/// budget, 16 then 10/s, is not what is under test).
const ROUTE_RECORDS: u32 = 12;
const ROUTE_RECORD_PERIOD_US: u64 = 400_000;

static POLICY: RouterPolicy = RouterPolicy {
    max_receive_slice_us: 1_000,
    join_retry_initial_ms: 10,
    join_retry_max_ms: 100,
    secure_rejoin_failure_limit: 2,
    idle_maintenance_ms: 250,
};

static START: OnceLock<Instant> = OnceLock::new();

fn now_us() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

fn clock_ms() -> u32 {
    (now_us() / 1000) as u32
}

struct StderrLog(log::LevelFilter);

impl log::Log for StderrLog {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.level() <= self.0
    }
    fn log(&self, r: &log::Record<'_>) {
        if self.enabled(r.metadata()) {
            eprintln!(
                "{:>8} {} {}: {}",
                now_us() / 1000,
                r.level(),
                r.target(),
                r.args()
            );
        }
    }
    fn flush(&self) {}
}

/// stdin -> NCP, NCP -> stdout.
struct StdioPipe {
    rx: mpsc::Receiver<Vec<u8>>,
    to_ncp: VecDeque<u8>,
    to_host: Vec<u8>,
    closed: bool,
}

impl StdioPipe {
    fn pump_in(&mut self) -> bool {
        let before = self.to_ncp.len();
        loop {
            match self.rx.try_recv() {
                Ok(chunk) => self.to_ncp.extend(chunk),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.closed = self.to_ncp.is_empty();
                    break;
                }
            }
        }
        self.to_ncp.len() != before
    }

    fn flush_out(&mut self) {
        if self.to_host.is_empty() {
            return;
        }
        let mut out = std::io::stdout().lock();
        if out
            .write_all(&self.to_host)
            .and_then(|()| out.flush())
            .is_err()
        {
            self.closed = true;
        }
        self.to_host.clear();
    }
}

impl HostTransport for StdioPipe {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        let n = buf.len().min(self.to_ncp.len());
        for (slot, byte) in buf[..n].iter_mut().zip(self.to_ncp.drain(..n)) {
            *slot = byte;
        }
        n
    }
    fn write(&mut self, data: &[u8]) -> usize {
        self.to_host.extend_from_slice(data);
        data.len()
    }
    fn info(&self) -> TransportInfo {
        TransportInfo {
            kind: 2,
            baud: 921_600,
            flow_control: true,
        }
    }
    fn check_uart(&self, _baud: u32, _flow: bool) -> Result<(), UartChangeError> {
        Err(UartChangeError::Unsupported)
    }
    fn apply_uart(&mut self, _baud: u32, _flow: bool) -> Result<(), UartChangeError> {
        Err(UartChangeError::Unsupported)
    }
}

type Profile = DeviceProfile<RangeExtender>;

fn profile() -> Profile {
    DeviceProfile::new(
        1,
        PROFILE_HOME_AUTOMATION,
        DeviceId::COMBINED_INTERFACE,
        RangeExtender,
    )
}

fn device(profile: &Profile) -> ZigbeeDevice<MockMac, Router> {
    let mut mac = MockMac::new(IEEE);
    mac.set_rx_delay_us(u32::MAX);
    for channel in 11..=26 {
        mac.add_energy(zigbee_mac::EdValue {
            channel,
            energy: if channel == 15 { 10 } else { 120 },
        });
    }
    ZigbeeDevice::builder(mac)
        .power_mode(PowerMode::AlwaysOn)
        .channels(ChannelMask::ALL_2_4GHZ)
        .endpoint(
            profile.endpoint(),
            profile.profile_id(),
            profile.device_id(),
            |endpoint| profile.configure_endpoint(endpoint),
        )
        .build_coordinator()
}

fn identity(fw_version: &'static str) -> NcpIdentity {
    NcpIdentity {
        fw_version,
        build_id: [0x5A, 0x53, 0, 0, 0, 0, 0, 1],
        chip: 0,
        chip_rev: 0,
        flash_size: 4 * 1024 * 1024,
        board: "host",
        product: "zigbee-rs NCP (zrhp-skew)",
        reset_reason: 1,
        key_export: true,
        max_children: 64,
        max_tc_devices: 256,
        stack_allowed: true,
    }
}

fn mac<A: TcApp<Mac = MockMac>>(port: &mut TcPort<A>) -> &mut MockMac {
    port.app_mut().device_mut().mac_mut()
}

fn step<A: TcApp<Mac = MockMac>>(port: &mut TcPort<A>) {
    // The mock MAC's clock follows the wall clock, never backwards. Its
    // receive windows advance it on their own: as short as the main loop's
    // pause, or a joining window of 30 s is over at once.
    port.limit_next_wait(Some(500));
    let mac = mac(port);
    let wall = now_us() as u32;
    if wall.wrapping_sub(mac.monotonic_micros()) as i32 > 0 {
        mac.set_time_micros(wall);
    }
    if let Err(error) = pollster::block_on(port.step()) {
        eprintln!("zrhp-skew-ncp: stack step failed: {error:?}");
    }
}

/// A NWK frame secured with the network key, as `source` sends it.
fn secured_nwk_frame(
    key: &[u8; 16],
    frame_type: NwkFrameType,
    source: (ShortAddress, [u8; 8]),
    destination: ShortAddress,
    frame_counter: u32,
    payload: &[u8],
) -> MacFrame {
    let header = NwkHeader {
        frame_control: NwkFrameControl {
            frame_type: frame_type as u8,
            protocol_version: 0x02,
            security: true,
            ..Default::default()
        },
        dst_addr: destination,
        src_addr: source.0,
        radius: 5,
        seq_number: frame_counter as u8,
        dst_ieee: None,
        src_ieee: None,
        multicast_control: None,
        source_route: None,
    };
    let mut bytes = [0u8; 128];
    let header_len = header.serialize(&mut bytes);
    let security_header = NwkSecurityHeader {
        security_control: NwkSecurityHeader::ZIGBEE_DEFAULT,
        frame_counter,
        source_address: source.1,
        key_seq_number: 0,
    };
    let security_len = security_header.serialize(&mut bytes[header_len..]);
    let aad_len = header_len + security_len;
    let encrypted = NwkSecurity::new()
        .encrypt(&bytes[..aad_len], payload, key, &security_header)
        .expect("NWK encryption");
    bytes[aad_len..aad_len + encrypted.len()].copy_from_slice(&encrypted);
    bytes[header_len] &= !0x07;
    MacFrame::from_slice(&bytes[..aad_len + encrypted.len()]).expect("MAC frame")
}

/// A ZDO Device_annce (`0x0013`) of `router`, broadcast to `0xFFFD`.
fn device_annce_frame(key: &[u8; 16], router: ShortAddress, frame_counter: u32) -> MacFrame {
    let header = ApsHeader {
        frame_control: ApsFrameControl {
            frame_type: ApsFrameType::Data as u8,
            delivery_mode: ApsDeliveryMode::Broadcast as u8,
            ..Default::default()
        },
        dst_endpoint: Some(0),
        cluster_id: Some(0x0013),
        profile_id: Some(0),
        src_endpoint: Some(0),
        aps_counter: 0x44,
        ..Default::default()
    };
    let mut aps = [0u8; 64];
    let len = header.serialize(&mut aps);
    let mut payload = vec![0x21];
    payload.extend_from_slice(&router.0.to_le_bytes());
    payload.extend_from_slice(&ROUTER_IEEE);
    payload.push(0x8E);
    aps[len..len + payload.len()].copy_from_slice(&payload);
    secured_nwk_frame(
        key,
        NwkFrameType::Data,
        (router, ROUTER_IEEE),
        ShortAddress(0xFFFD),
        frame_counter,
        &aps[..len + payload.len()],
    )
}

/// `frame` received from the neighbour `last_hop`.
fn receive<A: TcApp<Mac = MockMac>>(port: &mut TcPort<A>, last_hop: ShortAddress, frame: MacFrame) {
    let pan = PanId(port.info().pan_id);
    // The mock delivers a queued frame after `rx_delay`; otherwise (u32::MAX)
    // every receive slice times out.
    mac(port).set_rx_delay_us(0);
    mac(port).enqueue_rx(McpsDataIndication {
        src_address: MacAddress::Short(pan, last_hop),
        dst_address: MacAddress::Short(pan, ShortAddress::COORDINATOR),
        lqi: 200,
        payload: frame.with_rssi_dbm(-50),
        security_use: false,
    });
    step(port);
    mac(port).set_rx_delay_us(u32::MAX);
    step(port);
}

/// The router associates through the MAC; its short address.
fn associate_router<A: TcApp<Mac = MockMac>>(port: &mut TcPort<A>) -> Option<ShortAddress> {
    let pan = PanId(port.info().pan_id);
    let before = mac(port).association_responses().len();
    mac(port).enqueue_command_event(MacCommandEvent::AssociationRequest(
        MlmeAssociateIndication {
            device_address: ROUTER_IEEE,
            coordinator_address: MacAddress::Short(pan, ShortAddress::COORDINATOR),
            capability_info: CapabilityInfo {
                device_type_ffd: true,
                mains_powered: true,
                rx_on_when_idle: true,
                security_capable: true,
                allocate_address: true,
            },
            lqi: 180,
            security_use: false,
        },
    ));
    for _ in 0..2 {
        step(port);
    }
    let responses = mac(port).association_responses();
    let response = responses.get(before).or(responses.last())?.clone();
    if response.status != AssociationStatus::Success {
        eprintln!("zrhp-skew-ncp: association refused: {:?}", response.status);
        return None;
    }
    // The mock MAC delivers the response itself.
    for _ in 0..4 {
        step(port);
    }
    Some(response.short_address)
}

/// The scripted neighbourhood (`--air router`).
#[derive(Default)]
struct RouterAir {
    /// The router's address and the network key it joined with.
    joined: Option<(ShortAddress, [u8; 16])>,
    frame_counter: u32,
    route_records: u32,
    next_us: u64,
}

impl RouterAir {
    fn tick<A: TcApp<Mac = MockMac>>(&mut self, port: &mut TcPort<A>) {
        if !port.running() || port.state() != NetworkState::Up {
            return;
        }
        let Some((key, _)) = port.network_key(0) else {
            return;
        };
        if self.joined.is_some_and(|(_, joined_key)| joined_key != key) {
            // Another network: the router joins it afresh.
            *self = Self::default();
        }
        let Some((router, _)) = self.joined else {
            if port.permit_join_remaining_s() == 0 {
                return;
            }
            let Some(router) = associate_router(port) else {
                return;
            };
            self.frame_counter = 0x100;
            let annce = device_annce_frame(&key, router, self.frame_counter);
            receive(port, router, annce);
            eprintln!("zrhp-skew-ncp: air: router 0x{:04X} joined", router.0);
            self.joined = Some((router, key));
            self.next_us = now_us() + ROUTE_RECORD_PERIOD_US;
            return;
        };
        if self.route_records >= ROUTE_RECORDS || now_us() < self.next_us {
            return;
        }
        self.next_us = now_us() + ROUTE_RECORD_PERIOD_US;
        self.frame_counter += 1;
        self.route_records += 1;
        // The end device's path changes every time (one relay or two).
        let relays: &[ShortAddress] = if self.route_records % 2 == 1 {
            &[R2, router]
        } else {
            &[router]
        };
        let mut payload = vec![NwkCommandId::RouteRecord as u8, relays.len() as u8];
        for relay in relays {
            payload.extend_from_slice(&relay.0.to_le_bytes());
        }
        let frame = secured_nwk_frame(
            &key,
            NwkFrameType::Command,
            (ED, ROUTER_IEEE),
            ShortAddress::COORDINATOR,
            self.frame_counter,
            &payload,
        );
        receive(port, router, frame);
    }
}

struct Args {
    label: String,
    air: bool,
    log: log::LevelFilter,
}

fn args() -> Args {
    let mut out = Args {
        label: "unlabelled".into(),
        air: false,
        log: log::LevelFilter::Off,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--label" => out.label = it.next().unwrap_or_default(),
            "--air" => match it.next().as_deref() {
                Some("router") => out.air = true,
                Some("none") => out.air = false,
                other => fail(&format!("--air {other:?}: router or none")),
            },
            "--log" => {
                out.log = it
                    .next()
                    .and_then(|l| l.parse().ok())
                    .unwrap_or_else(|| fail("--log off|error|warn|info|debug|trace"))
            }
            other => fail(&format!("unknown argument {other}")),
        }
    }
    out
}

fn fail(why: &str) -> ! {
    eprintln!("zrhp-skew-ncp: {why}");
    std::process::exit(2)
}

fn main() {
    let _ = now_us();
    let args = args();
    if args.log != log::LevelFilter::Off {
        let logger: &'static StderrLog = Box::leak(Box::new(StderrLog(args.log)));
        let _ = log::set_logger(logger);
        log::set_max_level(args.log);
    }
    let fw_version: &'static str =
        Box::leak(format!("zrhp-skew-ncp/{}", args.label).into_boxed_str());
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = [0u8; 4096];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        return;
                    }
                }
            }
        }
    });

    let mut security = RamSecurityStateStore::new();
    let mut gp_store = zigbee_runtime::gp_store::RamGpProxyStore::new();
    let mut profile = profile();
    let mut device = device(&profile);
    let node = ZigbeeNode::new(&mut device, &mut security, &mut profile);
    let mut app = match TrustCenterCoordinatorApp::new(
        node,
        PersistentChildren::new(RamChildTableStore::new()),
        RamTrustCenterDeviceStore::new(),
        &POLICY,
        RouterParts::new(NoStatus, NoSupervisor, NoDiagnostics),
    ) {
        Ok(app) => app,
        Err(error) => fail(&format!("coordinator setup failed: {error:?}")),
    };
    app.set_green_power_store(&mut gp_store);
    let mut port = TcPort::new(app, IEEE, clock_ms);
    let log = LogRing::<8>::new();
    let cookie = (std::process::id() ^ (now_us() as u32).rotate_left(13)) | 1;
    let mut ncp = Ncp::<8>::new(identity(fw_version), cookie, now_us());
    let mut pipe = StdioPipe {
        rx,
        to_ncp: VecDeque::new(),
        to_host: Vec::new(),
        closed: false,
    };
    let mut air = args.air.then(RouterAir::default);
    eprintln!("zrhp-skew-ncp: {fw_version} up, cookie 0x{cookie:08X}");
    loop {
        let input = pipe.pump_in();
        if let Some(request) = ncp.service(now_us(), &mut pipe, &mut port, &log) {
            pipe.flush_out();
            eprintln!("zrhp-skew-ncp: {request:?}, exiting");
            std::process::exit(0);
        }
        while pollster::block_on(ncp.drive(&mut port, now_us)) {
            let _ = ncp.service(now_us(), &mut pipe, &mut port, &log);
        }
        if port.running() {
            step(&mut port);
        }
        if let Some(air) = air.as_mut() {
            air.tick(&mut port);
        }
        let _ = ncp.service(now_us(), &mut pipe, &mut port, &log);
        pipe.flush_out();
        if pipe.closed {
            return;
        }
        if !input {
            std::thread::sleep(Duration::from_micros(500));
        }
    }
}
