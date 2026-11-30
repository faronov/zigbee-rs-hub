//! MT values and the Z-Stack 3.x.0 NV structures the host reads and
//! writes. Numeric facts (IDs, values, field order, sizes and the 32-bit
//! ARM alignment of the CC13xx/CC26xx builds) from TI's MT documentation,
//! zigpy-znp (`types/nvids.py`, `types/structs.py`, `commands/*.py`) and
//! zigbee-herdsman's z-stack adapter; no code was taken from them.

use crate::wire::{DecodeError, Reader, Writer};

/// A Z-Stack status (`ZStatus_t`, `afStatus_t`, MAC and NWK statuses share
/// one byte space).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Status(pub u8);

macro_rules! statuses {
    ($($name:ident = $v:expr),* $(,)?) => {
        impl Status {
            $(pub const $name: Status = Status($v);)*

            /// The status name, if known.
            pub fn name(self) -> Option<&'static str> {
                match self.0 {
                    $($v => Some(stringify!($name)),)*
                    _ => None,
                }
            }
        }
    };
}

statuses! {
    SUCCESS = 0x00,
    FAILURE = 0x01,
    INVALID_PARAMETER = 0x02,
    INVALID_TASK = 0x03,
    MSG_BUFFER_NOT_AVAIL = 0x04,
    INVALID_MSG_POINTER = 0x05,
    NV_ITEM_UNINIT = 0x09,
    NV_OPER_FAILED = 0x0A,
    INVALID_MEM_SIZE = 0x0B,
    NV_BAD_ITEM_LEN = 0x0C,
    MEM_ERROR = 0x10,
    BUFFER_FULL = 0x11,
    UNSUPPORTED_MODE = 0x12,
    MAC_MEM_ERROR = 0x13,
    MAC_NO_RESOURCES = 0x1A,
    NOT_AUTHORIZED = 0x7E,
    SEC_NO_KEY = 0xA1,
    SEC_OLD_FRM_COUNT = 0xA2,
    SEC_MAX_FRM_COUNT = 0xA3,
    SEC_CCM_FAIL = 0xA4,
    SEC_FAILURE = 0xAD,
    APS_FAIL = 0xB1,
    APS_TABLE_FULL = 0xB2,
    APS_ILLEGAL_REQUEST = 0xB3,
    APS_INVALID_BINDING = 0xB4,
    APS_UNSUPPORTED_ATTRIB = 0xB5,
    APS_NOT_SUPPORTED = 0xB6,
    APS_NO_ACK = 0xB7,
    APS_DUPLICATE_ENTRY = 0xB8,
    APS_NO_BOUND_DEVICE = 0xB9,
    APS_NOT_ALLOWED = 0xBA,
    APS_NOT_AUTHENTICATED = 0xBB,
    NWK_INVALID_PARAM = 0xC1,
    NWK_INVALID_REQUEST = 0xC2,
    NWK_NOT_PERMITTED = 0xC3,
    NWK_STARTUP_FAILURE = 0xC4,
    NWK_ALREADY_PRESENT = 0xC5,
    NWK_SYNC_FAILURE = 0xC6,
    NWK_TABLE_FULL = 0xC7,
    NWK_UNKNOWN_DEVICE = 0xC8,
    NWK_UNSUPPORTED_ATTRIBUTE = 0xC9,
    NWK_NO_NETWORKS = 0xCA,
    NWK_LEAVE_UNCONFIRMED = 0xCB,
    NWK_NO_ACK = 0xCC,
    NWK_NO_ROUTE = 0xCD,
    MAC_BEACON_LOSS = 0xE0,
    MAC_CHANNEL_ACCESS_FAILURE = 0xE1,
    MAC_DENIED = 0xE2,
    MAC_SECURITY_ERROR = 0xE4,
    MAC_FRAME_TOO_LONG = 0xE5,
    MAC_INVALID_PARAMETER = 0xE8,
    MAC_NO_ACK = 0xE9,
    MAC_NO_BEACON = 0xEA,
    MAC_NO_DATA = 0xEB,
    MAC_NO_SHORT_ADDRESS = 0xEC,
    MAC_TRANSACTION_EXPIRED = 0xF0,
    MAC_TRANSACTION_OVERFLOW = 0xF1,
    MAC_TX_ACTIVE = 0xF2,
    MAC_SCAN_IN_PROGRESS = 0xFC,
}

