//! zigbee-rs-hub for the LilyGO T-ETH-Lite ESP32 (`docs/lilygo-t-eth-lite.md`):
//! the gateway firmware (`firmware/gateway`, feature `lite-znp`: the ZNP
//! backend, `hubdata`, the updater; with `catalog-full`, `ota-store` and
//! `examples`) on the 16 MB safeboot table (`firmware/gw90/partitions.csv`),
//! built with PSRAM support: the WROVER-E's PSRAM gives it the PSRAM profile
//! (`hub_core::resources::Resources::PSRAM`). The board has no radio of its
//! own: an external CC2652 module with a Z-Stack ZNP coordinator on UART1.
//! **Untested** board profile (`hub_core::profile::T_ETH_LITE`): no unit has
//! run it.

fn main() {
    zrh_gateway::run(&hub_core::profile::T_ETH_LITE);
}
