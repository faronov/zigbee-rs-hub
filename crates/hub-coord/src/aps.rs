//! APS data out and in: the engine's `APS_DATA_REQUEST` and
//! `EVT_APS_DATA_INDICATION` (moved from `hub_devices::transport`, which
//! re-exports them).

use std::num::NonZeroU32;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// APS destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ApsDst {
    /// NWK short address.
    Nwk(u16),
    /// IEEE address.
    Ieee(u64),
    /// Group.
    Group(u16),
}

/// `APS_DATA_REQUEST.tx_options` subset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct TxOptions {
    /// APS acknowledgement.
    pub ack: bool,
    /// Bit 5, extended timeout (sleepy destinations).
    pub extended_timeout: bool,
    /// The request passes on a button press received then: it goes out in
    /// the session the press came in and before the press is
    /// [`PRESS_MAX_AGE`] old, or is refused. It is never kept for a later
    /// session nor sent again.
    #[serde(skip)]
    pub heard: Option<Heard>,
}

/// When something was received, in ms since the first use: four bytes in
/// every queue slot, where an [`Instant`] takes sixteen. Good for times less
/// than 24 days apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heard(NonZeroU32);

impl Heard {
    /// Now.
    pub fn now() -> Self {
        static T0: OnceLock<Instant> = OnceLock::new();
        let ms = T0.get_or_init(Instant::now).elapsed().as_millis() as u32;
        Self(NonZeroU32::new(ms).unwrap_or(NonZeroU32::MIN))
    }

    /// How long ago.
    pub fn age(self) -> Duration {
        Duration::from_millis(Self::now().0.get().wrapping_sub(self.0.get()).into())
    }

    /// Not before `other`.
    pub fn since(self, other: Self) -> bool {
        self.0.get().wrapping_sub(other.0.get()) < 1 << 31
    }

    /// The time `by` before this one.
    pub fn earlier(self, by: Duration) -> Self {
        let ms = self.0.get().wrapping_sub(by.as_millis() as u32);
        Self(NonZeroU32::new(ms).unwrap_or(NonZeroU32::MAX))
    }
}

impl TxOptions {
    /// Whether the request may go out in the session that is up since
    /// `since` ([`Self::heard`]).
    pub fn due(&self, since: Heard) -> bool {
        self.heard
            .is_none_or(|at| at.since(since) && at.age() <= PRESS_MAX_AGE)
    }
}

/// The Green Power profile and cluster.
pub const GP_PROFILE: u16 = 0xA1E0;
/// The Green Power cluster.
pub const GP_CLUSTER: u16 = 0x0021;
/// A press older than this does nothing any more.
pub const PRESS_MAX_AGE: Duration = Duration::from_secs(3);

/// One `APS_DATA_REQUEST`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ApsRequest {
    /// Destination.
    pub dst: ApsDst,
    /// Destination endpoint (ignored for groups).
    pub dst_ep: u8,
    /// Source endpoint (the hub's endpoint 1; 0 for ZDO; 242 for GP).
    pub src_ep: u8,
    /// Profile.
    pub profile: u16,
    /// Cluster.
    pub cluster: u16,
    /// ZCL/ZDO payload.
    pub payload: Vec<u8>,
    /// Options.
    pub options: TxOptions,
}

/// One `EVT_APS_DATA_INDICATION`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ApsIndication {
    /// Source NWK.
    pub src_nwk: u16,
    /// Source IEEE when the NCP knows it.
    pub src_ieee: Option<u64>,
    /// Source endpoint.
    pub src_ep: u8,
    /// Destination endpoint.
    pub dst_ep: u8,
    /// Group the frame was sent to.
    pub group: Option<u16>,
    /// Profile.
    pub profile: u16,
    /// Cluster.
    pub cluster: u16,
    /// Payload.
    pub payload: Vec<u8>,
    /// LQI.
    pub lqi: u8,
    /// RSSI (dBm); [`ApsIndication::RSSI_UNKNOWN`] when the NCP does not
    /// report it (Z-Stack's `AF_INCOMING_MSG` carries the LQI only).
    pub rssi: i8,
    /// The neighbour a unicast frame came from (its MAC source: the source
    /// itself when it is a neighbour, else the last relay), when the NCP
    /// reports it (ZRHP `last_hop_nwk`, Z-Stack `MacSrcAddr`; EmberZNet
    /// does not). `None` for broadcasts and groupcasts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hop: Option<u16>,
    /// Sent to a broadcast address (not a group), when the NCP says so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub broadcast: bool,
}

impl ApsIndication {
    /// [`ApsIndication::rssi`] of an NCP that does not report it.
    pub const RSSI_UNKNOWN: i8 = i8::MIN;

    /// The RSSI, if the NCP reported it.
    pub fn rssi(&self) -> Option<i8> {
        (self.rssi != Self::RSSI_UNKNOWN).then_some(self.rssi)
    }
}
