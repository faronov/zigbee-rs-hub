//! zigbee-rs-hub lite edition (`docs/lite-edition.md`): the gateway
//! firmware (`firmware/gateway`, feature `lite`) for 4 MB classic ESP32
//! gateways without PSRAM. First board: the HamGeek HMG-01 Plus
//! (`hub_core::profile::HMG01_PLUS`, **untested**: XZG's pins, no unit has
//! run it) with the zigbee-rs ZRHP NCP on its CC2652P7 (`firmware/lite-znp`:
//! the same with the ZNP backend, for TI's Z-Stack on the radio).

fn main() {
    #[cfg(not(feature = "proxy-dongle-m"))]
    zrh_gateway::run(&hub_core::profile::HMG01_PLUS);
    // The memory measurements' proxy (Cargo.toml).
    #[cfg(feature = "proxy-dongle-m")]
    zrh_gateway::run(&hub_core::profile::DONGLE_M);
}
