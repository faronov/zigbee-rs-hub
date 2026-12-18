//! zigbee-rs-hub lite edition for the LilyGO T-Internet-POE
//! (`docs/lilygo-t-eth.md`): `zrh-lite-znp`'s gateway firmware
//! (`firmware/gateway`, feature `lite-znp`: the ZNP backend, `hubdata`, the
//! updater) on the lite safeboot table, with this board's profile: the
//! HMG-01 Plus's Ethernet and radio lines (the UZG-01 design, XZG's LilyZig
//! wiring) without its LED, button and UART switch, which are the
//! T-Internet-POE's TF card and free header pins. The board has no radio of
//! its own: an external CC2652 module with a Z-Stack ZNP coordinator.
//! **Untested** board profile (`hub_core::profile::T_INTERNET_POE`): no
//! unit has run it.

fn main() {
    zrh_gateway::run(&hub_core::profile::T_INTERNET_POE);
}
