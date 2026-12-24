//! Simulated EmberZNet NCP (feature `sim`): ASH (NCP role of [`Ash`]) and
//! an EZSP command model over an in-memory UART with fault injection, on
//! a virtual clock so that tests are deterministic and fast.
//!
//! The model follows the documents only; it has not been compared with a
//! real NCP. It covers the core stage: reset/RSTACK, version negotiation
//! (legacy first frame), configuration and values, endpoints,
//! `networkInit` with a formed or empty network, `networkState`,
//! `getNetworkParameters`, `permitJoining`, `sendUnicast`/`Broadcast`/
//! `Multicast` with a configurable `messageSentHandler` outcome, the
//! multicast table, injected callbacks, ERROR and spontaneous resets.
//!
//! For the coordinator backend it also plays an EmberZNet trust center:
//! policies, the initial security state, `formNetwork`/`leaveNetwork`,
//! energy and active scans, radio power, neighbor/route/child tables,
//! counters, security manager key export and transient keys, the
//! concentrator, channel change (`energyScanRequest` 0xFE), random
//! numbers, manufacturing tokens and node ID lookup. For backup and
//! restore: the NWK and APS frame counters (values, kept across resets,
//! reset by `formNetwork` without `NO_FRAME_COUNTER_RESET`), the trust
//! center link key (root) and the current security state, the key table
//! (`exportLinkKeyByIndex`, `importLinkKey`, `clearKeyTable`),
//! `setChildData`, the custom EUI64 manufacturing token (written once,
//! applied at the next reset) and, with [`SimConfig::token_interface`],
//! the token frames for the restored EUI64 (rewritable, ahead of the
//! custom one), the network management token (`updateId`) and the child
//! table token. As bellows reports for real NCPs, `formNetwork` ignores
//! `nwkUpdateId` (0) and `setChildData` leaves the child table entry's
//! flags 0x00; [`SimConfig::max_tx_power`] refuses a TX power.
//! Faults beyond the
//! UART: `messageSentHandler`s held back ([`SimNcp::hold_message_sent`]),
//! an APS unicast limit (`APS_UNICAST_MESSAGE_COUNT` held messages, then
//! `MAX_MESSAGE_LIMIT_REACHED`), forced buffer exhaustion
//! ([`SimNcp::busy_sends`]), a command left unanswered
//! ([`SimNcp::stall`]) and raw XON/XOFF bytes ([`Sim::to_host_raw`]).
//! [`Sim::set_pace`] ties the virtual clock to real time for hosts that
//! run on their own thread.
//!
//! Sleepy children (a [`SimConfig::children`] entry of type
//! `SLEEPY_END_DEVICE`): a unicast to one is held "indirect" until the
//! child polls ([`SimNcp::child_poll`]), then delivered with its
//! `messageSentHandler`; unpolled for `INDIRECT_TRANSMISSION_TIMEOUT` it
//! fails (`DELIVERY_FAILED`; UNVERIFIED: the status, and the APS retries a
//! real NCP may add for an acknowledged unicast). A poll sends
//! `pollHandler` while `POLL_HANDLER_POLICY` is `POLL_HANDLER_CALLBACK`,
//! with `transmitExpected` (EZSP ≥ 11) true when a frame is held.
//! `INDIRECT_TRANSMISSION_TIMEOUT` above
//! [`SimConfig::indirect_timeout_max`] is refused (`ERROR_INVALID_VALUE`;
//! UNVERIFIED for a real NCP).

pub mod pipe;

use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::ash::codec::{XOFF, XON};

use crate::ash::{Ash, AshConfig, AshEvent, ResetCode};
use crate::ezsp::command::{Callback, Command, Endpoint, Response, id};
use crate::ezsp::frame::{self, ResponseFlags};
use crate::ezsp::gp::GpSend;
use crate::ezsp::types::*;
use crate::ezsp::version::{EzspVersion, STACK_TYPE_MESH, StackVersion};
use crate::host::{Clock, Transport};

pub use pipe::{Fault, Faults, Pipe, PipeStats, Rng};

/// ZDO `Match_Desc_req`.
const MATCH_DESC_REQ: u16 = 0x0006;

/// A link fault the NCP raises right after its next response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkFault {
    /// Reboot and send RSTACK unprompted.
    Reset(ResetCode),
    /// Enter the FAILED state and send ERROR.
    Error(ResetCode),
}

/// Outcome reported by `messageSentHandler` for unicasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Delivered,
    Failed,
}

/// Simulated NCP parameters.
#[derive(Debug, Clone)]
pub struct SimConfig {
    /// EZSP protocol version of the NCP image (may be < 13 to test refusal).
    pub ezsp_version: u8,
    pub stack_version: StackVersion,
    /// Boot time after RST or a hardware reset. The NCP ignores the UART
    /// while booting and then sends RSTACK (software reset code after RST).
    pub boot_ms: u64,
    /// A network is stored: `networkInit` succeeds.
    pub network_formed: bool,
    /// `networkInit` fails with ERR_FATAL (`SL_STATUS_FAIL` from EZSP 14)
    /// whether or not a network is stored.
    pub network_init_fails: bool,
    /// `networkInit` of a stored network succeeds and the network comes
    /// up, but its NETWORK_UP never reaches the host.
    pub network_up_lost: bool,
    pub eui64: Eui64,
    pub node_id: NodeId,
    pub node_type: NodeType,
    pub network: NetworkParameters,
    pub unicast_delivery: Delivery,
    pub max_payload: u8,
    pub multicast_table_size: usize,
    /// NCP-side ASH (UG101 §7 TX_K = 5).
    pub ash: AshConfig,
    /// The network key of the stored network.
    pub network_key: KeyData,
    pub network_key_sequence: u8,
    /// `exportKey` of the network key succeeds (no Secure Vault lock).
    pub key_exportable: bool,
    /// `VERSION_INFO` value: build, major, minor, patch, special, type.
    pub version_info: [u8; 7],
    /// Manufacturing token `BOARD_NAME` (16 bytes).
    pub board_name: [u8; 16],
    /// Manufacturing token `STRING` (16 bytes).
    pub mfg_string: [u8; 16],
    /// Neighbor table (routers).
    pub neighbors: Vec<NeighborTableEntry>,
    /// Route table.
    pub routes: Vec<RouteTableEntry>,
    /// Child table.
    pub children: Vec<ChildData>,
    /// Maximum RSSI per channel reported by an energy scan (others: -90).
    pub energy: Vec<(u8, i8)>,
    /// Beacons an active scan finds.
    pub beacons: Vec<(ZigbeeNetwork, u8, i8)>,
    /// `readCounters` values.
    pub counters: Vec<u16>,
    /// Bytes the tables sized by configuration values may take
    /// ([`table_bytes`]); a value beyond is refused with
    /// `ERROR_OUT_OF_MEMORY`, as EmberZNet does. `None`: no limit.
    pub table_memory: Option<u32>,
    /// Configuration values of the NCP's image that differ from the UG100
    /// defaults (after every reset).
    pub config_values: Vec<(ConfigId, u16)>,
    /// Bytes appended to every `incomingMessageHandler` (SONOFF's
    /// EmberZNet 7.4.5 NCP appends 0x02 for a device that joined in the
    /// NCP's session).
    pub incoming_trailer: Vec<u8>,
    /// The trust center link key: with [`Self::tclk_hashed`], the root
    /// key hashed per device.
    pub tc_link_key: KeyData,
    /// The trust center uses hashed link keys.
    pub tclk_hashed: bool,
    /// The NWK frame counter (`getNetworkKeyInfo`, `NWK_FRAME_COUNTER`).
    pub nwk_frame_counter: u32,
    /// The APS frame counter (`APS_FRAME_COUNTER`).
    pub aps_frame_counter: u32,
    /// `getValue(APS_FRAME_COUNTER)` answers (else `ERROR_INVALID_ID`).
    pub aps_frame_counter_readable: bool,
    /// `getNetworkKeyInfo` and `getValue(NWK_FRAME_COUNTER)` answer with
    /// the NWK frame counter (else `NOT_FOUND` and `ERROR_INVALID_ID`).
    pub nwk_frame_counter_readable: bool,
    /// The frame counters' NVM step: `setValue` stores the value truncated
    /// to it (`formNetwork` does not advance it), and each `networkInit`
    /// resumes from the stored value and stores it plus the step for the
    /// next (EmberZNet: 0x1000, Silicon Labs' host-NCP to RCP migration
    /// notes; the lab's Dongle Max, 7.4.5: 96 058 set, 94 208 after the
    /// next initialization; the APS counter alike, UNVERIFIED).
    pub frame_counter_persist_step: u32,
    /// `KEY_TABLE_SIZE` after a reset.
    pub key_table_size: u16,
    /// Key table entries: partner, key, metadata.
    pub key_table: Vec<Option<(Eui64, KeyData, ApsKeyMetadata)>>,
    /// The custom EUI64 manufacturing token (`None`: erased).
    pub custom_eui64: Option<Eui64>,
    /// The NCP implements the token interface frames (`getTokenData`,
    /// `setTokenData`); without them it answers `invalidCommand`.
    pub token_interface: bool,
    /// The restored EUI64 stack token (`None`: all 0xFF).
    pub restored_eui64: Option<Eui64>,
    /// The highest TX power `formNetwork` takes (higher: `PHY_INVALID_POWER`
    /// / `TRANSMIT_INVALID_POWER`); `None`: any.
    pub max_tx_power: Option<i8>,
    /// The flags byte of each child's NVM child table entry (missing:
    /// 0x80). `setChildData` leaves it 0x00, the SDK bug bellows works
    /// around.
    pub child_table_flags: Vec<u8>,
    /// `getValue(TOKEN_STACK_NODE_DATA)` answers (the stored network's
    /// node data token, also before `networkInit`); else `ERROR_INVALID_ID`.
    pub node_data_readable: bool,
    /// The largest `INDIRECT_TRANSMISSION_TIMEOUT` taken (EmberZNet's
    /// `EMBER_MAX_INDIRECT_TRANSMISSION_TIMEOUT`, 30000 ms).
    pub indirect_timeout_max: u16,
}

/// Bytes per entry of the tables the simulated NCP sizes from
/// configuration values (an assumption, of EmberZNet's order of magnitude).
pub fn table_bytes(id: ConfigId) -> Option<u32> {
    Some(match id {
        ConfigId::NEIGHBOR_TABLE_SIZE => 40,
        ConfigId::APS_UNICAST_MESSAGE_COUNT => 20,
        ConfigId::BINDING_TABLE_SIZE => 16,
        ConfigId::ADDRESS_TABLE_SIZE => 12,
        ConfigId::MULTICAST_TABLE_SIZE => 4,
        ConfigId::ROUTE_TABLE_SIZE => 8,
        ConfigId::DISCOVERY_TABLE_SIZE => 12,
        ConfigId::MAX_END_DEVICE_CHILDREN => 24,
        ConfigId::TRUST_CENTER_ADDRESS_CACHE_SIZE => 12,
        ConfigId::SOURCE_ROUTE_TABLE_SIZE => 8,
        ConfigId::KEY_TABLE_SIZE => 24,
        ConfigId::BROADCAST_TABLE_SIZE => 8,
        _ => return None,
    })
}

