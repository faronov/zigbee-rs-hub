//! zigbee-rs-hub's update glue for ESP-IDF, shared by the hub firmwares
//! (`firmware/hub`, `firmware/gateway`) and the updater (`firmware/safeboot`).
//!
//! | Module | What |
//! |---|---|
//! | [`https`] | HTTPS GET (`esp_http_client`, pinned roots or a certificate bundle, redirects followed, `Range` for a resumed download): `hub_update::fetch::Fetch` |
//! | [`ota`] | the app slots (`esp_ota_*`): `hub_update::slot::OtaSlot`, the running image's trial and its confirmation, an app slot's image and state |

pub mod https;
pub mod ota;
