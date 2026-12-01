//! Typed MT commands: requests the host sends ([`Request`], SREQ or
//! AREQ), their synchronous responses ([`Response`]) and the NCP's
//! asynchronous indications ([`Callback`]). Every type encodes and
//! decodes both ways: the host uses one direction, the simulated NCP the
//! other. Command IDs and field layouts: TI MT documentation, zigpy-znp
//! `commands/*.py`, zigbee-herdsman `znp/definition.ts` (numeric facts
//! only).

use crate::frame::{Frame, FrameType, subsystem as ss};
use crate::types::Status;
use crate::wire::{DecodeError, Reader, Writer};

/// Command IDs (`CMD1`) per subsystem.
pub mod id {
    // SYS
    pub const SYS_RESET_REQ: u8 = 0x00;
    pub const SYS_PING: u8 = 0x01;
    pub const SYS_VERSION: u8 = 0x02;
    pub const SYS_GET_EXT_ADDR: u8 = 0x04;
    pub const SYS_RANDOM: u8 = 0x0C;
    pub const SYS_OSAL_NV_ITEM_INIT: u8 = 0x07;
    pub const SYS_OSAL_NV_DELETE: u8 = 0x12;
    pub const SYS_OSAL_NV_LENGTH: u8 = 0x13;
    pub const SYS_SET_TX_POWER: u8 = 0x14;
    pub const SYS_OSAL_NV_READ_EXT: u8 = 0x1C;
    pub const SYS_OSAL_NV_WRITE_EXT: u8 = 0x1D;
    pub const SYS_NV_CREATE: u8 = 0x30;
    pub const SYS_NV_DELETE: u8 = 0x31;
    pub const SYS_NV_LENGTH: u8 = 0x32;
    pub const SYS_NV_READ: u8 = 0x33;
    pub const SYS_NV_WRITE: u8 = 0x34;
    pub const SYS_RESET_IND: u8 = 0x80;
    // AF
    pub const AF_REGISTER: u8 = 0x00;
    pub const AF_DATA_REQUEST_EXT: u8 = 0x02;
    pub const AF_DATA_CONFIRM: u8 = 0x80;
    pub const AF_INCOMING_MSG: u8 = 0x81;
    pub const AF_INCOMING_MSG_EXT: u8 = 0x82;
    // ZDO
    pub const ZDO_REMOVE_LINK_KEY: u8 = 0x24;
    pub const ZDO_MGMT_LQI_REQ: u8 = 0x31;
    pub const ZDO_MGMT_RTG_REQ: u8 = 0x32;
    pub const ZDO_MGMT_LEAVE_REQ: u8 = 0x34;
    pub const ZDO_MGMT_PERMIT_JOIN_REQ: u8 = 0x36;
    pub const ZDO_MGMT_NWK_UPDATE_REQ: u8 = 0x37;
    pub const ZDO_MSG_CB_REGISTER: u8 = 0x3E;
    pub const ZDO_STARTUP_FROM_APP: u8 = 0x40;
    pub const ZDO_EXT_ROUTE_DISC: u8 = 0x45;
    pub const ZDO_EXT_REMOVE_GROUP: u8 = 0x47;
    pub const ZDO_EXT_REMOVE_ALL_GROUP: u8 = 0x48;
    pub const ZDO_EXT_ADD_GROUP: u8 = 0x4B;
    pub const ZDO_EXT_COUNT_ALL_GROUPS: u8 = 0x4C;
    pub const ZDO_EXT_SEC_APS_REMOVE_REQ: u8 = 0x51;
    pub const ZDO_MGMT_LQI_RSP: u8 = 0xB1;
    pub const ZDO_MGMT_RTG_RSP: u8 = 0xB2;
    pub const ZDO_MGMT_LEAVE_RSP: u8 = 0xB4;
    pub const ZDO_MGMT_PERMIT_JOIN_RSP: u8 = 0xB6;
    pub const ZDO_MGMT_NWK_UPDATE_NOTIFY: u8 = 0xB8;
    pub const ZDO_STATE_CHANGE_IND: u8 = 0xC0;
    pub const ZDO_END_DEVICE_ANNCE_IND: u8 = 0xC1;
    pub const ZDO_SRC_RTG_IND: u8 = 0xC4;
    pub const ZDO_CONCENTRATOR_IND: u8 = 0xC8;
    pub const ZDO_LEAVE_IND: u8 = 0xC9;
    pub const ZDO_TC_DEV_IND: u8 = 0xCA;
    pub const ZDO_PERMIT_JOIN_IND: u8 = 0xCB;
    pub const ZDO_MSG_CB_INCOMING: u8 = 0xFF;
    // UTIL
    pub const UTIL_GET_DEVICE_INFO: u8 = 0x00;
    pub const UTIL_ADDRMGR_EXT_ADDR_LOOKUP: u8 = 0x40;
    pub const UTIL_ADDRMGR_NWK_ADDR_LOOKUP: u8 = 0x41;
    pub const UTIL_ASSOC_COUNT: u8 = 0x48;
    pub const UTIL_ASSOC_FIND_DEVICE: u8 = 0x49;
    pub const UTIL_ASSOC_GET_WITH_ADDRESS: u8 = 0x4A;
    pub const UTIL_ASSOC_REMOVE: u8 = 0x63;
    // APP_CNF
    pub const APP_CNF_BDB_ADD_INSTALLCODE: u8 = 0x04;
    pub const APP_CNF_BDB_START_COMMISSIONING: u8 = 0x05;
    pub const APP_CNF_BDB_SET_JOINUSESINSTALLCODEKEY: u8 = 0x06;
    pub const APP_CNF_BDB_SET_CHANNEL: u8 = 0x08;
    pub const APP_CNF_BDB_COMMISSIONING_NOTIFICATION: u8 = 0x80;
}