impl Default for SimConfig {
    fn default() -> Self {
        SimConfig {
            ezsp_version: 18,
            stack_version: StackVersion(0x8230),
            boot_ms: 0,
            network_formed: true,
            network_init_fails: false,
            network_up_lost: false,
            eui64: Eui64::from_u64(0x00_0B_57_FF_FE_12_34_56),
            node_id: 0x0000,
            node_type: NodeType::COORDINATOR,
            network: NetworkParameters {
                extended_pan_id: [0xDD; 8],
                pan_id: 0x1A62,
                radio_tx_power: 8,
                radio_channel: 15,
                join_method: JoinMethod::USE_MAC_ASSOCIATION,
                nwk_manager_id: 0x0000,
                nwk_update_id: 0,
                channels: 1 << 15,
            },
            unicast_delivery: Delivery::Delivered,
            max_payload: 82,
            multicast_table_size: 8,
            ash: AshConfig {
                tx_window: 5,
                tx_queue_frames: 32,
                rx_queue_frames: 4,
                ..AshConfig::default()
            },
            network_key: [0x4B; 16],
            network_key_sequence: 0,
            key_exportable: true,
            version_info: [0x8D, 0x01, 8, 2, 3, 0, 0xAA],
            board_name: *b"SIM-MG24\0\0\0\0\0\0\0\0",
            mfg_string: *b"hub-ezsp sim\xFF\xFF\xFF\xFF",
            neighbors: Vec::new(),
            routes: Vec::new(),
            children: Vec::new(),
            energy: Vec::new(),
            beacons: Vec::new(),
            counters: (0..41).collect(),
            table_memory: None,
            config_values: Vec::new(),
            incoming_trailer: Vec::new(),
            tc_link_key: [0x3C; 16],
            tclk_hashed: true,
            nwk_frame_counter: 0x1000,
            aps_frame_counter: 0x0100,
            aps_frame_counter_readable: true,
            nwk_frame_counter_readable: true,
            frame_counter_persist_step: 0x1000,
            key_table_size: 0,
            key_table: Vec::new(),
            custom_eui64: None,
            token_interface: false,
            restored_eui64: None,
            max_tx_power: None,
            child_table_flags: Vec::new(),
            node_data_readable: true,
            indirect_timeout_max: 30_000,
        }
    }
}

impl SimConfig {
    /// The EUI64 the NCP uses after a reset: the restored EUI64 token, the
    /// custom EUI64 token, the factory one, in this order.
    // UNVERIFIED: the precedence of the two tokens on a real NCP.
    pub fn effective_eui64(&self) -> Eui64 {
        self.restored_eui64
            .or(self.custom_eui64)
            .unwrap_or(self.eui64)
    }
}

/// Entries of the simulated NCP's child table token (indexed): the used
/// ones are [`SimConfig::children`], the rest unused.
pub const CHILD_TABLE_TOKEN_SIZE: usize = 32;

/// A message the NCP was asked to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentMessage {
    pub command: Command,
    pub aps_sequence: u8,
}

/// A unicast held for a sleepy child until it polls.
#[derive(Debug)]
struct Indirect {
    dest: NodeId,
    deadline: u64,
    message: SentMessage,
    sent: Callback,
}

/// A test's action when the NCP takes a command ([`SimNcp::on_command`]).
pub struct Hook(pub Box<dyn FnMut() + Send>);

impl std::fmt::Debug for Hook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Hook")
    }
}

/// The NCP model.
#[derive(Debug)]
pub struct SimNcp {
    cfg: SimConfig,
    /// The NWK and APS frame counters in NVM
    /// ([`SimConfig::frame_counter_persist_step`]); `None` until set or
    /// initialized (the configured counter then).
    persisted: [Option<u32>; 2],
    /// The highest NWK frame counter the NCP held with its network up, and
    /// that value at the last reset.
    nwk_high: Option<u32>,
    nwk_high_at_reset: Option<u32>,
    /// The EUI64 since the last reset ([`SimConfig::effective_eui64`]).
    eui64: Eui64,
    link: Ash,
    version: Option<EzspVersion>,
    last_sequence: u8,
    config: BTreeMap<u8, u16>,
    values: BTreeMap<u8, Vec<u8>>,
    endpoints: Vec<Endpoint>,
    network_up: bool,
    multicast: Vec<MulticastTableEntry>,
    /// The one GPDF EmberZNet queues for a GPD's receive window.
    gp_queue: Option<GpSend>,
    aps_sequence: u8,
    overflow_pending: bool,
    commands: Vec<u16>,
    sent: Vec<SentMessage>,
    /// What the stack's ZDO server answered devices on its own.
    zdo_answers: Vec<SentMessage>,
    dropped_callbacks: u32,
    booting: Option<(u64, ResetCode)>,
    fault_after_response: Option<LinkFault>,
    pending_fault: Option<LinkFault>,
    policies: BTreeMap<u8, u8>,
    security: Option<InitialSecurityState>,
    transient_keys: Vec<(Eui64, KeyData)>,
    concentrator: Option<Command>,
    /// The last `setSourceRouteDiscoveryMode` (cleared by an NCP reset)
    /// and the many-to-one route requests it sent at once (RESCHEDULE
    /// while a concentrator; counted across resets).
    discovery_mode: Option<u8>,
    mtorr_now: u32,
    /// `messageSentHandler`s held back, and whether new ones are.
    held: Vec<Callback>,
    holding: bool,
    busy_sends: u32,
    stall: Option<u16>,
    mute_after: Option<u32>,
    mute: bool,
    random: u16,
    /// Callbacks sent just before the next response.
    early: Vec<Callback>,
    early_status: Option<(u16, Vec<StatusKind>)>,
    on_command: Option<(u16, Hook)>,
    /// The last `permitJoining` duration.
    permit: u8,
    /// `removeDevice` calls: `(dest_short, dest_long, target_long)`.
    removals: Vec<(NodeId, Eui64, Eui64)>,
    /// The virtual time of the last input or timeout.
    now: u64,
    /// Unicasts held for sleepy children.
    indirect: Vec<Indirect>,
    /// Messages that went on the air (unicasts to a sleepy child when it
    /// polled).
    delivered: Vec<SentMessage>,
    /// The node descriptor's manufacturer code (`setManufacturerCode`;
    /// [`SIM_IMAGE_MANUFACTURER_CODE`] after a reset).
    manufacturer_code: u16,
}

/// The node descriptor's manufacturer code of the simulated NCP image
/// (EmberZNet's `EMBER_MANUFACTURER_CODE` default, Ember).
pub const SIM_IMAGE_MANUFACTURER_CODE: u16 = 0x1002;

fn default_config(key_table_size: u16) -> BTreeMap<u8, u16> {
    // Defaults of the UG100 successor §2 "Configuration Values" table.
    [
        (ConfigId::NEIGHBOR_TABLE_SIZE, 16),
        (ConfigId::APS_UNICAST_MESSAGE_COUNT, 10),
        (ConfigId::BINDING_TABLE_SIZE, 2),
        (ConfigId::ADDRESS_TABLE_SIZE, 12),
        (ConfigId::MULTICAST_TABLE_SIZE, 8),
        (ConfigId::ROUTE_TABLE_SIZE, 0),
        (ConfigId::DISCOVERY_TABLE_SIZE, 8),
        (ConfigId::STACK_PROFILE, 2),
        (ConfigId::SECURITY_LEVEL, 5),
        (ConfigId::MAX_HOPS, 30),
        (ConfigId::MAX_END_DEVICE_CHILDREN, 6),
        (ConfigId::INDIRECT_TRANSMISSION_TIMEOUT, 7680),
        (ConfigId::END_DEVICE_POLL_TIMEOUT, 8),
        (ConfigId::TRUST_CENTER_ADDRESS_CACHE_SIZE, 2),
        (ConfigId::SOURCE_ROUTE_TABLE_SIZE, 0),
        (ConfigId::KEY_TABLE_SIZE, key_table_size),
        (ConfigId::APS_ACK_TIMEOUT, 1600),
        (ConfigId::APPLICATION_ZDO_FLAGS, 0),
        (ConfigId::BROADCAST_TABLE_SIZE, 15),
        (ConfigId::SUPPORTED_NETWORKS, 2),
        (ConfigId::TRANSIENT_KEY_TIMEOUT_S, 300),
    ]
    .into_iter()
    .map(|(k, v)| (k.0, v))
    .collect()
}

impl SimNcp {
    pub fn new(cfg: SimConfig) -> SimNcp {
        let link = Ash::new_ncp(cfg.ash.clone()).expect("valid simulator ASH config");
        let multicast = vec![MulticastTableEntry::default(); cfg.multicast_table_size];
        let mut n = SimNcp {
            eui64: cfg.effective_eui64(),
            persisted: [None; 2],
            nwk_high: None,
            nwk_high_at_reset: None,
            cfg,
            link,
            version: None,
            last_sequence: 0,
            config: BTreeMap::new(),
            values: BTreeMap::new(),
            endpoints: Vec::new(),
            network_up: false,
            multicast,
            gp_queue: None,
            aps_sequence: 0,
            overflow_pending: false,
            commands: Vec::new(),
            sent: Vec::new(),
            zdo_answers: Vec::new(),
            dropped_callbacks: 0,
            booting: None,
            fault_after_response: None,
            pending_fault: None,
            policies: BTreeMap::new(),
            security: None,
            transient_keys: Vec::new(),
            concentrator: None,
            discovery_mode: None,
            mtorr_now: 0,
            held: Vec::new(),
            holding: false,
            busy_sends: 0,
            stall: None,
            mute_after: None,
            mute: false,
            random: 0x1234,
            early: Vec::new(),
            early_status: None,
            on_command: None,
            permit: 0,
            removals: Vec::new(),
            now: 0,
            indirect: Vec::new(),
            delivered: Vec::new(),
            manufacturer_code: SIM_IMAGE_MANUFACTURER_CODE,
        };
        n.reset_ezsp();
        n
    }

    pub fn config(&self) -> &SimConfig {
        &self.cfg
    }

    /// The manufacturer code the NCP answers a `Node_Desc_req` with.
    pub fn manufacturer_code(&self) -> u16 {
        self.manufacturer_code
    }

    pub fn config_mut(&mut self) -> &mut SimConfig {
        &mut self.cfg
    }

    pub fn link(&self) -> &Ash {
        &self.link
    }

    /// Negotiated version, once the host sent `version(own)`.
    pub fn version(&self) -> Option<EzspVersion> {
        self.version
    }

    /// Frame IDs of every command received, in order (duplicates removed
    /// by ASH never appear).
    pub fn commands(&self) -> &[u16] {
        &self.commands
    }

    pub fn sent(&self) -> &[SentMessage] {
        &self.sent
    }

    /// Messages that went on the air: [`sent`](Self::sent) but a sleepy
    /// child's unicasts until it polled for them (those that expired never).
    pub fn delivered(&self) -> &[SentMessage] {
        &self.delivered
    }

    /// The virtual time of the last input or timeout (ms).
    pub fn now(&self) -> u64 {
        self.now
    }

    /// Unicasts held for sleepy children now.
    pub fn indirect(&self) -> usize {
        self.indirect.len()
    }

    /// Sleepy child `child` polls: `pollHandler` (with the callback policy),
    /// then what is held for it goes on the air with its
    /// `messageSentHandler`.
    pub fn child_poll(&mut self, child: NodeId) {
        let pending = self.indirect.iter().any(|m| m.dest == child);
        if let Some(v) = self.version
            && self.policy(PolicyId::POLL_HANDLER_POLICY)
                == Some(DecisionId::POLL_HANDLER_CALLBACK.0)
        {
            self.callback(Callback::Poll {
                child_id: child,
                transmit_expected: v.poll_transmit_expected().then_some(pending),
            });
        }
        let (due, keep) = std::mem::take(&mut self.indirect)
            .into_iter()
            .partition(|m| m.dest == child);
        self.indirect = keep;
        for m in due {
            self.delivered.push(m.message);
            self.message_sent(m.sent);
        }
    }

