# No-PSRAM profile (classic ESP32 gateways)

**Status: experimental.** The profile and the SMLIGHT SLZB-06 board
profile build and are host-tested; the SLZB-06 image has not run on a
unit. On the only hardware measured (the SONOFF Dongle Max with its PSRAM
switched off, a proxy), the hub runs with one device but **does not reach
the 40 KB margin**; see [Measurements](#measurements) and
[What is missing](#what-is-missing).

Gateways such as the SMLIGHT SLZB-06 family have a classic ESP32 with
16 MB of flash and no PSRAM. Those with 4 MB of flash get the lite
edition ([lite-edition.md](lite-edition.md)), which builds on this
profile with smaller limits of its own. Images for them are built without PSRAM
support (`CONFIG_SPIRAM` off, `firmware/gateway/sdkconfig.no-psram`), and
the application runs from the ESP32's internal RAM with the
`hub_core::resources::Resources::NO_PSRAM` limits. An image built for
PSRAM that finds none still does not start the application.

## The profile

| Limit | With PSRAM | No PSRAM | Why |
|---|---|---|---|
| Devices (`max_devices`) | no limit | 16 | each device's records and models are internal RAM (~15 KB, measured below) |
| Joining (`join_min_free`) | always | only with 56 KiB of internal RAM free | a 40 KiB margin plus one more device |
| Diagnostics frames per device | 50 | 8 | 12 B each plus the payload |
| Network map kept for every client | ≤ 96 KiB | none | the requester gets its map; `network/topology` with `refresh: false` answers `null` |
| Passive network map (`passive_paths`) | 256 devices | 24 devices | 40 B each, RAM only ([network-map.md](network-map.md)) |
| Network health (`health_devices`, `health_hours`) | 256 devices, 24 h | 24 devices, 6 h | 440 / 152 B each, RAM only ([network-health.md](network-health.md)) |
| HTTP sockets | 7, LRU purge | 3, no purge | one browser, one integration, one short request |
| WebSocket queue per client / all | 128 / 384 KiB | 16 / 32 KiB | |
| Snapshot pieces | 8 KiB | 4 KiB | |
| Built-in example catalog | yes (~90 KB) | no | definitions come from the catalog store (shards fetched by clients) |
| MQTT bridge | always | starts with 48 KiB free | `mqtt/status` names the refusal |
| Zigbee OTA streams | 4 | 1 | |
| Application thread stack | 40 KiB | 32 KiB | high water 22.8 KB measured |
| ZRHP driver thread stack | 32 KiB | 12 KiB | high water 4.4 KB measured |
| Log ring (`hub/logs`) | 3 KiB | 2 KiB | |
| HTTP server | at the first address | at boot | its stack is taken while the heap is in one piece |
| Wi-Fi station (board with Ethernet) | fallback after 10 s without an Ethernet address, kept up | off: Ethernet only (`net eth off` from the next boot: Wi-Fi only) | the full station (WPA3, Enterprise, roaming: 45–54 KiB) and Ethernet do not fit together; the lite edition's smaller station falls back with 68 KiB free, one interface at a time ([lite-edition.md](lite-edition.md#network-ethernet-or-wi-fi)) |
| RAM-only store (no data region) | 128 KiB | 32 KiB | no 128 KiB block without PSRAM: the boot aborted |

ESP-IDF settings of the profile (`sdkconfig.no-psram`): no PSRAM; Wi-Fi
(the fallback uplink) with 4 static RX buffers, at most 16 dynamic RX and
TX buffers, no A-MPDU on transmit, a 4-frame RX block-ack window, 16
management buffers, no soft-AP; TCP send buffer and window of 3 segments.
The image keeps S32C1I for Rust's atomics (atomic on internal RAM;
`firmware/espapp/src/alloc.rs`) and counts the Rust heap.

At the device limit `network/permit_join` answers `device_limit`; a device
that joins anyway (through a router still open) is not added; stored
devices beyond the limit are not loaded and stay stored (an image with
PSRAM loads them). Below `join_min_free` it answers `low_memory`.

The NCP health watchdog (device-support 14.6) runs as with PSRAM, with
the same thresholds and its backoff kept in the store. Its state is
under 1 KB (on a 32-bit build 264 B for the decision, 80 B for the EZSP
worker's last report), on threads this profile does not shrink: the ZRHP
core's `hub-lifecycle` thread (12 KiB in every image; it also resumes
the session and writes the store) and the EZSP worker (16 KiB). The ZRHP
driver thread (12 KiB here) only counts answers and timeouts and ticks
it once a second. On the SLZB-06 it resets the radio through GPIO33.

The heap figures of a no-PSRAM image (`hub/system` `heap`, `info`, the
guards) count byte-accessible internal RAM only: the classic ESP32's
`MALLOC_CAP_INTERNAL` also holds 30–55 KB of IRAM that only 32-bit loads
reach. `hub/system` `heap.rust` has the Rust heap, `build.psram` is
`none`, `memory_mode` `no-psram`, `limits.max_devices` the limit. The
console's `mem`, `mem reset` (a new minimum and Rust peak) and `mem
regions` show the internal heap in bytes.

## SMLIGHT SLZB-06 (untested)

`firmware/slzb06` (`zrh-slzb06-<version>`) runs the gateway firmware with
`hub_core::profile::SLZB_06`: pins from xyzroe/XZG (`src/const/hw.cpp`,
board "SLZB-06"), **not checked on a unit**.

| Function | Pins |
|---|---|
| Ethernet | LAN8720, MDIO address 1, MDC 23, MDIO 18, 50 MHz in on GPIO0, oscillator power GPIO16 |
| Radio UART | ESP32 TX 17, RX 5, 115 200 Bd, no RTS/CTS (ASH honours XON/XOFF) |
| Radio reset / bootloader | GPIO33 / GPIO32, both active low |
| UART switch | GPIO4, driven low (radio ↔ ESP32) from the first instructions |
| Button | GPIO35, active low, no internal pull-up |
| LEDs | GPIO12 (the MTDI strap) and GPIO14: not driven |

Backend: EZSP for SLZB-06M (EFR32MG21, EmberZNet ≥ 7.4) and SLZB-06Mg24;
the TI models (SLZB-06, -06p7) need the ZNP backend (in progress). The
NCP update path (Gecko bootloader through GPIO32/33) is unverified.

Flash layout (`firmware/slzb06/partitions.csv`, written over USB with the
bootloader; CI builds `zrh-slzb06-full.bin` for 0x0):

| Partition | Offset | Size |
|---|---|---|
| nvs | 0x9000 | 24 KiB |
| otadata | 0xF000 | 8 KiB |
| phy_init | 0x11000 | 4 KiB |
| ota_0 | 0x20000 | 6 MiB |
| ota_1 | 0x620000 | 6 MiB |
| files | 0xC20000 | 3 712 KiB (the Dongle-M's map: claim record, `hubdata`, Zigbee OTA store, NCP image) |

The self-update (`firmware/*`, Home Assistant's update entity) takes
images of the running family only (`zrh-slzb06`). No release asset and no
web-flasher entry until a unit has run it.

Before a support claim: run `board`, `info`, `mem` and `hub` on a unit
with Ethernet, check the switch level and the button, form a network on
EZSP, measure the heap with Home Assistant connected.

## Measurements

SONOFF Dongle Max (ESP32-D0WDR2-V3) with the PSRAM unused: the donglem
image built with `sdkconfig.no-psram` (a proxy for the SLZB-06's ESP32),
the zigbee-rs ZRHP NCP 0.1.5 on its MG24, one device (an ESP32-C6
sensor), Wi-Fi (the unit has no Ethernet cable). Bytes of byte-accessible
internal RAM.

| Point | Free | Rust heap |
|---|---:|---:|
| Heap at start (5 regions) | 298 456 | |
| Before the hub | 275 KiB | 2 KiB |
| Hub started (app, ZRHP host core, threads) | 158 KiB | 36 KiB |
| Wi-Fi station started | 104 KiB | 36 KiB |
| HTTP server started | 99 KiB | 40 KiB |
| Idle, Wi-Fi up | 24 KB (min 4 KB during the start) | 68 KB |
| Home Assistant-like session and a browser (page, snapshot, six requests) | min 2.1 KB, one failed 1.5 KB allocation (lwIP) | peak 86 KB |

Static DRAM: `.dram0.data` 16 248 B, `.dram0.bss` 17 248 B; IRAM code
94.8 KB (5.6 KB less than with PSRAM support).

Before this profile's cuts (the limits PSRAM-less images had before) the
application started but aborted out of memory when Wi-Fi started; the next
boot's Wi-Fi failed with `ESP_ERR_NO_MEM`. With the Ethernet driver
started as well (the Dongle Max's own configuration) the proxy aborts
when Wi-Fi connects. The Wi-Fi station alone takes 54 KiB.

Thread stacks (high water at idle): application 22.8 of 32 KiB, ZRHP
driver 4.4 of 12 KiB, ZRHP reader 1.6 of 4 KiB, ZRHP pump 3.4 of 8 KiB,
console (main) 5.4 of 8 KiB, lwIP 1.9 of 4 KiB, Wi-Fi task 2.6 of 6 KiB.

Per device (the engine on a 32-bit build, a simulated plug, light or
sensor with seven entities): 19.7 KB before this profile; 12.7 KB after
it (the resolution no longer keeps a second copy of each resolved entity,
−5.1 KB; 8 diagnostics frames instead of 50, −1.9 KB), plus ~2–3 KB of
records in the store's RAM copy and last values. On the host (64-bit) the
app held 22 KB per device (`crates/hub-app/tests/no_psram_heap.rs`).
Shared entity definitions and a lean device shell (every image) bring the
engine to 7.0 KB per device with 8 frames (Tuya and other catalog
devices: 8.7 KB), the app on the host to 11.3 KB; compact entity states,
attribute caches, configure records and frames to 3.7 KB (catalog
4.5 KB), the app on the host to 7.2 KB. The store keeps an index of its
records instead of a copy (a device's records, ~2.2 KB of JSON, took
4.2 KB of RAM: 150 B now); the registry and last values are written and
read one device at a time.

## What is missing

- **The 40 KB margin.** On the proxy (Wi-Fi, ZRHP) it is not met even with
  one device. An SLZB-06 on Ethernet without Wi-Fi and on EZSP (one
  16 KiB worker instead of the ZRHP host core's four threads) should have
  roughly 50–60 KB more (estimate, not measured), i.e. room for a few
  devices; `join_min_free` stops joining where the heap ends, whatever
  the board.
- **Per-device RAM.** ~3.8 KB per device (engine and store, 32-bit, 8
  frames) bounds a hub without PSRAM to ~25 devices beside its other
  needs. 50–64 devices need ~1.5 KB each: still to come is less of each
  device's interview and configure knowledge in RAM (the device shell,
  attribute cache and configure records, read from the device's stored
  record when needed). That is an engine change for every image.
- **Journal capacity.** A device's record is ~1.4–2.6 KB of JSON. The
  journal compacts one sector at a time and its records may fill most of
  it: the first 128 KiB hold ~36 devices of 2.1 KB (50 of 1.4 KB); on the
  SLZB-06 (and the 8 MB S3, the Dongle Max) the journal extends into the
  192 KiB `hubdata` has beyond its areas once the records need it: ~100
  devices (136 of 1.4 KB). Past that, records are refused (`storage
  full`); more needs a compact record encoding or more flash for the
  journal.
- **Wi-Fi.** A no-PSRAM image runs the station only while Ethernet has no
  address and enough memory is free, and de-initialises it when Ethernet
  comes back (`docs/lite-edition.md`, "Network"); `net eth off` leaves
  the Ethernet driver out for Wi-Fi-only use.
- **On a unit:** the SLZB-06 pins, the LAN8720, the UART switch, the
  button, EZSP on the MG21/MG24 at 115 200 Bd with XON/XOFF, the NCP
  updater, the first boot's claim of a blank `files`, the self-update.
