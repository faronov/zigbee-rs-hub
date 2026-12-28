//! ZNP ⇄ `hub-coord`: statuses and host errors as [`CoordError`]s, the
//! terminal of an `AF_DATA_CONFIRM`, the [`Capabilities`] of a session.

use hub_coord::{
    BackendKind, BackupSupport, Capabilities, Code, CoordError, GpSupport, InstallCodeSupport,
    Kind, OwnershipModel, RadioOps, Tables, Terminal,
};

use crate::host::HostError;
use crate::types::Status;

fn code(s: Status, text: Option<&'static str>) -> Code {
    Code {
        backend: BackendKind::Znp,
        value: u16::from(s.0),
        text,
    }
}

/// Statuses that mean "no buffer or slot now, try later".
pub(crate) fn is_busy(s: Status) -> bool {
    matches!(
        s,
        Status::MSG_BUFFER_NOT_AVAIL
            | Status::MEM_ERROR
            | Status::BUFFER_FULL
            | Status::MAC_MEM_ERROR
            | Status::MAC_NO_RESOURCES
            | Status::MAC_TRANSACTION_OVERFLOW
            | Status::MAC_CHANNEL_ACCESS_FAILURE
            | Status::MAC_TX_ACTIVE
    )
}

fn kind(s: Status) -> Kind {
    match s {
        Status::NWK_NO_ROUTE => Kind::NoRoute,
        Status::APS_TABLE_FULL | Status::NWK_TABLE_FULL => Kind::TableFull,
        Status::MAC_FRAME_TOO_LONG => Kind::TooLarge,
        Status::SEC_NO_KEY
        | Status::SEC_OLD_FRM_COUNT
        | Status::SEC_MAX_FRM_COUNT
        | Status::SEC_CCM_FAIL
        | Status::SEC_FAILURE
        | Status::APS_NOT_AUTHENTICATED
        | Status::MAC_SECURITY_ERROR => Kind::Security,
        Status::INVALID_PARAMETER
        | Status::NWK_INVALID_PARAM
        | Status::MAC_INVALID_PARAMETER
        | Status::APS_ILLEGAL_REQUEST => Kind::InvalidParameter,
        Status::NWK_INVALID_REQUEST | Status::NWK_NOT_PERMITTED | Status::UNSUPPORTED_MODE => {
            Kind::InvalidState
        }
        Status::APS_NOT_ALLOWED | Status::MAC_DENIED | Status::NOT_AUTHORIZED => Kind::Denied,
        Status::NWK_UNKNOWN_DEVICE | Status::NV_ITEM_UNINIT | Status::APS_NO_BOUND_DEVICE => {
            Kind::NotFound
        }
        _ => Kind::Other,
    }
}

/// The [`CoordError`] of a non-success status of MT command `what`.
/// Buffer exhaustion is the plain [`CoordError::Busy`]; everything else a
/// [`CoordError::Backend`] with its [`Kind`], worded with the status name.
pub fn znp_error(what: &str, s: Status) -> CoordError {
    if is_busy(s) {
        return CoordError::Busy;
    }
    let error = if s == Status::APS_NOT_SUPPORTED {
        CoordError::Unsupported
    } else {
        CoordError::Backend {
            code: code(s, s.name()),
            kind: kind(s),
        }
    };
    CoordError::described(error, format!("{what}: {s:?}"))
}

/// The [`CoordError`] of a host failure.
pub fn host_error(e: &HostError) -> CoordError {
    let text = e.to_string();
    match e {
        HostError::Timeout { .. } => CoordError::described(CoordError::Timeout, text),
        HostError::Status { status, .. } => znp_error(&text, *status),
        HostError::Io(_) | HostError::NcpReset | HostError::NoAnswer => {
            CoordError::described(CoordError::LinkDown, text)
        }
        HostError::NotRecognized { .. } => CoordError::described(CoordError::Unsupported, text),
        HostError::TooLarge => CoordError::described(
            CoordError::Backend {
                code: code(Status::MAC_FRAME_TOO_LONG, None),
                kind: Kind::TooLarge,
            },
            text,
        ),
        _ => CoordError::Other(text.into()),
    }
}

/// Whether `e` means the link to the NCP is gone (the session ends).
pub(crate) fn is_link_error(e: &HostError) -> bool {
    matches!(
        e,
        HostError::Io(_) | HostError::NcpReset | HostError::NoAnswer
    )
}

/// The terminal of an `AF_DATA_CONFIRM` (design §5): success is
/// `Delivered` only for a unicast that asked for an APS ACK (`acked`;
/// Z-Stack then confirms after the ACK), `Sent` otherwise (the MAC or NWK
/// hop only). A missing APS ACK, MAC ACK, route or poll is
/// `NotDelivered(NoAck)`.
pub(crate) fn confirm_terminal(s: Status, unicast: bool, acked: bool) -> Terminal {
    if s.is_success() {
        return if unicast && acked {
            Terminal::Delivered
        } else {
            Terminal::Sent
        };
    }
    let no_ack = matches!(
        s,
        Status::APS_NO_ACK
            | Status::MAC_NO_ACK
            | Status::NWK_NO_ROUTE
            | Status::NWK_NO_ACK
            | Status::MAC_TRANSACTION_EXPIRED
    );
    if unicast && no_ack {
        Terminal::NotDelivered(CoordError::NoAck(code(s, s.name())))
    } else {
        Terminal::NotDelivered(znp_error("AF_DATA_CONFIRM", s))
    }
}

