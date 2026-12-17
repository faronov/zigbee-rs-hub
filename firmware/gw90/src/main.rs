//! zigbee-rs-hub for the AVATTO GW90-TI (`docs/avatto-gw90.md`): the
//! gateway firmware (`firmware/gateway`, feature `lite-znp`: the ZNP
//! backend, `hubdata`, the updater; with `catalog-full` and `ota-store`)
//! on the 16 MB safeboot table (`firmware/gw90/partitions.csv`). A
//! no-PSRAM build: the board's ESP32-D0WDR2-V3 has 2 MB of PSRAM in its
//! package, selected with GPIO16, which is the CC2652P's reset line here.
//! **Field-tested** board profile (`hub_core::profile::AVATTO_GW90`): a tester's unit runs
//! it, no full checklist.

fn main() {
    zrh_gateway::run(&hub_core::profile::AVATTO_GW90);
}
