//! The messages the backend exchanges with the Hub NCP ABI image
//! (`docs/HUB_NCP_ABI.md` of faronov/zigate-jn5169-firmware) and the stock
//! ZiGate commands it still uses: message types, statuses, request
//! payloads and response decoders. All integers big-endian.

use crate::wire::{Reader, Short, Writer};

/// Message types.
pub mod ty {
    /// Every command's local status: `status, seq, type`, then the hub
    /// image's `request_sent, aps_seq, npdu_use, apdu_use`.
    pub const STATUS: u16 = 0x8000;
    pub const GET_VERSION: u16 = 0x0010;
    pub const VERSION: u16 = 0x8010;
    pub const RESET: u16 = 0x0011;
    pub const ERASE_PERSISTENT_DATA: u16 = 0x0012;
    pub const SET_EXT_PANID: u16 = 0x0020;
    pub const SET_CHANNEL_MASK: u16 = 0x0021;
    pub const START_NETWORK: u16 = 0x0024;
    pub const NETWORK_JOINED_FORMED: u16 = 0x8024;
    pub const PERMIT_JOIN: u16 = 0x0049;
    pub const MGMT_NWK_UPDATE: u16 = 0x004A;
    pub const MGMT_NWK_UPDATE_RSP: u16 = 0x804A;
    pub const DEVICE_ANNOUNCE: u16 = 0x004D;
    pub const LEAVE_INDICATION: u16 = 0x8048;
    pub const RESTART_NOT_FACTORY_NEW: u16 = 0x8006;
    pub const RESTART_FACTORY_NEW: u16 = 0x8007;
    /// ZPS extended status (`vfExtendedStatusCallBack`): one byte, sent as
    /// ZPS refuses a request for want of a resource (`0x80`-`0x8B`).
    pub const EXTENDED_STATUS: u16 = 0x9999;
    /// The stock raw data indication: never sent with passthrough on.
    pub const DATA_INDICATION: u16 = 0x8002;
    pub const APS_DATA_ACK: u16 = 0x8011;
    pub const APS_DATA_CONFIRM: u16 = 0x8012;
    pub const APS_DATA_CONFIRM_FAILED: u16 = 0x8702;
    pub const GROUP_OP: u16 = 0x0D12;
    pub const GROUP_OP_RSP: u16 = 0x8D12;
    pub const NEIGHBOURS: u16 = 0x0D14;
    pub const NEIGHBOURS_RSP: u16 = 0x8D14;
    pub const ROUTES: u16 = 0x0D15;
    pub const ROUTES_RSP: u16 = 0x8D15;
    pub const MANUFACTURER_CODE: u16 = 0x0D16;
    pub const MANUFACTURER_CODE_RSP: u16 = 0x8D16;
    pub const OCB_CHALLENGE: u16 = 0x0D20;
    pub const OCB_CHALLENGE_RSP: u16 = 0x8D20;
    pub const OCB_UNLOCK: u16 = 0x0D21;
    pub const OCB_UNLOCK_RSP: u16 = 0x8D21;
    pub const OCB_SECRET_CORE: u16 = 0x0D22;
    pub const OCB_SECRET_CORE_RSP: u16 = 0x8D22;
    pub const OCB_LINK_KEY: u16 = 0x0D23;
    pub const OCB_LINK_KEY_RSP: u16 = 0x8D23;
    pub const HUB_INFO: u16 = 0x0D30;
    pub const HUB_INFO_RSP: u16 = 0x8D30;
    pub const HUB_SET_MODE: u16 = 0x0D31;
    pub const HUB_SET_MODE_RSP: u16 = 0x8D31;
    pub const HUB_APS_SEND: u16 = 0x0D32;
    pub const HUB_APS_SEND_RSP: u16 = 0x8D32;
    pub const HUB_NET_STATE: u16 = 0x0D33;
    pub const HUB_NET_STATE_RSP: u16 = 0x8D33;
    pub const HUB_TABLE_PAGE: u16 = 0x0D34;
    pub const HUB_TABLE_PAGE_RSP: u16 = 0x8D34;
    pub const HUB_APS_IND: u16 = 0x8D35;
    pub const HUB_LINK_KEY: u16 = 0x0D36;
    pub const HUB_LINK_KEY_RSP: u16 = 0x8D36;
    pub const HUB_READY: u16 = 0x8D3F;
}

/// Statuses of the outer `0x8000` frame.
pub mod status {
    pub const SUCCESS: u8 = 0;
    pub const INCORRECT_PARAMETERS: u8 = 1;
    /// A command the firmware does not know: a stock image asked a hub
    /// command.
    pub const UNHANDLED_COMMAND: u8 = 2;
    pub const BUSY: u8 = 3;
    pub const STACK_ALREADY_STARTED: u8 = 4;
}

/// Typed statuses of the hub commands `0x0D30`…`0x0D36`.
pub mod hub_status {
    pub const OK: u8 = 0;
    pub const INVALID_PARAMETER: u8 = 2;
    /// No stored network.
    pub const NOT_READY: u8 = 3;
    /// ZPS refused; its status follows in the response.
    pub const STACK_REFUSED: u8 = 4;
    pub const TOO_LARGE: u8 = 5;
    /// APDU pool empty.
    pub const NO_BUFFER: u8 = 6;
}

/// Hub capability bits (`HUB_INFO`).
pub mod hub_cap {
    pub const PASSTHROUGH_ZCL: u32 = 1 << 0;
    pub const PASSTHROUGH_ZDO: u32 = 1 << 1;
    pub const APS_SEND: u32 = 1 << 2;
    pub const BROADCAST_MODES: u32 = 1 << 3;
    pub const TABLE_PAGES: u32 = 1 << 4;
    pub const LINK_KEYS: u32 = 1 << 5;
    pub const RESTORE_CORE: u32 = 1 << 6;
    pub const RESTORE_DEVICES: u32 = 1 << 7;
    pub const STRICT_LENGTH: u32 = 1 << 8;
    pub const READY_EVENT: u32 = 1 << 9;
    pub const FRAGMENTATION: u32 = 1 << 10;
    /// The persisted state is checked at boot (node state 3) and a stray
    /// END never runs the previous command again.
    pub const PERSIST_CHECK: u32 = 1 << 11;
    /// A network resumed at boot is reported up (node state 2) without the
    /// host's `0x0024`.
    pub const RESUMED_NETWORK_UP: u32 = 1 << 12;
    /// What the backend needs.
    pub const REQUIRED: u32 =
        PASSTHROUGH_ZCL | PASSTHROUGH_ZDO | APS_SEND | BROADCAST_MODES | TABLE_PAGES;
}

/// `HUB_SET_MODE` flags.
pub mod mode {
    pub const PASSTHROUGH_ZCL: u8 = 0x01;
    pub const PASSTHROUGH_ZDO: u8 = 0x02;
    pub const ALL: u8 = PASSTHROUGH_ZCL | PASSTHROUGH_ZDO;