/// A request of the host.
#[derive(Clone, PartialEq, Eq)]
pub enum Request {
    /// `SYS_RESET_REQ` (AREQ: no response; the NCP restarts and sends
    /// `SYS_RESET_IND`). `soft`: the stack restarts without a chip reset,
    /// which keeps a USB link.
    ResetReq {
        soft: bool,
    },
    Ping,
    Version,
    GetExtAddr,
    Random,
    SetTxPower {
        dbm: i8,
    },
    OsalNvItemInit {
        id: u16,
        len: u16,
        init: Vec<u8>,
    },
    OsalNvDelete {
        id: u16,
        len: u16,
    },
    OsalNvLength {
        id: u16,
    },
    OsalNvReadExt {
        id: u16,
        offset: u16,
    },
    OsalNvWriteExt {
        id: u16,
        offset: u16,
        data: Vec<u8>,
    },
    NvCreate {
        sys: u8,
        item: u16,
        sub: u16,
        len: u32,
    },
    NvDelete {
        sys: u8,
        item: u16,
        sub: u16,
    },
    NvLength {
        sys: u8,
        item: u16,
        sub: u16,
    },
    NvRead {
        sys: u8,
        item: u16,
        sub: u16,
        offset: u16,
        len: u8,
    },
    NvWrite {
        sys: u8,
        item: u16,
        sub: u16,
        offset: u16,
        data: Vec<u8>,
    },
    AfRegister {
        ep: u8,
        profile: u16,
        device_id: u16,
        version: u8,
        latency: u8,
        in_clusters: Vec<u16>,
        out_clusters: Vec<u16>,
    },
    /// `AF_DATA_REQUEST_EXT`: any address mode, payloads up to the frame.
    AfDataRequestExt {
        mode: u8,
        /// NWK or group in the first two bytes, the IEEE otherwise.
        addr: [u8; 8],
        dst_ep: u8,
        dst_pan: u16,
        src_ep: u8,
        cluster: u16,
        tsn: u8,
        options: u8,
        radius: u8,
        data: Vec<u8>,
    },
    StartupFromApp {
        delay: u16,
    },
    MgmtPermitJoinReq {
        mode: u8,
        dst: u16,
        duration: u8,
        tc_significance: u8,
    },
    MgmtLeaveReq {
        dst: u16,
        ieee: [u8; 8],
        options: u8,
    },
    MgmtNwkUpdateReq {
        dst: u16,
        mode: u8,
        channels: u32,
        duration: u8,
        count: u8,
        manager: u16,
    },
    MgmtLqiReq {
        dst: u16,
        start: u8,
    },
    MgmtRtgReq {
        dst: u16,
        start: u8,
    },
    MsgCallbackRegister {
        cluster: u16,
    },
    ExtRouteDisc {
        dst: u16,
        options: u8,
        radius: u8,
    },
    ExtAddGroup {
        ep: u8,
        group: u16,
        name: Vec<u8>,
    },
    ExtRemoveGroup {
        ep: u8,
        group: u16,
    },
    ExtRemoveAllGroups {
        ep: u8,
    },
    ExtCountAllGroups,
    ExtSecApsRemoveReq {
        nwk: u16,
        ieee: [u8; 8],
        parent: u16,
    },
    RemoveLinkKey {
        ieee: [u8; 8],
    },
    GetDeviceInfo,
    AddrMgrExtAddrLookup {
        ieee: [u8; 8],
    },
    AddrMgrNwkAddrLookup {
        nwk: u16,
    },
    AssocCount {
        start: u8,
        end: u8,
    },
    AssocFindDevice {
        index: u8,
    },
    AssocGetWithAddress {
        ieee: [u8; 8],
        nwk: u16,
    },
    AssocRemove {
        ieee: [u8; 8],
    },
    BdbStartCommissioning {
        mode: u8,
    },
    BdbSetChannel {
        primary: bool,
        channels: u32,
    },
    /// `APP_CNF_BDB_ADD_INSTALLCODE`: the trust center's key of a joining
    /// device. `format` [`install_code_format`]: the install code and its
    /// CRC (Z-Stack takes 16-byte codes only), or the key derived from it.
    BdbAddInstallCode {
        format: u8,
        ieee: [u8; 8],
        code: Vec<u8>,
    },
    /// `APP_CNF_BDB_SET_JOINUSESINSTALLCODEKEY`: the trust center admits
    /// devices with an install code only (`bdbJoinUsesInstallCodeKey`, not
    /// kept over a reset).
    BdbSetJoinUsesInstallCodeKey {
        on: bool,
    },
}

/// `APP_CNF_BDB_ADD_INSTALLCODE` formats.
pub mod install_code_format {
    /// The install code and its CRC.
    pub const CODE_AND_CRC: u8 = 0x01;
    /// The link key derived from the install code.
    pub const KEY: u8 = 0x02;
}

impl std::fmt::Debug for Request {
    // NV writes and data requests may carry keys: only the command shows.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (s, i) = self.ids();
        write!(f, "Request({s:02X}:{i:02X})")
    }
}

impl Request {
    /// `(subsystem, command ID)`.
    pub fn ids(&self) -> (u8, u8) {
        use Request::*;
        use id::*;
        match self {
            ResetReq { .. } => (ss::SYS, SYS_RESET_REQ),
            Ping => (ss::SYS, SYS_PING),
            Version => (ss::SYS, SYS_VERSION),
            GetExtAddr => (ss::SYS, SYS_GET_EXT_ADDR),
            Random => (ss::SYS, SYS_RANDOM),
            SetTxPower { .. } => (ss::SYS, SYS_SET_TX_POWER),
            OsalNvItemInit { .. } => (ss::SYS, SYS_OSAL_NV_ITEM_INIT),
            OsalNvDelete { .. } => (ss::SYS, SYS_OSAL_NV_DELETE),
            OsalNvLength { .. } => (ss::SYS, SYS_OSAL_NV_LENGTH),
            OsalNvReadExt { .. } => (ss::SYS, SYS_OSAL_NV_READ_EXT),
            OsalNvWriteExt { .. } => (ss::SYS, SYS_OSAL_NV_WRITE_EXT),
            NvCreate { .. } => (ss::SYS, SYS_NV_CREATE),
            NvDelete { .. } => (ss::SYS, SYS_NV_DELETE),
            NvLength { .. } => (ss::SYS, SYS_NV_LENGTH),
            NvRead { .. } => (ss::SYS, SYS_NV_READ),
            NvWrite { .. } => (ss::SYS, SYS_NV_WRITE),
            AfRegister { .. } => (ss::AF, AF_REGISTER),
            AfDataRequestExt { .. } => (ss::AF, AF_DATA_REQUEST_EXT),
            StartupFromApp { .. } => (ss::ZDO, ZDO_STARTUP_FROM_APP),
            MgmtPermitJoinReq { .. } => (ss::ZDO, ZDO_MGMT_PERMIT_JOIN_REQ),
            MgmtLeaveReq { .. } => (ss::ZDO, ZDO_MGMT_LEAVE_REQ),
            MgmtNwkUpdateReq { .. } => (ss::ZDO, ZDO_MGMT_NWK_UPDATE_REQ),
            MgmtLqiReq { .. } => (ss::ZDO, ZDO_MGMT_LQI_REQ),
            MgmtRtgReq { .. } => (ss::ZDO, ZDO_MGMT_RTG_REQ),
            MsgCallbackRegister { .. } => (ss::ZDO, ZDO_MSG_CB_REGISTER),
            ExtRouteDisc { .. } => (ss::ZDO, ZDO_EXT_ROUTE_DISC),
            ExtAddGroup { .. } => (ss::ZDO, ZDO_EXT_ADD_GROUP),
            ExtRemoveGroup { .. } => (ss::ZDO, ZDO_EXT_REMOVE_GROUP),
            ExtRemoveAllGroups { .. } => (ss::ZDO, ZDO_EXT_REMOVE_ALL_GROUP),
            ExtCountAllGroups => (ss::ZDO, ZDO_EXT_COUNT_ALL_GROUPS),
            ExtSecApsRemoveReq { .. } => (ss::ZDO, ZDO_EXT_SEC_APS_REMOVE_REQ),
            RemoveLinkKey { .. } => (ss::ZDO, ZDO_REMOVE_LINK_KEY),
            GetDeviceInfo => (ss::UTIL, UTIL_GET_DEVICE_INFO),
            AddrMgrExtAddrLookup { .. } => (ss::UTIL, UTIL_ADDRMGR_EXT_ADDR_LOOKUP),
            AddrMgrNwkAddrLookup { .. } => (ss::UTIL, UTIL_ADDRMGR_NWK_ADDR_LOOKUP),
            AssocCount { .. } => (ss::UTIL, UTIL_ASSOC_COUNT),
            AssocFindDevice { .. } => (ss::UTIL, UTIL_ASSOC_FIND_DEVICE),
            AssocGetWithAddress { .. } => (ss::UTIL, UTIL_ASSOC_GET_WITH_ADDRESS),
            AssocRemove { .. } => (ss::UTIL, UTIL_ASSOC_REMOVE),
            BdbStartCommissioning { .. } => (ss::APP_CNF, APP_CNF_BDB_START_COMMISSIONING),
            BdbSetChannel { .. } => (ss::APP_CNF, APP_CNF_BDB_SET_CHANNEL),
            BdbAddInstallCode { .. } => (ss::APP_CNF, APP_CNF_BDB_ADD_INSTALLCODE),
            BdbSetJoinUsesInstallCodeKey { .. } => {
                (ss::APP_CNF, APP_CNF_BDB_SET_JOINUSESINSTALLCODEKEY)
            }
        }
    }