    fn sleepy_child(&self, nwk: NodeId) -> bool {
        self.cfg
            .children
            .iter()
            .any(|c| c.id == nwk && c.node_type == NodeType::SLEEPY_END_DEVICE)
    }

    /// A `messageSentHandler` now, or held back.
    fn message_sent(&mut self, cb: Callback) {
        if self.holding {
            self.held.push(cb);
        } else {
            self.callback(cb);
        }
    }

    /// Held unicasts whose child did not poll in time fail.
    fn expire_indirect(&mut self, now: u64) {
        let Some(v) = self.version else { return };
        let (gone, keep) = std::mem::take(&mut self.indirect)
            .into_iter()
            .partition(|m| now >= m.deadline);
        self.indirect = keep;
        for m in gone {
            let Callback::MessageSent {
                kind,
                index_or_destination,
                aps,
                tag,
                message,
                ..
            } = m.sent
            else {
                continue;
            };
            self.message_sent(Callback::MessageSent {
                status: Self::st(v, StatusFamily::Ember, StatusKind::DeliveryFailed),
                kind,
                index_or_destination,
                aps,
                tag,
                message,
            });
        }
    }

    pub fn endpoints(&self) -> &[Endpoint] {
        &self.endpoints
    }

    /// The ZDO responses the stack sent devices on its own since the last
    /// call (`Match_Desc_rsp`), as unicasts from endpoint 0.
    pub fn take_zdo_answers(&mut self) -> Vec<SentMessage> {
        std::mem::take(&mut self.zdo_answers)
    }

    /// A frame reaches the NCP: the stack's ZDO server answers a
    /// `Match_Desc_req` from the endpoints `addEndpoint` added (the
    /// profile, or any for the wildcard 0xFFFF, and an input cluster among
    /// the input clusters asked for or an output cluster among the output
    /// ones; nothing when none matches or it is about another node: only
    /// broadcast requests are modelled), then `incomingMessageHandler`
    /// (`APP_RECEIVES_SUPPORTED_ZDO_REQUESTS`) hands it to the host.
    pub fn receive(&mut self, cb: Callback) {
        if let Callback::IncomingMessage {
            aps, info, message, ..
        } = &cb
            && aps.profile_id == 0
            && aps.cluster_id == MATCH_DESC_REQ
            && let Some(rsp) = self.match_desc(message)
        {
            let aps = ApsFrame {
                profile_id: 0,
                cluster_id: MATCH_DESC_REQ | 0x8000,
                source_endpoint: 0,
                destination_endpoint: 0,
                options: ApsOptions::NONE,
                group_id: 0,
                sequence: self.aps_sequence,
            };
            self.aps_sequence = self.aps_sequence.wrapping_add(1);
            self.zdo_answers.push(SentMessage {
                command: Command::SendUnicast {
                    kind: OutgoingMessageType::DIRECT,
                    index_or_destination: info.sender,
                    aps,
                    tag: 0,
                    message: rsp,
                },
                aps_sequence: aps.sequence,
            });
        }
        self.callback(cb);
    }

