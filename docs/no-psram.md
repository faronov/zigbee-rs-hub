**English** | [Русский](no-psram.ru.md)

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
profile with smaller limits of its own; so does the AVATTO GW90-TI
(16 MB, its in-package PSRAM unusable: [avatto-gw90.md](avatto-gw90.md)),
whose image is the lite edition's ZNP image on a 16 MB table, and the
eWeLink ZB-GW03 (4 MB, an EFR32MG21: [zb-gw03.md](zb-gw03.md)), whose image
is the lite edition's with the EZSP backend alone. Images for them are built without PSRAM
support (`CONFIG_SPIRAM` off, `firmware/gateway/sdkconfig.no-psram`), and
the application runs from the ESP32's internal RAM with the
`hub_core::resources::Resources::NO_PSRAM` limits. An image built for
PSRAM that finds none still does not start the application.

## The profile

| Limit | With PSRAM | No PSRAM | Why |
|---|---|---|---|
| Devices (`max_devices`) | no limit | 24 | each device is internal RAM (~2–2.5 KB, measured below) |
| Devices' interview knowledge in RAM (`cold_cache`) | every device's | 4 devices' (the lite edition: 2) | the others' is read from their stored record when needed ([Cold device data](#cold-device-data)) |
| Joining (`join_min_free`) | always | only with 56 KiB of internal RAM free | a 40 KiB margin plus one more device; checked when joining opens and at every device added while it is open (it then closes) |
| Diagnostics frames (`diag_frames`, `diag_frames_bytes`) | 50 per device | 8 per device, 3 KiB for all (the lite edition: 1 KiB) | 12 B each plus the payload; over the budget the device holding the most loses its oldest |
| Network map kept for every client | ≤ 96 KiB | none | the requester gets its map; `network/topology` with `refresh: false` answers `null` |
| Passive network map (`passive_paths`) | 256 devices | 32 devices (the device limit and 8; the lite edition 33, ZNP and EZSP 41) | 40 B each, RAM only ([network-map.md](network-map.md)) |
| Network health (`health_devices`, `health_hours`) | 256 devices, 24 h | 32 devices (as the map), 6 h (the lite edition: 3 h) | 440 / 152 B each (lite: 104 B), RAM only ([network-health.md](network-health.md)) |
| Groups, scenes and bindings (`groups_bytes`) | no limit | 5 KiB in all (`zrh-gw03`: 8 KiB) | about 52 B a group member, 350 B a group, 0.1 KB a scene, 16 B a binding ([below](#groups-scenes-and-bindings)) |
| Group, scene and binding requests at a time (`group_requests`) | no limit | 8 | a request out takes ~250 B until it is answered |
| HTTP sockets | 7, LRU purge | 3, no purge | one browser, one integration, one short request |
| WebSocket queue per client / all | 128 / 384 KiB | 16 / 32 KiB | with less than 20 KiB of internal RAM free (`ws_min_free`) a client that is behind is closed before its budget is full; with less than 32 KiB (`load_min_free`) clients are not told more of an import or adoption, nothing is queued behind what a client has not taken, a snapshot waits (up to 8 s), and a device with new attributes is not resolved again; with less than 12 KiB, or no block for two of them, the next piece of a snapshot or list waits, and a client that has waited 8 s for one is closed; snapshots are sent to one client at a time |
| Requests waiting per client / all (`ws_in_client_bytes`) | 64 / 160 KiB | 20 / 36 KiB | room is reserved before a frame is read: a client whose frame does not fit is closed (1013), [device-support.md](device-support.md) 14.1 "Flow control" |
| Snapshot pieces | 8 KiB | 4 KiB | |
| Built-in example catalog | yes (~90 KB) | no, and not built into the image (~5.7 KB of flash less; hub-app feature `examples`) | definitions come from the catalog store (shards fetched by clients) |
| MQTT bridge | always | starts with 48 KiB free | `mqtt/status` names the refusal |
| Zigbee OTA streams | 4 | 1 | |
| Application thread stack | 32 KiB (40 until 0.7.4) | 28 KiB (32 until 0.7.4) | the deepest path, with the recursions' stated depths, 23.8 KB with PSRAM, 22.5 KB without (`tools/check-gateway-stacks.sh`, 4 KiB kept for calls through trait objects; [below](#the-application-threads-28-kib)); high water 22.8 KB measured at idle in 0.6.0, before the app's construction left its stack |
| EZSP worker / ZNP worker stacks | 12 / 11 KiB (16 / 12 until 0.7.4) | the same | their deepest paths 7.9 / 6.2 KB, with 4 KiB kept |
| ZRHP host core's threads: driver / lifecycle (with the coordinator's pump) / reader | 7 / 7 / 3 KiB (internal RAM either way; 32 / 12 KiB and an 8 KiB pump thread before) | 7 / 7 KiB, no reader (the driver reads the UART, rung by its event task) | their deepest paths 5.6 / 3.8 / 1.6 KB with 1 / 3 / 1 KiB kept for the interrupt frame and the calls through trait objects (`tools/check-gateway-stacks.sh`, `tools/zrhp-stacks.sh`); driver high water 4.4 KB measured. A remote radio's driver gets at least 7 KiB (`BUILT_LINK_STACK`: its link built in its allocation, 1.3 KB of frame; 20 KiB before the link's payload arenas; checked in CI on zrh-slzb06 with `remote-radio`) |
| Log ring (`hub/logs`, `log_ring_bytes`) | 3 KiB | 2 KiB (the lite edition: 1 KiB) | |
| HTTP server | at the first address | at boot | its stack is taken while the heap is in one piece |
| Wi-Fi station (board with Ethernet) | fallback after 10 s without an Ethernet address, kept up | off: Ethernet only (`net eth off` from the next boot: Wi-Fi only) | the full station (WPA3: 45–54 KiB, measured when it also had Wi-Fi Enterprise) and Ethernet do not fit together; the lite edition's smaller station falls back with 68 KiB free, one interface at a time ([lite-edition.md](lite-edition.md#network-ethernet-or-wi-fi)) |
| RAM-only store (no data region) | 128 KiB | 32 KiB | no 128 KiB block without PSRAM: the boot aborted |

ESP-IDF settings of the profile (`sdkconfig.no-psram`): no PSRAM; Wi-Fi
(the fallback uplink) with 4 static RX buffers, at most 16 dynamic RX and
TX buffers, no A-MPDU on transmit, a 4-frame RX block-ack window, 16
management buffers, no soft-AP; TCP send buffer and window of 3 segments.
The gateway settings under it (`firmware/gateway/sdkconfig.defaults`)
leave out what no image uses: Wi-Fi Enterprise and with it the TLS client
and server it linked, mbedTLS features beyond the Dongle Max's TLS
client, directories, termios and `/dev/null` in the VFS, per-tag log
levels.
The image keeps S32C1I for Rust's atomics (atomic on internal DRAM;
`firmware/espapp/src/alloc.rs`; not `zrh-gw03`, `zrh-lite` and `zrh-lite-znp`, whose Rust heap is partly
in IRAM, [iram-heap.md](iram-heap.md)) and counts the Rust heap.

At the device limit `network/permit_join` answers `device_limit`; a device
that joins anyway (through a router still open) is not added; stored
devices beyond the limit are not loaded and stay stored (an image with
PSRAM loads them). Below `join_min_free` it answers `low_memory`, and a
device added while joining is open with less free closes joining (event
`join_closed`, topic `network`). Devices restored at boot or imported
are bounded by the device limit only.

### Groups, scenes and bindings

A hub without PSRAM keeps groups with their members, scenes and bindings
in 5 KiB of its memory, `zrh-gw03` with its IRAM heap in 8 KiB
(`hub/system` `limits.groups_bytes`). What is counted is what their heap
takes on the ESP32: six rooms of four lamps and a group of all 24 take
just under 5 KB, with two scenes in each and four remotes bound to rooms
about 7 KB. A new group, member, scene or binding over the limit is
refused with `no_space`; the message says what is used and how many more
members fit. What is stored already is always loaded, also over the limit.
A backup's or an import's groups may take as much as the hub held before,
or the limit where that is more; groups beyond it are left out whole and
named in `groups_left_out`. A binding table read from a device keeps the
entries that fit, its `error` says how many.

At most 8 of the requests that make them are out at a time, the oldest
first; the others wait as `pending`. For a sleeping device four more wait
in its queue. After a restart the unconfirmed ones go through the same
limit.

The NCP health watchdog (device-support 14.6) runs as with PSRAM, with
the same thresholds and its backoff kept in the store. Its state is
under 1 KB (on a 32-bit build 264 B for the decision, 80 B for the EZSP
worker's last report), on threads this profile does not shrink: the ZRHP
core's `hub-lifecycle` thread (7 KiB here, 12 KiB with PSRAM; it also
resumes the session and writes the store; its deepest path is checked in
CI) and the EZSP worker (12 KiB). The ZRHP driver thread (7 KiB here)
only counts answers and timeouts and ticks it once a second. On the SLZB-06 it resets the radio through GPIO33.

The heap figures of a no-PSRAM image (`hub/system` `heap`, `info`, the
guards) count byte-accessible internal RAM only: the classic ESP32's
`MALLOC_CAP_INTERNAL` also holds 30–55 KB of IRAM that only 32-bit loads
reach (`zrh-gw03`, `zrh-lite` and `zrh-lite-znp` use it as a second heap for Rust data, counted apart in
`heap.iram`: [iram-heap.md](iram-heap.md)). `hub/system` `heap.rust` has the Rust heap, `build.psram` is
`none`, `memory_mode` `no-psram`, `limits.max_devices` the limit. The
console's `mem`, `mem reset` (a new minimum and Rust peak) and `mem
regions` show the internal heap in bytes.

### The application thread's 28 KiB

0.6.0's lite images had 28 KiB too, and overflowed into the heap on an
AVATTO GW90-TI: a shard commit stored a definition, the device was
resolved again, and the definition was decoded 33 KB deep
([avatto-gw90.md](avatto-gw90.md)). What bounds that stack now
(`tools/check-gateway-stacks.sh`, every image in CI):

- **That path is in the check.** The catalog service's requests
  (`ApiExtension`) and the catalog's lookups in a resolution (`Catalog`)
  are calls through trait objects; `tools/stack-edges.txt` adds them.
  From the thread's root through `CatalogService::install_shard`,
  `Hub::reresolve`, `resolve`, `FetchedCatalog::load` and `load_cbor` to
  the decoder's deepest call it takes 19.7 KB on `zrh-lite`,
  `zrh-lite-znp` and `zrh-gw03`, 20.4 KB on `zrh-gw90` and 20.7 KB on
  `zrh-slzb06`.
- **Its recursions have stated depths** the code enforces: an entity and
  its part (2: the decoder refuses a part of a part), template
  parameters 9 levels (deeper is dropped), a client's JSON 20. The
  cascade of refused requests, a recursion without a bound in 0.6.0, is
  gone.
- **The other calls through trait objects stay above its deepest point.**
  Resolved by trait in the images' vtables (the store and its flash, the
  coordinator, the platform, expressions and what they read, the inflater,
  the generic layer) and added to the graph, they leave the worst path of
  every image as it is. The 4 KiB kept besides are for the rest
  (formatting, drops, C callbacks).
- The deepest path of all is a configure's `reinterview` asked for by an
  automation: 22.3–22.5 KB of the 24 KiB the check allows. More fails CI.

## SMLIGHT SLZB-06 (untested)

`firmware/slzb06` (`zrh-slzb06-<version>`) runs the gateway firmware with
`hub_core::profile::SLZB_06M` (the SLZB-06M's: EFR32MG21, EZSP; the
family's other radios have profiles of their own, `boards/boards/smlight/`):
pins from SMLIGHT's open ESP32 firmware (smlight-dev/slzb-06-firmware
`src/config.h`) and xyzroe/XZG (`src/const/hw.cpp`, board "SLZB-06"),
**not checked on a unit**.

| Function | Pins |
|---|---|
| Ethernet | LAN8720, MDIO address 1, MDC 23, MDIO 18, 50 MHz in on GPIO0, oscillator power GPIO16 |
| Radio UART | ESP32 TX 17, RX 5, 115 200 Bd, no RTS/CTS (ASH honours XON/XOFF) |
| Radio reset / bootloader | GPIO33 / GPIO32, both active low |
| UART switch | GPIO4, driven low (radio ↔ ESP32) from the first instructions |
| Button | GPIO35, active low, no internal pull-up |
| LEDs | GPIO12 (the MTDI strap) and GPIO14: not driven |

Backend: EZSP for SLZB-06M (EFR32MG21, EmberZNet 6.7 or newer: EZSP 8+)
and SLZB-06Mg24; the TI models (SLZB-06, -06p7) need the ZNP backend,
which `zrh-slzb06` does not include (it runs ZRHP and EZSP;
[znp-backend.md](znp-backend.md)). The NCP update path (Gecko bootloader
through GPIO32/33) is unverified.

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

Thread stacks (high water at idle, then): application 22.8 of 32 KiB, ZRHP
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
read one device at a time. The devices' interview knowledge read from
their records when needed ([Cold device data](#cold-device-data)) brings
the engine to 2.8 KB per device (catalog 3.7 KB), the app on the host
(16 devices, 4 devices' knowledge in RAM) to 6.9 KB (7.9 KB with every
device's knowledge in RAM; both with the network health's link
history). The engine memory work that followed (every image: diagnostics
frames under a budget without PSRAM, one-pointer interned texts, lighter
store index entries, a slimmer device shell and 32-byte entity states,
compact entity definitions, resolutions and dispatch tables shared by the
devices of a model) brings the engine to 1.9 KB per device (catalog
2.3 KB; without `cold-data`, as with PSRAM, 2.7 / 3.0 KB with 8 frames)
and the app on the host (the profile's 24 devices,
`crates/hub-app/tests/no_psram_heap.rs`) to 5.3–5.5 KB (6.2–6.4 KB with
every device's knowledge in RAM). The profile's device limit follows: the RAM
its first 16 devices took at ~4.05 KB each (with their link history and
8 frames) holds 24 at ~2.57 KB per catalog device with its link history,
the frames a fixed 3 KiB.

## Cold device data

What the interview learnt of a device and only the interview, configure,
resolution and diagnostics read is its **knowledge**
(`hub_devices::know`): the fingerprint (Basic strings and versions,
endpoints and their clusters), the node descriptor, the active endpoints,
the values of the attributes the resolution reads (Basic, descriptions,
colour capabilities, thermostat limits, battery ratings), the configure
results and the configure hash. All of it is in the device's stored
record (`dev/<id>`, the compact record of `hub_devices::record`). Without
PSRAM the engine keeps the knowledge of the `cold_cache` devices it used
last (4; the lite edition 2), and drops another device's once the store
holds its record unchanged (compared by length and hash, no read); when
it needs it again it reads the record (one flash read of ~150–400 B and
its decoding; nothing is kept on the heap beyond the decoded knowledge).
Only the images without PSRAM are built with this (cargo feature
`cold-data` of hub-app and hub-devices: the lite edition's images
(`zrh-lite`, `zrh-lite-znp`, `zrh-zbbp`, `zrh-gw90`, `zrh-gw03`) and
`zrh-slzb06`; about 18 KB of code). The images with PSRAM (the S3 hubs,
the Dongle Max) and the Linux hub are built without it: every device's
knowledge stays in RAM and none of that code is in them (they stay
within 0.5 KB of their size before: the shared accessors). The reads:

- for a change (an interview step, a configure result, an identity read,
  a rejoin, the first frame after a start: the configure ops queued before
  the restart): read into RAM, written by the registry with the record,
  then dropped again;
- to look at it (the device page, `devices/diagnostics`,
  `definitions/scaffold`, a re-resolution, `groups/endpoints`): read for
  that answer and dropped.

What stays in RAM is what a device's frames, its entities, availability,
the API's device and entity records and the WebSocket snapshot use every
time: its address, its identity (`Ident`: manufacturer, model, software
build, hardware version, power, logical type, the endpoints with their
profile, device ID and a few cluster flags, the GP identity), the
resolution's layers and flags, the entities and their states, the
attribute keys and the values frames update (measured values, metering
and electrical scaling), the diagnostics, the user's settings. So frames,
ticks, the snapshot and the registry's sweep read no record: a device's
knowledge is read when something changes it or a client looks at it.

| Operation (30 devices, lite cache, 32-bit build on the host) | Time | Records read |
|---|---:|---:|
| Attribute report | 8.8 µs | 0 |
| WebSocket snapshot (devices, entities, groups) | 1.8 ms (catalog devices 4.3 ms) | 0 |
| Device page (`devices/get` and `devices/diagnostics`) | 105 µs (78 µs before) | 2 |
| `devices/reconfigure` of one device, with its answers | 0.22 ms | 1 |
| Re-resolving every device (a catalog change) | 2.2 ms (2.1 ms before) | 28 |
| Interview of a new device | 0.8 ms | 0 |
| Registry sweep (every device's record made and compared) | 0.08 ms (0.54 ms before) | 0 |
| A start: each restored device's knowledge | dropped again at once | 0; 1 at the device's first frame |

On the classic ESP32 (measured on the Dongle Max with a no-PSRAM build:
240 MHz, flash DIO at 40 MHz, one device's knowledge read 20 times) a
record read costs ~5.6 ms: 1.1 ms to read a 190 B record from the
journal and 4.5 ms to decode it (the code runs from flash, and the flash
cache's misses take most of that time). So the device page takes ~11 ms
more, a reconfigure ~6 ms more, and a re-resolution of 30 devices
~170 ms more. Dropping a device's knowledge (its record made twice and
compared) takes 8 ms and gave back 0.75 KB of the Rust heap. Over 5
minutes of the device's reports, the WebSocket snapshot and idle time,
nothing was read.

Safety:

- Knowledge leaves RAM only when the store holds exactly the record the
  engine would write. A change is kept in RAM until the registry wrote it
  (event-driven within 2 s, else at the sweep); a refused write (`storage
  full`, the records of another network) keeps it in RAM.
- A power cut while a record is written leaves the previous record or the
  new one (journal records are committed after their read-back); the
  knowledge comes back from whichever it is.
- A record that cannot be read or decoded when the knowledge is needed
  gives knowledge rebuilt from the identity in RAM: the device keeps
  working (its frames, entities and commands use nothing else) and its
  record is not written from that. While the store hides the network's
  records (another network's, until adopted or cleared) the device waits
  for them, and `devices/reinterview` answers `busy`. Otherwise the record
  is read once more at the next tick (a flash read error); if it still
  cannot be read the device gets the warning
  `record_unreadable` and is interviewed again. The record is not written
  until that interview is done, which writes it anew.
- The persisted format is unchanged: a record written with the knowledge
  out of RAM is the one written with it in RAM.

`hub/system` `app.knowledge` (API 1.11): `in_ram`, `cache`, `loads`
(records read into RAM for a change), `reads` (read for one answer),
`failed`, `evictions`. Tests: `HUB_COLD_STRESS=1 cargo test -p
hub-devices --features cold-data` and `-p hub-app --features
zrhp,cold-data` run every scenario with each device's knowledge out of
RAM whenever its record holds it; the answers, events and stored records
are the same (the app's baseline goldens included).

## What is missing

- **The 40 KB margin.** On the proxy (Wi-Fi, ZRHP) it is not met even with
  one device. An SLZB-06 on Ethernet without Wi-Fi and on EZSP (one
  12 KiB worker instead of the ZRHP host core's four threads) should have
  roughly 50–60 KB more (estimate, not measured), i.e. room for a few
  devices; `join_min_free` stops joining where the heap ends, whatever
  the board.
- **Per-device RAM.** ~2.1 KB per device (engine 1.8 KB without the
  frames' fixed budget, store index 0.11 KB, passive map 0.04 KB, link
  history 0.15 KB; 32-bit, generic devices; Tuya and other catalog
  devices 2.6 KB) with the interview knowledge read from the records
  ([Cold device data](#cold-device-data)); ~3.0 / 3.9 KB before the
  engine memory work (without the link history), ~3.9 / 4.7 KB before
  that. 50–64 devices need ~1.5 KB each. What is
  left per device: the device shell (~0.3 KB: 296 B inline), the
  entities (48 B each: 0.3 KB for a plug or sensor, 0.7 KB for a TRV with
  15), the attribute keys and values (0.14–0.25 KB; the measured values
  entities also hold are still kept: a re-resolution seeds new entities
  from them and `definitions/scaffold` lists them), the diagnostics
  (configure statuses and counters, 0.1–0.2 KB), and the shared entity
  definitions (one copy per model, ~0.2 KB per entity of a catalog
  model).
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