    /// SREQ, except `SYS_RESET_REQ` (AREQ).
    pub fn frame_type(&self) -> FrameType {
        match self {
            Request::ResetReq { .. } => FrameType::Areq,
            _ => FrameType::Sreq,
        }
    }

    /// The frame on the line.
    pub fn frame(&self) -> Frame {
        use Request::*;
        let mut w = Writer::new();
        match self {
            ResetReq { soft } => w.u8(u8::from(*soft)),
            Ping | Version | GetExtAddr | Random | ExtCountAllGroups | GetDeviceInfo => {}
            SetTxPower { dbm } => w.i8(*dbm),
            OsalNvItemInit { id, len, init } => {
                w.u16(*id);
                w.u16(*len);
                w.short_bytes(init);
            }
            OsalNvDelete { id, len } => {
                w.u16(*id);
                w.u16(*len);
            }
            OsalNvLength { id } => w.u16(*id),
            OsalNvReadExt { id, offset } => {
                w.u16(*id);
                w.u16(*offset);
            }
            OsalNvWriteExt { id, offset, data } => {
                w.u16(*id);
                w.u16(*offset);
                w.long_bytes(data);
            }
            NvCreate {
                sys,
                item,
                sub,
                len,
            } => {
                nv_key(&mut w, *sys, *item, *sub);
                w.u32(*len);
            }
            NvDelete { sys, item, sub } | NvLength { sys, item, sub } => {
                nv_key(&mut w, *sys, *item, *sub)
            }
            NvRead {
                sys,
                item,
                sub,
                offset,
                len,
            } => {
                nv_key(&mut w, *sys, *item, *sub);
                w.u16(*offset);
                w.u8(*len);
            }
            NvWrite {
                sys,
                item,
                sub,
                offset,
                data,
            } => {
                nv_key(&mut w, *sys, *item, *sub);
                w.u16(*offset);
                w.short_bytes(data);
            }
            AfRegister {
                ep,
                profile,
                device_id,
                version,
                latency,
                in_clusters,
                out_clusters,
            } => {
                w.u8(*ep);
                w.u16(*profile);
                w.u16(*device_id);
                w.u8(*version);
                w.u8(*latency);
                w.u16_list(in_clusters);
                w.u16_list(out_clusters);
            }
            AfDataRequestExt {
                mode,
                addr,
                dst_ep,
                dst_pan,
                src_ep,
                cluster,
                tsn,
                options,
                radius,
                data,
            } => {
                w.u8(*mode);
                w.bytes(addr);
                w.u8(*dst_ep);
                w.u16(*dst_pan);
                w.u8(*src_ep);
                w.u16(*cluster);
                w.u8(*tsn);
                w.u8(*options);
                w.u8(*radius);
                w.long_bytes(data);
            }
            StartupFromApp { delay } => w.u16(*delay),
            MgmtPermitJoinReq {
                mode,
                dst,
                duration,
                tc_significance,
            } => {
                w.u8(*mode);
                w.u16(*dst);
                w.u8(*duration);
                w.u8(*tc_significance);
            }
            MgmtLeaveReq { dst, ieee, options } => {
                w.u16(*dst);
                w.bytes(ieee);
                w.u8(*options);
            }
            MgmtNwkUpdateReq {
                dst,
                mode,
                channels,
                duration,
                count,
                manager,
            } => {
                w.u16(*dst);
                w.u8(*mode);
                w.u32(*channels);
                w.u8(*duration);
                w.u8(*count);
                w.u16(*manager);
            }
            MgmtLqiReq { dst, start } | MgmtRtgReq { dst, start } => {
                w.u16(*dst);
                w.u8(*start);
            }
            MsgCallbackRegister { cluster } => w.u16(*cluster),
            ExtRouteDisc {
                dst,
                options,
                radius,
            } => {
                w.u16(*dst);
                w.u8(*options);
                w.u8(*radius);
            }
            ExtAddGroup { ep, group, name } => {
                w.u8(*ep);
                w.u16(*group);
                w.short_bytes(name);
            }
            ExtRemoveGroup { ep, group } => {
                w.u8(*ep);
                w.u16(*group);
            }
            ExtRemoveAllGroups { ep } => w.u8(*ep),
            ExtSecApsRemoveReq { nwk, ieee, parent } => {
                w.u16(*nwk);
                w.bytes(ieee);
                w.u16(*parent);
            }
            RemoveLinkKey { ieee } | AddrMgrExtAddrLookup { ieee } | AssocRemove { ieee } => {
                w.bytes(ieee)
            }
            AddrMgrNwkAddrLookup { nwk } => w.u16(*nwk),
            AssocCount { start, end } => {
                w.u8(*start);
                w.u8(*end);
            }
            AssocFindDevice { index } => w.u8(*index),
            AssocGetWithAddress { ieee, nwk } => {
                w.bytes(ieee);
                w.u16(*nwk);
            }
            BdbStartCommissioning { mode } => w.u8(*mode),
            BdbSetChannel { primary, channels } => {
                w.bool(*primary);
                w.u32(*channels);
            }
            BdbAddInstallCode { format, ieee, code } => {
                w.u8(*format);
                w.bytes(ieee);
                w.bytes(code);
            }
            BdbSetJoinUsesInstallCodeKey { on } => w.bool(*on),
        }
        let (s, i) = self.ids();
        Frame::new(self.frame_type(), s, i, w.into_inner())
    }

