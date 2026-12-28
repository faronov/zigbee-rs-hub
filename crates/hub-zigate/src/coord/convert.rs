//! Conversions between the radio's statuses and tables and the boundary's
//! types.

use hub_coord::{
    BackendKind, BackupSupport, Capabilities, Code, CoordError, GpSupport, InstallCodeSupport,
    Kind, OwnershipModel, RadioOps, Tables, Terminal,
};

use crate::host::{HostError, status_text};
use crate::msg::{HubInfo, hub_status};

/// Diagnostic capability bit 10: `0x0D16` manufacturer code.
const DIAG_CAP_MANUFACTURER_CODE: u64 = 1 << 10;
/// Diagnostic capability bit 16: the experimental trusted-serial key
/// export (`0x0D20`…`0x0D23`), always in the hub image.
pub const DIAG_CAP_KEY_EXPORT: u64 = 1 << 16;

/// The name of a ZPS, NWK or MAC status, where it is a known one.
pub fn zps_text(s: u8) -> Option<&'static str> {
    Some(match s {
        0xA0 => "APS: ASDU too long",
        0xA3 => "APS: illegal request",
        0xA4 => "APS: invalid binding",
        0xA5 => "APS: invalid group",
        0xA6 => "APS: invalid parameter",
        0xA7 => "APS: no acknowledgement",
        0xA9 => "APS: no short address",
        0xAA => "APS: not supported",
        0xAD => "APS: security failure",
        0xAE => "APS: table full",
        0xC1 => "NWK: invalid parameter",
        0xC2 => "NWK: invalid request",
        0xC3 => "NWK: not permitted",
        0xC7 => "NWK: neighbour table full",
        0xC8 => "NWK: unknown device",
        0xCC => "NWK: frame counter exhausted",
        0xCD => "NWK: no key",
        0xCE => "NWK: CCM failure",
        0xCF => "NWK: no routing capacity",
        0xD0 => "NWK: route discovery failed",
        0xD1 => "NWK: route error",
        0xD2 => "NWK: broadcast table full",
        0xD3 => "NWK: frame not buffered",
        0xD4 => "NWK: frame buffered for route discovery",
        0xE1 => "MAC: channel access failure",
        0xE9 => "MAC: no acknowledgement",
        0xF0 => "MAC: transaction expired",
        0xF1 => "MAC: transaction overflow",
        _ => return None,
    })
}

/// What a ZPS status means.
pub fn zps_kind(s: u8) -> Kind {
    match s {
        0xD0 | 0xD1 | 0xC8 | 0xA9 => Kind::NoRoute,
        0xAE | 0xC7 | 0xCF | 0xD2 | 0xF1 => Kind::TableFull,
        0xA0 => Kind::TooLarge,
        0xAD | 0xCC | 0xCD | 0xCE => Kind::Security,
        0xA6 | 0xC1 => Kind::InvalidParameter,
        0xA3 | 0xC2 | 0xC3 => Kind::InvalidState,
        0xA4 | 0xA5 => Kind::NotFound,
        _ => Kind::Other,
    }
}

/// A ZPS status as a boundary error.
pub fn zps_error(s: u8) -> CoordError {
    let code = Code {
        backend: BackendKind::Zigate,
        value: u16::from(s),
        text: zps_text(s),
    };
    match s {
        0xA7 | 0xE9 | 0xF0 => CoordError::NoAck(code),
        _ => CoordError::Backend {
            code,
            kind: zps_kind(s),
        },
    }
}

/// The terminal of an APS send answered with the failure `e`: refused, the
/// radio did not send it. Not when the ZPS status is that of a
/// transmission (no APS or MAC ACK, route error, expired): a missing ACK
/// does not say that the device did not get the frame.
pub(super) fn refused_terminal(e: CoordError) -> Terminal {
    let sent = match &e {
        CoordError::NoAck(_) => true,
        CoordError::Backend { code, .. } => code.value == 0xD1,
        _ => false,
    };
    if sent {
        Terminal::NotDelivered(e)
    } else {
        Terminal::Refused(e)
    }
}

/// A ZPS refusal for want of a resource, by the extended status that came
/// with it (`0x9999`, `ZPS_XS_E_NO_FREE_*`: retrying may succeed).
pub fn resource_busy(extended: u8) -> Option<CoordError> {
    let what = match extended {
        0x80 => "no free NPDU",
        0x81 => "no free APDU",
        0x82 => "no free data request handle",
        0x83 => "no free APS acknowledgement handle",
        0x84 => "no free fragment record",
        0x85 => "no free MCPS request",
        0x86 => "the loopback busy",
        0x87 => "no free extended address entry",
        0x8A => "no free routing table entry",
        0x8B => "no free broadcast transaction entry",
        _ => return None,
    };
    Some(CoordError::described(
        CoordError::Busy,
        format!("the radio's stack: {what} (extended status 0x{extended:02X})"),
    ))
}

