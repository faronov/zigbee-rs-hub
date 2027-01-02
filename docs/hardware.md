**English** | [Русский](hardware.ru.md)

# Supported hardware

This page lists every board and host the hub runs on: the chips, the radio
and its firmware, the image to flash, how to install it and what has been
tested. The short version is in the [README](../README.md#supported-hardware).
What has run on which image, and the ways back to the stock firmware, is on
[Compatibility and recovery](compatibility.md).

## Boards and hosts

| Hardware | Host | Radio / backend | Image | Install | State |
|---|---|---|---|---|---|
| Espressif Thread BR / Zigbee Gateway board, 8 MB S3 | ESP32-S3, PSRAM quad or octal | ESP32-H2 (2 MB or 4 MB flash: [the NCP image for each](thread-br-board.md#the-h2s-flash-2-mb-or-4-mb)), zigbee-rs NCP / ZRHP | `tbr-hub` 8 MB (MQTT, advanced console, Zigbee OTA with the image store) | web flasher | released |
| same board, 4 MB S3 sample | ESP32-S3, 4 MB flash | same | `tbr-hub` 4 MB (MQTT, Zigbee OTA for streamed images) | web flasher | released |
| Linux host (x86_64, aarch64, armv6, armv7, mips, mipsel) | PC, Raspberry Pi, NAS, OpenWrt router, Home Assistant OS | a USB adapter or a TCP radio: EmberZNet (EZSP 8–19, 6.7 or newer; verified on hardware: EZSP 9, 13 and 19), zigbee-rs NCP (ZRHP), TI Z-Stack 3.x.0 (ZNP, experimental) or a ZiGate (JN5169, experimental) | `zigbee-rs-hub` (MQTT, advanced console, Zigbee OTA with the image store) | static binary + systemd, container image, Home Assistant add-on (armv6: binary only; [docs/linux.md](linux.md)) | tested on a PC with real radios: a CC2652P stick, a JN5169 ZiGate module and zigbee-rs NCPs. Not tried by us: Raspberry Pi, OpenWrt routers (mips, mipsel: best effort), the add-on |
| Espressif ESP32-S31-Function-CoreBoard-1 | ESP32-S31 (RISC-V), 16 MB flash, 16 MB PSRAM, gigabit Ethernet (RGMII, YT8531) + Wi-Fi 6 station | the S31's own 802.15.4 radio: the zigbee-rs ZRHP NCP in process (core 1, state in PSRAM), the hub's ZRHP host over an in-memory pipe; or a dongle on its USB-A host port (a zigbee-rs nRF52840 NCP over CDC-ACM, a ZBT-1/CP210x EmberZNet stick with RTS/CTS) | `zrh-s31hub` (ESP-IDF v6.1.1, its own workspace) | USB (build artifact of CI) | **bring-up**: on one board, the in-process NCP formed a network and a router joined, was interviewed and removed through the console API; on the USB port, a zigbee-rs nRF52840 dongle ran a sleepy end device and a ZBT-1 (EmberZNet 7.1.1, EZSP 9) ran a held network, a reset, a sleepy end device's join, interview and queued commands at its poll, scans, a backup with keys, a chip restart and an unplug/replug; the Ethernet link, web UI and API not run yet ([docs/esp32-s31.md](esp32-s31.md)) |
| SONOFF Dongle Max (Dongle-M) | ESP32-D0WDR2-V3, 16 MB flash, 2 MB PSRAM, Ethernet (PoE) + Wi-Fi | EFR32MG24, SONOFF's EmberZNet NCP (7.4.5 / EZSP 13, or 9.1.0 / EZSP 19), or the zigbee-rs NCP (ZRHP); the hub can flash each | `zrh-donglem` (MQTT, advanced console, Zigbee OTA with the image store in SONOFF's `files` partition once claimed, self-update) | the web flasher (its own steps for this board, no erase), SONOFF's web console or esptool; SONOFF's table, bootloader and application stay | tested with both radio firmwares ([docs/dongle-max.md](dongle-max.md)) |
| SONOFF Zigbee Bridge Pro Gen2 (ZBBridge-PR2) | ESP32-S3, 16 MB flash, 8 MB octal PSRAM, Wi-Fi | ESP32-H2, zigbee-rs NCP / ZRHP | `zrh-pr2`; `zrh-pr2-matter` with a Matter bridge (experimental) | USB (web flasher), after a backup | tested ([docs/sonoff-zbbridge-pr2.md](sonoff-zbbridge-pr2.md), [docs/matter-bridge.md](matter-bridge.md)) |
| HamGeek HMG-01 Plus, SONOFF Zigbee Bridge Pro, AVATTO GW90-TI | classic ESP32 (4 or 16 MB flash) | TI CC2652P/P7: Z-Stack 3.x.0 (ZNP) or the zigbee-rs NCP (ZRHP, HMG-01 Plus) | the lite edition: `zrh-lite`, `zrh-lite-znp`, `zrh-zbbp`, `zrh-gw90` | USB: the web flasher (an erase install) for the HMG-01 Plus and the GW90-TI; esptool over a UART adapter for the Bridge Pro | experimental: an HMG-01 Plus ran `zrh-lite-znp`; field-reported (0.7.x): a tester's Bridge Pro and GW90-TI run the hub, no full checklist (the Bridge Pro's 0.6.0 PSRAM failure after a software reset was fixed in #201) ([docs/lite-edition.md](lite-edition.md)) |
| eWeLink ZB-GW03 (V1.2, V1.4) | ESP32, 4 MB flash, Ethernet | EFR32MG21: EmberZNet 6.7.8 (V1.2, Gecko bootloader 1.3.x), 7.4.x or 9.1.2 (V1.4, 1.9.x) | `zrh-gw03` (the lite edition with the EZSP backend) | USB (debug pads) | field-reported (0.7.x): two users' units run the hub, one of them a V1.4; no full checklist ([docs/zb-gw03.md](zb-gw03.md)) |
| Egony S3-MG21 coordinator (V5LAN with an ESP32-S3FH4R2 Super Mini) | ESP32-S3, 4 MB flash, 2 MB quad PSRAM, Wi-Fi | EFR32MG21 (Ebyte E104): an EmberZNet NCP (EZSP 8–19) with RTS/CTS at 115 200 Bd | `zrh-s3-mg21` (EZSP backend, MQTT, Zigbee OTA for streamed images, the radio's firmware through its Gecko bootloader) | USB (the carrier's CH340C): web flasher or esptool, BOOT held for the ROM loader | untested on hardware ([docs/egony-s3-mg21.md](egony-s3-mg21.md)) |
| Egony S3-MG21 coordinator on a V5LAN rev1.1S (no CH340C) | ESP32-S3, 4 MB flash, 2 MB quad PSRAM, Wi-Fi | as above | `zrh-s3-mg21-usj` (`zrh-s3-mg21` with its console on the S3's USB-Serial-JTAG) | USB (the Super Mini's own USB-C): web flasher or esptool | field-reported: a tester's unit ran an equivalent build ([docs/egony-s3-mg21.md](egony-s3-mg21.md#v5lan-rev11s-without-the-ch340c)) |
| SONOFF Dongle Max CC2674P10 (Dongle-MP10) | ESP32-S3R8, 16 MB flash, 8 MB octal PSRAM, CH390 SPI Ethernet (PoE) + Wi-Fi | TI CC2674P10: SONOFF's Z-Stack 3.x.0 (ZNP) at 115 200 Bd | `zrh-mp10` (ZNP backend, MQTT, advanced console, Zigbee OTA with the image store, the radio's firmware through its ROM bootloader) | USB (the S3's USB-Serial-JTAG): web flasher or esptool, after a backup | field-reported (0.7.x): a user's unit runs the hub, no full checklist ([docs/sonoff-dongle-mp10.md](sonoff-dongle-mp10.md)) |
| LilyGO T-ETH-Lite ESP32 | ESP32-WROVER-E, 16 MB flash, 8 MB quad PSRAM, RTL8201 Ethernet (optional PoE shield) + Wi-Fi | an external CC2652 module: Z-Stack 3.x.0 (ZNP) at 115 200 Bd | `zrh-teth` (the lite edition's ZNP image with PSRAM support on the 16 MB safeboot table; built in CI, not released) | a USB-UART adapter on the header (no USB bridge), esptool | untested on hardware ([docs/lilygo-t-eth.md](lilygo-t-eth.md#t-eth-lite-esp32)) |
| LilyGO T-Internet-POE | ESP32-WROOM-32E, 4 MB flash, no PSRAM, LAN8720 Ethernet (PoE) + Wi-Fi | an external CC2652 module (XZG's LilyZig wiring): Z-Stack 3.x.0 (ZNP) | `zrh-tipoe` (`zrh-lite-znp` on its profile; built in CI, not released) | a USB-UART adapter on the download header, esptool | untested on hardware ([docs/lilygo-t-eth.md](lilygo-t-eth.md#t-internet-poe)) |
| LilyGO T-POE-Pro, T-Internet-COM | ESP32-WROVER(-E), 16 MB flash, 8 MB quad PSRAM, LAN8720 Ethernet (its clock out of GPIO0; PoE on the T-POE-Pro) + Wi-Fi | an external CC2652 module on the TFT / TF lines | none yet (board files only) | | untested ([docs/lilygo-t-eth.md](lilygo-t-eth.md#t-poe-pro)) |
| LilyGO T-ETH-Lite ESP32-S3, T-ETH-ELite | ESP32-S3-WROOM-1, 16 MB flash, 8 MB octal PSRAM, W5500 Ethernet (PoE) | an external CC2652 module | none (no W5500 driver yet; board files only) | | untested ([docs/lilygo-t-eth.md](lilygo-t-eth.md#t-eth-lite-esp32-s3)) |

**EmberZNet radios (EZSP).** Every EZSP host (Linux, the Dongle Max, the
ZB-GW03, the S31's USB port, `hubctl`) takes EmberZNet 6.7 or newer, EZSP
8 to 19. EZSP 9 (EmberZNet 7.1.1), 13 (7.4.5) and 19 (9.1.0) are verified on
hardware, 18 (9.0.2) runs on a user's ZB-GW03; the rest is supported from the
SDK sources and the simulator. A network stored on a stick that the hub's records do not
own is **held**: kept off the air until you decide (Settings › Network:
*Adopt network*, typing `ADOPT`, or a new network; `network/adopt`,
`network/reset`). A sleepy device's queued commands go out at its next
poll when it polls at least every ~31 s; slower pollers get them after
their next report ([docs/ezsp-backend.md](ezsp-backend.md)).

## Remote radio

Either board can also run on a **remote radio**: a Zigbee radio behind a
serial-over-TCP bridge on the LAN (ESPHome `stream_server`, XZG/ZigStar,
Tasmota; Zigbee2MQTT's `tcp://host:6638`), e.g. the radio of an old ESP32
gateway too small for the hub ([docs/remote-radio.md](remote-radio.md);
Settings › Zigbee radio; ZRHP radios on both boards, EmberZNet (EZSP) on
the Dongle Max; Ethernet recommended, the bridges are unauthenticated plain
TCP).

## Image variants and memory

Hardware/backend requirements and the feature/readiness matrix:
[Firmware profiles and coordinator backends](coordinator-profiles.md);
what has run on which image, its updater's trust and the ways back:
[Compatibility and recovery](compatibility.md).
Moving from Zigbee2MQTT or ZHA without pairing the devices again:
[Migrating from Zigbee2MQTT or ZHA](migration.md). Devices that join
with an install code (or its QR code): [Install codes](install-codes.md)
(with a zigbee-rs radio from NCP 0.1.8 on).

The S3 images use the safeboot layouts ([docs/safeboot.md](safeboot.md)).
Standard images use the features `mqtt-lite,log-warn,ota`
without the remote radio (4 MB) and
`mqtt,advanced,ota-store,json-migration,catalog-fetch` (8 MB): normal ZCL,
Tuya and Green Power devices, groups/scenes/bindings, local automations,
the catalog, WebSocket/HA and the MQTT bridge in both (its own client on
4 MB, ESP-IDF's esp-mqtt on 8 MB), the Zigbee device OTA server in both,
and on 8 MB the reader of 0.4.x's JSON device records and the catalog's
own download. The manual ZCL/Tuya console and live frame tap are the
optional `advanced` feature; an image without it answers those API
requests with `unsupported`. `hub/info.advanced` reports whether they are
present. The Zigbee device OTA server (`ota`; `ota-store` adds the image
store in the 8 MB layout's `hubdata` and implies it) is in every
image: the 4 MB images have it for streamed images (the Updates tab or
Home Assistant serves the file) and, to make room, no reader of 0.4.x's
JSON device records (to keep a 0.4.x board's devices with
`tools/flow/s3_relayout.py`, start 0.5.0's app first). The network
health's extras (`health-extras`: the NCP's counters and tables, the
energy scans and the light scan, a device's hours) are in every image but
the 4 MB S3's, whose Health tab has the devices' links and the score
([docs/network-health.md](network-health.md)).

```sh
RUSTUP_TOOLCHAIN=esp tools/build-hub-firmware.sh --layout 4mb --locked
# Only the octal variant, or an advanced 4 MB image:
RUSTUP_TOOLCHAIN=esp tools/build-hub-firmware.sh --layout 4mb --psram octal --locked
RUSTUP_TOOLCHAIN=esp tools/build-hub-firmware.sh --layout 4mb --locked -- --features advanced
```

Every image marks its features and PSRAM mode in the binary;
`tools/release-images.py` refuses an image whose marker differs from its
board entry (e.g. an 8 MB build left in the 4 MB target directory).

Quad/Octal is the fitted memory's interface, not a PSRAM capacity; 2, 4, 8
and 16 MB PSRAM get the same limits: seven HTTP sockets, 128 KiB queued per
WebSocket client (384 KiB in all). A subscription snapshot goes as the
fragments of one WebSocket message, each made once the earlier ones are
sent, so it needs no large contiguous buffer. `hub/system` reports
`memory_mode`, the image's `build` (features, PSRAM mode) and these
`limits`.

Every image detects PSRAM at boot. Without it (the image was built for the
other interface, or the module has none) the application is **not
started**: on the lab N4R8 board a Quad image left ~35 KB of internal heap
and crashed as soon as clients connected, since the application's data and
the Wi-Fi/lwIP buffers otherwise live in PSRAM. The hub core keeps the
Zigbee network (NCP session, host store); the web page, `/api` (HTTP 503,
`psram_missing`) and the console's `info` say which image to flash.
Classic ESP32 gateways without PSRAM (SMLIGHT SLZB-06, untested) get images
built without PSRAM support, whose application runs from internal RAM in
the experimental no-PSRAM profile (`docs/no-psram.md`: limits,
measurements, what is missing). Gateways with only 4 MB of flash and no
PSRAM (HamGeek HMG-01 Plus, experimental: a first unit ran `zrh-lite-znp`) get the **lite edition**
(`zrh-lite` on the zigbee-rs NCP, `zrh-lite-znp` on TI's Z-Stack;
`docs/lite-edition.md`): one backend, no MQTT or TLS, Ethernet or Wi-Fi
one at a time, its own limits, updates through the S3's updater built
for the classic ESP32 (safeboot layout). The SONOFF Zigbee Bridge Pro
(4 MB flash, 2 MB PSRAM, Wi-Fi only; field-reported: a tester's unit runs 0.7.x, its 0.6.0 PSRAM failure was fixed in #201) gets the lite edition's
ZNP image built with PSRAM support, `zrh-zbbp`, with the PSRAM profile's
limits (`docs/zbbridge-pro.md`). The AVATTO GW90-TI (16 MB flash, PoE
Ethernet, CC2652P, its in-package PSRAM unusable; field-reported on 0.7.x) gets the lite
edition's ZNP image on a 16 MB safeboot table, `zrh-gw90`, with the full
catalog's bank slots and the Zigbee OTA image store in its 8 MiB
`hubdata` (`docs/avatto-gw90.md`). The eWeLink ZB-GW03 (EACHEN ZbBridge
Pro Ethernet: 4 MB flash, no PSRAM, LAN8720, an EFR32MG21 with EmberZNet
6.7.8 on V1.2, 7.4.5 or 9.1.2 on V1.4; field-reported on 0.7.x) gets the lite edition's EZSP image, `zrh-gw03`,
with the EZSP backend alone (`docs/zb-gw03.md`). The Egony S3-MG21 coordinator (an
ESP32-S3FH4R2 Super Mini with 4 MB flash and 2 MB quad PSRAM on Egony's V5LAN carrier,
Wi-Fi only, an EFR32MG21 with an EmberZNet NCP; untested) gets `zrh-s3-mg21`, the
gateway firmware with the EZSP backend alone on the S3's 4 MB safeboot table, with MQTT
and Zigbee OTA (`docs/egony-s3-mg21.md`). The SONOFF Dongle Max CC2674P10
(Dongle-MP10: an ESP32-S3R8 with 16 MB flash and 8 MB octal PSRAM, a CC2674P10 with
SONOFF's Z-Stack coordinator, CH390 SPI Ethernet with PoE; field-reported on 0.7.x) gets `zrh-mp10`, the
gateway firmware with the ZNP backend and the CH390 on the S3's 16 MB safeboot table, with
the full edition's features (`docs/sonoff-dongle-mp10.md`). The LilyGO T-ETH-Lite ESP32 (an
ESP32-WROVER-E with 16 MB flash and 8 MB PSRAM, RTL8201 Ethernet, an external CC2652
module on its headers; untested) gets `zrh-teth`, `zrh-gw90`'s ZNP image built with PSRAM
support, and the LilyGO T-Internet-POE (4 MB, no PSRAM, LAN8720) gets `zrh-tipoe`,
`zrh-lite-znp` on its profile, both from CI only until they are released; the
rest of LilyGO's T-ETH series has board files without an image yet (`docs/lilygo-t-eth.md`). The SONOFF Zigbee Bridge Pro Gen2
(ZBBridge-PR2: ESP32-S3 with 16 MB flash and 8 MB octal PSRAM, an ESP32-H2,
Wi-Fi only) gets `tbr-hub` built for its pins, `zrh-pr2`, on
the same 16 MB table, with the zigbee-rs NCP on its H2
(`docs/sonoff-zbbridge-pr2.md`); and, opt-in, `zrh-pr2-matter`, the same
with a Matter bridge (experimental, Matter test certificates: Home
Assistant needs its Matter Server's test-net DCL option; its own update
channel; `docs/matter-bridge.md`).
