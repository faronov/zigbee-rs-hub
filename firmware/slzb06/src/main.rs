//! zigbee-rs-hub for the SMLIGHT SLZB-06 family (classic ESP32 without
//! PSRAM, LAN8720 Ethernet, EFR32MG21/MG24 with EmberZNet): the gateway
//! firmware (`firmware/gateway`) in the no-PSRAM profile
//! (`docs/no-psram.md`). **Untested board profile**
//! (`hub_core::profile::SLZB_06M`; the SLZB-06Mg24 is wired the same, with EZSP too): no unit has run it.

fn main() {
    zrh_gateway::run(&hub_core::profile::SLZB_06M)
}