impl Status {
    pub fn is_success(self) -> bool {
        self == Status::SUCCESS
    }
}

impl std::fmt::Debug for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.name() {
            Some(n) => write!(f, "{n}"),
            None => write!(f, "Status(0x{:02X})", self.0),
        }
    }
}

/// `devStates_t` (`ZDO_STATE_CHANGE_IND`, `UTIL_GET_DEVICE_INFO`).
pub mod dev_state {
    pub const HOLD: u8 = 0x00;
    pub const INIT: u8 = 0x01;
    pub const NWK_DISC: u8 = 0x02;
    pub const NWK_JOINING: u8 = 0x03;
    pub const END_DEVICE: u8 = 0x06;
    pub const ROUTER: u8 = 0x07;
    pub const COORD_STARTING: u8 = 0x08;
    /// Started as the coordinator: the network is up.
    pub const ZB_COORD: u8 = 0x09;
    pub const NWK_ORPHAN: u8 = 0x0A;
}

/// `ZDO_STARTUP_FROM_APP` results.
pub mod startup {
    pub const RESTORED_NETWORK_STATE: u8 = 0x00;
    pub const NEW_NETWORK_STATE: u8 = 0x01;
    pub const NOT_STARTED: u8 = 0x02;
}

/// `bdbCommissioningMode` bits.
pub mod bdb_mode {
    pub const NWK_STEERING: u8 = 1 << 1;
    pub const NWK_FORMATION: u8 = 1 << 2;
    pub const FINDING_BINDING: u8 = 1 << 3;
}

/// `bdbCommissioningStatus` (`APP_CNF_BDB_COMMISSIONING_NOTIFICATION`).
pub mod bdb_status {
    pub const SUCCESS: u8 = 0x00;
    pub const IN_PROGRESS: u8 = 0x01;
    pub const NO_NETWORK: u8 = 0x02;
    pub const FORMATION_FAILURE: u8 = 0x08;
    pub const NETWORK_RESTORED: u8 = 0x0D;
    pub const FAILURE: u8 = 0x0E;
}

/// `afAddrMode_t`.
pub mod addr_mode {
    pub const NOT_PRESENT: u8 = 0x00;
    pub const GROUP: u8 = 0x01;
    pub const NWK: u8 = 0x02;
    pub const IEEE: u8 = 0x03;
    pub const BROADCAST: u8 = 0x0F;
}

/// `AF_DATA_REQUEST` transmit options.
pub mod tx_options {
    pub const WILDCARD_PROFILE: u8 = 0x02;
    /// APS acknowledgement: `AF_DATA_CONFIRM` reports its outcome.
    pub const ACK_REQUEST: u8 = 0x10;
    /// Route discovery by the coordinator only, not intermediate routers.
    pub const SUPPRESS_ROUTE_DISC_NETWORK: u8 = 0x20;
    /// APS security.
    pub const ENABLE_SECURITY: u8 = 0x40;
    pub const SKIP_ROUTING: u8 = 0x80;
}

/// `SYS_PING` capability bits (MT subsystems compiled in).
pub mod mt_caps {
    pub const SYS: u16 = 0x0001;
    pub const AF: u16 = 0x0008;
    pub const ZDO: u16 = 0x0010;
    pub const UTIL: u16 = 0x0040;
    pub const APP: u16 = 0x0100;
    pub const GP: u16 = 0x0200;
    /// The BDB/AppConfig subsystem: Z-Stack 3.
    pub const APP_CNF: u16 = 0x0400;
}

/// `ZDO_MGMT_LEAVE_REQ` options.
pub mod leave_options {
    pub const REJOIN: u8 = 0x01;
    pub const REMOVE_CHILDREN: u8 = 0x02;
}

/// `UTIL_ASSOC_*` node relation (`associated_devices_t.nodeRelation`).
pub mod node_relation {
    pub const PARENT: u8 = 0;
    pub const CHILD_RFD: u8 = 1;
    pub const CHILD_RFD_RX_IDLE: u8 = 2;
    pub const CHILD_FFD: u8 = 3;
    pub const CHILD_FFD_RX_IDLE: u8 = 4;
    pub const NEIGHBOR: u8 = 5;
    pub const OTHER: u8 = 6;
    pub const NOT_USED: u8 = 0xFF;
}