    /// Commands only a stock ZiGate host sends (raw mode, the state and
    /// device-list queries, the time, security and device type settings,
    /// the stock data request): the Hub NCP image turns its modes off at
    /// one of them (capability bit 13), so the hub must never send them.
    pub const STOCK_HOST_ONLY: [u16; 7] = [0x0002, 0x0009, 0x0015, 0x0016, 0x0022, 0x0023, 0x0530];
}

/// `HUB_APS_SEND` destination modes.
pub mod dst_mode {
    pub const GROUP: u8 = 0x01;
    pub const NWK: u8 = 0x02;
    pub const IEEE: u8 = 0x03;
    pub const BROADCAST: u8 = 0x0F;
}

/// `HUB_APS_SEND` flags.
pub mod tx_flag {
    pub const ACK: u8 = 0x01;
    pub const FRAGMENTATION: u8 = 0x02;
    pub const EXTENDED_TIMEOUT: u8 = 0x04;
}

/// `ZPS_teAplAfSecurityMode` bits.
pub mod security {
    pub const APS: u8 = 0x01;
    pub const NWK: u8 = 0x02;
}

/// Node states of `HUB_NET_STATE` and `HUB_READY`.
pub mod node_state {
    pub const NO_NETWORK: u8 = 0;
    /// A stored network the stack has not reported up yet.
    pub const DOWN: u8 = 1;
    pub const UP: u8 = 2;
    /// The persisted state was rejected at boot (another firmware's or
    /// corrupt): the node runs factory new until the host erases or forms.
    pub const PERSIST_REJECTED: u8 = 3;
}

/// `HUB_TABLE_PAGE` tables.
pub mod table {
    /// NWK ↔ IEEE address map.
    pub const ADDRESS_MAP: u8 = 0;
    /// IEEE of every known device.
    pub const MAC: u8 = 1;
    /// Devices holding a unique TC link key in flash.
    pub const FLASH_TCLK: u8 = 2;
}

/// `HUB_LINK_KEY` operations.
pub mod link_key_op {
    pub const ADD: u8 = 1;
    pub const REMOVE: u8 = 2;
}

/// Statuses of the experimental key export (`0x0D20`…).
pub mod ocb_status {
    pub const OK: u8 = 0;
    pub const BAD_VERSION: u8 = 1;
    pub const LOCKED: u8 = 2;
    pub const NOT_FOUND: u8 = 3;
}

/// Availability bits of the key export.
pub mod ocb_avail {
    pub const NWK_KEY: u32 = 1 << 0;
    pub const NWK_OUT_COUNTER: u32 = 1 << 1;
    pub const TC_LINK_KEY: u32 = 1 << 2;
    pub const APS_OUT_COUNTER: u32 = 1 << 3;
    pub const APS_IN_COUNTER: u32 = 1 << 4;
    pub const EUI: u32 = 1 << 5;
}

/// `LINK_KEY` kinds of the key export.
pub mod ocb_kind {
    pub const DEFAULT_TC: u8 = 0;
    pub const APS_TABLE: u8 = 1;
    pub const FLASH_TCLK: u8 = 2;
}

/// Version byte of the hub requests and responses.
pub const HUB_VERSION: u8 = 1;
/// The hub ABI this host speaks.
pub const HUB_ABI: (u8, u8) = (1, 0);
/// Version byte of the custom diagnostic requests (`0x0D12`…`0x0D16`).
pub const DIAG_VERSION: u8 = 1;
/// The key export's ABI and schema versions.
pub const OCB_ABI: (u8, u8) = (1, 1);
/// The public constant of the key export's unlock confirmation (an
/// accidental-invocation guard, not authentication).
pub const OCB_CONFIRM_MAGIC: u32 = 0x4F43_4221;
/// The JN5169's chip ID in `HUB_INFO`.
pub const CHIP_JN5169: u16 = 0x5169;
/// The broadcast addresses `HUB_APS_SEND` accepts.
pub const BROADCASTS: [u16; 3] = [0xFFFF, 0xFFFD, 0xFFFC];

/// A malformed response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Malformed(pub &'static str);

impl From<Short> for Malformed {
    fn from(_: Short) -> Self {
        Malformed("payload too short")
    }
}

impl std::fmt::Display for Malformed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

type R<T> = Result<T, Malformed>;

fn version(r: &mut Reader<'_>) -> R<()> {
    if r.u8()? != HUB_VERSION {
        return Err(Malformed("unknown hub response version"));
    }
    Ok(())
}

/// The outer `0x8000` frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub status: u8,
    /// The command's sequence number (`HUB_APS_SEND`: the APS counter).
    pub seq: u8,
    /// The command it answers.
    pub ty: u16,
}