/// A typed hub status (`HUB_APS_SEND` and the other hub commands) with its
/// ZPS status.
pub fn hub_error(status: u8, zps: u8) -> CoordError {
    match status {
        hub_status::NO_BUFFER => {
            CoordError::described(CoordError::Busy, "the radio's APS buffers are in use")
        }
        hub_status::NOT_READY => {
            CoordError::described(CoordError::LinkDown, "the radio has no network")
        }
        hub_status::TOO_LARGE => CoordError::described(
            CoordError::Backend {
                code: Code {
                    backend: BackendKind::Zigate,
                    value: u16::from(status),
                    text: None,
                },
                kind: Kind::TooLarge,
            },
            "the payload exceeds the radio's APDU",
        ),
        hub_status::INVALID_PARAMETER => CoordError::described(
            CoordError::Backend {
                code: Code {
                    backend: BackendKind::Zigate,
                    value: u16::from(status),
                    text: None,
                },
                kind: Kind::InvalidParameter,
            },
            "the radio refused the request's parameters",
        ),
        hub_status::STACK_REFUSED => zps_error(zps),
        s => CoordError::Other(format!("ZiGate hub status {s}").into()),
    }
}

/// A host failure as a boundary error.
pub fn host_error(e: &HostError) -> CoordError {
    match e {
        HostError::Timeout { .. } => CoordError::Timeout,
        HostError::Changed => hub_coord::network_changed(),
        HostError::Io(_) | HostError::NcpReset => {
            CoordError::described(CoordError::LinkDown, e.to_string())
        }
        HostError::Status { status, .. } => CoordError::described(
            CoordError::Backend {
                code: Code {
                    backend: BackendKind::Zigate,
                    value: u16::from(*status),
                    text: Some(status_text(*status)),
                },
                kind: match *status {
                    crate::msg::status::INCORRECT_PARAMETERS => Kind::InvalidParameter,
                    crate::msg::status::UNHANDLED_COMMAND => Kind::Other,
                    _ => Kind::InvalidState,
                },
            },
            e.to_string(),
        ),
        _ => CoordError::Other(e.to_string().into()),
    }
}

/// A failure that ends the session: the UART is gone or the radio
/// restarted.
pub fn is_link_error(e: &HostError) -> bool {
    matches!(e, HostError::Io(_) | HostError::NcpReset)
}

/// An energy (ED, 0–255) as an approximate dBm (the stack's ED scale).
pub fn energy_to_rssi(e: u8) -> i8 {
    (-100 + i32::from(e) * 60 / 255) as i8
}

/// The capabilities of a session with the radio of `info`.
pub fn capabilities(info: &HubInfo, max_in_flight: u16) -> Capabilities {
    let some = |v: u8| (v > 0).then_some(u16::from(v));
    Capabilities {
        backend: BackendKind::Zigate,
        ownership: OwnershipModel::NcpNv,
        max_in_flight: max_in_flight.max(1),
        max_asdu: info.max_asdu().max(1),
        // Pools configured, unverified: the image does not claim it.
        fragmentation: false,
        group_membership: true,
        tables: Tables {
            children: some(info.children),
            address_map: some(info.address_map),
            source_routes: None,
            multicast: some(info.groups),
            neighbors: some(info.neighbours),
            routes: some(info.routes),
            bindings: None,
            link_keys: some(info.flash_tclk),
        },
        // The firmware's own GP proxy; no sink in the hub.
        gp: GpSupport {
            proxy: true,
            ..GpSupport::default()
        },
        coex: false,
        radio: RadioOps {
            energy_scan: true,
            active_scan: false,
            channel: false,
            tx_power: false,
            tx_power_range: None,
            // The firmware picks the PAN ID and the network key.
            form_ids: false,
        },
        backup: BackupSupport {
            export: true,
            export_keys: info.diag_caps & DIAG_CAP_KEY_EXPORT != 0,
            restore: false,
        },
        fw_update: None,
        diagnostics: true,
        install_codes: InstallCodeSupport::default(),
        route_records: false,
        manufacturer_code: info.diag_caps & DIAG_CAP_MANUFACTURER_CODE != 0,
    }
}