/// Z-Stack product IDs of `SYS_VERSION` (zigbee-herdsman `ZnpVersion`).
pub mod product {
    /// Z-Stack Home 1.2 (CC2530/CC2531).
    pub const ZSTACK_12: u8 = 0;
    /// Z-Stack 3.x.0 (CC13xx/CC26xx, SimpleLink SDK).
    pub const ZSTACK_3X0: u8 = 1;
    /// Z-Stack 3.0.x (CC2530/CC2531/CC2538).
    pub const ZSTACK_30X: u8 = 2;
}

/// Legacy (OSAL) NV item IDs (`ZCD_NV_*`).
pub mod nv {
    pub const EXTADDR: u16 = 0x0001;
    pub const STARTUP_OPTION: u16 = 0x0003;
    pub const NIB: u16 = 0x0021;
    pub const EXTENDED_PAN_ID: u16 = 0x002D;
    pub const BCAST_DELIVERY_TIME: u16 = 0x0030;
    pub const CONCENTRATOR_ENABLE: u16 = 0x0032;
    pub const CONCENTRATOR_DISCOVERY: u16 = 0x0033;
    pub const CONCENTRATOR_RC: u16 = 0x0036;
    pub const SRC_RTG_EXPIRY_TIME: u16 = 0x0038;
    pub const NWK_ACTIVE_KEY_INFO: u16 = 0x003A;
    pub const NWK_ALTERN_KEY_INFO: u16 = 0x003B;
    pub const NWK_CHILD_AGE_ENABLE: u16 = 0x003E;
    pub const GROUP_TABLE: u16 = 0x0042;
    pub const APS_USE_EXT_PANID: u16 = 0x0047;
    pub const APS_LINK_KEY_TABLE: u16 = 0x004C;
    pub const BDBNODEISONANETWORK: u16 = 0x0055;
    /// zigpy-znp's NVRAM migration marker.
    pub const ZIGPY_ZNP_MIGRATION_ID: u16 = 0x005F;
    /// Z-Stack 3 "configured" flag of zigpy-znp and zigbee-herdsman
    /// (value [`CONFIGURED`]).
    pub const HAS_CONFIGURED_ZSTACK3: u16 = 0x0060;
    pub const SECURITY_LEVEL: u16 = 0x0061;
    pub const PRECFGKEY: u16 = 0x0062;
    pub const PRECFGKEYS_ENABLE: u16 = 0x0063;
    pub const TCLK_SEED: u16 = 0x0101;
    pub const PANID: u16 = 0x0083;
    pub const CHANLIST: u16 = 0x0084;
    pub const LOGICAL_TYPE: u16 = 0x0087;
    pub const ZDO_DIRECT_CB: u16 = 0x008F;
    /// Z-Stack 1.2 "configured" flag.
    pub const HAS_CONFIGURED_ZSTACK1: u16 = 0x0F00;

    /// The value of the "configured" flags.
    pub const CONFIGURED: u8 = 0x55;
    /// zigpy-znp's current NVRAM migration ID (no migration needed).
    pub const ZIGPY_MIGRATION: u8 = 1;
}

/// `ZCD_NV_STARTUP_OPTION` bits.
pub mod startup_option {
    pub const CLEAR_CONFIG: u8 = 1 << 0;
    pub const CLEAR_STATE: u8 = 1 << 1;
}

/// Extended NV (system ID [`ZSTACK_SYS_ID`]) item IDs of Z-Stack 3.x.0
/// (`ZCD_NV_EX_*`): tables with one sub-item per entry.
pub mod exnv {
    /// NV system of Z-Stack.
    pub const ZSTACK_SYS_ID: u8 = 1;
    pub const ADDRMGR: u16 = 0x0001;
    pub const BINDING_TABLE: u16 = 0x0002;
    pub const DEVICE_LIST: u16 = 0x0003;
    pub const TCLK_TABLE: u16 = 0x0004;
    pub const TCLK_IC_TABLE: u16 = 0x0005;
    pub const APS_KEY_DATA_TABLE: u16 = 0x0006;
    pub const NWK_SEC_MATERIAL_TABLE: u16 = 0x0007;
}