    fn match_desc(&self, p: &[u8]) -> Option<Vec<u8>> {
        let list = |at: usize| -> Option<(Vec<u16>, usize)> {
            let n = usize::from(*p.get(at)?);
            let b = p.get(at + 1..at + 1 + 2 * n)?;
            Some((
                b.chunks(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect(),
                at + 1 + 2 * n,
            ))
        };
        let tsn = *p.first()?;
        let aoi = u16::from_le_bytes([*p.get(1)?, *p.get(2)?]);
        let profile = u16::from_le_bytes([*p.get(3)?, *p.get(4)?]);
        let (ins, at) = list(5)?;
        let (outs, _) = list(at)?;
        if aoi != 0x0000 && aoi < 0xFFFC {
            return None;
        }
        let eps: Vec<u8> = self
            .endpoints
            .iter()
            .filter(|e| {
                (e.profile_id == profile || profile == 0xFFFF)
                    && (ins.iter().any(|c| e.input_clusters.contains(c))
                        || outs.iter().any(|c| e.output_clusters.contains(c)))
            })
            .map(|e| e.endpoint)
            .collect();
        if eps.is_empty() {
            return None;
        }
        let mut rsp = vec![tsn, 0x00, 0x00, 0x00, eps.len() as u8];
        rsp.extend_from_slice(&eps);
        Some(rsp)
    }

    pub fn network_up(&self) -> bool {
        self.network_up
    }

    pub fn configuration(&self, id: ConfigId) -> Option<u16> {
        self.config.get(&id.0).copied()
    }

    /// Callbacks lost because the NCP's ASH queue was full.
    pub fn dropped_callbacks(&self) -> u32 {
        self.dropped_callbacks
    }

    /// Decision set for `policy` since the last reset.
    pub fn policy(&self, policy: PolicyId) -> Option<u8> {
        self.policies.get(&policy.0).copied()
    }

    /// The last `setInitialSecurityState`.
    pub fn security_state(&self) -> Option<InitialSecurityState> {
        self.security
    }

    /// Transient link keys imported and not cleared.
    /// The APS Remove-Device commands sent (`removeDevice`):
    /// `(dest_short, dest_long, target_long)`.
    pub fn removals(&self) -> &[(NodeId, Eui64, Eui64)] {
        &self.removals
    }

    pub fn transient_keys(&self) -> &[(Eui64, KeyData)] {
        &self.transient_keys
    }

    /// The trust center's answer to a new device `eui64` that holds the
    /// link key `key` (the well-known key, or its install code's): `None`
    /// refused by the policy (joins closed, or `JOINS_USE_INSTALL_CODE_KEY`
    /// and no transient key of its own), else whether it could read the
    /// network key, which goes encrypted with its own transient key if the
    /// table has one, else the wildcard's (none: no network key).
    pub fn tc_admits(&self, eui64: Eui64, key: KeyData) -> Option<bool> {
        let policy = self.policy(PolicyId::TRUST_CENTER_POLICY).unwrap_or(0);
        if policy & tc_policy::ALLOW_JOINS == 0 {
            return None;
        }
        let own = self.transient_keys.iter().find(|(e, _)| *e == eui64);
        if policy & tc_policy::JOINS_USE_INSTALL_CODE_KEY != 0 && own.is_none() {
            return None;
        }
        let used = own.or_else(|| {
            self.transient_keys
                .iter()
                .find(|(e, _)| *e == Eui64([0xFF; 8]))
        });
        Some(used.is_some_and(|(_, k)| *k == key))
    }

    /// The duration of the last `permitJoining` (0: closed).
    pub fn permit_joining(&self) -> u8 {
        self.permit
    }

    /// The last `setConcentrator`.
    pub fn concentrator(&self) -> Option<&Command> {
        self.concentrator.as_ref()
    }

    /// The last `setSourceRouteDiscoveryMode` since the NCP's last reset,
    /// and how many many-to-one route requests it sent at once.
    pub fn source_route_discovery(&self) -> (Option<u8>, u32) {
        (self.discovery_mode, self.mtorr_now)
    }

    /// The multicast table.
    pub fn gp_queue(&self) -> Option<&GpSend> {
        self.gp_queue.as_ref()
    }

    /// The multicast table.
    pub fn multicast_table(&self) -> &[MulticastTableEntry] {
        &self.multicast
    }

    /// While `on`, `messageSentHandler`s are held back until
    /// [`release_message_sent`](Self::release_message_sent).
    pub fn hold_message_sent(&mut self, on: bool) {
        self.holding = on;
    }

    /// `messageSentHandler`s held back now.
    pub fn held_message_sent(&self) -> usize {
        self.held.len()
    }

    /// Sends up to `n` held `messageSentHandler`s, oldest first.
    pub fn release_message_sent(&mut self, n: usize) {
        let n = n.min(self.held.len());
        for cb in self.held.drain(..n).collect::<Vec<_>>() {
            self.callback(cb);
        }
    }

    /// The next `n` send commands fail with `MAX_MESSAGE_LIMIT_REACHED`
    /// (packet buffers exhausted).
    pub fn busy_sends(&mut self, n: u32) {
        self.busy_sends = n;
    }

    /// Sends `cb` right before the response to the next command (the NCP
    /// queues a callback while it executes it).
    pub fn callback_before_next_response(&mut self, cb: Callback) {
        self.early.push(cb);
    }

    /// Sends a stack status of each `kinds` right before the response to
    /// the next command with this frame ID (a network that comes up or
    /// goes down while the host reads), not changing the NCP's own state.
    pub fn stack_status_before_response_to(&mut self, frame_id: u16, kinds: Vec<StatusKind>) {
        self.early_status = Some((frame_id, kinds));
    }

    /// Runs `f` (once) when the NCP takes the next command with this frame
    /// ID, before it answers: something the test does meanwhile (a
    /// reconnect of the radio's link).
    pub fn on_command(&mut self, frame_id: u16, f: Hook) {
        self.on_command = Some((frame_id, f));
    }

    /// Commands with this frame ID get no response (and have no effect)
    /// until cleared.
    pub fn stall(&mut self, frame_id: Option<u16>) {
        self.stall = frame_id;
    }

    /// The stack gets stuck ([`Self::mute`]) after `n` more commands
    /// (`None`: never): a cut in the middle of a job.
    pub fn mute_after(&mut self, n: Option<u32>) {
        self.mute_after = n;
    }

    /// A stuck stack: no command gets a response (nor has an effect),
    /// across resets too, while ASH still acknowledges frames and answers
    /// RST.
    pub fn mute(&mut self, on: bool) {
        self.mute = on;
    }

    /// The highest NWK frame counter the NCP held with its network up
    /// before its last reset: every counter its frames may have used then.
    pub fn nwk_counter_high_at_reset(&self) -> Option<u32> {
        self.nwk_high_at_reset
    }

    /// The stack's node data token (`tokTypeStackNodeData`): the stored
    /// network, or the token's default without one (`token-stack.h`:
    /// PAN ID 0xFFFF, TX power -1, node type `UNKNOWN_DEVICE`).
    fn node_data_token(&self) -> Vec<u8> {
        let mut t = Vec::with_capacity(16);
        if self.cfg.network_formed {
            let n = &self.cfg.network;
            t.extend_from_slice(&n.pan_id.to_le_bytes());
            t.push(n.radio_tx_power as u8);
            t.push(n.radio_channel);
            // Stack profile 2 (Zigbee PRO).
            t.push(2);
            t.push(self.cfg.node_type.0);
            t.extend_from_slice(&self.cfg.node_id.to_le_bytes());
            t.extend_from_slice(&n.extended_pan_id);
        } else {
            t.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0]);
            t.extend_from_slice(&[0; 8]);
        }
        t
    }

    /// `networkInit` brings the network up: the frame counters resume from
    /// NVM, which keeps them plus the step for the next initialization.
    fn init_frame_counters(&mut self) {
        let step = self.cfg.frame_counter_persist_step.max(1);
        for (i, c) in [
            &mut self.cfg.nwk_frame_counter,
            &mut self.cfg.aps_frame_counter,
        ]
        .into_iter()
        .enumerate()
        {
            let stored = self.persisted[i].unwrap_or(*c);
            *c = stored;
            self.persisted[i] = Some((stored - stored % step).saturating_add(step));
        }
    }

    fn reset_ezsp(&mut self) {
        self.nwk_high_at_reset = self.nwk_high;
        self.version = None;
        self.config = default_config(self.cfg.key_table_size);
        for (id, v) in &self.cfg.config_values {
            self.config.insert(id.0, *v);
        }
        self.eui64 = self.cfg.effective_eui64();
        self.values.clear();
        self.endpoints.clear();
        self.network_up = false;
        self.multicast = vec![MulticastTableEntry::default(); self.cfg.multicast_table_size];
        self.gp_queue = None;
        self.overflow_pending = false;
        self.policies.clear();
        self.transient_keys.clear();
        self.concentrator = None;
        self.discovery_mode = None;
        self.held.clear();
        self.permit = 0;
        self.indirect.clear();
        self.manufacturer_code = SIM_IMAGE_MANUFACTURER_CODE;
    }

    fn handle_rx(&mut self, bytes: &[u8], now: u64) {
        self.now = now;
        if self.booting.is_some() {
            return;
        }
        self.link.handle_rx(bytes, now);
        while let Some(ev) = self.link.poll_event() {
            match ev {
                AshEvent::PeerReset => {
                    self.reset_ezsp();
                    if self.cfg.boot_ms > 0 {
                        self.reboot(now, ResetCode::SOFTWARE);
                        return;
                    }
                }
                AshEvent::Data(frame) => self.on_ezsp(&frame),
                AshEvent::Connected { .. } | AshEvent::Failed(_) => {}
            }
        }
    }

    fn reboot(&mut self, now: u64, code: ResetCode) {
        self.link.ncp_reboot();
        self.booting = Some((now + self.cfg.boot_ms, code));
    }

    fn handle_timeout(&mut self, now: u64) {
        self.now = now;
        self.expire_indirect(now);
        if let Some((t, code)) = self.booting
            && now >= t
        {
            self.booting = None;
            self.link.ncp_spontaneous_reset(code);
        }
        self.link.handle_timeout(now);
    }

    fn next_timeout(&self) -> Option<u64> {
        [
            self.link.next_timeout(),
            self.booting.map(|(t, _)| t),
            self.indirect.iter().map(|m| m.deadline).min(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Applies a fault armed with [`fail_after_next_response`](Self::fail_after_next_response)
    /// once the response is on the wire.
    fn after_transmit(&mut self) -> bool {
        match self.pending_fault.take() {
            Some(LinkFault::Reset(code)) => self.spontaneous_reset(code),
            Some(LinkFault::Error(code)) => self.fail(code),
            None => return false,
        }
        true
    }

    /// Raises `fault` right after the response to the next command, so
    /// that both reach the host back to back.
    pub fn fail_after_next_response(&mut self, fault: LinkFault) {
        self.fault_after_response = Some(fault);
    }

    /// Hardware reset (nRESET): the NCP reboots for `boot_ms` and then
    /// sends an unprompted RSTACK with `code` (UG101 §5, AN706 successor §5).
    pub fn hardware_reset(&mut self, now: u64, code: ResetCode) {
        self.reset_ezsp();
        self.reboot(now, code);
    }

    fn on_ezsp(&mut self, bytes: &[u8]) {
        let Ok((h, params)) = frame::parse(bytes) else {
            return;
        };
        if h.control.is_response() {
            return;
        }
        self.last_sequence = h.sequence;
        self.commands.push(h.frame_id);
        if let Some(n) = self.mute_after.as_mut() {
            if *n == 0 {
                (self.mute, self.mute_after) = (true, None);
            } else {
                *n -= 1;
            }
        }
        if self.mute || self.stall == Some(h.frame_id) {
            return;
        }
        if self
            .on_command
            .as_ref()
            .is_some_and(|(f, _)| *f == h.frame_id)
        {
            let (_, mut hook) = self.on_command.take().unwrap();
            (hook.0)();
        }
        if h.frame_id == id::VERSION {
            let Some(&desired) = params.first() else {
                return;
            };
            let own = self.cfg.ezsp_version;
            if desired == own {
                self.version = Some(EzspVersion::new(own));
            }
            let resp = Response::Version {
                protocol_version: own,
                stack_type: STACK_TYPE_MESH,
                stack_version: self.cfg.stack_version,
            };
            let params = resp
                .encode_params(EzspVersion::new(own))
                .expect("version response encodes");
            let flags = self.take_flags();
            let out = if h.is_legacy() {
                frame::legacy_version_response(h.sequence, flags, &params)
            } else {
                frame::response(h.sequence, flags, id::VERSION, &params)
            };
            let _ = self.link.send_ncp(&out, false);
            return;
        }
        let Some(v) = self.version else {
            self.respond(
                h.sequence,
                Response::InvalidCommand {
                    reason: EzspStatus::ERROR_VERSION_NOT_SET,
                },
            );
            return;
        };
        let (resp, callbacks) = match Command::decode(h.frame_id, v, params) {
            Ok(Some(cmd)) => {
                let r = self.execute(v, cmd);
                if self.network_up {
                    self.nwk_high = self.nwk_high.max(Some(self.cfg.nwk_frame_counter));
                }
                r
            }
            Ok(None) => (
                Response::InvalidCommand {
                    reason: EzspStatus::ERROR_INVALID_FRAME_ID,
                },
                vec![],
            ),
            // UNVERIFIED: the reason a real NCP gives for malformed parameters.
            Err(_) => (
                Response::InvalidCommand {
                    reason: EzspStatus::ERROR_INVALID_VALUE,
                },
                vec![],
            ),
        };
        for cb in std::mem::take(&mut self.early) {
            self.callback(cb);
        }
        if self
            .early_status
            .as_ref()
            .is_some_and(|(f, _)| *f == h.frame_id)
        {
            let (_, kinds) = self.early_status.take().unwrap();
            for k in kinds {
                let status = Self::st(v, StatusFamily::Ember, k);
                self.callback(Callback::StackStatus { status });
            }
        }
        self.respond(h.sequence, resp);
        if let Some(fault) = self.fault_after_response.take() {
            self.pending_fault = Some(fault);
            return;
        }
        for cb in callbacks {
            self.callback(cb);
        }
    }

    fn take_flags(&mut self) -> ResponseFlags {
        ResponseFlags {
            overflow: std::mem::take(&mut self.overflow_pending),
            ..ResponseFlags::default()
        }
    }

    fn respond(&mut self, sequence: u8, resp: Response) {
        let v = self
            .version
            .unwrap_or(EzspVersion::new(self.cfg.ezsp_version));
        let params = resp
            .encode_params(v)
            .expect("simulator builds version-correct responses");
        let flags = self.take_flags();
        let out = frame::response(sequence, flags, resp.frame_id(), &params);
        if self.link.send_ncp(&out, false).is_err() {
            self.overflow_pending = true;
        }
    }

    /// Queues an asynchronous callback (UART default mode). If the ASH
    /// queue is full it is lost and the next response carries the
    /// overflow flag, as the UG100 successor §2 "NCP Status" describes.
    pub fn callback(&mut self, cb: Callback) {
        let Some(v) = self.version else { return };
        let mut params = cb
            .encode_params(v)
            .expect("simulator builds version-correct callbacks");
        if matches!(cb, Callback::IncomingMessage { .. }) {
            params.extend_from_slice(&self.cfg.incoming_trailer);
        }
        let flags = ResponseFlags {
            async_callback: true,
            ..self.take_flags()
        };
        let out = frame::response(self.last_sequence, flags, cb.frame_id(), &params);
        if self.link.send_ncp(&out, true).is_err() {
            self.dropped_callbacks += 1;
            self.overflow_pending = true;
        }
    }

    fn st(v: EzspVersion, family: StatusFamily, kind: StatusKind) -> Status {
        Status::for_version(v, family, kind).expect("status exists for every simulated outcome")
    }

    fn index_error(v: EzspVersion) -> Status {
        if v.uses_sl_status() {
            Status::Sl(SlStatus::INVALID_INDEX)
        } else {
            Status::Ember(EmberStatus::INDEX_OUT_OF_RANGE)
        }
    }

    fn execute(&mut self, v: EzspVersion, cmd: Command) -> (Response, Vec<Callback>) {
        use StatusFamily::{Ember, Ezsp};
        use StatusKind as K;
        let ok_ember = Self::st(v, Ember, K::Success);
        let mut callbacks = Vec::new();
        let resp = match cmd {
            Command::Version { .. } => unreachable!("handled before decoding"),
            Command::GetConfigurationValue { id } => match self.config.get(&id.0) {
                Some(&value) => Response::GetConfigurationValue {
                    status: Self::st(v, Ezsp, K::Success),
                    value,
                },
                None => Response::GetConfigurationValue {
                    status: Self::st(v, Ezsp, K::InvalidId),
                    value: 0,
                },
            },
            Command::SetConfigurationValue { id, value } => {
                let over = |c: &BTreeMap<u8, u16>, limit: u32| {
                    let used: u32 = c
                        .iter()
                        .filter(|(k, _)| **k != id.0)
                        .chain([(&id.0, &value)])
                        .filter_map(|(k, n)| Some(table_bytes(ConfigId(*k))? * u32::from(*n)))
                        .sum();
                    used > limit
                };
                let status = if self.network_up {
                    Self::st(v, Ezsp, K::InvalidCall)
                } else if id == ConfigId::INDIRECT_TRANSMISSION_TIMEOUT
                    && value > self.cfg.indirect_timeout_max
                {
                    Self::st(v, Ezsp, K::InvalidValue)
                } else if self
                    .cfg
                    .table_memory
                    .is_some_and(|limit| table_bytes(id).is_some() && over(&self.config, limit))
                {
                    Self::st(v, Ezsp, K::OutOfMemory)
                } else if id == ConfigId::PACKET_BUFFER_COUNT && v.runtime_packet_buffers() {
                    self.config.insert(id.0, value);
                    Self::st(v, Ezsp, K::Success)
                } else if let Some(slot) = self.config.get_mut(&id.0) {
                    *slot = value;
                    if id == ConfigId::MULTICAST_TABLE_SIZE {
                        self.multicast
                            .resize(usize::from(value), MulticastTableEntry::default());
                    }
                    Self::st(v, Ezsp, K::Success)
                } else {
                    Self::st(v, Ezsp, K::InvalidId)
                };
                Response::SetConfigurationValue { status }
            }
            Command::GetValue { id }
                if id == ValueId::NWK_FRAME_COUNTER && self.cfg.nwk_frame_counter_readable =>
            {
                Response::GetValue {
                    status: Self::st(v, Ezsp, K::Success),
                    value: self.cfg.nwk_frame_counter.to_le_bytes().to_vec(),
                }
            }
            Command::GetValue { id } if id == ValueId::NWK_FRAME_COUNTER => Response::GetValue {
                status: Self::st(v, Ezsp, K::InvalidId),
                value: vec![],
            },
            Command::GetValue { id }
                if id == ValueId::APS_FRAME_COUNTER && self.cfg.aps_frame_counter_readable =>
            {
                Response::GetValue {
                    status: Self::st(v, Ezsp, K::Success),
                    value: self.cfg.aps_frame_counter.to_le_bytes().to_vec(),
                }
            }
            Command::GetValue { id } if id == ValueId::APS_FRAME_COUNTER => Response::GetValue {
                status: Self::st(v, Ezsp, K::InvalidId),
                value: vec![],
            },
            Command::GetValue { id } if id == ValueId::TOKEN_STACK_NODE_DATA => {
                if self.cfg.node_data_readable {
                    Response::GetValue {
                        status: Self::st(v, Ezsp, K::Success),
                        value: self.node_data_token(),
                    }
                } else {
                    Response::GetValue {
                        status: Self::st(v, Ezsp, K::InvalidId),
                        value: vec![],
                    }
                }
            }
            Command::GetValue { id } => match self.values.get(&id.0) {
                Some(value) => Response::GetValue {
                    status: Self::st(v, Ezsp, K::Success),
                    value: value.clone(),
                },
                None if id == ValueId::UART_SYNCH_CALLBACKS => Response::GetValue {
                    status: Self::st(v, Ezsp, K::Success),
                    value: vec![0],
                },
                None if id == ValueId::VERSION_INFO => Response::GetValue {
                    status: Self::st(v, Ezsp, K::Success),
                    value: self.cfg.version_info.to_vec(),
                },
                None if id == ValueId::EXTENDED_SECURITY_BITMASK => Response::GetValue {
                    status: Self::st(v, Ezsp, K::Success),
                    value: vec![0, 0],
                },
                None => Response::GetValue {
                    status: Self::st(v, Ezsp, K::InvalidId),
                    value: vec![],
                },
            },
            // UNVERIFIED: that a real NCP refuses the frame counters while
            // a network is up (bellows sets them only without one).
            Command::SetValue { id, value }
                if id == ValueId::NWK_FRAME_COUNTER || id == ValueId::APS_FRAME_COUNTER =>
            {
                let step = self.cfg.frame_counter_persist_step.max(1);
                let status = match <[u8; 4]>::try_from(value.as_slice()) {
                    _ if self.network_up => K::InvalidCall,
                    Ok(b) => {
                        let c = u32::from_le_bytes(b);
                        let i = usize::from(id != ValueId::NWK_FRAME_COUNTER);
                        self.persisted[i] = Some(c - c % step);
                        if i == 0 {
                            self.cfg.nwk_frame_counter = c;
                        } else {
                            self.cfg.aps_frame_counter = c;
                        }
                        K::Success
                    }
                    Err(_) => K::InvalidValue,
                };
                Response::SetValue {
                    status: Self::st(v, Ezsp, status),
                }
            }
            Command::SetValue { id, value } => {
                self.values.insert(id.0, value);
                Response::SetValue {
                    status: Self::st(v, Ezsp, K::Success),
                }
            }
            Command::AddEndpoint(e) => {
                let status = if self.network_up {
                    Self::st(v, Ezsp, K::InvalidCall)
                } else if self.endpoints.iter().any(|x| x.endpoint == e.endpoint) {
                    Self::st(v, Ezsp, K::InvalidValue)
                } else {
                    self.endpoints.push(e);
                    Self::st(v, Ezsp, K::Success)
                };
                Response::AddEndpoint { status }
            }
            Command::NetworkInit { .. } => {
                if self.cfg.network_init_fails {
                    Response::NetworkInit {
                        status: Self::ember(v, EmberStatus::ERR_FATAL),
                    }
                } else if self.cfg.network_formed {
                    self.network_up = true;
                    self.init_frame_counters();
                    if !self.cfg.network_up_lost {
                        callbacks.push(Callback::StackStatus {
                            status: Self::st(v, Ember, K::NetworkUp),
                        });
                    }
                    Response::NetworkInit { status: ok_ember }
                } else {
                    Response::NetworkInit {
                        status: Self::st(v, Ember, K::NotJoined),
                    }
                }
            }
            Command::NetworkState => Response::NetworkState {
                state: if self.network_up {
                    NetworkStatus::JOINED_NETWORK
                } else {
                    NetworkStatus::NO_NETWORK
                },
            },
            Command::GetNetworkParameters => {
                if self.network_up {
                    Response::GetNetworkParameters {
                        status: ok_ember,
                        node_type: self.cfg.node_type,
                        parameters: self.cfg.network,
                    }
                } else {
                    // UNVERIFIED: the status a real NCP returns without a network.
                    Response::GetNetworkParameters {
                        status: Self::st(v, Ember, K::NotJoined),
                        node_type: NodeType::UNKNOWN_DEVICE,
                        parameters: NetworkParameters::default(),
                    }
                }
            }
            Command::GetEui64 => Response::GetEui64 { eui64: self.eui64 },
            Command::GetNodeId => Response::GetNodeId {
                node_id: self.cfg.node_id,
            },
            Command::PermitJoining { duration } => {
                if self.network_up {
                    self.permit = duration;
                    let kind = if duration == 0 {
                        K::NetworkClosed
                    } else {
                        K::NetworkOpened
                    };
                    // UNVERIFIED: whether a real NCP reports NETWORK_OPENED/CLOSED here.
                    callbacks.push(Callback::StackStatus {
                        status: Self::st(v, Ember, kind),
                    });
                    Response::PermitJoining { status: ok_ember }
                } else {
                    Response::PermitJoining {
                        status: Self::st(v, Ember, K::NetworkDown),
                    }
                }
            }
            cmd @ (Command::SendUnicast { .. }
            | Command::SendBroadcast { .. }
            | Command::SendMulticast { .. }) => {
                return self.send(v, cmd);
            }
            Command::DGpSend(s) => {
                // One for all GPDs, taken back under its own address only.
                let done = match &self.gp_queue {
                    Some(q) => !s.add && q.address == s.address,
                    None => s.add,
                };
                if done {
                    self.gp_queue = s.add.then_some(s);
                }
                let status = if done { ok_ember } else { Self::index_error(v) };
                Response::DGpSend { status }
            }
            Command::SetMulticastTableEntry { index, entry } => {
                match self.multicast.get_mut(usize::from(index)) {
                    Some(slot) => {
                        *slot = entry;
                        Response::SetMulticastTableEntry { status: ok_ember }
                    }
                    None => Response::SetMulticastTableEntry {
                        status: Self::index_error(v),
                    },
                }
            }
            Command::GetMulticastTableEntry { index } => {
                match self.multicast.get(usize::from(index)) {
                    Some(entry) => Response::GetMulticastTableEntry {
                        status: ok_ember,
                        entry: *entry,
                    },
                    None => Response::GetMulticastTableEntry {
                        status: Self::index_error(v),
                        entry: MulticastTableEntry::default(),
                    },
                }
            }
            Command::MaximumPayloadLength => Response::MaximumPayloadLength {
                aps_length: self.cfg.max_payload,
            },
            Command::Nop => Response::Nop,
            Command::Raw { .. } => unreachable!("decode never yields Raw"),
            cmd => return self.execute_coordinator(v, cmd),
        };
        (resp, callbacks)
    }

    fn ember(v: EzspVersion, s: EmberStatus) -> Status {
        if v.uses_sl_status() {
            Status::Sl(match s {
                EmberStatus::SUCCESS => SlStatus::OK,
                EmberStatus::INVALID_CALL => SlStatus::INVALID_STATE,
                EmberStatus::NOT_JOINED => SlStatus::NOT_JOINED,
                EmberStatus::INDEX_OUT_OF_RANGE => SlStatus::INVALID_INDEX,
                EmberStatus::NETWORK_DOWN => SlStatus::NETWORK_DOWN,
                EmberStatus::PHY_INVALID_POWER => SlStatus::TRANSMIT_INVALID_POWER,
                _ => SlStatus::FAIL,
            })
        } else {
            Status::Ember(s)
        }
    }

    fn sl(s: SlStatus) -> Status {
        Status::Sl(s)
    }

    /// The coordinator frames (see the module docs).
    // UNVERIFIED: the error statuses a real NCP returns for an unused
    // table index, a missing network or a key it will not export.
    fn execute_coordinator(&mut self, v: EzspVersion, cmd: Command) -> (Response, Vec<Callback>) {
        use EmberStatus as E;
        let ok = Self::ember(v, E::SUCCESS);
        let mut callbacks = Vec::new();
        let resp = match cmd {
            Command::SetPolicy { policy, decision } => {
                self.policies.insert(policy.0, decision);
                Response::SetPolicy {
                    status: Self::st(v, StatusFamily::Ezsp, StatusKind::Success),
                }
            }
            Command::SetInitialSecurityState(state) => {
                self.security = Some(state);
                Response::SetInitialSecurityState { status: ok }
            }
            Command::FormNetwork(p) => {
                if self.network_up {
                    Response::FormNetwork {
                        status: Self::ember(v, E::INVALID_CALL),
                    }
                } else if self.cfg.max_tx_power.is_some_and(|m| p.radio_tx_power > m) {
                    Response::FormNetwork {
                        status: Self::ember(v, E::PHY_INVALID_POWER),
                    }
                } else {
                    self.cfg.network = p;
                    self.cfg.network.nwk_manager_id = 0;
                    // As bellows observed: `nwkUpdateId` is not taken.
                    self.cfg.network.nwk_update_id = 0;
                    self.cfg.network_formed = true;
                    self.network_up = true;
                    let sec = self.security.unwrap_or_default();
                    if sec.bitmask & security_bitmask::HAVE_NETWORK_KEY != 0 {
                        self.cfg.network_key = sec.network_key;
                        self.cfg.network_key_sequence = sec.network_key_sequence_number;
                    }
                    if sec.bitmask & security_bitmask::HAVE_PRECONFIGURED_KEY != 0 {
                        self.cfg.tc_link_key = sec.preconfigured_key;
                        let h = security_bitmask::TRUST_CENTER_USES_HASHED_LINK_KEY;
                        self.cfg.tclk_hashed = sec.bitmask & h == h;
                    }
                    if sec.bitmask & security_bitmask::NO_FRAME_COUNTER_RESET == 0 {
                        self.cfg.nwk_frame_counter = 0;
                        self.cfg.aps_frame_counter = 0;
                        self.persisted = [Some(0); 2];
                    }
                    callbacks.push(Callback::StackStatus {
                        status: Self::st(v, StatusFamily::Ember, StatusKind::NetworkUp),
                    });
                    Response::FormNetwork { status: ok }
                }
            }
            Command::LeaveNetwork { .. } => {
                if self.network_up {
                    self.network_up = false;
                    self.cfg.network_formed = false;
                    self.cfg.children.clear();
                    self.cfg.child_table_flags.clear();
                    callbacks.push(Callback::StackStatus {
                        status: Self::st(v, StatusFamily::Ember, StatusKind::NetworkDown),
                    });
                    Response::LeaveNetwork { status: ok }
                } else {
                    Response::LeaveNetwork {
                        status: Self::ember(v, E::INVALID_CALL),
                    }
                }
            }
            Command::StartScan {
                scan_type,
                channel_mask,
                ..
            } => {
                let channels = (11..=26u8).filter(|c| channel_mask & (1 << c) != 0);
                if scan_type == ScanType::ENERGY_SCAN {
                    for channel in channels {
                        let max_rssi = self
                            .cfg
                            .energy
                            .iter()
                            .find(|(c, _)| *c == channel)
                            .map_or(-90, |(_, r)| *r);
                        callbacks.push(Callback::EnergyScanResult { channel, max_rssi });
                    }
                } else {
                    for (network, lqi, rssi) in &self.cfg.beacons {
                        if channel_mask & (1 << network.channel) != 0 {
                            callbacks.push(Callback::NetworkFound {
                                network: *network,
                                last_hop_lqi: *lqi,
                                last_hop_rssi: *rssi,
                            });
                        }
                    }
                }
                callbacks.push(Callback::ScanComplete {
                    channel: 0,
                    status: ok,
                });
                Response::StartScan {
                    status: if v.scan_sl_status() {
                        Self::sl(SlStatus::OK)
                    } else {
                        ok
                    },
                }
            }
            Command::StopScan => Response::StopScan { status: ok },
            Command::SetManufacturerCode { code } => {
                self.manufacturer_code = code;
                Response::SetManufacturerCode {
                    status: v.simplicity_layout().then(|| Self::sl(SlStatus::OK)),
                }
            }
            Command::SetRadioPower { power } => {
                self.cfg.network.radio_tx_power = power;
                Response::SetRadioPower { status: ok }
            }
            Command::GetNeighbor { index } => match self.cfg.neighbors.get(usize::from(index)) {
                Some(entry) => Response::GetNeighbor {
                    status: ok,
                    entry: *entry,
                },
                None => Response::GetNeighbor {
                    status: Self::ember(v, E::INDEX_OUT_OF_RANGE),
                    entry: NeighborTableEntry::default(),
                },
            },
            Command::NeighborCount => Response::NeighborCount {
                count: self.cfg.neighbors.len() as u8,
            },
            Command::GetRouteTableEntry { index } => {
                match self.cfg.routes.get(usize::from(index)) {
                    Some(entry) => Response::GetRouteTableEntry {
                        status: ok,
                        entry: *entry,
                    },
                    None => Response::GetRouteTableEntry {
                        status: Self::ember(v, E::INDEX_OUT_OF_RANGE),
                        entry: RouteTableEntry::default(),
                    },
                }
            }
            Command::GetChildData { index } => match self.cfg.children.get(usize::from(index)) {
                Some(data) => Response::GetChildData {
                    status: ok,
                    data: *data,
                },
                None => Response::GetChildData {
                    status: Self::ember(v, E::NOT_JOINED),
                    data: ChildData::default(),
                },
            },
            Command::ReadCounters => Response::ReadCounters {
                values: self.counters(v),
            },
            Command::ReadAndClearCounters => {
                let values = self.counters(v);
                self.cfg.counters.iter_mut().for_each(|c| *c = 0);
                Response::ReadAndClearCounters { values }
            }
            Command::ExportKey(context) => {
                let key = match context.core_key_type {
                    key_type::NETWORK => Some(self.cfg.network_key),
                    key_type::TC_LINK => Some(self.cfg.tc_link_key),
                    _ => None,
                };
                let found = self.cfg.network_formed && self.cfg.key_exportable;
                let (status, key) = if let Some(key) = key.filter(|_| found) {
                    (SlStatus::OK, key)
                } else if self.cfg.network_formed && !self.cfg.key_exportable {
                    (SlStatus::NOT_SUPPORTED, [0; 16])
                } else {
                    (SlStatus::NOT_FOUND, [0; 16])
                };
                Response::ExportKey {
                    status: Self::sl(status),
                    key,
                    context: v.simplicity_layout().then_some(context),
                }
            }
            Command::GetNetworkKeyInfo => Response::GetNetworkKeyInfo {
                status: Self::sl(
                    if self.cfg.network_formed && self.cfg.nwk_frame_counter_readable {
                        SlStatus::OK
                    } else {
                        SlStatus::NOT_FOUND
                    },
                ),
                info: NetworkKeyInfo {
                    network_key_set: self.cfg.network_formed,
                    alternate_network_key_set: false,
                    network_key_sequence_number: self.cfg.network_key_sequence,
                    alt_network_key_sequence_number: 0,
                    network_key_frame_counter: self.cfg.nwk_frame_counter,
                },
            },
            Command::ImportTransientKey { eui64, key, .. } => {
                self.transient_keys.retain(|(e, _)| *e != eui64);
                self.transient_keys.push((eui64, key));
                Response::ImportTransientKey {
                    status: Self::sl(SlStatus::OK),
                }
            }
            Command::ClearTransientLinkKeys => {
                self.transient_keys.clear();
                Response::ClearTransientLinkKeys
            }
            cmd @ Command::SetConcentrator { .. } => {
                self.concentrator = Some(cmd);
                Response::SetConcentrator { status: ok }
            }
            Command::SetSourceRouteDiscoveryMode { mode } => {
                self.discovery_mode = Some(mode);
                let min_time = match self.concentrator {
                    Some(Command::SetConcentrator {
                        on: true, min_time, ..
                    }) if mode != source_route_discovery::OFF => Some(min_time),
                    _ => None,
                };
                if min_time.is_some() && mode == source_route_discovery::RESCHEDULE {
                    self.mtorr_now += 1;
                }
                Response::SetSourceRouteDiscoveryMode {
                    remaining: min_time.map_or(u32::MAX, |s| u32::from(s) * 1000),
                }
            }
            Command::EnergyScanRequest {
                channels, duration, ..
            } => {
                if !self.network_up {
                    Response::EnergyScanRequest {
                        status: Self::ember(v, E::NETWORK_DOWN),
                    }
                } else {
                    if duration == 0xFE
                        && let Some(ch) = (11..=26u8).find(|c| channels & (1 << c) != 0)
                    {
                        self.cfg.network.radio_channel = ch;
                        self.cfg.network.channels = 1 << ch;
                        self.cfg.network.nwk_update_id =
                            self.cfg.network.nwk_update_id.wrapping_add(1);
                        callbacks.push(Callback::StackStatus {
                            status: Self::st(v, StatusFamily::Ember, StatusKind::ChannelChanged),
                        });
                    }
                    Response::EnergyScanRequest { status: ok }
                }
            }
            Command::GetRandomNumber => {
                self.random = self.random.wrapping_mul(25173).wrapping_add(13849);
                Response::GetRandomNumber {
                    status: ok,
                    value: self.random,
                }
            }
            Command::GetMfgToken { token } => Response::GetMfgToken {
                data: match token {
                    MfgTokenId::BOARD_NAME => self.cfg.board_name.to_vec(),
                    MfgTokenId::STRING => self.cfg.mfg_string.to_vec(),
                    MfgTokenId::CUSTOM_EUI_64 => {
                        self.cfg.custom_eui64.map_or([0xFF; 8], |e| e.0).to_vec()
                    }
                    _ => vec![0xFF, 0xFF],
                },
            },
            // UNVERIFIED: the status of a token already written.
            Command::SetMfgToken { token, data } => Response::SetMfgToken {
                status: match <[u8; 8]>::try_from(data.as_slice()) {
                    Ok(b)
                        if token == MfgTokenId::CUSTOM_EUI_64
                            && self.cfg.custom_eui64.is_none() =>
                    {
                        self.cfg.custom_eui64 = Some(Eui64(b));
                        ok
                    }
                    _ => Self::ember(v, E::INVALID_CALL),
                },
            },
            Command::GetCurrentSecurityState => {
                if self.network_up {
                    let hashed = if self.cfg.tclk_hashed {
                        current_security_bitmask::TRUST_CENTER_USES_HASHED_LINK_KEY
                    } else {
                        0
                    };
                    Response::GetCurrentSecurityState {
                        status: ok,
                        state: CurrentSecurityState {
                            bitmask: current_security_bitmask::TRUST_CENTER_GLOBAL_LINK_KEY
                                | current_security_bitmask::HAVE_TRUST_CENTER_LINK_KEY
                                | hashed,
                            trust_center_long_address: self.eui64,
                        },
                    }
                } else {
                    Response::GetCurrentSecurityState {
                        status: Self::ember(v, E::NOT_JOINED),
                        state: CurrentSecurityState::default(),
                    }
                }
            }
            Command::ExportLinkKeyByIndex { index } => {
                let size = self.configuration(ConfigId::KEY_TABLE_SIZE).unwrap_or(0);
                let entry = self
                    .cfg
                    .key_table
                    .get(usize::from(index))
                    .copied()
                    .flatten();
                let (status, (eui64, key, metadata)) = match entry {
                    _ if u16::from(index) >= size => (SlStatus::INVALID_INDEX, Default::default()),
                    Some(e) => (SlStatus::OK, e),
                    None => (SlStatus::NOT_FOUND, Default::default()),
                };
                Response::ExportLinkKeyByIndex {
                    status: Self::sl(status),
                    eui64,
                    key,
                    metadata,
                    context: v.simplicity_layout().then_some(SecManContext {
                        core_key_type: 4,
                        key_index: index,
                        eui64,
                        flags: 0x03,
                        ..SecManContext::default()
                    }),
                }
            }
            Command::ImportLinkKey { index, eui64, key } => {
                let size = self.configuration(ConfigId::KEY_TABLE_SIZE).unwrap_or(0);
                let status = if u16::from(index) < size {
                    let i = usize::from(index);
                    if self.cfg.key_table.len() <= i {
                        self.cfg.key_table.resize(i + 1, None);
                    }
                    let metadata = ApsKeyMetadata {
                        bitmask: key_bitmask::HAS_PARTNER_EUI64
                            | key_bitmask::HAS_OUTGOING_FRAME_COUNTER
                            | key_bitmask::HAS_INCOMING_FRAME_COUNTER,
                        ..ApsKeyMetadata::default()
                    };
                    self.cfg.key_table[i] = Some((eui64, key, metadata));
                    SlStatus::OK
                } else {
                    SlStatus::INVALID_INDEX
                };
                Response::ImportLinkKey {
                    status: Self::sl(status),
                }
            }
            Command::ClearKeyTable => {
                self.cfg.key_table.clear();
                Response::ClearKeyTable { status: ok }
            }
            Command::FindKeyTableEntry { address, link_key } => Response::FindKeyTableEntry {
                index: self
                    .cfg
                    .key_table
                    .iter()
                    .position(|e| link_key && e.is_some_and(|(eui, ..)| eui == address))
                    .map_or(0xFF, |i| i as u8),
            },
            Command::EraseKeyTableEntry { index } => {
                let size = self.configuration(ConfigId::KEY_TABLE_SIZE).unwrap_or(0);
                let status = if u16::from(index) < size {
                    if let Some(e) = self.cfg.key_table.get_mut(usize::from(index)) {
                        *e = None;
                    }
                    ok
                } else {
                    Self::ember(v, E::INDEX_OUT_OF_RANGE)
                };
                Response::EraseKeyTableEntry { status }
            }
            // The message itself is not modelled (a router that obeys
            // leaves later, as after a Mgmt_Leave_req).
            Command::RemoveDevice {
                dest_short,
                dest_long,
                target_long,
            } => {
                let status = if self.network_up {
                    self.removals.push((dest_short, dest_long, target_long));
                    ok
                } else {
                    Self::ember(v, E::NETWORK_DOWN)
                };
                Response::RemoveDevice { status }
            }
            cmd @ (Command::GetTokenData { .. } | Command::SetTokenData { .. })
                if !self.cfg.token_interface =>
            {
                let _ = cmd;
                Response::InvalidCommand {
                    reason: EzspStatus::ERROR_INVALID_FRAME_ID,
                }
            }
            Command::GetTokenData { token: t, index: 0 }
                if is_token(t, token::CREATOR_STACK_RESTORED_EUI64) =>
            {
                Response::GetTokenData {
                    status: ok,
                    data: self.cfg.restored_eui64.map_or([0xFF; 8], |e| e.0).to_vec(),
                }
            }
            Command::GetTokenData { token: t, index: 0 }
                if is_token(t, token::CREATOR_STACK_NETWORK_MANAGEMENT) =>
            {
                let n = &self.cfg.network;
                let mut data = n.channels.to_le_bytes().to_vec();
                data.extend_from_slice(&n.nwk_manager_id.to_le_bytes());
                // `tokTypeStackNetworkManagement` with its padding byte.
                data.extend_from_slice(&[n.nwk_update_id, 0]);
                Response::GetTokenData { status: ok, data }
            }
            Command::GetTokenData { token: t, index }
                if is_child_table(t) && (index as usize) < self.cfg.children.len() =>
            {
                let i = index as usize;
                let c = self.cfg.children[i];
                let mut data = c.eui64.0.to_vec();
                data.extend_from_slice(&c.id.to_le_bytes());
                data.push(
                    self.cfg
                        .child_table_flags
                        .get(i)
                        .copied()
                        .unwrap_or(token::CHILD_TABLE_FLAGS),
                );
                Response::GetTokenData { status: ok, data }
            }
            // UNVERIFIED: an unused entry of the indexed token as all ones.
            Command::GetTokenData { token: t, index }
                if is_child_table(t) && (index as usize) < CHILD_TABLE_TOKEN_SIZE =>
            {
                let mut data = vec![0xFF; 10];
                data.push(0);
                Response::GetTokenData { status: ok, data }
            }
            Command::GetTokenData { .. } => Response::GetTokenData {
                status: Self::ember(v, E::NOT_FOUND),
                data: vec![],
            },
            Command::SetTokenData {
                token: t,
                index: 0,
                data,
            } if is_token(t, token::CREATOR_STACK_RESTORED_EUI64) && data.len() == 8 => {
                let e = Eui64(data.try_into().expect("8 bytes"));
                self.cfg.restored_eui64 = (e.0 != [0xFF; 8]).then_some(e);
                Response::SetTokenData { status: ok }
            }
            Command::SetTokenData {
                token: t,
                index: 0,
                data,
            } if is_token(t, token::CREATOR_STACK_NETWORK_MANAGEMENT) && data.len() >= 7 => {
                let n = &mut self.cfg.network;
                n.channels = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                n.nwk_manager_id = u16::from_le_bytes([data[4], data[5]]);
                n.nwk_update_id = data[token::NETWORK_MANAGEMENT_UPDATE_ID];
                Response::SetTokenData { status: ok }
            }
            Command::SetTokenData {
                token: t,
                index,
                data,
            } if is_child_table(t)
                && data.len() == 11
                && self.cfg.children.get(index as usize).is_some_and(|c| {
                    data[..8] == c.eui64.0 && data[8..10] == c.id.to_le_bytes()
                }) =>
            {
                let i = index as usize;
                let flags = &mut self.cfg.child_table_flags;
                if flags.len() <= i {
                    flags.resize(i + 1, token::CHILD_TABLE_FLAGS);
                }
                flags[i] = data[10];
                Response::SetTokenData { status: ok }
            }
            Command::SetTokenData { .. } => Response::SetTokenData {
                status: Self::ember(v, E::NOT_FOUND),
            },
            Command::SetChildData { index, data } => {
                let max = self
                    .configuration(ConfigId::MAX_END_DEVICE_CHILDREN)
                    .unwrap_or(0);
                let i = usize::from(index);
                let status = if u16::from(index) >= max || i > self.cfg.children.len() {
                    Self::ember(v, E::INDEX_OUT_OF_RANGE)
                } else {
                    if i == self.cfg.children.len() {
                        self.cfg.children.push(data);
                    } else {
                        self.cfg.children[i] = data;
                    }
                    let flags = &mut self.cfg.child_table_flags;
                    if flags.len() <= i {
                        flags.resize(i + 1, token::CHILD_TABLE_FLAGS);
                    }
                    flags[i] = 0x00;
                    ok
                };
                Response::SetChildData { status }
            }
            Command::LookupNodeIdByEui64 { eui64 } => {
                let id = self
                    .cfg
                    .children
                    .iter()
                    .find(|c| c.eui64 == eui64)
                    .map(|c| c.id)
                    .or_else(|| {
                        self.cfg
                            .neighbors
                            .iter()
                            .find(|n| n.long_id == eui64)
                            .map(|n| n.short_id)
                    });
                Response::LookupNodeIdByEui64 {
                    status: v.simplicity_layout().then(|| {
                        Self::sl(if id.is_some() {
                            SlStatus::OK
                        } else {
                            SlStatus::NOT_FOUND
                        })
                    }),
                    node_id: id.unwrap_or(0xFFFE),
                }
            }
            Command::GetKey { key_type } => {
                let (key, seq, fc) = match key_type {
                    ember_key_type::CURRENT_NETWORK_KEY => (
                        self.cfg.network_key,
                        self.cfg.network_key_sequence,
                        self.cfg.nwk_frame_counter,
                    ),
                    ember_key_type::TRUST_CENTER_LINK_KEY => {
                        (self.cfg.tc_link_key, 0, self.cfg.aps_frame_counter)
                    }
                    _ => ([0; 16], 0, 0),
                };
                let found = self.cfg.network_formed && key_type != 0 && key != [0; 16];
                // A key in secure storage: its PSA key ID instead.
                let psa = !self.cfg.key_exportable;
                let status = if found && (self.cfg.key_exportable || psa) {
                    ok
                } else {
                    Self::ember(v, E::NOT_FOUND)
                };
                Response::GetKey {
                    status,
                    key: KeyStruct {
                        bitmask: 0x0001
                            | key_bitmask::HAS_OUTGOING_FRAME_COUNTER
                            | if psa { KEY_HAS_PSA_ID } else { 0 },
                        key_type,
                        key: (found && !psa).then_some(key),
                        outgoing_frame_counter: fc,
                        incoming_frame_counter: 0,
                        sequence_number: seq,
                        partner_eui64: Eui64::default(),
                    },
                }
            }
            Command::GetKeyTableEntry { index } => {
                let size = self.configuration(ConfigId::KEY_TABLE_SIZE).unwrap_or(0);
                let entry = self
                    .cfg
                    .key_table
                    .get(usize::from(index))
                    .copied()
                    .flatten();
                let (status, (eui64, key, m)) = match entry {
                    _ if u16::from(index) >= size => {
                        (Self::ember(v, E::INDEX_OUT_OF_RANGE), Default::default())
                    }
                    Some(e) => (ok, e),
                    None => (Self::ember(v, E::NOT_FOUND), Default::default()),
                };
                Response::GetKeyTableEntry {
                    status,
                    key: KeyStruct {
                        bitmask: m.bitmask,
                        key_type: 5,
                        key: Some(key),
                        outgoing_frame_counter: m.outgoing_frame_counter,
                        incoming_frame_counter: m.incoming_frame_counter,
                        sequence_number: 0,
                        partner_eui64: eui64,
                    },
                }
            }
            Command::SetKeyTableEntry {
                index,
                eui64,
                link_key,
                key,
            } => {
                let size = self.configuration(ConfigId::KEY_TABLE_SIZE).unwrap_or(0);
                let status = if u16::from(index) < size && link_key {
                    let i = usize::from(index);
                    if self.cfg.key_table.len() <= i {
                        self.cfg.key_table.resize(i + 1, None);
                    }
                    let metadata = ApsKeyMetadata {
                        bitmask: key_bitmask::HAS_PARTNER_EUI64
                            | key_bitmask::HAS_OUTGOING_FRAME_COUNTER
                            | key_bitmask::HAS_INCOMING_FRAME_COUNTER,
                        ..ApsKeyMetadata::default()
                    };
                    self.cfg.key_table[i] = Some((eui64, key, metadata));
                    ok
                } else {
                    Self::ember(v, E::INDEX_OUT_OF_RANGE)
                };
                Response::SetKeyTableEntry { status }
            }
            Command::AddTransientLinkKey { eui64, key } => {
                self.transient_keys.retain(|(e, _)| *e != eui64);
                self.transient_keys.push((eui64, key));
                Response::AddTransientLinkKey { status: ok }
            }
            _ => unreachable!("core frames are executed by `execute`"),
        };
        (resp, callbacks)
    }

    /// 41 counters (`EMBER_COUNTER_TYPE_COUNT`) up to EZSP 16, 42 from 17.
    fn counters(&self, v: EzspVersion) -> Vec<u16> {
        let n = if v.get() >= 17 { 42 } else { 41 };
        let mut c = self.cfg.counters.clone();
        c.resize(n, 0);
        c
    }

    fn send(&mut self, v: EzspVersion, cmd: Command) -> (Response, Vec<Callback>) {
        use StatusFamily::Ember;
        use StatusKind as K;
        let down = Self::st(v, Ember, K::NetworkDown);
        let ok = Self::st(v, Ember, K::Success);
        let sequence = self.aps_sequence;
        let (resp, kind, dest, mut aps, tag, len, unicast) = match &cmd {
            Command::SendUnicast {
                kind,
                index_or_destination,
                aps,
                tag,
                message,
            } => (
                Response::SendUnicast {
                    status: ok,
                    sequence,
                },
                *kind,
                *index_or_destination,
                *aps,
                *tag,
                message.len(),
                true,
            ),
            Command::SendBroadcast {
                destination,
                aps,
                tag,
                message,
                ..
            } => (
                Response::SendBroadcast {
                    status: ok,
                    sequence,
                },
                OutgoingMessageType::BROADCAST,
                *destination,
                *aps,
                *tag,
                message.len(),
                false,
            ),
            Command::SendMulticast {
                aps, tag, message, ..
            } => (
                Response::SendMulticast {
                    status: ok,
                    sequence,
                },
                OutgoingMessageType::MULTICAST,
                aps.group_id,
                *aps,
                *tag,
                message.len(),
                false,
            ),
            _ => unreachable!("only send commands"),
        };
        let refuse = |resp: Response, status: Status| -> Response {
            match resp {
                Response::SendUnicast { .. } => Response::SendUnicast {
                    status,
                    sequence: 0,
                },
                Response::SendBroadcast { .. } => Response::SendBroadcast {
                    status,
                    sequence: 0,
                },
                _ => Response::SendMulticast {
                    status,
                    sequence: 0,
                },
            }
        };
        if !self.network_up {
            return (refuse(resp, down), vec![]);
        }
        if len > usize::from(self.cfg.max_payload) {
            let too_long = Self::st(v, Ember, K::MessageTooLong);
            return (refuse(resp, too_long), vec![]);
        }
        // Packet buffers exhausted, or every APS unicast slot waits for
        // its messageSentHandler (`APS_UNICAST_MESSAGE_COUNT`).
        let slots = self
            .configuration(ConfigId::APS_UNICAST_MESSAGE_COUNT)
            .unwrap_or(10);
        let waiting = self
            .held
            .iter()
            .chain(self.indirect.iter().map(|m| &m.sent))
            .filter(|c| {
                matches!(c, Callback::MessageSent { kind, aps, .. }
                    if *kind == OutgoingMessageType::DIRECT && aps.options.contains(ApsOptions::RETRY))
            })
            .count();
        let retried = matches!(&cmd, Command::SendUnicast { aps, .. } if aps.options.contains(ApsOptions::RETRY));
        if self.busy_sends > 0 || (retried && waiting >= usize::from(slots)) {
            self.busy_sends = self.busy_sends.saturating_sub(1);
            let busy = Self::st(v, Ember, K::MaxMessageLimitReached);
            return (refuse(resp, busy), vec![]);
        }
        self.aps_sequence = self.aps_sequence.wrapping_add(1);
        aps.sequence = sequence;
        let delivered = !unicast || self.cfg.unicast_delivery == Delivery::Delivered;
        let status = Self::st(
            v,
            Ember,
            if delivered {
                K::Success
            } else {
                K::DeliveryFailed
            },
        );
        let message = SentMessage {
            command: cmd,
            aps_sequence: sequence,
        };
        self.sent.push(message.clone());
        let cb = Callback::MessageSent {
            status,
            kind,
            index_or_destination: dest,
            aps,
            tag,
            message: vec![],
        };
        if unicast && self.sleepy_child(dest) {
            let hold = self
                .configuration(ConfigId::INDIRECT_TRANSMISSION_TIMEOUT)
                .unwrap_or(7680);
            self.indirect.push(Indirect {
                dest,
                deadline: self.now + u64::from(hold),
                message,
                sent: cb,
            });
            return (resp, vec![]);
        }
        self.delivered.push(message);
        if self.holding {
            self.held.push(cb);
            return (resp, vec![]);
        }
        (resp, vec![cb])
    }

    /// `source` reaches the coordinator through `relays` (Route Record
    /// order: the first nearest `source`; empty: a neighbour): its Route
    /// Record (`incomingRouteRecordHandler`). EmberZNet names no last hop
    /// of the frames that follow.
    pub fn route_record(&mut self, source: NodeId, source_eui64: Eui64, relays: &[NodeId]) {
        self.callback(Callback::IncomingRouteRecord {
            source,
            source_eui64,
            last_hop_lqi: 255,
            last_hop_rssi: -40,
            relays: relays.to_vec(),
        });
    }

    /// An `incomingMessageHandler` in the layout of the negotiated version.
    pub fn incoming_message(
        &self,
        kind: IncomingMessageType,
        aps: ApsFrame,
        sender: NodeId,
        message: &[u8],
    ) -> Callback {
        let wide = self.version.is_some_and(|v| v.alias_fields());
        Callback::IncomingMessage {
            kind,
            aps,
            info: RxPacketInfo {
                sender,
                sender_eui64: wide.then_some(Eui64::default()),
                binding_index: 0xFF,
                address_index: 0xFF,
                last_hop_lqi: 255,
                last_hop_rssi: -40,
                last_hop_timestamp: wide.then_some(0),
            },
            message: message.to_vec(),
        }
    }

    /// The NCP enters the FAILED state and sends ERROR frames (UG101 §6).
    pub fn fail(&mut self, code: ResetCode) {
        self.link.fail_ncp(code);
        self.reset_ezsp();
    }

    /// The NCP reboots by itself and sends RSTACK unprompted.
    pub fn spontaneous_reset(&mut self, code: ResetCode) {
        self.link.ncp_spontaneous_reset(code);
        self.reset_ezsp();
    }
}

/// `t` names the stack token `creator`, by its creator code or its NVM3
/// key.
fn is_token(t: u32, creator: u32) -> bool {
    t == creator || t == creator | 0x1_0000
}

/// `t` names the child table token (its NVM3 key is not the creator's).
fn is_child_table(t: u32) -> bool {
    t == token::NVM3KEY_STACK_CHILD_TABLE || t == token::CREATOR_STACK_CHILD_TABLE
}

#[derive(Debug)]
struct World {
    now: Arc<AtomicU64>,
    /// Virtual milliseconds per real millisecond while the host waits.
    pace: Option<u64>,
    /// Reads of the host that found nothing due and began to wait
    /// ([`Sim::host_waits`]).
    host_waits: u64,
    ncp: SimNcp,
    to_ncp: Pipe,
    to_host: Pipe,
    out: Vec<u8>,
    rx: Vec<u8>,
    /// UART rates of the host's port and of the NCP's image (0: the same):
    /// bytes between different rates are lost.
    host_baud: u32,
    ncp_baud: u32,
}

impl World {
    fn rates_differ(&self) -> bool {
        self.host_baud != self.ncp_baud
    }

    fn now(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }

    fn step(&mut self) {
        let now = self.now();
        loop {
            self.rx.resize(512, 0);
            let n = self.to_ncp.read(now, &mut self.rx);
            if n == 0 {
                break;
            }
            let chunk = self.rx[..n].to_vec();
            self.ncp.handle_rx(&chunk, now);
        }
        self.ncp.handle_timeout(now);
        loop {
            self.transmit(now);
            if !self.ncp.after_transmit() {
                break;
            }
        }
    }

    fn transmit(&mut self, now: u64) {
        loop {
            self.out.clear();
            if !self.ncp.link.poll_transmit(now, &mut self.out) {
                break;
            }
            let out = std::mem::take(&mut self.out);
            self.to_host.push(&out, now);
            self.out = out;
        }
    }

    fn next_event(&self) -> Option<u64> {
        [
            self.to_ncp.next_due(),
            self.to_host.next_due(),
            self.ncp.next_timeout(),
        ]
        .into_iter()
        .flatten()
        .min()
    }
}

/// Handle on a simulation: configure faults, drive the NCP model, read
/// the virtual clock.
#[derive(Debug, Clone)]
pub struct Sim {
    world: Arc<Mutex<World>>,
}

/// Host side of the simulated UART.
#[derive(Debug)]
pub struct SimTransport {
    world: Arc<Mutex<World>>,
}

/// Virtual clock shared by the host and the simulator.
#[derive(Debug, Clone)]
pub struct SimClock(Arc<AtomicU64>);

impl Clock for SimClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn lock(world: &Mutex<World>) -> MutexGuard<'_, World> {
    world.lock().unwrap_or_else(|p| p.into_inner())
}

impl Sim {
    /// A simulated NCP with `faults` applied in both directions (each
    /// direction gets its own seed derived from `faults.seed`).
    pub fn new(cfg: SimConfig, faults: Faults) -> (Sim, SimTransport, SimClock) {
        let now = Arc::new(AtomicU64::new(0));
        let world = World {
            now: now.clone(),
            pace: None,
            host_waits: 0,
            ncp: SimNcp::new(cfg),
            to_ncp: Pipe::new(faults),
            to_host: Pipe::new(Faults {
                seed: faults.seed ^ 0x5EED_5EED_5EED_5EED,
                ..faults
            }),
            out: Vec::new(),
            rx: Vec::new(),
            host_baud: 0,
            ncp_baud: 0,
        };
        let world = Arc::new(Mutex::new(world));
        (
            Sim {
                world: world.clone(),
            },
            SimTransport { world },
            SimClock(now),
        )
    }

    /// Runs `f` on the NCP model.
    pub fn ncp<R>(&self, f: impl FnOnce(&mut SimNcp) -> R) -> R {
        f(&mut lock(&self.world).ncp)
    }

    /// The NCP image's UART rate (0, the default: the host's, whatever it
    /// is). While it differs from the host port's ([`Sim::set_host_baud`]),
    /// nothing crosses the line.
    pub fn set_ncp_baud(&self, baud: u32) {
        lock(&self.world).ncp_baud = baud;
    }

    /// The host port's UART rate.
    pub fn set_host_baud(&self, baud: u32) {
        lock(&self.world).host_baud = baud;
    }

    /// Replaces the faults of both directions.
    pub fn set_faults(&self, faults: Faults) {
        let mut w = lock(&self.world);
        w.to_ncp.set_faults(faults);
        w.to_host.set_faults(Faults {
            seed: faults.seed ^ 0x5EED_5EED_5EED_5EED,
            ..faults
        });
    }

    /// Ties the virtual clock to real time while the host waits for input:
    /// at most `virtual_ms_per_real_ms` virtual milliseconds pass per real
    /// millisecond (`None`: the clock jumps to the next event, the
    /// default). For hosts that run on a thread of their own, so that
    /// tests can act between their reads.
    pub fn set_pace(&self, virtual_ms_per_real_ms: Option<u64>) {
        lock(&self.world).pace = virtual_ms_per_real_ms.map(|p| p.max(1));
    }

    /// Sends raw bytes to the host now, in order with the NCP's frames
    /// and without faults.
    pub fn to_host_raw(&self, bytes: &[u8]) {
        let mut w = lock(&self.world);
        let now = w.now();
        w.to_host.push_raw(bytes, now);
    }

    /// The NCP's UART sends XOFF (software flow control, UG101 §4).
    pub fn xoff(&self) {
        self.to_host_raw(&[XOFF]);
    }

    /// The NCP's UART sends XON.
    pub fn xon(&self) {
        self.to_host_raw(&[XON]);
    }

    /// One-shot fault on the next host → NCP frame.
    pub fn inject_to_ncp(&self, fault: Fault) {
        lock(&self.world).to_ncp.inject(fault);
    }

    /// One-shot fault on the next NCP → host frame.
    pub fn inject_to_host(&self, fault: Fault) {
        lock(&self.world).to_host.inject(fault);
    }

    /// (host → NCP, NCP → host) pipe counters.
    pub fn pipe_stats(&self) -> (PipeStats, PipeStats) {
        let w = lock(&self.world);
        (w.to_ncp.stats(), w.to_host.stats())
    }

    pub fn now_ms(&self) -> u64 {
        lock(&self.world).now()
    }

    /// How many of the host's reads found nothing due and began to wait
    /// for input on the paced clock ([`Sim::set_pace`]). A test that moves
    /// the clock itself ([`Sim::advance`]) waits for the next ones to know
    /// that the host read what the NCP sent meanwhile, however slow the
    /// machine.
    pub fn host_waits(&self) -> u64 {
        lock(&self.world).host_waits
    }

    /// Hardware-resets the NCP now (see [`SimNcp::hardware_reset`]).
    pub fn hardware_reset(&self, code: ResetCode) {
        let mut w = lock(&self.world);
        let now = w.now();
        w.ncp.hardware_reset(now, code);
    }

    /// Runs the NCP side for `ms` of virtual time without the host reading:
    /// whatever the NCP sends waits in the host's input.
    pub fn advance(&self, ms: u64) {
        let mut w = lock(&self.world);
        let end = w.now() + ms;
        loop {
            w.step();
            let now = w.now();
            if now >= end {
                return;
            }
            let next = [w.to_ncp.next_due(), w.ncp.next_timeout()]
                .into_iter()
                .flatten()
                .filter(|&t| t > now)
                .min()
                .unwrap_or(end)
                .min(end);
            w.now.store(next, Ordering::SeqCst);
        }
    }
}

impl Transport for SimTransport {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        let mut w = lock(&self.world);
        if w.rates_differ() {
            return Ok(());
        }
        let now = w.now();
        w.to_ncp.push(data, now);
        Ok(())
    }

    /// Runs the simulation until bytes reach the host or `timeout` of
    /// virtual time has passed.
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let mut w = lock(&self.world);
        let deadline = w.now() + timeout.as_millis() as u64;
        let mut waiting = false;
        loop {
            w.step();
            let now = w.now();
            let n = w.to_host.read(now, buf);
            if n > 0 && !w.rates_differ() {
                return Ok(n);
            }
            if now >= deadline {
                return Ok(0);
            }
            let next = w.next_event().unwrap_or(deadline).clamp(now + 1, deadline);
            match w.pace {
                None => w.now.store(next, Ordering::SeqCst),
                Some(pace) => {
                    if !waiting {
                        waiting = true;
                        w.host_waits += 1;
                    }
                    let next = next.min(now + pace);
                    drop(w);
                    std::thread::sleep(Duration::from_millis(1));
                    w = lock(&self.world);
                    // Never backwards: a test may have advanced it meanwhile.
                    w.now.fetch_max(next, Ordering::SeqCst);
                }
            }
        }
    }
}
