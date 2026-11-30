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
//! | [`espncp`] | the Thread BR board's ESP32-H2 NCP files staged for a flash through its ROM loader (upload checks, the regions written) |
//! | [`selfupdate`] | the hub's own firmware update (`firmware/*`) into its other app slot, shared by the hubs with two slots; the update lock shared with the NCP's |
//! | [`fetch`] | the hub's own downloads: the platform's HTTPS client, a streaming download in fixed pieces with a size cap and its SHA-256 checked |
//! | [`online`] | the online update check: the newest hub and NCP releases on GitHub, the board's file from the release manifest, its signature |
//! | [`topology`] | network map: coordinator tables and Mgmt_Lqi/Mgmt_Rtg over the air |
//! | [`platform`] | what the app needs from the machine ([`Platform`]), log ring |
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
pub mod espncp;
pub mod jobs;
pub mod jw;
pub mod laststate;
pub mod migrate;
pub mod fetch;
pub mod ocb;
pub mod online;
#[cfg(feature = "ota")]
pub mod ota;
#[cfg(feature = "ota-store")]
pub mod ota_store;
pub mod platform;
pub mod registry;
pub mod removed;
pub mod selfupdate;
pub mod topology;
pub mod transport;

pub use app::{App, AppConfig, AppStatus, CatalogSetup, Pieces, RequestHook, SessionSink, builtin_catalog};
pub use backend::{Backend, NcpNvRecords, Records};
#[cfg(feature = "ota-store")]
pub use ota_store::OtaFlash;
pub use platform::{LogRing, Platform};

// The app on the ZRHP host core and its simulated NCP (`App::start`).
#[cfg(all(test, feature = "ota", feature = "zrhp"))]
mod ota_tests;
#[cfg(all(test, feature = "zrhp"))]
mod baseline;
#[cfg(all(test, feature = "zrhp"))]
mod tests;
#[cfg(all(test, feature = "zrhp"))]
mod tests_baseline;
#[cfg(all(test, feature = "zrhp"))]
mod tests_groups;
#[cfg(all(test, feature = "zrhp"))]
mod tests_owner;
// One suite on every backend (ZRHP, EZSP and, with `znp`, ZNP; simulated
// NCPs).
#[cfg(all(test, feature = "zrhp", feature = "ezsp"))]
mod tests_backends;
