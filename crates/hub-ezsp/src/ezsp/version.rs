//! EZSP protocol versions and the version policy.
//!
//! Mapping of public SDK releases to `EZSP_PROTOCOL_VERSION`
//! (`protocol/zigbee/app/util/ezsp/ezsp-protocol.h` of each tag):
//!
//! | SDK tag | EmberZNet | EZSP |
//! |---|---|---|
//! | (EmberZNet 6.7–6.10, not on GitHub) | 6.7.x–6.10.x | 8 |
//! | Gecko SDK 4.0.0 – 4.0.2 | 7.0.x | 8 |
//! | Gecko SDK 4.1.0 – 4.1.x, 4.2.0 | 7.1.x, 7.2.0 | 9 |
//! | Gecko SDK 4.2.1 | 7.2.1 | 10 |
//! | Gecko SDK 4.2.2 – 4.2.4 | 7.2.2 – 7.2.4 | 11 |
//! | Gecko SDK 4.3.0 – 4.3.3 | 7.3.x | 12 |
//! | Gecko SDK 4.4.0 – 4.4.6, 4.5.0 | 7.4.0 – 7.5.1 | 13 |
//! | Simplicity SDK 2024.6.0 – 2024.6.2 | 8.0.0 – 8.0.2 | 14 |
//! | Simplicity SDK 2024.6.3, 2024.12.0 – 2024.12.3 | 8.0.3, 8.1.x | 16 |
//! | Simplicity SDK 2025.6.0 – 2025.6.1 | 8.2.0 – 8.2.1 | 17 |
//! | Simplicity SDK 2025.6.2 – 2025.6.3, 2025.12.x | 8.2.2 – 8.2.3, 9.0.x | 18 |
//! | Simplicity SDK 2026.6.x | 9.1.x | 19 |
//!
//! No public tag ships EZSP 15. Simplicity SDK 2025.12 and 2026.6 are not
//! on GitHub: EZSP 19 was compared against the EZSP 19 support of bellows
//! (zigpy/bellows `bellows/ezsp/v19`, #734) and zigbee-herdsman (#1800):
//! it only adds `clearBindingTableOnLeave` (0x006D) to 18, and 2025.12
//! widened `getTokenInfo`'s size to u32 and dropped
//! `radioSetSchedulerPriorities` (none of them used here). The
//! manufacturing tokens `STRING`, `BOOTLOAD_AES_KEY` and `STORAGE` are gone
//! on Series 3 parts only (an empty `STRING` is read as such). The frame layouts used by this crate were
//! compared in the generated `command-functions.h`,
//! `ezsp-frame-utilities.{c,h}` and `ezsp-enum.h` of Gecko SDK 4.0.2 (8),
//! 4.1.0 / 4.1.3 (9), 4.2.1 (10), 4.2.4 (11), 4.3.1 (12), 4.4.6 (13) and
//! Simplicity SDK 2024.6.0 (14), 2024.12.0 (16), 2025.6.0 (17) and 2025.6.3
//! (18). 8–13 frame the typed commands alike except for the key frames
//! ([`EzspVersion::legacy_keys`]), the token interface
//! ([`EzspVersion::token_interface`]), `startScan`'s status
//! ([`EzspVersion::scan_sl_status`]) and `EmberChildData`
//! ([`EzspVersion::child_remaining_timeout`]); they change between 13 and
//! 14 and are identical from 14 to 19. EmberZNet 6.7–6.10 speak EZSP 8 as
//! Gecko SDK 4.0 does (the version number fixes the frame set); that the
//! 6.x images frame them identically is UNVERIFIED until one ran.

/// Oldest accepted version: EZSP 8 (EmberZNet 6.7) introduced the extended
/// frame format (16-bit frame IDs) this crate speaks; older NCPs answer
/// only the legacy first `version`.
pub const MIN_VERSION: u8 = 8;
/// Newest version whose layouts were checked.
pub const MAX_VERIFIED_VERSION: u8 = 19;
/// Versions whose layouts were checked against the SDK sources.
pub const VERIFIED_VERSIONS: &[u8] = &[8, 9, 10, 11, 12, 13, 14, 16, 17, 18, 19];
/// Versions a hub session ran on a real NCP (EZSP 13: SONOFF's EmberZNet
/// 7.4.5 on the Dongle Max; EZSP 9: EmberZNet 7.1.1 on a Home Assistant
/// Connect ZBT-1; EZSP 19: SONOFF's EmberZNet 9.1.0 on the Dongle Max). The others are supported from the SDK sources and the
/// simulator only; a session logs that.
pub const HARDWARE_VERIFIED_VERSIONS: &[u8] = &[9, 13, 19];
/// Stack type reported by the version command for EmberZNet PRO (UG100
/// successor §2 "EZSP Protocol Version": stack type 2, mesh).
pub const STACK_TYPE_MESH: u8 = 2;

/// A negotiated EZSP protocol version and the layout switches it implies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EzspVersion(u8);

impl EzspVersion {
    /// Wraps a version number that passed a [`VersionPolicy`].
    pub fn new(v: u8) -> EzspVersion {
        EzspVersion(v)
    }

    pub fn get(self) -> u8 {
        self.0
    }

    /// EZSP ≥ 14 returns `sl_status_t` (u32) where 8–13 returned
    /// `EzspStatus`/`EmberStatus` (u8).
    pub fn uses_sl_status(self) -> bool {
        self.0 >= 14
    }

    /// EZSP ≥ 14 uses a 16-bit message tag; 13 uses 8 bits.
    pub fn wide_message_tag(self) -> bool {
        self.0 >= 14
    }