    /// The request in a frame from the host (simulator); `Ok(None)` for a
    /// command this crate does not know.
    pub fn decode(f: &Frame) -> Result<Option<Request>, DecodeError> {
        use Request::*;
        use id::*;
        let mut r = Reader::new(&f.data);
        let ieee = |r: &mut Reader<'_>| r.array::<8>();
        Ok(Some(match (f.subsystem, f.id) {
            (ss::SYS, SYS_RESET_REQ) => ResetReq { soft: r.u8()? != 0 },
            (ss::SYS, SYS_PING) => Ping,
            (ss::SYS, SYS_VERSION) => Version,
            (ss::SYS, SYS_GET_EXT_ADDR) => GetExtAddr,
            (ss::SYS, SYS_RANDOM) => Random,
            (ss::SYS, SYS_SET_TX_POWER) => SetTxPower { dbm: r.i8()? },
            (ss::SYS, SYS_OSAL_NV_ITEM_INIT) => OsalNvItemInit {
                id: r.u16()?,
                len: r.u16()?,
                init: r.short_bytes()?,
            },
            (ss::SYS, SYS_OSAL_NV_DELETE) => OsalNvDelete {
                id: r.u16()?,
                len: r.u16()?,
            },
            (ss::SYS, SYS_OSAL_NV_LENGTH) => OsalNvLength { id: r.u16()? },
            (ss::SYS, SYS_OSAL_NV_READ_EXT) => OsalNvReadExt {
                id: r.u16()?,
                offset: r.u16()?,
            },
            (ss::SYS, SYS_OSAL_NV_WRITE_EXT) => OsalNvWriteExt {
                id: r.u16()?,
                offset: r.u16()?,
                data: r.long_bytes()?,
            },
            (ss::SYS, SYS_NV_CREATE) => NvCreate {
                sys: r.u8()?,
                item: r.u16()?,
                sub: r.u16()?,
                len: r.u32()?,
            },
            (ss::SYS, SYS_NV_DELETE) => NvDelete {
                sys: r.u8()?,
                item: r.u16()?,
                sub: r.u16()?,
            },
            (ss::SYS, SYS_NV_LENGTH) => NvLength {
                sys: r.u8()?,
                item: r.u16()?,
                sub: r.u16()?,
            },
            (ss::SYS, SYS_NV_READ) => NvRead {
                sys: r.u8()?,
                item: r.u16()?,
                sub: r.u16()?,
                offset: r.u16()?,
                len: r.u8()?,
            },
            (ss::SYS, SYS_NV_WRITE) => NvWrite {
                sys: r.u8()?,
                item: r.u16()?,
                sub: r.u16()?,
                offset: r.u16()?,
                data: r.short_bytes()?,
            },
            (ss::AF, AF_REGISTER) => AfRegister {
                ep: r.u8()?,
                profile: r.u16()?,
                device_id: r.u16()?,
                version: r.u8()?,
                latency: r.u8()?,
                in_clusters: r.u16_list()?,
                out_clusters: r.u16_list()?,
            },
            (ss::AF, AF_DATA_REQUEST_EXT) => AfDataRequestExt {
                mode: r.u8()?,
                addr: r.array()?,
                dst_ep: r.u8()?,
                dst_pan: r.u16()?,
                src_ep: r.u8()?,
                cluster: r.u16()?,
                tsn: r.u8()?,
                options: r.u8()?,
                radius: r.u8()?,
                data: r.long_bytes()?,
            },
            (ss::ZDO, ZDO_STARTUP_FROM_APP) => StartupFromApp { delay: r.u16()? },
            (ss::ZDO, ZDO_MGMT_PERMIT_JOIN_REQ) => MgmtPermitJoinReq {
                mode: r.u8()?,
                dst: r.u16()?,
                duration: r.u8()?,
                tc_significance: r.u8()?,
            },
            (ss::ZDO, ZDO_MGMT_LEAVE_REQ) => MgmtLeaveReq {
                dst: r.u16()?,
                ieee: ieee(&mut r)?,
                options: r.u8()?,
            },
            (ss::ZDO, ZDO_MGMT_NWK_UPDATE_REQ) => MgmtNwkUpdateReq {
                dst: r.u16()?,
                mode: r.u8()?,
                channels: r.u32()?,
                duration: r.u8()?,
                count: r.u8()?,
                manager: r.u16()?,
            },
            (ss::ZDO, ZDO_MGMT_LQI_REQ) => MgmtLqiReq {
                dst: r.u16()?,
                start: r.u8()?,
            },
            (ss::ZDO, ZDO_MGMT_RTG_REQ) => MgmtRtgReq {
                dst: r.u16()?,
                start: r.u8()?,
            },
            (ss::ZDO, ZDO_MSG_CB_REGISTER) => MsgCallbackRegister { cluster: r.u16()? },
            (ss::ZDO, ZDO_EXT_ROUTE_DISC) => ExtRouteDisc {
                dst: r.u16()?,
                options: r.u8()?,
                radius: r.u8()?,
            },
            (ss::ZDO, ZDO_EXT_ADD_GROUP) => ExtAddGroup {
                ep: r.u8()?,
                group: r.u16()?,
                name: r.short_bytes()?,
            },
            (ss::ZDO, ZDO_EXT_REMOVE_GROUP) => ExtRemoveGroup {
                ep: r.u8()?,
                group: r.u16()?,
            },
            (ss::ZDO, ZDO_EXT_REMOVE_ALL_GROUP) => ExtRemoveAllGroups { ep: r.u8()? },
            (ss::ZDO, ZDO_EXT_COUNT_ALL_GROUPS) => ExtCountAllGroups,
            (ss::ZDO, ZDO_EXT_SEC_APS_REMOVE_REQ) => ExtSecApsRemoveReq {
                nwk: r.u16()?,
                ieee: ieee(&mut r)?,
                parent: r.u16()?,
            },
            (ss::ZDO, ZDO_REMOVE_LINK_KEY) => RemoveLinkKey {
                ieee: ieee(&mut r)?,
            },
            (ss::UTIL, UTIL_GET_DEVICE_INFO) => GetDeviceInfo,
            (ss::UTIL, UTIL_ADDRMGR_EXT_ADDR_LOOKUP) => AddrMgrExtAddrLookup {
                ieee: ieee(&mut r)?,
            },
            (ss::UTIL, UTIL_ADDRMGR_NWK_ADDR_LOOKUP) => AddrMgrNwkAddrLookup { nwk: r.u16()? },
            (ss::UTIL, UTIL_ASSOC_COUNT) => AssocCount {
                start: r.u8()?,
                end: r.u8()?,
            },
            (ss::UTIL, UTIL_ASSOC_FIND_DEVICE) => AssocFindDevice { index: r.u8()? },
            (ss::UTIL, UTIL_ASSOC_GET_WITH_ADDRESS) => AssocGetWithAddress {
                ieee: ieee(&mut r)?,
                nwk: r.u16()?,
            },
            (ss::UTIL, UTIL_ASSOC_REMOVE) => AssocRemove {
                ieee: ieee(&mut r)?,
            },
            (ss::APP_CNF, APP_CNF_BDB_START_COMMISSIONING) => {
                BdbStartCommissioning { mode: r.u8()? }
            }
            (ss::APP_CNF, APP_CNF_BDB_SET_CHANNEL) => BdbSetChannel {
                primary: r.bool()?,
                channels: r.u32()?,
            },
            (ss::APP_CNF, APP_CNF_BDB_ADD_INSTALLCODE) => BdbAddInstallCode {
                format: r.u8()?,
                ieee: ieee(&mut r)?,
                code: r.rest(),
            },
            (ss::APP_CNF, APP_CNF_BDB_SET_JOINUSESINSTALLCODEKEY) => {
                BdbSetJoinUsesInstallCodeKey { on: r.bool()? }
            }
            _ => return Ok(None),
        }))
    }
}

fn nv_key(w: &mut Writer, sys: u8, item: u16, sub: u16) {
    w.u8(sys);
    w.u16(item);
    w.u16(sub);
}

/// `SYS_VERSION`'s answer. Z-Stack 3.x.0 adds the build (`CodeRevision`,
/// Koenkk's builds: the date, e.g. 20240710) and the bootloader fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    pub transport: u8,
    /// [`crate::types::product`].
    pub product: u8,
    pub major: u8,
    pub minor: u8,
    pub maint: u8,
    pub code_revision: Option<u32>,
}

