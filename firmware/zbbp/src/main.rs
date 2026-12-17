//! zigbee-rs-hub lite edition for the SONOFF Zigbee Bridge Pro
//! (`docs/zbbridge-pro.md`): the gateway firmware (`firmware/gateway`,
//! feature `lite-znp`: the ZNP backend, `hubdata`, the updater) built with
//! PSRAM support, so the board's 2 MB PSRAM gives it the PSRAM profile
//! (`hub_core::resources::Resources::PSRAM`: no device cap, no cold-data
//! trimming). `zrh-lite-znp` stays a no-PSRAM build for the HMG-01 Plus:
//! one image for both would turn every no-PSRAM decision of that board
//! into a run-time one, run ESP-IDF's PSRAM probe on its radio reset and
//! Ethernet clock pins and route its Rust atomics through ESP-IDF's
//! PSRAM-safe functions (`.cargo/config.toml`).
//! **Field-tested** board profile (`hub_core::profile::ZBBRIDGE_PRO`): a tester's unit runs
//! it, no full checklist.

fn main() {
    zrh_gateway::run(&hub_core::profile::ZBBRIDGE_PRO);
}
