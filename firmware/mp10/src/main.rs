//! zigbee-rs-hub for the SONOFF Dongle Max CC2674P10 (Dongle-MP10,
//! `docs/sonoff-dongle-mp10.md`): the gateway firmware (`firmware/gateway`)
//! built for the board's ESP32-S3R8 (16 MB flash, 8 MB octal PSRAM) on the
//! S3's 16 MB safeboot table, with the ZNP backend for its CC2674P10
//! (SONOFF's Z-Stack 3.x.0 coordinator), the radio's firmware streamed
//! through its ROM bootloader, the WCH CH390 SPI Ethernet (`zrh_ch390`) and
//! Wi-Fi, `hubdata`, the updater, MQTT, the full catalog and the Zigbee OTA
//! image store. **Untested** board profile (`hub_core::profile::DONGLE_MP10`).

// The CH390's ESP-IDF component comes with this crate (a direct dependency:
// firmware/ch390); the gateway drives it (feature `eth-ch390`).
use zrh_ch390 as _;

fn main() {
    zrh_gateway::run(&hub_core::profile::DONGLE_MP10);
}