/// Logical type of `ZCD_NV_LOGICAL_TYPE`.
pub const LOGICAL_TYPE_COORDINATOR: u8 = 0;

/// The well-known Trust Center link key.
pub const ZIGBEE_ALLIANCE_09: [u8; 16] = *b"ZigBeeAlliance09";

/// The 32-bit-aligned NIB (`nwkIB_t`) of the ARM builds, 116 bytes. The
/// raw bytes are kept, so that a rewrite changes only the fields set.
#[derive(Clone, PartialEq, Eq)]
pub struct Nib(pub Vec<u8>);

/// Field offsets of [`Nib`] (aligned layout).
mod nib_at {
    pub const SECURITY_LEVEL: usize = 12;
    pub const DEV_ADDRESS: usize = 22;
    pub const LOGICAL_CHANNEL: usize = 24;
    pub const COORD_ADDRESS: usize = 26;
    pub const COORD_EXT_ADDRESS: usize = 28;
    pub const PAN_ID: usize = 36;
    pub const STATE: usize = 38;
    pub const CHANNEL_LIST: usize = 40;
    pub const EXTENDED_PANID: usize = 57;
    pub const KEY_LOADED: usize = 65;
    pub const MANAGER_ADDR: usize = 110;
    pub const UPDATE_ID: usize = 114;
}

impl Nib {
    /// Size of the aligned NIB.
    pub const SIZE: usize = 116;

    pub fn decode(b: &[u8]) -> Result<Nib, DecodeError> {
        if b.len() != Self::SIZE {
            return Err(DecodeError::Invalid("NIB size (not the aligned layout)"));
        }
        Ok(Nib(b.to_vec()))
    }

    fn u16_at(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.0[at], self.0[at + 1]])
    }

    fn set_u16(&mut self, at: usize, v: u16) {
        self.0[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }

    pub fn security_level(&self) -> u8 {
        self.0[nib_at::SECURITY_LEVEL]
    }
    pub fn set_security_level(&mut self, v: u8) {
        self.0[nib_at::SECURITY_LEVEL] = v;
    }
    pub fn dev_address(&self) -> u16 {
        self.u16_at(nib_at::DEV_ADDRESS)
    }
    pub fn set_dev_address(&mut self, v: u16) {
        self.set_u16(nib_at::DEV_ADDRESS, v);
    }
    pub fn channel(&self) -> u8 {
        self.0[nib_at::LOGICAL_CHANNEL]
    }
    pub fn set_channel(&mut self, v: u8) {
        self.0[nib_at::LOGICAL_CHANNEL] = v;
    }
    pub fn set_coord_address(&mut self, v: u16) {
        self.set_u16(nib_at::COORD_ADDRESS, v);
    }
    pub fn coord_ext_address(&self) -> [u8; 8] {
        self.0[nib_at::COORD_EXT_ADDRESS..nib_at::COORD_EXT_ADDRESS + 8]
            .try_into()
            .unwrap()
    }
    pub fn pan_id(&self) -> u16 {
        self.u16_at(nib_at::PAN_ID)
    }
    pub fn set_pan_id(&mut self, v: u16) {
        self.set_u16(nib_at::PAN_ID, v);
    }
    pub fn state(&self) -> u8 {
        self.0[nib_at::STATE]
    }
    pub fn channel_list(&self) -> u32 {
        let at = nib_at::CHANNEL_LIST;
        u32::from_le_bytes(self.0[at..at + 4].try_into().unwrap())
    }
    pub fn set_channel_list(&mut self, v: u32) {
        let at = nib_at::CHANNEL_LIST;
        self.0[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    pub fn ext_pan_id(&self) -> [u8; 8] {
        let at = nib_at::EXTENDED_PANID;
        self.0[at..at + 8].try_into().unwrap()
    }
    pub fn set_ext_pan_id(&mut self, v: [u8; 8]) {
        let at = nib_at::EXTENDED_PANID;
        self.0[at..at + 8].copy_from_slice(&v);
    }
    pub fn key_loaded(&self) -> bool {
        self.0[nib_at::KEY_LOADED] != 0
    }
    pub fn set_key_loaded(&mut self, v: bool) {
        self.0[nib_at::KEY_LOADED] = u8::from(v);
    }
    pub fn manager_addr(&self) -> u16 {
        self.u16_at(nib_at::MANAGER_ADDR)
    }
    pub fn set_manager_addr(&mut self, v: u16) {
        self.set_u16(nib_at::MANAGER_ADDR, v);
    }
    pub fn update_id(&self) -> u8 {
        self.0[nib_at::UPDATE_ID]
    }
    pub fn set_update_id(&mut self, v: u8) {
        self.0[nib_at::UPDATE_ID] = v;
    }

    /// The NIB of a formed network: a channel and the network key loaded
    /// (zigpy-znp's test before it reads a network).
    pub fn formed(&self) -> bool {
        self.channel() != 0 && self.key_loaded()
    }

    /// A zeroed NIB (simulator, tests).
    pub fn blank() -> Nib {
        Nib(vec![0; Self::SIZE])
    }
}

impl std::fmt::Debug for Nib {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Nib")
            .field("pan_id", &format_args!("0x{:04X}", self.pan_id()))
            .field("channel", &self.channel())
            .field("ext_pan_id", &self.ext_pan_id())
            .field("key_loaded", &self.key_loaded())
            .field("update_id", &self.update_id())
            .finish_non_exhaustive()
    }
}

/// `nwkKeyDesc` (`ZCD_NV_NWK_ACTIVE_KEY_INFO`): sequence number, key; 17
/// bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NwkKeyDesc {
    pub seq: u8,
    pub key: [u8; 16],
}