impl Status {
    pub fn decode(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        Ok(Self {
            status: r.u8()?,
            seq: r.u8()?,
            ty: r.u16()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        Writer::default()
            .u8(self.status)
            .u8(self.seq)
            .u16(self.ty)
            .u8(u8::from(self.status == 0))
            .u8(self.seq)
            .u8(0)
            .u8(0)
            .done()
    }
}

/// `0x8D30` HUB_INFO.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HubInfo {
    pub token: u16,
    pub status: u8,
    pub abi: (u8, u8),
    pub diag_protocol: (u8, u8),
    pub sdk_build: u16,
    pub build_id: u32,
    pub diag_caps: u64,
    pub hub_caps: u32,
    /// Random per boot: the NCP's session epoch.
    pub boot_nonce: u32,
    pub reset_reason: u8,
    pub ieee: u64,
    pub chip: u16,
    pub baud: u32,
    pub flow_control: bool,
    /// The largest APS payload accepted.
    pub apdu_size: u8,
    /// The stack's nominal unfragmented payload.
    pub max_payload: u8,
    pub neighbours: u8,
    pub children: u8,
    pub routes: u8,
    pub address_map: u8,
    pub mac_table: u8,
    pub flash_tclk: u8,
    pub aps_keys: u8,
    pub groups: u8,
    pub mode: u8,
    pub rf_module: u8,
    pub rf_flags: u8,
    pub tx_max: i8,
    pub tx_max_ch26: i8,
}

/// The `HUB_INFO` length.
pub const HUB_INFO_LEN: usize = 61;

impl HubInfo {
    pub fn decode(d: &[u8]) -> R<Self> {
        if d.len() < HUB_INFO_LEN {
            return Err(Malformed("HUB_INFO too short"));
        }
        let mut r = Reader::new(d);
        version(&mut r)?;
        Ok(Self {
            token: r.u16()?,
            status: r.u8()?,
            abi: (r.u8()?, r.u8()?),
            diag_protocol: (r.u8()?, r.u8()?),
            sdk_build: r.u16()?,
            build_id: r.u32()?,
            diag_caps: r.u64()?,
            hub_caps: r.u32()?,
            boot_nonce: r.u32()?,
            reset_reason: r.u8()?,
            ieee: r.u64()?,
            chip: r.u16()?,
            baud: r.u32()?,
            flow_control: r.u8()? != 0,
            apdu_size: r.u8()?,
            max_payload: r.u8()?,
            neighbours: r.u8()?,
            children: r.u8()?,
            routes: r.u8()?,
            address_map: r.u8()?,
            mac_table: r.u8()?,
            flash_tclk: r.u8()?,
            aps_keys: r.u8()?,
            groups: r.u8()?,
            mode: r.u8()?,
            rf_module: r.u8()?,
            rf_flags: r.u8()?,
            tx_max: r.i8()?,
            tx_max_ch26: r.i8()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        Writer::default()
            .u8(HUB_VERSION)
            .u16(self.token)
            .u8(self.status)
            .u8(self.abi.0)
            .u8(self.abi.1)
            .u8(self.diag_protocol.0)
            .u8(self.diag_protocol.1)
            .u16(self.sdk_build)
            .u32(self.build_id)
            .u64(self.diag_caps)
            .u32(self.hub_caps)
            .u32(self.boot_nonce)
            .u8(self.reset_reason)
            .u64(self.ieee)
            .u16(self.chip)
            .u32(self.baud)
            .u8(u8::from(self.flow_control))
            .u8(self.apdu_size)
            .u8(self.max_payload)
            .u8(self.neighbours)
            .u8(self.children)
            .u8(self.routes)
            .u8(self.address_map)
            .u8(self.mac_table)
            .u8(self.flash_tclk)
            .u8(self.aps_keys)
            .u8(self.groups)
            .u8(self.mode)
            .u8(self.rf_module)
            .u8(self.rf_flags)
            .u8(self.tx_max as u8)
            .u8(self.tx_max_ch26 as u8)
            .done()
    }

    /// The largest APS payload the backend sends: the stack's nominal
    /// unfragmented payload, at most the APDU.
    pub fn max_asdu(&self) -> u16 {
        let apdu = u16::from(self.apdu_size);
        match self.max_payload {
            0 => apdu,
            p => u16::from(p).min(apdu.max(1)),
        }
    }

    /// The name of the RF module variant (`RF_MODULE_VARIANTS.md`).
    pub fn rf_module_name(&self) -> &'static str {
        match self.rf_module {
            0 => "LEGACY",
            1 => "JN5169_M00_ETSI",
            2 => "JN5169_M03_ETSI",
            3 => "JN5169_M00_FCC",
            4 => "JN5169_M03_FCC",
            5 => "JN5169_M06_FCC",
            6 => "EBYTE_E75_ETSI",
            7 => "EBYTE_E75_FCC",
            8 => "ZHWG11LM_SKY66112",
            _ => "unknown",
        }
    }
}

/// `0x8D31` HUB_SET_MODE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetModeRsp {
    pub token: u16,
    pub status: u8,
    pub flags: u8,
}

impl SetModeRsp {
    pub fn decode(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        version(&mut r)?;
        Ok(Self {
            token: r.u16()?,
            status: r.u8()?,
            flags: r.u8()?,
        })
    }
}

/// `0x0D32` HUB_APS_SEND.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApsSend {
    pub flags: u8,
    pub mode: u8,
    /// Group, NWK or broadcast address in the low 16 bits, or an IEEE.
    pub dst: u64,
    pub dst_ep: u8,
    pub src_ep: u8,
    pub profile: u16,
    pub cluster: u16,
    pub radius: u8,
    pub security: u8,
    pub payload: Vec<u8>,
}

impl ApsSend {
    pub fn encode(&self, token: u16) -> Vec<u8> {
        Writer::default()
            .u8(HUB_VERSION)
            .u16(token)
            .u8(self.flags)
            .u8(self.mode)
            .u64(self.dst)
            .u8(self.dst_ep)
            .u8(self.src_ep)
            .u16(self.profile)
            .u16(self.cluster)
            .u8(self.radius)
            .u8(self.security)
            .u8(self.payload.len() as u8)
            .bytes(&self.payload)
            .done()
    }

    /// The request and its token (the simulator).
    pub fn decode(d: &[u8]) -> R<(u16, Self)> {
        let mut r = Reader::new(d);
        version(&mut r)?;
        let token = r.u16()?;
        let mut a = Self {
            flags: r.u8()?,
            mode: r.u8()?,
            dst: r.u64()?,
            dst_ep: r.u8()?,
            src_ep: r.u8()?,
            profile: r.u16()?,
            cluster: r.u16()?,
            radius: r.u8()?,
            security: r.u8()?,
            payload: Vec::new(),
        };
        let n = usize::from(r.u8()?);
        if r.left() != n {
            return Err(Malformed("HUB_APS_SEND length"));
        }
        a.payload = r.rest().to_vec();
        Ok((token, a))
    }
}

/// `0x8D32` HUB_APS_SEND response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApsSendRsp {
    pub token: u16,
    pub status: u8,
    pub zps_status: u8,
    /// The APS counter the later confirm and ack carry.
    pub aps_counter: u8,
    pub max_payload: u8,
}