impl Version {
    /// The product's name ([`crate::types::product`]).
    pub fn product_name(&self) -> String {
        use crate::types::product;
        match self.product {
            product::ZSTACK_12 => "Z-Stack Home 1.2".into(),
            product::ZSTACK_3X0 => "Z-Stack 3.x.0".into(),
            product::ZSTACK_30X => "Z-Stack 3.0.x".into(),
            p => format!("Z-Stack (product {p})"),
        }
    }

    /// One line: product, build, MT version and transport, e.g.
    /// `Z-Stack 3.x.0 20250321 (MT 2.7.1, transport 2)`.
    pub fn describe(&self) -> String {
        let build = self
            .code_revision
            .map_or(String::new(), |b| format!(" {b}"));
        format!(
            "{}{build} (MT {}.{}.{}, transport {})",
            self.product_name(),
            self.major,
            self.minor,
            self.maint,
            self.transport
        )
    }
}

/// `UTIL_GET_DEVICE_INFO`'s answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub status: Status,
    pub ieee: [u8; 8],
    pub nwk: u16,
    pub device_type: u8,
    /// [`crate::types::dev_state`].
    pub state: u8,
    pub associated: Vec<u16>,
}

/// A synchronous response.
#[derive(Clone, PartialEq, Eq)]
pub enum Response {
    /// Most SREQs answer with a status only.
    Status {
        subsystem: u8,
        id: u8,
        status: Status,
    },
    Ping {
        capabilities: u16,
    },
    Version(Version),
    ExtAddr {
        ieee: [u8; 8],
    },
    Random {
        value: u16,
    },
    /// `SYS_SET_TX_POWER`: a status in Z-Stack 3.x.0 (the power before).
    TxPower {
        value: i8,
    },
    OsalNvLength {
        len: u16,
    },
    OsalNvRead {
        status: Status,
        data: Vec<u8>,
    },
    NvLength {
        len: u32,
    },
    NvRead {
        status: Status,
        data: Vec<u8>,
    },
    Startup {
        state: u8,
    },
    CountAllGroups {
        count: u8,
    },
    DeviceInfo(DeviceInfo),
    /// `UTIL_ADDRMGR_EXT_ADDR_LOOKUP`: 0xFFFE when unknown.
    NwkAddr {
        nwk: u16,
    },
    /// `UTIL_ADDRMGR_NWK_ADDR_LOOKUP`.
    IeeeAddr {
        ieee: [u8; 8],
    },
    AssocCount {
        count: u16,
    },
    /// `UTIL_ASSOC_FIND_DEVICE`, `UTIL_ASSOC_GET_WITH_ADDRESS`: the raw
    /// `associated_devices_t`.
    AssocDevice {
        data: Vec<u8>,
    },
    /// The NCP did not recognize the request (`RPC_ERROR` SRSP).
    RpcError {
        code: u8,
        req_subsystem: u8,
        req_id: u8,
    },
}

impl std::fmt::Debug for Response {
    // NV reads may carry keys.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Response::OsalNvRead { status, data } | Response::NvRead { status, data } => {
                write!(f, "NvRead({status:?}, {} bytes)", data.len())
            }
            Response::Status {
                subsystem,
                id,
                status,
            } => write!(f, "Status({subsystem:02X}:{id:02X} {status:?})"),
            Response::Ping { capabilities } => write!(f, "Ping(0x{capabilities:04X})"),
            Response::Version(v) => write!(f, "{v:?}"),
            Response::ExtAddr { ieee } => write!(f, "ExtAddr({ieee:02X?})"),
            Response::Random { value } => write!(f, "Random({value})"),
            Response::TxPower { value } => write!(f, "TxPower({value})"),
            Response::OsalNvLength { len } => write!(f, "OsalNvLength({len})"),
            Response::NvLength { len } => write!(f, "NvLength({len})"),
            Response::Startup { state } => write!(f, "Startup({state})"),
            Response::CountAllGroups { count } => write!(f, "CountAllGroups({count})"),
            Response::DeviceInfo(d) => write!(f, "{d:?}"),
            Response::NwkAddr { nwk } => write!(f, "NwkAddr(0x{nwk:04X})"),
            Response::IeeeAddr { ieee } => write!(f, "IeeeAddr({ieee:02X?})"),
            Response::AssocCount { count } => write!(f, "AssocCount({count})"),
            Response::AssocDevice { data } => write!(f, "AssocDevice({} bytes)", data.len()),
            Response::RpcError {
                code,
                req_subsystem,
                req_id,
            } => write!(f, "RpcError({code} for {req_subsystem:02X}:{req_id:02X})"),
        }
    }
}

impl Response {
    /// The status, for responses that carry one.
    pub fn status(&self) -> Option<Status> {
        match self {
            Response::Status { status, .. }
            | Response::OsalNvRead { status, .. }
            | Response::NvRead { status, .. } => Some(*status),
            Response::DeviceInfo(d) => Some(d.status),
            _ => None,
        }
    }

    /// Decodes the SRSP `f` (of the request `(f.subsystem, f.id)`).
    pub fn decode(f: &Frame) -> Result<Response, DecodeError> {
        use id::*;
        let mut r = Reader::new(&f.data);
        Ok(match (f.subsystem, f.id) {
            (ss::RPC_ERROR, _) => {
                let code = r.u8()?;
                let cmd0 = r.u8()?;
                Response::RpcError {
                    code,
                    req_subsystem: cmd0 & 0x1F,
                    req_id: r.u8()?,
                }
            }
            (ss::SYS, SYS_PING) => Response::Ping {
                capabilities: r.u16()?,
            },
            (ss::SYS, SYS_VERSION) => {
                let transport = r.u8()?;
                let product = r.u8()?;
                let major = r.u8()?;
                let minor = r.u8()?;
                let maint = r.u8()?;
                let code_revision = if r.remaining() >= 4 {
                    Some(r.u32()?)
                } else {
                    None
                };
                Response::Version(Version {
                    transport,
                    product,
                    major,
                    minor,
                    maint,
                    code_revision,
                })
            }
            (ss::SYS, SYS_GET_EXT_ADDR) => Response::ExtAddr { ieee: r.array()? },
            (ss::SYS, SYS_RANDOM) => Response::Random { value: r.u16()? },
            (ss::SYS, SYS_SET_TX_POWER) => Response::TxPower { value: r.i8()? },
            (ss::SYS, SYS_OSAL_NV_LENGTH) => Response::OsalNvLength { len: r.u16()? },
            (ss::SYS, SYS_OSAL_NV_READ_EXT) => Response::OsalNvRead {
                status: Status(r.u8()?),
                data: r.short_bytes()?,
            },
            (ss::SYS, SYS_NV_LENGTH) => Response::NvLength { len: r.u32()? },
            (ss::SYS, SYS_NV_READ) => Response::NvRead {
                status: Status(r.u8()?),
                data: r.short_bytes()?,
            },
            (ss::ZDO, ZDO_STARTUP_FROM_APP) => Response::Startup { state: r.u8()? },
            (ss::ZDO, ZDO_EXT_COUNT_ALL_GROUPS) => Response::CountAllGroups { count: r.u8()? },
            (ss::UTIL, UTIL_GET_DEVICE_INFO) => Response::DeviceInfo(DeviceInfo {
                status: Status(r.u8()?),
                ieee: r.array()?,
                nwk: r.u16()?,
                device_type: r.u8()?,
                state: r.u8()?,
                associated: r.u16_list()?,
            }),
            (ss::UTIL, UTIL_ADDRMGR_EXT_ADDR_LOOKUP) => Response::NwkAddr { nwk: r.u16()? },
            (ss::UTIL, UTIL_ADDRMGR_NWK_ADDR_LOOKUP) => Response::IeeeAddr { ieee: r.array()? },
            (ss::UTIL, UTIL_ASSOC_COUNT) => Response::AssocCount { count: r.u16()? },
            (ss::UTIL, UTIL_ASSOC_FIND_DEVICE) | (ss::UTIL, UTIL_ASSOC_GET_WITH_ADDRESS) => {
                Response::AssocDevice { data: r.rest() }
            }
            (subsystem, id) => Response::Status {
                subsystem,
                id,
                status: Status(r.u8()?),
            },
        })
    }