impl NwkKeyDesc {
    pub const SIZE: usize = 17;

    pub fn decode(b: &[u8]) -> Result<NwkKeyDesc, DecodeError> {
        let mut r = Reader::new(b);
        Ok(NwkKeyDesc {
            seq: r.u8()?,
            key: r.array()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u8(self.seq);
        w.bytes(&self.key);
        w.into_inner()
    }
}

impl std::fmt::Debug for NwkKeyDesc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "NwkKeyDesc {{ seq: {}, .. }}", self.seq)
    }
}

/// `nwkSecMaterialDesc_t` (`ZCD_NV_EX_NWK_SEC_MATERIAL_TABLE`): the NWK
/// frame counter of one extended PAN ID (all ones: the global entry); 12
/// bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NwkSecMaterial {
    pub frame_counter: u32,
    pub ext_pan_id: [u8; 8],
}

impl NwkSecMaterial {
    pub const SIZE: usize = 12;

    pub fn decode(b: &[u8]) -> Result<NwkSecMaterial, DecodeError> {
        let mut r = Reader::new(b);
        Ok(NwkSecMaterial {
            frame_counter: r.u32()?,
            ext_pan_id: r.array()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.frame_counter);
        w.bytes(&self.ext_pan_id);
        w.into_inner()
    }
}

/// `APSME_TCLKDevEntry_t` (`ZCD_NV_EX_TCLK_TABLE`): a device whose Trust
/// Center link key is the seed rotated by `seed_shift` XOR its IEEE twice;
/// 20 bytes aligned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TclkDevEntry {
    pub tx_counter: u32,
    pub rx_counter: u32,
    pub ieee: [u8; 8],
    pub key_attributes: u8,
    pub key_type: u8,
    pub seed_shift: u8,
}

/// `TCLKDevEntry.keyAttributes`.
pub mod key_attr {
    pub const PROVISIONAL: u8 = 0x00;
    pub const UNVERIFIED: u8 = 0x01;
    pub const VERIFIED: u8 = 0x02;
    pub const DEFAULT_KEY: u8 = 0xFF;
}

impl TclkDevEntry {
    pub const SIZE: usize = 20;

    pub fn decode(b: &[u8]) -> Result<TclkDevEntry, DecodeError> {
        let mut r = Reader::new(b);
        Ok(TclkDevEntry {
            tx_counter: r.u32()?,
            rx_counter: r.u32()?,
            ieee: r.array()?,
            key_attributes: r.u8()?,
            key_type: r.u8()?,
            seed_shift: r.u8()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.tx_counter);
        w.u32(self.rx_counter);
        w.bytes(&self.ieee);
        w.u8(self.key_attributes);
        w.u8(self.key_type);
        w.u8(self.seed_shift);
        w.u8(0);
        w.into_inner()
    }

    /// An unused entry.
    pub fn empty() -> TclkDevEntry {
        TclkDevEntry {
            tx_counter: 0,
            rx_counter: 0,
            ieee: [0; 8],
            key_attributes: key_attr::DEFAULT_KEY,
            key_type: 0,
            seed_shift: 0,
        }
    }
}

/// `APSME_ApsLinkKeyNVEntry_t` (`ZCD_NV_EX_APS_KEY_DATA_TABLE`): an
/// unhashed link key and its frame counters; 24 bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ApsKeyData {
    pub key: [u8; 16],
    pub tx_counter: u32,
    pub rx_counter: u32,
}