impl ApsSendRsp {
    pub fn decode(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        version(&mut r)?;
        Ok(Self {
            token: r.u16()?,
            status: r.u8()?,
            zps_status: r.u8()?,
            aps_counter: r.u8()?,
            max_payload: r.u8()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        Writer::default()
            .u8(HUB_VERSION)
            .u16(self.token)
            .u8(self.status)
            .u8(self.zps_status)
            .u8(self.aps_counter)
            .u8(self.max_payload)
            .done()
    }
}

/// `0x8D33` HUB_NET_STATE.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HubNetState {
    pub token: u16,
    pub status: u8,
    pub node_state: u8,
    pub device_type: u8,
    pub ieee: u64,
    pub nwk: u16,
    pub pan_id: u16,
    pub ext_pan_id: u64,
    pub channel: u8,
    pub nwk_update_id: u8,
    pub key_seq: u8,
    /// The live NWK outgoing frame counter.
    pub nwk_frame_counter: u32,
    pub permit_join: bool,
    pub neighbours: u8,
    pub children: u8,
    pub address_map: u8,
    pub flash_tclk: u8,
    pub npdu_use: u8,
    pub apdu_use: u8,
    pub mode: u8,
}

impl HubNetState {
    pub fn decode(d: &[u8]) -> R<Self> {
        if d.len() < 41 {
            return Err(Malformed("HUB_NET_STATE too short"));
        }
        let mut r = Reader::new(d);
        version(&mut r)?;
        Ok(Self {
            token: r.u16()?,
            status: r.u8()?,
            node_state: r.u8()?,
            device_type: r.u8()?,
            ieee: r.u64()?,
            nwk: r.u16()?,
            pan_id: r.u16()?,
            ext_pan_id: r.u64()?,
            channel: r.u8()?,
            nwk_update_id: r.u8()?,
            key_seq: r.u8()?,
            nwk_frame_counter: r.u32()?,
            permit_join: r.u8()? != 0,
            neighbours: r.u8()?,
            children: r.u8()?,
            address_map: r.u8()?,
            flash_tclk: r.u8()?,
            npdu_use: r.u8()?,
            apdu_use: r.u8()?,
            mode: r.u8()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        Writer::default()
            .u8(HUB_VERSION)
            .u16(self.token)
            .u8(self.status)
            .u8(self.node_state)
            .u8(self.device_type)
            .u64(self.ieee)
            .u16(self.nwk)
            .u16(self.pan_id)
            .u64(self.ext_pan_id)
            .u8(self.channel)
            .u8(self.nwk_update_id)
            .u8(self.key_seq)
            .u32(self.nwk_frame_counter)
            .u8(u8::from(self.permit_join))
            .u8(self.neighbours)
            .u8(self.children)
            .u8(self.address_map)
            .u8(self.flash_tclk)
            .u8(self.npdu_use)
            .u8(self.apdu_use)
            .u8(self.mode)
            .done()
    }

    /// The extended PAN ID in the hub's wire order (little endian).
    pub fn ext_pan_id_wire(&self) -> [u8; 8] {
        self.ext_pan_id.to_le_bytes()
    }
}

/// One row of a `HUB_TABLE_PAGE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableRow {
    pub index: u8,
    /// `None`: not known (`0xFFFF`).
    pub nwk: Option<u16>,
    /// `None`: not known (all `0xFF`).
    pub ieee: Option<u64>,
}

/// `0x8D34` HUB_TABLE_PAGE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TablePage {
    pub token: u16,
    pub status: u8,
    pub table: u8,
    pub total: u8,
    pub start: u8,
    /// The index to ask for next, `0xFF` at the end.
    pub next: u8,
    pub rows: Vec<TableRow>,
}

impl TablePage {
    pub fn decode(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        version(&mut r)?;
        let mut p = Self {
            token: r.u16()?,
            status: r.u8()?,
            table: r.u8()?,
            total: r.u8()?,
            start: r.u8()?,
            next: r.u8()?,
            rows: Vec::new(),
        };
        let count = r.u8()?;
        for _ in 0..count {
            let index = r.u8()?;
            let nwk = r.u16()?;
            let ieee = r.u64()?;
            p.rows.push(TableRow {
                index,
                nwk: (nwk != 0xFFFF).then_some(nwk),
                ieee: (ieee != u64::MAX).then_some(ieee),
            });
        }
        Ok(p)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default()
            .u8(HUB_VERSION)
            .u16(self.token)
            .u8(self.status)
            .u8(self.table)
            .u8(self.total)
            .u8(self.start)
            .u8(self.next)
            .u8(self.rows.len() as u8);
        for row in &self.rows {
            w = w
                .u8(row.index)
                .u16(row.nwk.unwrap_or(0xFFFF))
                .u64(row.ieee.unwrap_or(u64::MAX));
        }
        w.done()
    }
}

/// `0x8D35` HUB_APS_IND flags.
pub mod ind_flag {
    pub const GROUP: u8 = 0x01;
    pub const BROADCAST: u8 = 0x02;
    pub const ACK_REQUESTED: u8 = 0x04;
    pub const FRAME_PENDING: u8 = 0x08;
    pub const TRUNCATED: u8 = 0x10;
}

/// ZPS address modes of indications and confirms.
pub mod addr_mode {
    pub const BOUND: u8 = 0;
    pub const GROUP: u8 = 1;
    pub const NWK: u8 = 2;
    pub const IEEE: u8 = 3;
}

/// `0x8D35` HUB_APS_IND: an APS indication in passthrough mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApsInd {
    pub flags: u8,
    pub status: u8,
    pub security_status: u8,
    pub profile: u16,
    pub cluster: u16,
    pub src_ep: u8,
    pub dst_ep: u8,
    pub src_mode: u8,
    pub src: u64,
    pub dst_mode: u8,
    pub dst: u64,
    pub rx_time: u32,
    pub payload: Vec<u8>,
}

impl ApsInd {
    /// The stock raw `0x8002` data indication, sent with passthrough off:
    /// `status, profile, cluster, src_ep, dst_ep, src_mode, src, dst_mode,
    /// dst, payload` (an address 8 bytes in IEEE mode, else 2).
    pub fn decode_stock(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        let addr = |r: &mut Reader<'_>, mode: u8| -> R<u64> {
            Ok(if mode == addr_mode::IEEE {
                r.u64()?
            } else {
                u64::from(r.u16()?)
            })
        };
        let status = r.u8()?;
        let profile = r.u16()?;
        let cluster = r.u16()?;
        let src_ep = r.u8()?;
        let dst_ep = r.u8()?;
        let src_mode = r.u8()?;
        let src = addr(&mut r, src_mode)?;
        let dst_mode = r.u8()?;
        let dst = addr(&mut r, dst_mode)?;
        let flags = match dst_mode {
            addr_mode::GROUP => ind_flag::GROUP,
            addr_mode::NWK if dst >= 0xFFF8 => ind_flag::BROADCAST,
            _ => 0,
        };
        Ok(Self {
            flags,
            status,
            security_status: 0,
            profile,
            cluster,
            src_ep,
            dst_ep,
            src_mode,
            src,
            dst_mode,
            dst,
            rx_time: 0,
            payload: r.rest().to_vec(),
        })
    }

    pub fn decode(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        version(&mut r)?;
        let mut i = Self {
            flags: r.u8()?,
            status: r.u8()?,
            security_status: r.u8()?,
            profile: r.u16()?,
            cluster: r.u16()?,
            src_ep: r.u8()?,
            dst_ep: r.u8()?,
            src_mode: r.u8()?,
            src: r.u64()?,
            dst_mode: r.u8()?,
            dst: r.u64()?,
            rx_time: r.u32()?,
            payload: Vec::new(),
        };
        let n = usize::from(r.u8()?);
        i.payload = r.bytes(n)?.to_vec();
        Ok(i)
    }

    pub fn encode(&self) -> Vec<u8> {
        Writer::default()
            .u8(HUB_VERSION)
            .u8(self.flags)
            .u8(self.status)
            .u8(self.security_status)
            .u16(self.profile)
            .u16(self.cluster)
            .u8(self.src_ep)
            .u8(self.dst_ep)
            .u8(self.src_mode)
            .u64(self.src)
            .u8(self.dst_mode)
            .u64(self.dst)
            .u32(self.rx_time)
            .u8(self.payload.len() as u8)
            .bytes(&self.payload)
            .done()
    }
}

/// `0x8D3F` HUB_READY: once per boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ready {
    pub abi: (u8, u8),
    pub boot_nonce: u32,
    pub reset_reason: u8,
    pub node_state: u8,
}

