//! zigbee-rs-hub for the eWeLink ZB-GW03 (`docs/zb-gw03.md`): the gateway
//! firmware (`firmware/gateway`, feature `lite-ezsp`: the EZSP backend
//! alone, `hubdata`, the updater) on the lite edition's 4 MB safeboot
//! table, for the board's EFR32MG21 (CoolKit SM-011) with an EmberZNet NCP
//! (7.4 or newer). **Field-tested** board profile
//! (`hub_core::profile::ZB_GW03`): a tester's unit runs it, no full checklist.

fn main() {
    zrh_gateway::run(&hub_core::profile::ZB_GW03);
}