impl ApsKeyData {
    pub const SIZE: usize = 24;

    pub fn decode(b: &[u8]) -> Result<ApsKeyData, DecodeError> {
        let mut r = Reader::new(b);
        Ok(ApsKeyData {
            key: r.array()?,
            tx_counter: r.u32()?,
            rx_counter: r.u32()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.bytes(&self.key);
        w.u32(self.tx_counter);
        w.u32(self.rx_counter);
        w.into_inner()
    }
}

impl std::fmt::Debug for ApsKeyData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ApsKeyData {{ tx_counter: {}, rx_counter: {}, .. }}",
            self.tx_counter, self.rx_counter
        )
    }
}

/// `AddrMgrEntry_t` (`ZCD_NV_EX_ADDRMGR`): 12 bytes aligned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddrMgrEntry {
    /// [`addr_mgr_user`] bits; 0xFF unused.
    pub user: u8,
    pub nwk: u16,
    pub ieee: [u8; 8],
}

/// `AddrMgrEntry_t.user` bits.
pub mod addr_mgr_user {
    pub const DEFAULT: u8 = 0x00;
    /// Associated: a child of the coordinator.
    pub const ASSOC: u8 = 0x01;
    /// Holds a link key.
    pub const SECURITY: u8 = 0x02;
    pub const BINDING: u8 = 0x04;
}

impl AddrMgrEntry {
    pub const SIZE: usize = 12;

    pub fn decode(b: &[u8]) -> Result<AddrMgrEntry, DecodeError> {
        let mut r = Reader::new(b);
        let user = r.u8()?;
        r.u8()?;
        Ok(AddrMgrEntry {
            user,
            nwk: r.u16()?,
            ieee: r.array()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u8(self.user);
        w.u8(0xFF);
        w.u16(self.nwk);
        w.bytes(&self.ieee);
        w.into_inner()
    }

    /// An unused entry (Z-Stack 3's empty address manager entry).
    pub fn empty() -> AddrMgrEntry {
        AddrMgrEntry {
            user: 0xFF,
            nwk: 0xFFFF,
            ieee: [0xFF; 8],
        }
    }

    /// A device the coordinator knows (associated or with a key).
    pub fn is_device(&self) -> bool {
        self.ieee != [0; 8]
            && self.ieee != [0xFF; 8]
            && self.user != 0xFF
            && self.user & (addr_mgr_user::ASSOC | addr_mgr_user::SECURITY) != 0
    }
}

/// `APSME_LinkKeyData_t` index entry of `ZCD_NV_APS_LINK_KEY_TABLE`: 6
/// bytes aligned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApsLinkKeyEntry {
    /// Index into the address manager.
    pub addr_index: u16,
    /// Sub-item of `APS_KEY_DATA_TABLE` with the key.
    pub key_nv_id: u16,
    /// [`AUTHENTICATED_CBCK`]: in use.
    pub auth_state: u8,
}

/// `ApsLinkKeyEntry::auth_state` of an entry in use.
pub const AUTHENTICATED_CBCK: u8 = 0x01;

impl ApsLinkKeyEntry {
    pub const SIZE: usize = 6;
}

/// The link key table: `uint16_t` count, then the entries.
pub fn decode_link_key_table(b: &[u8]) -> Result<Vec<ApsLinkKeyEntry>, DecodeError> {
    let mut r = Reader::new(b);
    let n = r.u16()?;
    let mut out = Vec::new();
    for _ in 0..n {
        let addr_index = r.u16()?;
        let key_nv_id = r.u16()?;
        let auth_state = r.u8()?;
        r.u8()?;
        out.push(ApsLinkKeyEntry {
            addr_index,
            key_nv_id,
            auth_state,
        });
    }
    Ok(out)
}

/// [`decode_link_key_table`]'s encoding, padded with zeros to `len`.
pub fn encode_link_key_table(entries: &[ApsLinkKeyEntry], len: usize) -> Vec<u8> {
    let mut w = Writer::new();
    w.u16(entries.len() as u16);
    for e in entries {
        w.u16(e.addr_index);
        w.u16(e.key_nv_id);
        w.u8(e.auth_state);
        // Padding as zigpy-znp writes it.
        w.u8(0xFF);
    }
    let mut v = w.into_inner();
    if v.len() < len {
        v.resize(len, 0);
    }
    v
}

/// `associated_devices_t` (`UTIL_ASSOC_FIND_DEVICE`, Z-Stack 3, aligned):
/// 36 bytes; the fields the host reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssocDevice {
    pub nwk: u16,
    pub addr_index: u16,
    /// [`node_relation`].
    pub relation: u8,
}