/// The terminal of a data request answered with a failure: refused, the
/// radio did not send it. Not when the status is that of a transmission: a
/// missing ACK does not say that the device did not get the frame.
pub(crate) fn refused_terminal(s: Status) -> Terminal {
    match s {
        Status::APS_NO_ACK
        | Status::MAC_NO_ACK
        | Status::NWK_NO_ACK
        | Status::MAC_TRANSACTION_EXPIRED => {
            Terminal::NotDelivered(CoordError::NoAck(code(s, s.name())))
        }
        s => Terminal::Refused(znp_error("AF_DATA_REQUEST_EXT", s)),
    }
}

/// An approximate RSSI (dBm) of a Mgmt_NWK_Update_notify energy value
/// (0–255): linear from −100 dBm (0) to −40 dBm (255), the inverse of
/// `hub_ezsp::coord::energy_of_rssi`. Z-Stack reports the energy only;
/// the mapping is an estimate.
pub fn energy_to_rssi(e: u8) -> i8 {
    (-100 + i32::from(e) * 60 / 255) as i8
}

/// The [`Capabilities`] of a session. Z-Stack reports no table sizes over
/// MT; the group table's size is the build's (`APS_MAX_GROUPS`, not
/// readable), so the hub's group memberships are limited by what the NCP
/// refuses (`APS_TABLE_FULL`).
pub fn capabilities(max_in_flight: u16, max_asdu: u16, host_sink: bool) -> Capabilities {
    Capabilities {
        backend: BackendKind::Znp,
        ownership: OwnershipModel::NcpNv,
        max_in_flight: max_in_flight.max(1),
        max_asdu,
        fragmentation: false,
        group_membership: true,
        tables: Tables::default(),
        // Z-Stack hands over no GPDF its radio hears and sends none
        // (measured on 20250321): GPDs need a router with a GP proxy.
        gp: GpSupport {
            sink: host_sink,
            host_sink,
            ..GpSupport::default()
        },
        coex: false,
        radio: RadioOps {
            energy_scan: true,
            // Z-Stack scans for beacons only while it is on no network.
            active_scan: false,
            channel: true,
            tx_power: true,
            tx_power_range: None,
            form_ids: true,
        },
        backup: BackupSupport {
            export: true,
            export_keys: true,
            restore: true,
        },
        // TI ROM serial bootloader: a follow-up.
        fw_update: None,
        diagnostics: true,
        // APP_CNF_BDB_ADD_INSTALLCODE, BDB_SET_JOINUSESINSTALLCODEKEY.
        install_codes: InstallCodeSupport {
            keys: true,
            only_policy: true,
        },
        route_records: true,
        // Z-Stack's node descriptor is compiled in (`ZDConfig.c`): no MT
        // command or NV item sets its manufacturer code.
        manufacturer_code: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_map_to_neutral_errors() {
        for s in [
            Status::MEM_ERROR,
            Status::BUFFER_FULL,
            Status::MAC_NO_RESOURCES,
        ] {
            assert_eq!(znp_error("AF_DATA_REQUEST_EXT", s), CoordError::Busy);
        }
        let kind_of = |s| match znp_error("x", s).meaning() {
            CoordError::Backend { kind, code } => {
                assert_eq!(code.backend, BackendKind::Znp);
                *kind
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(kind_of(Status::NWK_NO_ROUTE), Kind::NoRoute);
        assert_eq!(kind_of(Status::APS_TABLE_FULL), Kind::TableFull);
        assert_eq!(kind_of(Status::NWK_INVALID_REQUEST), Kind::InvalidState);
        assert_eq!(
            znp_error("ZDO_EXT_ADD_GROUP", Status::APS_TABLE_FULL).to_string(),
            "ZDO_EXT_ADD_GROUP: APS_TABLE_FULL"
        );
    }

    #[test]
    fn data_confirm_outcomes() {
        assert_eq!(
            confirm_terminal(Status::SUCCESS, true, true),
            Terminal::Delivered
        );
        assert_eq!(
            confirm_terminal(Status::SUCCESS, true, false),
            Terminal::Sent
        );
        assert_eq!(
            confirm_terminal(Status::SUCCESS, false, false),
            Terminal::Sent
        );
        for s in [
            Status::APS_NO_ACK,
            Status::MAC_NO_ACK,
            Status::NWK_NO_ROUTE,
            Status::MAC_TRANSACTION_EXPIRED,
        ] {
            assert!(matches!(
                confirm_terminal(s, true, true),
                Terminal::NotDelivered(CoordError::NoAck(_))
            ));
        }
        assert_eq!(
            confirm_terminal(Status::BUFFER_FULL, true, true),
            Terminal::NotDelivered(CoordError::Busy)
        );
    }

    #[test]
    fn a_missing_ack_is_no_refusal() {
        for s in [
            Status::APS_NO_ACK,
            Status::MAC_NO_ACK,
            Status::NWK_NO_ACK,
            Status::MAC_TRANSACTION_EXPIRED,
        ] {
            assert!(
                matches!(
                    refused_terminal(s),
                    Terminal::NotDelivered(CoordError::NoAck(_))
                ),
                "{s:?}"
            );
        }
        for s in [
            Status::BUFFER_FULL,
            Status::NWK_NO_ROUTE,
            Status::NWK_INVALID_REQUEST,
        ] {
            assert!(matches!(refused_terminal(s), Terminal::Refused(_)), "{s:?}");
        }
    }

    #[test]
    fn energy_scale() {
        assert_eq!(energy_to_rssi(0), -100);
        assert_eq!(energy_to_rssi(255), -40);
        assert_eq!(energy_to_rssi(127), -71);
    }
}
