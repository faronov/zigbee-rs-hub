//! Conversions between the radio's statuses and tables and the boundary's
//! types.

use hub_coord::{
    BackendKind, BackupSupport, Capabilities, Code, CoordError, GpSupport, InstallCodeSupport,
    Kind, OwnershipModel, RadioOps, Tables,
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
        0xCB => "NWK: frame counter exhausted",
        0xCC => "NWK: no key",
        0xCE => "NWK: no routing capacity",
        0xCF => "NWK: route discovery failed",
        0xD0 => "NWK: route error",
        0xD1 => "NWK: broadcast table full",
        0xD2 => "NWK: frame not buffered",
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
        0xCF | 0xD0 | 0xC8 | 0xA9 => Kind::NoRoute,
        0xAE | 0xC7 | 0xCE | 0xD1 | 0xF1 => Kind::TableFull,
        0xA0 => Kind::TooLarge,
        0xAD | 0xCB | 0xCC => Kind::Security,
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
            sink: false,
            proxy: true,
            sink_table: None,
        },
        coex: false,
        radio: RadioOps {
            energy_scan: true,
            active_scan: false,
            channel: false,
            tx_power: false,
            tx_power_range: None,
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
