//! The NCP byte stream of a **remote radio**: a Zigbee coordinator radio
//! behind a serial-over-TCP bridge on the LAN (ESPHome `stream_server`,
//! XZG/ZigStar firmware, Tasmota's TCP bridge; usually port 6638, the
//! `tcp://host:6638` Zigbee2MQTT and ZHA use), which the hub runs on
//! instead of its own NCP (`docs/remote-radio.md`).
//!
//! - [`Radio`]: the setting, `local` or `tcp://host:port`.
//! - [`TcpLink`]: the TCP client. A thread of its own connects (timeout,
//!   `TCP_NODELAY`, TCP keepalive, a write timeout) and connects again
//!   with a growing delay after a failure or a short connection (a bridge
//!   that accepts and closes at once), at once after a stable one ends
//!   ([`TcpConfig::stable`]). The stream is raw
//!   bytes: no telnet negotiation, no RFC 2217; the bridge's UART rate
//!   is the bridge's. The host's addresses come from the system's
//!   resolver, or from the platform's [`Resolver`] ([`TcpLink::start_with`]).
//! - [`TcpPort`]: a backend's end of it. A drop is a silent NCP, never
//!   an error: reads time out empty and writes are discarded until the
//!   link is back, so the backend's own link layer (ZRHP's ARQ and
//!   session resume, ASH's acknowledgements and resets) sees what it sees
//!   when an NCP resets, and recovers the same way.
//! - [`LinkStatus`]: what the link reports (`hub/info`, `network/info`,
//!   `network/diagnostics`), with a warning when the backend counts
//!   protocol errors on a connected stream ([`TcpLink::set_error_source`]),
//!   or connections the bridge ends at once: the bridge has another client
//!   (Zigbee2MQTT, ZHA) or a UART rate that does not match the radio's.
//!   The backend adapters' `attach` connect both counts.
//!
//! The link is backend-agnostic: the ZRHP host core's `PortRx`/`PortTx`
//! (feature `zrhp`), the EZSP host's `Transport` (feature `ezsp`), the
//! ZNP host's `Transport` (feature `znp`) and the ZiGate host's
//! `Transport` (feature `zigate`) are thin adapters over
//! [`TcpPort::recv`], [`TcpPort::send`] and [`TcpPort::drain`]; another
//! backend adds its own the same way.
//!
//! There is no hardware reset over TCP: the backends reset the radio in
//! software (ASH `RST`, ZRHP `SYS_RESET`, Z-Stack `SYS_RESET_REQ`, ZiGate
//! `0x0011`). With
//! the backend features the link is a `hub_coord::watchdog::RemoteLink`
//! (`HubConfig::remote`, `EzspOptions::remote`, `ZnpOptions::remote`,
//! `ZigateOptions::remote`): the NCP health watchdog holds while it is
//! down, and ZNP and ZiGate, which have no link layer to notice an NCP
//! restart, check the NCP after each new connection.
//!
//! Security: the bridges are unauthenticated plain TCP. The link connects
//! to the configured host and port only, never listens, and carries
//! nothing but the radio's protocol.

#[cfg(feature = "bridge")]
pub mod bridge;
pub mod radio;
pub mod tcp;

#[cfg(feature = "ezsp")]
pub mod ezsp;
#[cfg(feature = "zigate")]
pub mod zigate;
#[cfg(feature = "znp")]
pub mod znp;
#[cfg(feature = "zrhp")]
pub mod zrhp;

pub use radio::{DEFAULT_PORT, Radio, TcpAddr};
pub use tcp::{Keepalive, LinkState, LinkStatus, Resolver, TcpConfig, TcpLink, TcpPort};
