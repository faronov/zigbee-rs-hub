//! zigbee-rs-hub lite edition with the ZNP backend (`docs/lite-edition.md`):
//! the gateway firmware (`firmware/gateway`, features `lite` and `znp`)
//! for 4 MB classic ESP32 gateways without PSRAM whose TI radio keeps
//! Z-Stack 3.x.0. First board: the HamGeek HMG-01 Plus
//! (`hub_core::profile::HMG01_PLUS`, **untested**) with Koenkk's Z-Stack
//! coordinator on its CC2652P7; `firmware/lite` is the same with ZRHP.

fn main() {
    #[cfg(not(feature = "proxy-dongle-m"))]
    zrh_gateway::run(&hub_core::profile::HMG01_PLUS);
    // The memory measurements' proxy (Cargo.toml).
    #[cfg(feature = "proxy-dongle-m")]
    zrh_gateway::run(&hub_core::profile::DONGLE_M);
}
