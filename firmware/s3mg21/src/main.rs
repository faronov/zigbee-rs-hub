//! zigbee-rs-hub for the Egony S3-MG21 coordinator (`docs/egony-s3-mg21.md`):
//! the gateway firmware (`firmware/gateway`) built for the board's
//! ESP32-S3FH4R2 Super Mini (4 MB flash, 2 MB quad PSRAM) on the S3's 4 MB
//! safeboot table, with the EZSP backend alone for the carrier's EFR32MG21
//! (Ebyte E104) with an EmberZNet NCP, the radio's firmware streamed through
//! its Gecko bootloader, `hubdata`, the updater, MQTT and Zigbee device OTA.
//! **Untested** board profile (`hub_core::profile::S3_MG21`).

fn main() {
    zrh_gateway::run(&hub_core::profile::S3_MG21);
}
