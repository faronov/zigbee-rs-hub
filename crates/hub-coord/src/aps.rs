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

/// When something was received and in which session with the radio. The time
/// is in ms since the first use and wraps after 49 days: it tells an age of
/// seconds, never which of two moments was first. The session does that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heard {
    at: NonZeroU32,
    session: u32,
}

/// Added to the clock ([`Heard::advance_clock`]).
#[cfg(any(test, feature = "testkit"))]
static ADVANCED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Never 0 (the last bit is set), which `Option<Heard>` makes use of.
fn clock() -> NonZeroU32 {
    static T0: OnceLock<Instant> = OnceLock::new();
    let ms = T0.get_or_init(Instant::now).elapsed().as_millis() as u32;
    #[cfg(any(test, feature = "testkit"))]
    let ms = ms.wrapping_add(ADVANCED.load(std::sync::atomic::Ordering::Relaxed));
    NonZeroU32::MIN | ms
}

impl Heard {
    /// Now, in the backend's session generation `session` (0: none).
    pub fn now(session: u32) -> Self {
        Self {
            at: clock(),
            session,
        }
    }

    /// `ms` milliseconds ago, in session `session`: from a reader that does
    /// not know it. The worker takes what the reader passes on in order, the
    /// end of a session included.
    pub fn ago(ms: u32, session: u32) -> Self {
        Self::now(session).earlier(Duration::from_millis(ms.into()))
    }

    /// How long ago.
    pub fn age(self) -> Duration {
        Duration::from_millis(clock().get().wrapping_sub(self.at.get()).into())
    }

    /// The time in 16 bits, for [`Self::since_short`].
    pub fn short(self) -> u16 {
        self.at.get() as u16
    }

    /// The ms since [`Self::short`]; it wraps after 65 s.
    pub fn since_short(at: u16) -> u16 {
        (clock().get() as u16).wrapping_sub(at)
    }

    /// The session generation it was received in.
    pub const fn session(self) -> u32 {
        self.session
    }

    /// The time `by` before this one.
    pub fn earlier(self, by: Duration) -> Self {
        let ms = self.at.get().wrapping_sub(by.as_millis() as u32);
        Self {
            at: NonZeroU32::MIN | ms,
            ..self
        }
    }

    /// The clock of the whole process goes on by `by`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn advance_clock(by: Duration) {
        ADVANCED.fetch_add(by.as_millis() as u32, std::sync::atomic::Ordering::Relaxed);
    }
}

impl TxOptions {
    /// Whether the request may go out in session `session`
    /// ([`Self::heard`]).
    pub fn due(&self, session: u32) -> bool {
        self.heard
            .is_none_or(|at| at.session == session && at.age() <= PRESS_MAX_AGE)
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
