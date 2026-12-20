# CH390 Ethernet driver (vendored)

The WCH CH390's ESP-IDF MAC and PHY driver from Espressif's
[esp-eth-drivers](https://github.com/espressif/esp-eth-drivers/tree/master/ch390)
(component `espressif/ch390` 0.4.1, commit
`97a8b6d5070313f191069e6f9eb72d8c74b9f2ea`), Apache-2.0 (`LICENSE`), as a
local ESP-IDF component: the builds that drive a CH390 (`zrh-mp10`, the
SONOFF Dongle-MP10, and its updater) need no component manager and no
network, and no other image's component lock changes.

One change: `src/esp_eth_phy_ch390.c` has the PHY's polarity (P/N) recovery
of [LWPkmmt/esp-eth-drivers](https://github.com/LWPkmmt/esp-eth-drivers)
`5a203d5d` ("ch390: add ESPHome fixes"), the driver SONOFF's ESPHome
configuration for the Dongle-MP10 uses (SONOFF's guide "Running ESPHome
firmware on Dongle-MP10"). The rest is upstream's, byte for byte.

Used through `firmware/ch390` (the crate whose `package.metadata.esp-idf-sys`
adds this directory and its bindings).
