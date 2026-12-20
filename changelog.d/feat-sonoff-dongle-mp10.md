### Experimental

- **New image: `zrh-mp10` for the SONOFF Dongle Max CC2674P10
  (Dongle-MP10)**, untested on hardware: the gateway firmware with the ZNP
  backend for its ESP32-S3R8 (16 MB flash, 8 MB octal PSRAM) and its
  CC2674P10 with SONOFF's Z-Stack coordinator, the WCH CH390 SPI Ethernet
  (PoE) next to Wi-Fi, MQTT, the advanced console, the full catalog and the
  Zigbee OTA image store, on the S3's 16 MB safeboot table with its own
  bootloader and updater (the CH390 too). Installed over the dongle's USB
  (the S3's USB-Serial-JTAG) with an erase after a backup; SONOFF's factory
  image is the way back. The pins come from SONOFF's ESPHome guide and its
  stock images; the hardware checklist for a first tester is in
  [docs/sonoff-dongle-mp10.md](docs/sonoff-dongle-mp10.md).
- **The radio update writes CC13x4/CC26x4 radios (the CC2674P10)**: their
  Intel HEX files with the CCFG in its own sector at 0x50000000, checked
  before anything is erased (the bootloader and the board's backdoor kept),
  the main bank erased and written while the file uploads, the CCFG last
  ([docs/sonoff-dongle-mp10.md](docs/sonoff-dongle-mp10.md#the-radios-firmware)).
  `ncp/update/status` says the radio's image `family` (`cc26x2` or
  `cc26x4`); CC2652 radios are written as before.