impl Ready {
    pub fn decode(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        version(&mut r)?;
        Ok(Self {
            abi: (r.u8()?, r.u8()?),
            boot_nonce: r.u32()?,
            reset_reason: r.u8()?,
            node_state: r.u8()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        Writer::default()
            .u8(HUB_VERSION)
            .u8(self.abi.0)
            .u8(self.abi.1)
            .u32(self.boot_nonce)
            .u8(self.reset_reason)
            .u8(self.node_state)
            .done()
    }
}

/// `0x004D`: a device joined the coordinator directly
/// (`ZPS_EVENT_NWK_NEW_NODE_HAS_JOINED`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Joined {
    pub nwk: u16,
    pub ieee: u64,
    pub capability: u8,
    /// `None` on the touchlink path, which sends no rejoin byte.
    pub rejoin: Option<u8>,
}

impl Joined {
    pub fn decode(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        Ok(Self {
            nwk: r.u16()?,
            ieee: r.u64()?,
            capability: r.u8()?,
            rejoin: r.u8().ok(),
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let w = Writer::default()
            .u16(self.nwk)
            .u64(self.ieee)
            .u8(self.capability);
        match self.rejoin {
            Some(r) => w.u8(r),
            None => w,
        }
        .done()
    }
}

/// `0x8048`: a NWK leave indication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Leave {
    pub ieee: u64,
    pub rejoin: bool,
}

impl Leave {
    pub fn decode(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        Ok(Self {
            ieee: r.u64()?,
            rejoin: r.u8()? != 0,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        Writer::default()
            .u64(self.ieee)
            .u8(u8::from(self.rejoin))
            .done()
    }
}

/// `0x8024` statuses.
pub mod formed {
    pub const JOINED: u8 = 0;
    pub const FORMED: u8 = 1;
    /// Already on a network (the stored one).
    pub const ON_A_NETWORK: u8 = 4;
}

/// `0x8024`: the network was formed or started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Formed {
    pub status: u8,
    pub nwk: u16,
    pub ieee: u64,
    pub channel: u8,
}

impl Formed {
    pub fn decode(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        let status = r.u8()?;
        // A failure carries the status only.
        Ok(Self {
            status,
            nwk: r.u16().unwrap_or(0xFFFF),
            ieee: r.u64().unwrap_or(0),
            channel: r.u8().unwrap_or(0),
        })
    }

    /// The network is up.
    pub fn up(&self) -> bool {
        matches!(
            self.status,
            formed::JOINED | formed::FORMED | formed::ON_A_NETWORK
        )
    }

    pub fn encode(&self) -> Vec<u8> {
        Writer::default()
            .u8(self.status)
            .u16(self.nwk)
            .u64(self.ieee)
            .u8(self.channel)
            .done()
    }
}

/// `0x8011`: an APS acknowledgement (or its absence).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApsAck {
    pub status: u8,
    pub dst: u16,
    pub dst_ep: u8,
    pub cluster: u16,
    /// The APS counter.
    pub seq: u8,
}

impl ApsAck {
    pub fn decode(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        Ok(Self {
            status: r.u8()?,
            dst: r.u16()?,
            dst_ep: r.u8()?,
            cluster: r.u16()?,
            seq: r.u8()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        Writer::default()
            .u8(self.status)
            .u16(self.dst)
            .u8(self.dst_ep)
            .u16(self.cluster)
            .u8(self.seq)
            .done()
    }
}

/// `0x8012` / `0x8702`: the APS data confirm (local or next hop).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApsConfirm {
    pub status: u8,
    pub src_ep: u8,
    pub dst_ep: u8,
    pub dst_mode: u8,
    pub dst: u64,
    /// The APS counter.
    pub seq: u8,
}

impl ApsConfirm {
    pub fn decode(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        let status = r.u8()?;
        let src_ep = r.u8()?;
        let dst_ep = r.u8()?;
        let dst_mode = r.u8()?;
        // The firmware writes an IEEE for the IEEE modes (ZPS 3, ZCL's
        // IEEE without ACK 8), else a short address.
        let dst = if matches!(dst_mode, 3 | 8) {
            r.u64()?
        } else {
            u64::from(r.u16()?)
        };
        Ok(Self {
            status,
            src_ep,
            dst_ep,
            dst_mode,
            dst,
            seq: r.u8()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let w = Writer::default()
            .u8(self.status)
            .u8(self.src_ep)
            .u8(self.dst_ep)
            .u8(self.dst_mode);
        let w = if matches!(self.dst_mode, 3 | 8) {
            w.u64(self.dst)
        } else {
            w.u16(self.dst as u16)
        };
        w.u8(self.seq).u8(0).u8(0).done()
    }
}

/// The common prefix of the custom diagnostic pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub status: u8,
    pub start: u8,
    pub total: u8,
    /// The physical index to ask for next; the end when `>= total`.
    pub next: u8,
    pub rows: Vec<T>,
}

fn page<T>(d: &[u8], row: usize, f: impl Fn(&mut Reader<'_>) -> R<T>) -> R<Page<T>> {
    let mut r = Reader::new(d);
    if r.u8()? != DIAG_VERSION {
        return Err(Malformed("unknown diagnostic response version"));
    }
    let status = r.u8()?;
    let _flags = r.u8()?;
    let start = r.u8()?;
    let total = r.u8()?;
    let returned = r.u8()?;
    let next = r.u8()?;
    let mut rows = Vec::with_capacity(usize::from(returned));
    for _ in 0..returned {
        let rec = r.bytes(row)?;
        rows.push(f(&mut Reader::new(rec))?);
    }
    Ok(Page {
        status,
        start,
        total,
        next,
        rows,
    })
}

fn encode_page(status: u8, start: u8, total: u8, next: u8, rows: &[Vec<u8>]) -> Vec<u8> {
    let mut w = Writer::default()
        .u8(DIAG_VERSION)
        .u8(status)
        .u8(0)
        .u8(start)
        .u8(total)
        .u8(rows.len() as u8)
        .u8(next);
    for row in rows {
        w = w.bytes(row);
    }
    w.done()
}

/// One record of the `0x8D14` neighbour page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Neighbour {
    pub index: u8,
    pub used: bool,
    pub nwk: u16,
    pub ieee: u64,
    /// ZPS: 0 parent, 1 child, 2 sibling, 3 none.
    pub relationship: u8,
    /// ZPS: 1 a full-function device (router), 0 an end device.
    pub ffd: bool,
    pub rx_on: bool,
    pub authenticated: bool,
    pub lqi: u8,
    pub age: u8,
    pub tx_failed: u8,
    pub outgoing_cost: u8,
    pub tx_power: i8,
    pub mac_id: u8,
    pub zed_timeout: u8,
}

/// Bytes of a neighbour record.
pub const NEIGHBOUR_LEN: usize = 23;
/// Records of a neighbour page at most.
pub const NEIGHBOURS_MAX: u8 = 8;

impl Neighbour {
    pub fn decode_page(d: &[u8]) -> R<Page<Self>> {
        page(d, NEIGHBOUR_LEN, |r| {
            Ok(Self {
                index: r.u8()?,
                used: r.u8()? != 0,
                nwk: r.u16()?,
                ieee: r.u64()?,
                relationship: r.u8()?,
                ffd: r.u8()? != 0,
                rx_on: r.u8()? != 0,
                authenticated: r.u8()? != 0,
                lqi: r.u8()?,
                age: r.u8()?,
                tx_failed: r.u8()?,
                outgoing_cost: r.u8()?,
                tx_power: r.i8()?,
                mac_id: r.u8()?,
                zed_timeout: r.u8()?,
            })
        })
    }