    /// The SRSP answering request `(subsystem, id)` (simulator).
    pub fn frame(&self, subsystem: u8, id: u8) -> Frame {
        let mut w = Writer::new();
        let (subsystem, id) = match self {
            Response::RpcError {
                code,
                req_subsystem,
                req_id,
            } => {
                w.u8(*code);
                w.u8(0x20 | req_subsystem);
                w.u8(*req_id);
                (ss::RPC_ERROR, 0)
            }
            _ => (subsystem, id),
        };
        match self {
            Response::RpcError { .. } => {}
            Response::Status { status, .. } => w.u8(status.0),
            Response::Ping { capabilities } => w.u16(*capabilities),
            Response::Version(v) => {
                w.u8(v.transport);
                w.u8(v.product);
                w.u8(v.major);
                w.u8(v.minor);
                w.u8(v.maint);
                if let Some(c) = v.code_revision {
                    w.u32(c);
                    w.u8(0);
                    w.u32(0);
                }
            }
            Response::ExtAddr { ieee } | Response::IeeeAddr { ieee } => w.bytes(ieee),
            Response::Random { value } => w.u16(*value),
            Response::TxPower { value } => w.i8(*value),
            Response::OsalNvLength { len } => w.u16(*len),
            Response::OsalNvRead { status, data } | Response::NvRead { status, data } => {
                w.u8(status.0);
                w.short_bytes(data);
            }
            Response::NvLength { len } => w.u32(*len),
            Response::Startup { state } => w.u8(*state),
            Response::CountAllGroups { count } => w.u8(*count),
            Response::DeviceInfo(d) => {
                w.u8(d.status.0);
                w.bytes(&d.ieee);
                w.u16(d.nwk);
                w.u8(d.device_type);
                w.u8(d.state);
                w.u16_list(&d.associated);
            }
            Response::NwkAddr { nwk } => w.u16(*nwk),
            Response::AssocCount { count } => w.u16(*count),
            Response::AssocDevice { data } => w.bytes(data),
        }
        Frame::new(FrameType::Srsp, subsystem, id, w.into_inner())
    }
}

/// `AF_INCOMING_MSG` and `AF_INCOMING_MSG_EXT`, normalized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    /// Group the frame was sent to (0: none).
    pub group: u16,
    pub cluster: u16,
    /// APS source (`MSG_EXT`: the NWK address of its address mode).
    pub src: u16,
    /// `MSG_EXT` with an IEEE source address.
    pub src_ieee: Option<[u8; 8]>,
    pub src_ep: u8,
    pub dst_ep: u8,
    pub was_broadcast: bool,
    pub lqi: u8,
    pub security_use: bool,
    pub timestamp: u32,
    pub tsn: u8,
    pub data: Vec<u8>,
    /// Last hop.
    pub mac_src: u16,
    pub radius: u8,
    /// `AF_INCOMING_MSG_EXT`.
    pub ext: bool,
}

/// An asynchronous indication of the NCP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Callback {
    ResetInd {
        reason: u8,
        transport: u8,
        product: u8,
        major: u8,
        minor: u8,
        maint: u8,
    },
    DataConfirm {
        status: Status,
        ep: u8,
        tsn: u8,
    },
    Incoming(Box<Incoming>),
    StateChange {
        state: u8,
    },
    EndDeviceAnnce {
        src: u16,
        nwk: u16,
        ieee: [u8; 8],
        capabilities: u8,
    },
    SrcRtg {
        dst: u16,
        relays: Vec<u16>,
    },
    Concentrator {
        nwk: u16,
        ieee: [u8; 8],
        cost: u8,
    },
    Leave {
        nwk: u16,
        ieee: [u8; 8],
        request: bool,
        remove: bool,
        rejoin: bool,
    },
    TcDevice {
        nwk: u16,
        ieee: [u8; 8],
        parent: u16,
    },
    PermitJoin {
        duration: u8,
    },
    /// A ZDO response MT forwards in its own format: `SrcAddr`, then the
    /// ZDO payload without its sequence number (`ZDO_MGMT_*_RSP`,
    /// `ZDO_MGMT_NWK_UPDATE_NOTIFY`).
    ZdoRsp {
        id: u8,
        src: u16,
        payload: Vec<u8>,
    },
    /// `ZDO_MSG_CB_INCOMING`: a ZDO frame the host registered for (all,
    /// with cluster 0xFFFF), `data` after its sequence number.
    ZdoMsg {
        src: u16,
        was_broadcast: bool,
        cluster: u16,
        security_use: bool,
        tsn: u8,
        mac_dst: u16,
        data: Vec<u8>,
    },
    BdbCommissioning {
        status: u8,
        mode: u8,
        remaining: u8,
    },
    /// Any other AREQ.
    Unknown {
        subsystem: u8,
        id: u8,
        data: Vec<u8>,
    },
}