impl AssocDevice {
    /// Size on the 32-bit ARM builds (zigpy-znp tells the struct
    /// alignment by it: 36 aligned, 28/29 packed).
    pub const SIZE: usize = 36;

    pub fn decode(b: &[u8]) -> Result<AssocDevice, DecodeError> {
        let mut r = Reader::new(b);
        Ok(AssocDevice {
            nwk: r.u16()?,
            addr_index: r.u16()?,
            relation: r.u8()?,
        })
    }

    /// An entry of `relation` (simulator).
    pub fn encode(&self) -> Vec<u8> {
        let mut v = vec![0u8; Self::SIZE];
        v[0..2].copy_from_slice(&self.nwk.to_le_bytes());
        v[2..4].copy_from_slice(&self.addr_index.to_le_bytes());
        v[4] = self.relation;
        v
    }
}

/// The channels of a mask (bit n = channel n), 11–26.
pub fn channels(mask: u32) -> impl Iterator<Item = u8> {
    (11..=26u8).filter(move |c| mask & (1 << c) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structures_have_the_aligned_sizes() {
        let t = TclkDevEntry {
            tx_counter: 1,
            rx_counter: 2,
            ieee: [3; 8],
            key_attributes: key_attr::VERIFIED,
            key_type: 0,
            seed_shift: 5,
        };
        assert_eq!(t.encode().len(), TclkDevEntry::SIZE);
        assert_eq!(TclkDevEntry::decode(&t.encode()).unwrap(), t);
        let a = AddrMgrEntry {
            user: addr_mgr_user::ASSOC | addr_mgr_user::SECURITY,
            nwk: 0x1234,
            ieee: [7; 8],
        };
        assert_eq!(a.encode().len(), AddrMgrEntry::SIZE);
        assert_eq!(AddrMgrEntry::decode(&a.encode()).unwrap(), a);
        let k = ApsKeyData {
            key: [9; 16],
            tx_counter: 10,
            rx_counter: 11,
        };
        assert_eq!(k.encode().len(), ApsKeyData::SIZE);
        assert_eq!(ApsKeyData::decode(&k.encode()).unwrap(), k);
        let m = NwkSecMaterial {
            frame_counter: 77,
            ext_pan_id: [0xDD; 8],
        };
        assert_eq!(m.encode().len(), NwkSecMaterial::SIZE);
        let table = [ApsLinkKeyEntry {
            addr_index: 3,
            key_nv_id: 0,
            auth_state: AUTHENTICATED_CBCK,
        }];
        let enc = encode_link_key_table(&table, 20);
        assert_eq!(enc.len(), 20);
        assert_eq!(decode_link_key_table(&enc).unwrap(), table);
    }

    #[test]
    fn nib_fields_sit_at_the_aligned_offsets() {
        let mut n = Nib::blank();
        n.set_pan_id(0x1A62);
        n.set_channel(15);
        n.set_ext_pan_id([0xDD; 8]);
        n.set_channel_list(1 << 15);
        n.set_update_id(3);
        n.set_key_loaded(true);
        assert_eq!(&n.0[36..38], &[0x62, 0x1A]);
        assert_eq!(n.0[24], 15);
        assert_eq!(n.0[114], 3);
        assert!(n.formed());
        assert!(Nib::decode(&n.0[..110]).is_err(), "the packed layout");
    }
}