    pub fn encode_page(start: u8, total: u8, next: u8, rows: &[Self]) -> Vec<u8> {
        let rows: Vec<Vec<u8>> = rows
            .iter()
            .map(|n| {
                Writer::default()
                    .u8(n.index)
                    .u8(u8::from(n.used))
                    .u16(n.nwk)
                    .u64(n.ieee)
                    .u8(n.relationship)
                    .u8(u8::from(n.ffd))
                    .u8(u8::from(n.rx_on))
                    .u8(u8::from(n.authenticated))
                    .u8(n.lqi)
                    .u8(n.age)
                    .u8(n.tx_failed)
                    .u8(n.outgoing_cost)
                    .u8(n.tx_power as u8)
                    .u8(n.mac_id)
                    .u8(n.zed_timeout)
                    .done()
            })
            .collect();
        encode_page(0, start, total, next, &rows)
    }
}

/// One record of the `0x8D15` route page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteRow {
    pub index: u8,
    pub dst: u16,
    pub next_hop: u16,
    pub status: u8,
    pub expiry: u8,
    pub flags: u8,
    pub tx_failures: u8,
}

/// Bytes of a route record.
pub const ROUTE_LEN: usize = 9;
/// Records of a route page at most.
pub const ROUTES_MAX: u8 = 16;

impl RouteRow {
    pub fn decode_page(d: &[u8]) -> R<Page<Self>> {
        page(d, ROUTE_LEN, |r| {
            Ok(Self {
                index: r.u8()?,
                dst: r.u16()?,
                next_hop: r.u16()?,
                status: r.u8()?,
                expiry: r.u8()?,
                flags: r.u8()?,
                tx_failures: r.u8()?,
            })
        })
    }

