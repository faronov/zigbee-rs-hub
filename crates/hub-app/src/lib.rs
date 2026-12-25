//! zigbee-rs-hub application runtime (stage 2): the device and entity
//! engine (`hub-devices`) on a coordinator backend: the ZRHP host core
//! (`hub-ncp`, feature `zrhp`, default), an EmberZNet NCP (`hub-ezsp`,
//! feature `ezsp`) or a TI Z-Stack 3.x.0 coordinator (`hub-znp`, feature
//! `znp`).
//!
//! | Module | Contents |
//! |---|---|
//! | [`backend`] | the backend the app runs on ([`Backend`]: coordinator, administration, the hub's records and whose they are) |
//! | [`transport`] | the engine's `ZigbeeTransport` on a `hub_coord::Coordinator` (ZRHP: `hub_ncp::coord::ZrhpCoordinator`, EZSP: `hub_ezsp::coord::EzspCoordinator`, ZNP: `hub_znp::coord::ZnpCoordinator`) |
//! | [`registry`] | device registry and user definitions in the host store journal (`hubdata`) |
//! | [`removed`] | the devices the operator removed: the NCP device import does not bring them back |
//! | [`app`] | the app thread: engine, `ApiServer` sessions, registry, 1 s tick |
//! | [`catalog`] | the definitions catalog: trusted keys (slot 0, slot 1 for rotation), bank/manifest verification, the store in `hubdata` (bank slots A/B, active-bank record, manifest, local definitions) and the service (update checks, downloads, on-demand fetch, uploads, `catalog/*` API) |
//! | [`automations`] | local automations: rules (triggers → conditions → actions) and schedules evaluated on the app thread, `automations/*` API, rules in the host store journal (`auto/<id>`) |
//! | [`admin`] | network and hub maintenance API (energy scan, channel, TX power, diagnostics, map, backup/restore, reset; Wi-Fi, token, reboot, mode, logs) |
//! | [`ocb`] | Open Coordinator Backup JSON ⇄ ZRHP record streams |
//! | [`migrate`] | the import document of a migration from Zigbee2MQTT or ZHA (`network/import`) |
//! | `ota` | (feature `ota`) OTA Upgrade server (cluster 0x0019, `hub-ota`): streamed images, `ota/*` requests, `ota` topic |
//! | `ota_store` | (feature `ota-store`) the image store in the inactive app slot, its lock against the hub's own update |
//! | [`crash`] | crash reports: the firmware's record of a crashed boot kept in the host store (the last 3), its Markdown report, the core dump's place in flash |
//! | [`espncp`] | the ESP NCP's release files staged for an update (upload checks): through its ROM loader (the regions written), or the signed in-band update file |
//! | [`ncpfw`] | the NCP's own firmware update over ZRHP `FW_*` (A/B slots, trial boot, confirmation): the job, its choice between `FW_*` and the ROM loader, the hub's download of a release, `ncp/update/*` for hubs without a ROM loader |
//! | [`local`] | a trusted in-process API session for the platforms' own jobs |
//! | [`selfupdate`] | the hub's own firmware update (`firmware/*`) into its other app slot, shared by the hubs with two slots; the update lock shared with the NCP's |
//! | [`topology`] | network map: coordinator tables and Mgmt_Lqi/Mgmt_Rtg over the air |
//! | [`paths`] | passive network map: each device's path to the coordinator from Route Records and the last hop of its frames (no airtime) |
//! | [`health`] | network health: each device's hourly link history, rejoins, route changes and deliveries; the NCP's counters, tables and energy scans; a score with its reasons |
//! | [`platform`] | what the app needs from the machine ([`Platform`]), log ring |
//! | [`radio`] | the radio setting (the board's NCP or a remote radio over TCP, `hub/radio`), the remote radio's status |
//!
//! The network side of the WebSocket JSON API (a desktop server in
//! `hubctl serve`, `esp_http_server` on the S3) only moves text frames
//! between sockets and [`App::connect`] / [`App::text`] / a [`SessionSink`].

pub mod admin;
pub mod app;
pub mod backend;
pub mod automations;
pub mod catalog;
pub mod clock;
pub mod crash;
pub mod espncp;
pub mod jobs;
pub mod jw;
pub mod link;
pub mod laststate;
pub mod local;
pub mod mfrcode;
pub mod migrate;
pub mod ncpfw;
pub mod ocb;
#[cfg(feature = "ota")]
pub mod ota;
#[cfg(feature = "ota-store")]
pub mod ota_store;
pub mod paths;
pub mod health;
pub mod inbound;
pub mod platform;
pub mod provenance;
#[cfg(feature = "remote-radio")]
pub mod radio;
pub mod registry;
pub mod removed;
pub mod selfupdate;
pub mod topology;
pub mod transport;
pub mod wsout;

#[cfg(any(test, feature = "examples"))]
pub use app::builtin_catalog;
pub use app::{App, AppConfig, AppStatus, CatalogSetup, Pieces, RequestHook, SessionSink};
#[cfg(feature = "mem-bench")]
pub use app::{Breakdown, Growth, Part};
pub use backend::{Backend, NcpNvRecords, Records};
pub use inbound::{InboundLimits, InboundStats, Reservation};
pub use link::LinkButton;
#[cfg(feature = "ota-store")]
pub use ota_store::OtaFlash;
pub use platform::{KeptLog, LogRing, Platform};

// The app on the ZRHP host core and its simulated NCP (`App::start`).
#[cfg(all(test, feature = "ota", feature = "zrhp"))]
mod ota_tests;
#[cfg(all(test, feature = "zrhp"))]
mod baseline;
#[cfg(all(test, feature = "zrhp"))]
mod tests;
#[cfg(all(test, feature = "zrhp"))]
mod tests_baseline;
// The API schema's inventory and recorded session (docs/api.md): made by
// the builds with every request family (hubctl's features).
#[cfg(all(
    test,
    feature = "zrhp",
    feature = "advanced",
    feature = "ota-store",
    feature = "catalog-full",
    feature = "health-extras"
))]
mod tests_api_schema;
#[cfg(all(test, feature = "zrhp"))]
mod tests_gp;
#[cfg(all(test, feature = "zrhp"))]
mod tests_groups;
#[cfg(all(test, feature = "zrhp"))]
mod tests_link_keys;
#[cfg(all(test, feature = "zrhp"))]
mod tests_owner;
#[cfg(all(test, feature = "zrhp"))]
mod tests_route;
// The catalog store as the ZNP gateways start it (the GW90-TI's window of
// its 8 MiB `hubdata`), and a hub without one.
#[cfg(all(test, feature = "znp"))]
mod tests_catalog_setup;
// One suite on every backend (ZRHP, EZSP and, with `znp`, ZNP; simulated
// NCPs).
#[cfg(all(test, feature = "zrhp", feature = "ezsp"))]
mod tests_backends;