impl Callback {
    /// Decodes AREQ `f`. Bytes after the known fields are ignored.
    pub fn decode(f: &Frame) -> Result<Callback, DecodeError> {
        use id::*;
        let mut r = Reader::new(&f.data);
        Ok(match (f.subsystem, f.id) {
            (ss::SYS, SYS_RESET_IND) => Callback::ResetInd {
                reason: r.u8()?,
                transport: r.u8()?,
                product: r.u8()?,
                major: r.u8()?,
                minor: r.u8()?,
                maint: r.u8()?,
            },
            (ss::AF, AF_DATA_CONFIRM) => Callback::DataConfirm {
                status: Status(r.u8()?),
                ep: r.u8()?,
                tsn: r.u8()?,
            },
            (ss::AF, AF_INCOMING_MSG) => Callback::Incoming(Box::new(Incoming {
                group: r.u16()?,
                cluster: r.u16()?,
                src: r.u16()?,
                src_ieee: None,
                src_ep: r.u8()?,
                dst_ep: r.u8()?,
                was_broadcast: r.bool()?,
                lqi: r.u8()?,
                security_use: r.bool()?,
                timestamp: r.u32()?,
                tsn: r.u8()?,
                data: r.short_bytes()?,
                mac_src: r.u16()?,
                radius: r.u8()?,
                ext: false,
            })),
            (ss::AF, AF_INCOMING_MSG_EXT) => {
                let group = r.u16()?;
                let cluster = r.u16()?;
                let mode = r.u8()?;
                let addr: [u8; 8] = r.array()?;
                let (src, src_ieee) = if mode == crate::types::addr_mode::IEEE {
                    (0xFFFE, Some(addr))
                } else {
                    (u16::from_le_bytes([addr[0], addr[1]]), None)
                };
                let src_ep = r.u8()?;
                let _src_pan = r.u16()?;
                Callback::Incoming(Box::new(Incoming {
                    group,
                    cluster,
                    src,
                    src_ieee,
                    src_ep,
                    dst_ep: r.u8()?,
                    was_broadcast: r.bool()?,
                    lqi: r.u8()?,
                    security_use: r.bool()?,
                    timestamp: r.u32()?,
                    tsn: r.u8()?,
                    data: r.long_bytes()?,
                    mac_src: r.u16()?,
                    radius: r.u8()?,
                    ext: true,
                }))
            }
            (ss::ZDO, ZDO_STATE_CHANGE_IND) => Callback::StateChange { state: r.u8()? },
            (ss::ZDO, ZDO_END_DEVICE_ANNCE_IND) => Callback::EndDeviceAnnce {
                src: r.u16()?,
                nwk: r.u16()?,
                ieee: r.array()?,
                capabilities: r.u8()?,
            },
            (ss::ZDO, ZDO_SRC_RTG_IND) => Callback::SrcRtg {
                dst: r.u16()?,
                relays: r.u16_list()?,
            },
            (ss::ZDO, ZDO_CONCENTRATOR_IND) => Callback::Concentrator {
                nwk: r.u16()?,
                ieee: r.array()?,
                cost: r.u8()?,
            },
            (ss::ZDO, ZDO_LEAVE_IND) => Callback::Leave {
                nwk: r.u16()?,
                ieee: r.array()?,
                request: r.bool()?,
                remove: r.bool()?,
                rejoin: r.bool()?,
            },
            (ss::ZDO, ZDO_TC_DEV_IND) => Callback::TcDevice {
                nwk: r.u16()?,
                ieee: r.array()?,
                parent: r.u16()?,
            },
            (ss::ZDO, ZDO_PERMIT_JOIN_IND) => Callback::PermitJoin { duration: r.u8()? },
            (ss::ZDO, ZDO_MSG_CB_INCOMING) => Callback::ZdoMsg {
                src: r.u16()?,
                was_broadcast: r.bool()?,
                cluster: r.u16()?,
                security_use: r.bool()?,
                tsn: r.u8()?,
                mac_dst: r.u16()?,
                data: r.rest(),
            },
            (ss::ZDO, id @ 0x80..=0xBF) => Callback::ZdoRsp {
                id,
                src: r.u16()?,
                payload: r.rest(),
            },
            (ss::APP_CNF, APP_CNF_BDB_COMMISSIONING_NOTIFICATION) => Callback::BdbCommissioning {
                status: r.u8()?,
                mode: r.u8()?,
                remaining: r.u8()?,
            },
            (subsystem, id) => Callback::Unknown {
                subsystem,
                id,
                data: f.data.clone(),
            },
        })
    }

    /// The AREQ frame (simulator).
    pub fn frame(&self) -> Frame {
        use id::*;
        let mut w = Writer::new();
        let (s, i) = match self {
            Callback::ResetInd {
                reason,
                transport,
                product,
                major,
                minor,
                maint,
            } => {
                for b in [reason, transport, product, major, minor, maint] {
                    w.u8(*b);
                }
                (ss::SYS, SYS_RESET_IND)
            }
            Callback::DataConfirm { status, ep, tsn } => {
                w.u8(status.0);
                w.u8(*ep);
                w.u8(*tsn);
                (ss::AF, AF_DATA_CONFIRM)
            }
            Callback::Incoming(m) => {
                w.u16(m.group);
                w.u16(m.cluster);
                if m.ext {
                    match m.src_ieee {
                        Some(ieee) => {
                            w.u8(crate::types::addr_mode::IEEE);
                            w.bytes(&ieee);
                        }
                        None => {
                            w.u8(crate::types::addr_mode::NWK);
                            w.u16(m.src);
                            w.bytes(&[0; 6]);
                        }
                    }
                    w.u8(m.src_ep);
                    w.u16(0);
                } else {
                    w.u16(m.src);
                    w.u8(m.src_ep);
                }
                w.u8(m.dst_ep);
                w.bool(m.was_broadcast);
                w.u8(m.lqi);
                w.bool(m.security_use);
                w.u32(m.timestamp);
                w.u8(m.tsn);
                if m.ext {
                    w.long_bytes(&m.data);
                } else {
                    w.short_bytes(&m.data);
                }
                w.u16(m.mac_src);
                w.u8(m.radius);
                (
                    ss::AF,
                    if m.ext {
                        AF_INCOMING_MSG_EXT
                    } else {
                        AF_INCOMING_MSG
                    },
                )
            }
            Callback::StateChange { state } => {
                w.u8(*state);
                (ss::ZDO, ZDO_STATE_CHANGE_IND)
            }
            Callback::EndDeviceAnnce {
                src,
                nwk,
                ieee,
                capabilities,
            } => {
                w.u16(*src);
                w.u16(*nwk);
                w.bytes(ieee);
                w.u8(*capabilities);
                (ss::ZDO, ZDO_END_DEVICE_ANNCE_IND)
            }
            Callback::SrcRtg { dst, relays } => {
                w.u16(*dst);
                w.u16_list(relays);
                (ss::ZDO, ZDO_SRC_RTG_IND)
            }
            Callback::Concentrator { nwk, ieee, cost } => {
                w.u16(*nwk);
                w.bytes(ieee);
                w.u8(*cost);
                (ss::ZDO, ZDO_CONCENTRATOR_IND)
            }
            Callback::Leave {
                nwk,
                ieee,
                request,
                remove,
                rejoin,
            } => {
                w.u16(*nwk);
                w.bytes(ieee);
                w.bool(*request);
                w.bool(*remove);
                w.bool(*rejoin);
                (ss::ZDO, ZDO_LEAVE_IND)
            }
            Callback::TcDevice { nwk, ieee, parent } => {
                w.u16(*nwk);
                w.bytes(ieee);
                w.u16(*parent);
                (ss::ZDO, ZDO_TC_DEV_IND)
            }
            Callback::PermitJoin { duration } => {
                w.u8(*duration);
                (ss::ZDO, ZDO_PERMIT_JOIN_IND)
            }
            Callback::ZdoRsp { id, src, payload } => {
                w.u16(*src);
                w.bytes(payload);
                (ss::ZDO, *id)
            }
            Callback::ZdoMsg {
                src,
                was_broadcast,
                cluster,
                security_use,
                tsn,
                mac_dst,
                data,
            } => {
                w.u16(*src);
                w.bool(*was_broadcast);
                w.u16(*cluster);
                w.bool(*security_use);
                w.u8(*tsn);
                w.u16(*mac_dst);
                w.bytes(data);
                (ss::ZDO, ZDO_MSG_CB_INCOMING)
            }
            Callback::BdbCommissioning {
                status,
                mode,
                remaining,
            } => {
                w.u8(*status);
                w.u8(*mode);
                w.u8(*remaining);
                (ss::APP_CNF, APP_CNF_BDB_COMMISSIONING_NOTIFICATION)
            }
            Callback::Unknown {
                subsystem,
                id,
                data,
            } => {
                w.bytes(data);
                (*subsystem, *id)
            }
        };
        Frame::new(FrameType::Areq, s, i, w.into_inner())
    }
}