    pub fn encode_page(start: u8, total: u8, next: u8, rows: &[Self]) -> Vec<u8> {
        let rows: Vec<Vec<u8>> = rows
            .iter()
            .map(|n| {
                Writer::default()
                    .u8(n.index)
                    .u16(n.dst)
                    .u16(n.next_hop)
                    .u8(n.status)
                    .u8(n.expiry)
                    .u8(n.flags)
                    .u8(n.tx_failures)
                    .done()
            })
            .collect();
        encode_page(0, start, total, next, &rows)
    }
}

/// A page request of the custom diagnostics (`0x0D14`, `0x0D15`).
pub fn page_request(start: u8, max: u8) -> Vec<u8> {
    vec![DIAG_VERSION, start, max, 0]
}

/// `0x0D12` group operations.
pub mod group_op {
    pub const ADD: u8 = 0;
    pub const REMOVE: u8 = 1;
}

/// `0x0D12` request.
pub fn group_request(op: u8, endpoint: u8, group: u16) -> Vec<u8> {
    Writer::default()
        .u8(DIAG_VERSION)
        .u8(op)
        .u8(endpoint)
        .u16(group)
        .done()
}

/// `0x8D12` response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupRsp {
    /// 0 OK, 1 ZPS error.
    pub status: u8,
    pub op: u8,
    pub endpoint: u8,
    pub group: u16,
    pub zps_status: u8,
    pub used: u8,
    pub total: u8,
}

impl GroupRsp {
    pub fn decode(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        if r.u8()? != DIAG_VERSION {
            return Err(Malformed("unknown diagnostic response version"));
        }
        Ok(Self {
            status: r.u8()?,
            op: r.u8()?,
            endpoint: r.u8()?,
            group: r.u16()?,
            zps_status: r.u8()?,
            used: r.u8()?,
            total: r.u8()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        Writer::default()
            .u8(DIAG_VERSION)
            .u8(self.status)
            .u8(self.op)
            .u8(self.endpoint)
            .u16(self.group)
            .u8(self.zps_status)
            .u8(self.used)
            .u8(self.total)
            .done()
    }
}

/// `0x0D16` operations.
pub mod manuf_op {
    pub const GET: u8 = 0;
    pub const SET: u8 = 1;
    pub const RESTORE: u8 = 2;
}

/// `0x0D16` request.
pub fn manuf_request(op: u8, code: u16) -> Vec<u8> {
    Writer::default().u8(DIAG_VERSION).u8(op).u16(code).done()
}

/// `0x8D16` response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManufRsp {
    /// 0 OK, 1 invalid, 2 unsupported operation.
    pub status: u8,
    pub effective: u16,
    pub default: u16,
}

impl ManufRsp {
    pub fn decode(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        if r.u8()? != DIAG_VERSION {
            return Err(Malformed("unknown diagnostic response version"));
        }
        Ok(Self {
            status: r.u8()?,
            effective: r.u16()?,
            default: r.u16()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        Writer::default()
            .u8(DIAG_VERSION)
            .u8(self.status)
            .u16(self.effective)
            .u16(self.default)
            .done()
    }
}

/// `0x0049` permit joining: `target, seconds, TC significance`.
pub fn permit_join_request(target: u16, secs: u8) -> Vec<u8> {
    Writer::default().u16(target).u8(secs).u8(0).done()
}

/// `0x004A` Mgmt_NWK_Update_req: `target, mask, duration, count, manager`.
pub fn mgmt_nwk_update_request(target: u16, mask: u32, duration: u8, count: u8) -> Vec<u8> {
    Writer::default()
        .u16(target)
        .u32(mask)
        .u8(duration)
        .u8(count)
        .u16(0x0000)
        .done()
}

/// A request of the hub ABI that carries only its version and token
/// (`HUB_NET_STATE`).
pub fn hub_request(token: u16) -> Vec<u8> {
    Writer::default().u8(HUB_VERSION).u16(token).done()
}

/// `0x0D30` HUB_INFO request.
pub fn hub_info_request(token: u16) -> Vec<u8> {
    Writer::default()
        .u8(HUB_VERSION)
        .u16(token)
        .u8(HUB_ABI.0)
        .u8(HUB_ABI.1)
        .done()
}

/// `0x0D31` HUB_SET_MODE request.
pub fn set_mode_request(token: u16, flags: u8) -> Vec<u8> {
    Writer::default()
        .u8(HUB_VERSION)
        .u16(token)
        .u8(flags)
        .done()
}

/// `0x0D34` HUB_TABLE_PAGE request.
pub fn table_request(token: u16, table: u8, start: u8) -> Vec<u8> {
    Writer::default()
        .u8(HUB_VERSION)
        .u16(token)
        .u8(table)
        .u8(start)
        .done()
}

/// `0x0D36` HUB_LINK_KEY request.
pub fn link_key_request(token: u16, op: u8, ieee: u64, key: &[u8; 16]) -> Vec<u8> {
    Writer::default()
        .u8(HUB_VERSION)
        .u16(token)
        .u8(op)
        .u64(ieee)
        .bytes(key)
        .done()
}

/// `0x8D36` HUB_LINK_KEY response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkKeyRsp {
    pub token: u16,
    pub status: u8,
    pub zps_status: u8,
    pub ieee: u64,
}

impl LinkKeyRsp {
    pub fn decode(d: &[u8]) -> R<Self> {
        let mut r = Reader::new(d);
        version(&mut r)?;
        Ok(Self {
            token: r.u16()?,
            status: r.u8()?,
            zps_status: r.u8()?,
            ieee: r.u64()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        Writer::default()
            .u8(HUB_VERSION)
            .u16(self.token)
            .u8(self.status)
            .u8(self.zps_status)
            .u64(self.ieee)
            .done()
    }
}

/// The key export's request prefix: `abi, schema, transaction`.
pub fn ocb_request(txn: u32) -> Vec<u8> {
    Writer::default()
        .u8(OCB_ABI.0)
        .u8(OCB_ABI.1)
        .u32(txn)
        .done()
}

/// `0x0D21` UNLOCK: the confirmation of the challenge's `nonce`.
pub fn ocb_unlock_request(txn: u32, nonce: u32) -> Vec<u8> {
    let mut v = ocb_request(txn);
    v.extend_from_slice(&nonce.to_be_bytes());
    v.extend_from_slice(&(nonce ^ txn ^ OCB_CONFIRM_MAGIC).to_be_bytes());
    v
}

/// `0x0D23` LINK_KEY.
pub fn ocb_link_key_request(txn: u32, kind: u8, index: u8) -> Vec<u8> {
    let mut v = ocb_request(txn);
    v.push(kind);
    v.push(index);
    v
}

/// The key export's response prefix: transaction and status.
pub fn ocb_prefix(d: &[u8]) -> R<(u32, u8)> {
    let mut r = Reader::new(d);
    if (r.u8()?, r.u8()?) != OCB_ABI {
        return Err(Malformed("unknown key export version"));
    }
    Ok((r.u32()?, r.u8()?))
}

fn ocb_encode_prefix(txn: u32, status: u8) -> Writer {
    Writer::default()
        .u8(OCB_ABI.0)
        .u8(OCB_ABI.1)
        .u32(txn)
        .u8(status)
}

/// `0x8D20` CHALLENGE.
pub fn ocb_challenge_nonce(d: &[u8]) -> R<u32> {
    let mut r = Reader::new(d);
    r.bytes(7)?;
    Ok(r.u32()?)
}

/// `0x8D20` CHALLENGE response (the simulator).
pub fn ocb_challenge_response(txn: u32, nonce: u32) -> Vec<u8> {
    ocb_encode_prefix(txn, ocb_status::OK)
        .u32(nonce)
        .u8(30)
        .u32(0x1F)
        .done()
}

/// `0x8D21` UNLOCK response (the simulator).
pub fn ocb_unlock_response(txn: u32, status: u8) -> Vec<u8> {
    ocb_encode_prefix(txn, status).u8(30).u32(0x1F).done()
}

/// `0x8D22` SECRET_CORE.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretCore {
    pub txn: u32,
    pub status: u8,
    pub available: u32,
    pub limitations: u32,
    pub nwk_seq: u8,
    pub nwk_key: [u8; 16],
    pub nwk_out: u32,
    pub tc_type: u8,
    pub tc_key: [u8; 16],
    pub tc_out: u32,
    pub tc_in: u32,
}

impl std::fmt::Debug for SecretCore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretCore")
            .field("status", &self.status)
            .field("available", &self.available)
            .field("nwk_seq", &self.nwk_seq)
            .field("nwk_out", &self.nwk_out)
            .finish_non_exhaustive()
    }
}

impl SecretCore {
    pub fn decode(d: &[u8]) -> R<Self> {
        let (txn, status) = ocb_prefix(d)?;
        let mut r = Reader::new(&d[7..]);
        Ok(Self {
            txn,
            status,
            available: r.u32()?,
            limitations: r.u32()?,
            nwk_seq: r.u8()?,
            nwk_key: r.array()?,
            nwk_out: r.u32()?,
            tc_type: r.u8()?,
            tc_key: r.array()?,
            tc_out: r.u32()?,
            tc_in: r.u32()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        ocb_encode_prefix(self.txn, self.status)
            .u32(self.available)
            .u32(self.limitations)
            .u8(self.nwk_seq)
            .bytes(&self.nwk_key)
            .u32(self.nwk_out)
            .u8(self.tc_type)
            .bytes(&self.tc_key)
            .u32(self.tc_out)
            .u32(self.tc_in)
            .done()
    }
}

/// `0x8D23` LINK_KEY.
#[derive(Clone, PartialEq, Eq)]
pub struct OcbLinkKey {
    pub txn: u32,
    pub status: u8,
    pub kind: u8,
    pub index: u8,
    pub eui64: u64,
    pub available: u32,
    pub key_type: u8,
    pub key: [u8; 16],
    pub aps_out: u32,
    pub aps_in: u32,
}

impl std::fmt::Debug for OcbLinkKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OcbLinkKey")
            .field("status", &self.status)
            .field("kind", &self.kind)
            .field("index", &self.index)
            .field("available", &self.available)
            .finish_non_exhaustive()
    }
}

impl OcbLinkKey {
    pub fn decode(d: &[u8]) -> R<Self> {
        let (txn, status) = ocb_prefix(d)?;
        let mut r = Reader::new(&d[7..]);
        Ok(Self {
            txn,
            status,
            kind: r.u8()?,
            index: r.u8()?,
            eui64: r.u64()?,
            available: r.u32()?,
            key_type: r.u8()?,
            key: r.array()?,
            aps_out: r.u32()?,
            aps_in: r.u32()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        ocb_encode_prefix(self.txn, self.status)
            .u8(self.kind)
            .u8(self.index)
            .u64(self.eui64)
            .u32(self.available)
            .u8(self.key_type)
            .bytes(&self.key)
            .u32(self.aps_out)
            .u32(self.aps_in)
            .done()
    }
}

/// `0x8010`: the firmware version (`0x0003_0323` = 3.23 of the hub image's
/// base; stock 3.1e is `0x0003_031E`, 3.21 `0x0003_0321`).
pub fn version_string(v: u32) -> String {
    format!("{:x}.{:02x}", (v >> 8) & 0xFF, v & 0xFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|k| u8::from_str_radix(&s[k..k + 2], 16).unwrap())
            .collect()
    }

    /// Stock `0x8002` frames a JN5169 sent with passthrough off (HIL).
    #[test]
    fn a_stock_data_indication_decodes() {
        let ota = ApsInd::decode_stock(&hex("0001040019010102c78c020000010001007c11001104000402"))
            .unwrap();
        assert_eq!((ota.profile, ota.cluster), (0x0104, 0x0019));
        assert_eq!((ota.src_ep, ota.dst_ep), (1, 1));
        assert_eq!(
            (ota.src_mode, ota.src, ota.dst),
            (addr_mode::NWK, 0xC78C, 0)
        );
        assert_eq!(ota.flags, 0);
        assert_eq!(ota.payload, hex("010001007c11001104000402"));
        let identify = ApsInd::decode_stock(&hex("00010400030100023eb302ffff010001")).unwrap();
        assert_eq!((identify.cluster, identify.dst), (0x0003, 0xFFFF));
        assert_eq!(identify.flags, ind_flag::BROADCAST);
        assert_eq!(identify.payload, hex("010001"));
        assert!(ApsInd::decode_stock(&hex("0001040003")).is_err());
    }

    #[test]
    fn hub_info_is_61_bytes_with_the_documented_offsets() {
        let i = HubInfo {
            token: 0x1234,
            status: 0,
            abi: (1, 0),
            diag_protocol: (1, 2),
            sdk_build: 2395,
            build_id: 0x011C_C53E,
            diag_caps: 0x1D_C60F,
            hub_caps: 0x3FF,
            boot_nonce: 0xA1B2_C3D4,
            reset_reason: 0x10,
            ieee: 0x0011_2233_4455_6677,
            chip: CHIP_JN5169,
            baud: 115_200,
            flow_control: false,
            apdu_size: 100,
            max_payload: 82,
            neighbours: 26,
            children: 20,
            routes: 40,
            address_map: 10,
            mac_table: 36,
            flash_tclk: 70,
            aps_keys: 1,
            groups: 16,
            mode: 3,
            rf_module: 0,
            rf_flags: 0x80,
            tx_max: 10,
            tx_max_ch26: -3,
        };
        let b = i.encode();
        assert_eq!(b.len(), HUB_INFO_LEN);
        assert_eq!(&b[26..30], &[0xA1, 0xB2, 0xC3, 0xD4], "nonce at 26");
        assert_eq!(b[30], 0x10, "reset reason at 30");
        assert_eq!(&b[39..41], &[0x51, 0x69], "chip at 39");
        assert_eq!((b[46], b[47]), (100, 82), "APDU and payload at 46/47");
        assert_eq!((b[56], b[57], b[60]), (3, 0, 0xFD));
        assert_eq!(HubInfo::decode(&b).unwrap(), i);
        assert_eq!(i.max_asdu(), 82);
    }

    #[test]
    fn net_state_is_41_bytes() {
        let s = HubNetState {
            token: 7,
            node_state: node_state::UP,
            ieee: 1,
            pan_id: 0x1A2B,
            ext_pan_id: 0x0102_0304_0506_0708,
            channel: 15,
            nwk_frame_counter: 0x0001_0000,
            mode: 3,
            ..HubNetState::default()
        };
        let b = s.encode();
        assert_eq!(b.len(), 41);
        assert_eq!(&b[29..33], &[0, 1, 0, 0], "counter at 29");
        assert_eq!(b[26], 15, "channel at 26");
        assert_eq!(HubNetState::decode(&b).unwrap(), s);
        assert_eq!(s.ext_pan_id_wire(), [8, 7, 6, 5, 4, 3, 2, 1]);
    }

    #[test]
    fn aps_send_header_is_22_bytes() {
        let a = ApsSend {
            flags: tx_flag::ACK,
            mode: dst_mode::BROADCAST,
            dst: 0xFFFC,
            dst_ep: 1,
            src_ep: 1,
            profile: 0x0104,
            cluster: 6,
            radius: 0,
            security: security::NWK,
            payload: vec![1, 2, 3],
        };
        let b = a.encode(0xBEEF);
        assert_eq!(b.len(), 22 + 3);
        assert_eq!(&b[5..13], &[0, 0, 0, 0, 0, 0, 0xFF, 0xFC]);
        assert_eq!(b[21], 3);
        assert_eq!(ApsSend::decode(&b).unwrap(), (0xBEEF, a));
    }

    #[test]
    fn an_indication_is_33_bytes_before_its_payload() {
        let i = ApsInd {
            flags: ind_flag::BROADCAST,
            status: 0,
            security_status: 0xAF,
            profile: 0,
            cluster: 0x0013,
            src_ep: 0,
            dst_ep: 0,
            src_mode: addr_mode::NWK,
            src: 0x1234,
            dst_mode: addr_mode::NWK,
            dst: 0xFFFD,
            rx_time: 9,
            payload: vec![0x81; 12],
        };
        let b = i.encode();
        assert_eq!(b.len(), 33 + 12);
        assert_eq!(ApsInd::decode(&b).unwrap(), i);
    }

    #[test]
    fn stock_events_decode() {
        // 0x004D of a direct join: nwk, IEEE, capability, rejoin.
        let j = Joined::decode(&[0x12, 0x34, 0, 0x15, 0x8D, 0, 0, 0, 0, 1, 0x8E, 0]).unwrap();
        assert_eq!(
            (j.nwk, j.ieee, j.capability, j.rejoin),
            (0x1234, 0x0015_8D00_0000_0001, 0x8E, Some(0))
        );
        // 0x8702 to a short address: status, eps, mode, address, APS
        // counter, NPDU and APDU use.
        let c = ApsConfirm::decode(&[0xE9, 1, 1, 2, 0x12, 0x34, 0x2A, 1, 1]).unwrap();
        assert_eq!((c.status, c.dst, c.seq), (0xE9, 0x1234, 0x2A));
        // To an IEEE.
        let c = ApsConfirm::decode(&[0, 1, 1, 3, 0, 0, 0, 0, 0, 0, 0, 9, 0x2B]).unwrap();
        assert_eq!((c.dst, c.seq), (9, 0x2B));
        let a = ApsAck::decode(&[0, 0x12, 0x34, 1, 0, 6, 0x2C]).unwrap();
        assert_eq!((a.status, a.dst, a.seq), (0, 0x1234, 0x2C));
        let f = Formed::decode(&[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7, 15]).unwrap();
        assert!(f.up());
        assert_eq!((f.ieee, f.channel), (7, 15));
        assert_eq!(version_string(0x0003_031E), "3.1e");
    }

    #[test]
    fn the_unlock_confirmation_is_the_public_relation() {
        let b = ocb_unlock_request(0x0102_0304, 0xAABB_CCDD);
        assert_eq!(b.len(), 14);
        let c = u32::from_be_bytes(b[10..14].try_into().unwrap());
        assert_eq!(c, 0xAABB_CCDD ^ 0x0102_0304 ^ 0x4F43_4221);
    }

    #[test]
    fn secret_core_and_link_key_lengths() {
        let s = SecretCore {
            txn: 5,
            status: 0,
            available: 0x0F,
            limitations: 0x1F,
            nwk_seq: 1,
            nwk_key: [0x11; 16],
            nwk_out: 99,
            tc_type: 0,
            tc_key: [0x22; 16],
            tc_out: 7,
            tc_in: 0,
        };
        assert_eq!(s.encode().len(), 61);
        assert_eq!(SecretCore::decode(&s.encode()).unwrap(), s);
        assert!(
            !format!("{s:?}").contains("17"),
            "no key in the Debug output"
        );
        let k = OcbLinkKey {
            txn: 5,
            status: 0,
            kind: ocb_kind::FLASH_TCLK,
            index: 3,
            eui64: 1,
            available: ocb_avail::TC_LINK_KEY | ocb_avail::EUI,
            key_type: 0,
            key: [0x33; 16],
            aps_out: 0,
            aps_in: 0,
        };
        assert_eq!(k.encode().len(), 46);
        assert_eq!(OcbLinkKey::decode(&k.encode()).unwrap(), k);
    }

    #[test]
    fn diagnostic_pages_decode() {
        let n = Neighbour {
            index: 2,
            used: true,
            nwk: 0x1234,
            ieee: 5,
            relationship: 1,
            ffd: false,
            rx_on: false,
            authenticated: true,
            lqi: 200,
            age: 1,
            tx_failed: 0,
            outgoing_cost: 1,
            tx_power: 0,
            mac_id: 0,
            zed_timeout: 8,
        };
        let b = Neighbour::encode_page(0, 26, 26, &[n]);
        assert_eq!(b.len(), 7 + NEIGHBOUR_LEN);
        let p = Neighbour::decode_page(&b).unwrap();
        assert_eq!((p.total, p.next, p.rows.as_slice()), (26, 26, &[n][..]));
    }
}