    /// EZSP ≥ 14 sendBroadcast/sendMulticast carry alias and NWK sequence
    /// fields, and incomingMessageHandler carries `sl_zigbee_rx_packet_info_t`.
    pub fn alias_fields(self) -> bool {
        self.0 >= 14
    }

    /// EZSP ≥ 14 (Simplicity SDK) layouts of `leaveNetwork` (an options
    /// byte), `exportKey` (status first, the context echoed after the key),
    /// `importTransientKey` (no flags byte) and `lookupNodeIdByEui64` (a
    /// status before the node ID); compared in the `command-functions.h` of
    /// Gecko SDK 4.4.6 and Simplicity SDK 2024.6.0 / 2025.6.3.
    pub fn simplicity_layout(self) -> bool {
        self.0 >= 14
    }

    /// EZSP 8–12: the key frames before the security manager ones of 13
    /// (`getKey`, `getKeyTableEntry`, `setKeyTableEntry`,
    /// `addTransientLinkKey`; removed in 13). 12 has both sets; the old
    /// one is used, as bellows does up to 12.
    pub fn legacy_keys(self) -> bool {
        self.0 < 13
    }

    /// EZSP ≥ 9: the token interface (`getTokenData`, `setTokenData`).
    pub fn token_interface(self) -> bool {
        self.0 >= 9
    }

    /// EZSP ≥ 9: `startScan` returns `sl_status_t` (8: `EmberStatus`).
    pub fn scan_sl_status(self) -> bool {
        self.0 >= 9
    }

    /// EZSP ≥ 10: `EmberChildData` ends with `remainingTimeout` (u32).
    pub fn child_remaining_timeout(self) -> bool {
        self.0 >= 10
    }

    /// EZSP ≥ 11: `pollHandler` carries `transmitExpected` after the child
    /// ID (Gecko SDK 4.2.2 `command-functions.h`; 4.0.2, 4.1.0, 4.2.0 and
    /// 4.2.1, EZSP 8–10, decode the child ID only; Simplicity SDK 2024.6.0
    /// – 2025.6.3 as 4.2.2).
    pub fn poll_transmit_expected(self) -> bool {
        self.0 >= 11
    }

    /// EZSP 8–11: `PACKET_BUFFER_COUNT` is set at run time (0xFF: what is
    /// left of the configuration RAM, set last); from 12 the image fixes it.
    pub fn runtime_packet_buffers(self) -> bool {
        self.0 <= 11
    }

    pub fn is_verified(self) -> bool {
        VERIFIED_VERSIONS.contains(&self.0)
    }

    /// A hub session ran this version on a real NCP
    /// ([`HARDWARE_VERIFIED_VERSIONS`]).
    pub fn is_hardware_verified(self) -> bool {
        HARDWARE_VERIFIED_VERSIONS.contains(&self.0)
    }
}

impl std::fmt::Display for EzspVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EZSP {}", self.0)
    }
}

/// `stackVersion` of the version response, one nibble per field
/// (`SL_ZIGBEE_FULL_VERSION`: major << 12 | minor << 8 | patch << 4 |
/// special, Simplicity SDK `config.h`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct StackVersion(pub u16);

impl StackVersion {
    pub fn major(self) -> u8 {
        (self.0 >> 12) as u8
    }
    pub fn minor(self) -> u8 {
        ((self.0 >> 8) & 0xF) as u8
    }
    pub fn patch(self) -> u8 {
        ((self.0 >> 4) & 0xF) as u8
    }
    pub fn special(self) -> u8 {
        (self.0 & 0xF) as u8
    }
}

impl std::fmt::Debug for StackVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "StackVersion({self})")
    }
}

impl std::fmt::Display for StackVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}.{}.{}.{}",
            self.major(),
            self.minor(),
            self.patch(),
            self.special()
        )
    }
}

/// Which NCP versions the host accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VersionPolicy {
    /// Also accept versions ≥ 8 that are not in [`VERIFIED_VERSIONS`]
    /// (15, above 19), using the EZSP ≥ 14 layout. Off by default.
    pub accept_unverified: bool,
}

/// The NCP's EZSP version was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionError {
    /// Older than [`MIN_VERSION`].
    TooOld { ncp: u8 },
    /// Not in [`VERIFIED_VERSIONS`] and the policy does not accept it.
    Unverified { ncp: u8 },
    /// The NCP reports a stack type other than [`STACK_TYPE_MESH`].
    StackType { stack_type: u8 },
    /// The second version exchange did not confirm the version.
    NotConfirmed { requested: u8, ncp: u8 },
}

impl std::fmt::Display for VersionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VersionError::TooOld { ncp } => write!(
                f,
                "NCP speaks EZSP {ncp}, at least {MIN_VERSION} (EmberZNet 6.7) is required: older NCPs use the legacy frame format"
            ),
            VersionError::Unverified { ncp } => {
                write!(
                    f,
                    "NCP speaks EZSP {ncp}, not among the verified versions {VERIFIED_VERSIONS:?}"
                )
            }
            VersionError::StackType { stack_type } => {
                write!(f, "NCP stack type {stack_type}, expected {STACK_TYPE_MESH}")
            }
            VersionError::NotConfirmed { requested, ncp } => {
                write!(f, "requested EZSP {requested}, NCP answered {ncp}")
            }
        }
    }
}

impl std::error::Error for VersionError {}

impl VersionPolicy {
    /// Accepts or refuses the version an NCP reported.
    pub fn check(self, ncp: u8) -> Result<EzspVersion, VersionError> {
        if ncp < MIN_VERSION {
            return Err(VersionError::TooOld { ncp });
        }
        let v = EzspVersion(ncp);
        if !v.is_verified() && !self.accept_unverified {
            return Err(VersionError::Unverified { ncp });
        }
        Ok(v)
    }
}