/// An `AF_DATA_REQUEST_EXT` address field: a short address or group in
/// the first two bytes.
pub fn short_addr(nwk: u16) -> [u8; 8] {
    let mut a = [0u8; 8];
    a[..2].copy_from_slice(&nwk.to_le_bytes());
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(r: Request) {
        let f = r.frame();
        let wire = f.encode().unwrap();
        let mut d = crate::frame::Deframer::new();
        let mut out = Vec::new();
        d.push(&wire, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(Request::decode(&out[0]).unwrap(), Some(r));
    }

    /// zigpy-znp `AppConfig.BDBAddInstallCode`, zigbee-herdsman
    /// `bdbAddInstallCode`: SREQ 0x2F 0x04, the format, the IEEE (wire
    /// order) and the key.
    #[test]
    fn add_install_code_layout() {
        let f = Request::BdbAddInstallCode {
            format: install_code_format::KEY,
            ieee: 0x0017_8801_08A1_B2C3u64.to_le_bytes(),
            code: vec![0xAB; 16],
        }
        .frame();
        assert_eq!((f.subsystem, f.id), (0x0F, 0x04));
        let mut want = vec![0x02, 0xC3, 0xB2, 0xA1, 0x08, 0x01, 0x88, 0x17, 0x00];
        want.extend([0xAB; 16]);
        assert_eq!(f.data, want);
        let f = Request::BdbSetJoinUsesInstallCodeKey { on: true }.frame();
        assert_eq!((f.subsystem, f.id, f.data), (0x0F, 0x06, vec![1]));
    }

    #[test]
    fn requests_round_trip() {
        round_trip(Request::Ping);
        round_trip(Request::ResetReq { soft: true });
        round_trip(Request::BdbAddInstallCode {
            format: install_code_format::KEY,
            ieee: [1, 2, 3, 4, 5, 6, 7, 8],
            code: vec![0x66; 16],
        });
        round_trip(Request::BdbSetJoinUsesInstallCodeKey { on: true });
        round_trip(Request::OsalNvWriteExt {
            id: 0x21,
            offset: 4,
            data: vec![1, 2, 3],
        });
        round_trip(Request::NvRead {
            sys: 1,
            item: 4,
            sub: 7,
            offset: 0,
            len: 20,
        });
        round_trip(Request::AfRegister {
            ep: 1,
            profile: 0x0104,
            device_id: 5,
            version: 0,
            latency: 0,
            in_clusters: vec![0, 3, 0x0A],
            out_clusters: vec![6, 8],
        });
        round_trip(Request::AfDataRequestExt {
            mode: 2,
            addr: short_addr(0x1234),
            dst_ep: 1,
            dst_pan: 0,
            src_ep: 1,
            cluster: 6,
            tsn: 9,
            options: 0x30,
            radius: 30,
            data: vec![0x01, 0x02, 0x01],
        });
        round_trip(Request::MgmtPermitJoinReq {
            mode: 0x0F,
            dst: 0xFFFC,
            duration: 254,
            tc_significance: 1,
        });
        round_trip(Request::ExtAddGroup {
            ep: 1,
            group: 901,
            name: vec![],
        });
        round_trip(Request::BdbSetChannel {
            primary: true,
            channels: 1 << 15,
        });
    }

    #[test]
    fn af_data_request_ext_layout() {
        // zigpy-znp DataRequestExt: mode, address (8), dst ep, dst PAN,
        // src ep, cluster, TSN, options, radius, u16 length, data.
        let f = Request::AfDataRequestExt {
            mode: 2,
            addr: short_addr(0x1234),
            dst_ep: 1,
            dst_pan: 0,
            src_ep: 1,
            cluster: 0x0006,
            tsn: 0x2A,
            options: 0x30,
            radius: 30,
            data: vec![0x11, 0x22],
        }
        .frame();
        assert_eq!(f.cmd0(), 0x24);
        assert_eq!(f.id, 0x02);
        assert_eq!(
            f.data,
            [
                0x02, 0x34, 0x12, 0, 0, 0, 0, 0, 0, 0x01, 0x00, 0x00, 0x01, 0x06, 0x00, 0x2A, 0x30,
                30, 0x02, 0x00, 0x11, 0x22
            ]
        );
    }

    #[test]
    fn responses_and_callbacks_round_trip() {
        let srsp = [
            (
                (0x01, id::SYS_VERSION),
                Response::Version(Version {
                    transport: 2,
                    product: 1,
                    major: 2,
                    minor: 7,
                    maint: 1,
                    code_revision: Some(20240710),
                }),
            ),
            (
                (0x01, id::SYS_PING),
                Response::Ping {
                    capabilities: 0x07D9,
                },
            ),
            (
                (0x01, id::SYS_OSAL_NV_READ_EXT),
                Response::OsalNvRead {
                    status: Status::SUCCESS,
                    data: vec![1, 2],
                },
            ),
            (
                (0x04, id::AF_REGISTER),
                Response::Status {
                    subsystem: 0x04,
                    id: id::AF_REGISTER,
                    status: Status::SUCCESS,
                },
            ),
            (
                (0x01, id::SYS_NV_LENGTH),
                Response::RpcError {
                    code: 2,
                    req_subsystem: 0x01,
                    req_id: id::SYS_NV_LENGTH,
                },
            ),
        ];
        for ((s, i), r) in srsp {
            let f = r.frame(s, i);
            assert_eq!(Response::decode(&f).unwrap(), r);
        }
        let cbs = [
            Callback::DataConfirm {
                status: Status::APS_NO_ACK,
                ep: 1,
                tsn: 7,
            },
            Callback::Incoming(Box::new(Incoming {
                group: 0,
                cluster: 6,
                src: 0x1234,
                src_ieee: None,
                src_ep: 1,
                dst_ep: 1,
                was_broadcast: false,
                lqi: 200,
                security_use: false,
                timestamp: 5,
                tsn: 3,
                data: vec![0x18, 0x01, 0x0A],
                mac_src: 0x1234,
                radius: 29,
                ext: false,
            })),
            Callback::Incoming(Box::new(Incoming {
                group: 901,
                cluster: 6,
                src: 0x4321,
                src_ieee: None,
                src_ep: 1,
                dst_ep: 1,
                was_broadcast: false,
                lqi: 99,
                security_use: false,
                timestamp: 5,
                tsn: 3,
                data: vec![0x01; 120],
                mac_src: 0x4321,
                radius: 29,
                ext: true,
            })),
            Callback::TcDevice {
                nwk: 0x1234,
                ieee: [1; 8],
                parent: 0,
            },
            Callback::ZdoMsg {
                src: 0x1234,
                was_broadcast: true,
                cluster: 0x0013,
                security_use: false,
                tsn: 0x81,
                mac_dst: 0xFFFD,
                data: vec![1, 2, 3],
            },
            Callback::ZdoRsp {
                id: id::ZDO_MGMT_PERMIT_JOIN_RSP,
                src: 0,
                payload: vec![0],
            },
            Callback::BdbCommissioning {
                status: 0,
                mode: 4,
                remaining: 0,
            },
        ];
        for cb in cbs {
            assert_eq!(Callback::decode(&cb.frame()).unwrap(), cb);
        }
    }
}
