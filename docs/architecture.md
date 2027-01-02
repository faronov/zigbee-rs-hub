**English** | [Русский](architecture.ru.md)

# Architecture and development notes

How the hub is built, how it got here, and what was measured on the way.
This is developer documentation; to install and use the hub, start with
the [README](../README.md).

## Overview

A standalone Zigbee hub in Rust for the **Espressif Thread Border Router /
Zigbee Gateway board** (ESP32-S3 host + ESP32-H2 radio). The H2 runs the
[zigbee-rs](https://github.com/faronov/zigbee-rs) NCP; the S3 runs the hub and
talks to it with **ZRHP v1** (zigbee-rs host protocol, spec:
`docs/book/src/advanced/host-protocol.md` in zigbee-rs) over the board UART.

ZRHP stays a USB/UART protocol (no network transport). The hub's own external
interface will be a WebSocket JSON API.

The same hub application also runs on the **SONOFF Dongle Max** (classic
ESP32 + EFR32MG24 with SONOFF's stock EmberZNet NCP) through the EZSP
backend ([docs/dongle-max.md](dongle-max.md)), and **on Linux**
(`zigbee-rs-hub`: a daemon with a USB or a TCP radio, a container image
and a Home Assistant add-on, from hub 0.5.0; [docs/linux.md](linux.md)).

## Phases

| Phase | Content | Status |
|---|---|---|
| **0** | S3 firmware `tbr-bridge`: USB ↔ H2 UART bridge with esptool auto-reset, so the H2 can be flashed and spoken to from a desktop; flash backups of both chips | **done**: bridge 0.2.2 on the board; esptool through the auto-reset, verified backups of both chips, spinel round trip; S3 reflash cycle through hwlab without buttons; RTS/CTS on the reserved lines, measured up to 2 Mbaud (see the [bridge status](thread-br-board.md#bridge-status-and-history)) |
| **1** | ZRHP host on the S3 using `zigbee-zrhp` (`std`): session, ARQ, credits, resume; H2 NCP lifecycle: flash-size detection, `FW_*` updates streamed into the H2's inactive slot with trial boot, confirm and **H2-side rollback** (A/B slots; the S3 stores no NCP images); H2 ROM-loader recovery only as a manual path with an operator-supplied image | **in progress** (branch `phase1`): host core `hub-ncp` tested against a simulated NCP, `hubctl` on macOS, `tbr-hub` firmware (hub mode + the bridge as default mode); on hardware: resets/resume, soak, `FW_*` update with rollback and confirm, `tbr-hub` on the S3 (see "Phase 1 status") |
| **2** | Standalone hub: host-backed tables (paging, host store journal), WebSocket JSON API, Wi-Fi and W5500 Ethernet, PTA coexistence enabled automatically while Wi-Fi is up | **in progress** (branch `stage2`): engine on the host core, device registry in `hubdata`, WebSocket JSON API on a desktop (`hubctl serve`) and on the S3 over Wi-Fi, catalog verifier, 8 MB production / 4 MB dev layouts; the S3 application build is 2.1 MiB, see "Stage 2" |

## Repository layout

| Path | What |
|---|---|
| `crates/hub-devices` | Device/entity engine (`std`, sans-IO): ZCL/ZDO codec, interview, generic tier, resolution, entity runtime, Tuya EF00, Green Power and GP bindings, WebSocket API model; golden scenarios and property tests |
| `crates/hub-coord` | Coordinator backend boundary (`std`, no backend protocol crate): requests and outcomes, events, errors, capabilities, network identity, the administration traits, and the APS/Green Power types the engine exchanges (re-exported by `hub-devices`); see `docs/coordinator-boundary.md` |
| `crates/hub-core` | Portable `no_std` core: board wiring (`board`) and board profiles (`profile`: Thread BR, SONOFF Dongle-M), flash layouts (`layout`), buffer limits (`resources`), esptool DTR/RTS → EN/BOOT logic (`lines`), re-export of `zigbee-zrhp` behind feature `zrhp` (git dependency on faronov/zigbee-rs, pinned rev) |
| `crates/hub-web` | The embedded web UI: a static page (`web/index.html`) and the tabs it loads on demand (`web/ui/*.html`), gzip-compressed by `build.rs` |
| `crates/hub-ota` | Zigbee OTA Upgrade server (cluster 0x0019): OTA file format, streamed images, image store (a flash region of `hubdata` or `files`), server state machine, simulated OTA client ([`docs/ota.md`](ota.md)) |
| `crates/hub-app` | Stage 2: the engine on a coordinator backend (`Backend`: ZRHP with feature `zrhp`, EZSP with `ezsp`), transport, device registry in the host store and its ownership (`NcpNv` decision for EZSP), app thread with the API sessions, catalog verifier (trusted keys) |
| `crates/hub-ezsp` | ASH + EZSP host for EmberZNet NCPs (EZSP 8–18), simulated NCP, the EZSP coordinator backend ([`docs/ezsp-backend.md`](ezsp-backend.md)) |
| `crates/hub-znp` | TI MT (ZNP) host for Z-Stack 3.x.0 coordinator firmware (CC2652P/P7, CC1352P, CC2674P10), simulated Z-Stack NCP, the ZNP coordinator backend ([`docs/znp-backend.md`](znp-backend.md)) |
| `crates/hub-zigate` | ZiGate host for the Hub NCP ABI image of zigate-jn5169-firmware (NXP JN5169), simulated image, the ZiGate coordinator backend of the Linux daemon ([`docs/zigate-backend.md`](zigate-backend.md)) |
| `crates/hub-mqtt` | Zigbee2MQTT-compatible MQTT bridge: topics, payloads and exposes from the hub's entities, HA MQTT discovery, the bridge thread with reconnects; a desktop MQTT client and a test broker |
| `crates/hub-ncp` | Phase 1: portable ZRHP host core (`std`): link driver, sessions/resume, client API, NCP lifecycle, `FW_*` streaming, host store journal, simulated NCP (`sim`) |
| `crates/hub-host` | The hub on a general-purpose OS (`hubctl`, the Linux daemon): HTTP server with the web UI and the WebSocket API, the NCP on a serial port (flow control, DTR/RTS reset) or a remote radio over TCP, simulated devices |
| `firmware/linux` | `zigbee-rs-hub`, the Linux daemon: configuration, data directory, radio and backend (auto detection), systemd unit, udev rules, Dockerfile ([docs/linux.md](linux.md)) |
| `tools/hubctl` | Phase 1: `hub-ncp` on a desktop: the real NCP through the bridge, or `--sim`; the hub app on the EZSP simulated NCP (`--backend ezsp --sim`) |
| `fuzz/` | cargo-fuzz (libFuzzer, nightly) targets of the parsers: NCP frames (ASH/EZSP, MT, ZRHP), ZCL/ZDO from devices through the engine, the WebSocket API, mDNS answers, OTA files, backups and migration files, the store journal, definition banks; a workspace of its own, CI workflow `fuzz.yml` ([fuzz/README.md](../fuzz/README.md)) |
| `firmware/bridge` | Phase-0 S3 firmware (`tbr-bridge`, esp-idf-svc + esp_tinyusb); also a library, the default mode of `tbr-hub` |
| `firmware/hub` | Phase-1 S3 firmware (`tbr-hub`): bridge mode (default) and hub mode; 4 MB / 8 MB partition tables for provisioning |
| `firmware/espapp` | ESP-IDF glue shared by the hub firmwares (`zrh-espapp`): PSRAM heap, panic recorders, flash windows, HTTP server, WebSocket API, log ring and SNTP, catalog flash, MQTT transport |
| `firmware/gateway`, `firmware/donglem` | SONOFF Dongle Max (classic ESP32 + EFR32MG24) firmware: the hub app on the EZSP or the ZRHP backend (chosen at boot), its data on SONOFF's `files` partition after a claim, Ethernet/Wi-Fi, self-update, the MG24's firmware replaced through its Gecko bootloader (EmberZNet ⇄ the zigbee-rs NCP; not yet on hardware), LED, button (permit join), MG24 lines and probes, return to SONOFF's firmware; runs on SONOFF's unchanged partition table (`docs/dongle-max.md`) |
| `firmware/s31hub` | ESP32-S31 hub (`zrh-s31hub`, step H4 of the hosted S31 track): the hub app on `zrh-espapp` with the zigbee-rs ZRHP NCP in process on the S31's 802.15.4 radio (`esp-idf-radio`, `ncp-coordinator-app`; the hub's ZRHP backend over an in-memory pipe), RGMII Ethernet (YT8531), optional Wi-Fi station; a workspace of its own on ESP-IDF v6.1.1 and an upstream nightly for `riscv32imafc-esp-espidf`, every other image staying on v5.5.6 ([docs/esp32-s31.md](esp32-s31.md)) |
| `tools/make-app-image.sh` | ELF → ESP app image (same `elf2image` arguments as ESP-IDF; `CHIP=esp32` for the Dongle-M, `CHIP=esp32s31` for the S31), optional size limit |
| `tools/make-otadata.py` | One `otadata` sector selecting an OTA slot (the Dongle-M's first flash) |
| `tools/check-s32c1i.sh` | Fails if Rust code in a firmware ELF has an S32C1I compare-and-set (SCOMPARE1 written, then S32C1I within 4 instructions in one straight run; in each function's own bytes, from its symbol's address and size; not on literal words; Rust by line table or mangled name). Data decoded as instructions (lone S32C1I/SCOMPARE1) is listed, not counted. CI runs it on every S3 and Dongle-M ELF and on a positive control (`tools/s32c1i-control`, built with S32C1I: each of its six atomics must be found) |
| `tools/check-iram-heap.py` | Fails if an image whose Rust heap is partly in the ESP32's IRAM (`zrh-gw03`, `zrh-lite`, `zrh-lite-znp`) has an instruction that corrupts data there: S32C1I, an FPU load or store and the like in Rust code, or in C and assembly without a reason in `tools/iram-heap-c.txt`; or code it could not read ([iram-heap.md](iram-heap.md)) |
| `tools/cargo-4mb.sh`, `tools/short_calls.py` | Build of the 4 MB images with direct calls in the Rust code, and the comparison of the linked image with one LLVM's own assembler gives ([short-calls.md](short-calls.md)) |
| `tools/size-report.py` | Firmware size breakdown of an ELF: bytes per ESP-IDF component / library and per Rust crate (flash code, rodata, IRAM, DRAM), largest symbols |
| `tools/flow/` | Reserved-line check, RAM-only H2 UART test program and the flow-control measurements (`reserved_lines.py`, `h2-uart-test/`, `flow_test.py`); button-free S3 reflash `S3_MAC=<MAC> s3_reflash.sh IMAGE TAG [4mb-dev or 8mb]` (the app offset comes from the partition table on the device via `s3_partition.py`; a different layout is refused) |
| `docs/device-support.md` | Device support design: tiers, definition format, expression language, self-description, Green Power, entity model, budgets |
| `docs/ota.md` | Zigbee OTA Upgrade server: behaviour, image store, clients and the online index, NCP findings, OTA files for zigbee-rs devices |
| `definitions/examples/` | Example device definitions (YAML source form) |
| `tools/herdsman-coverage/` | Coverage and size measurement of zigbee-herdsman-converters definitions (Node + Python) |
| `tools/zdefc-proto/` | Python prototype of the definition compiler (YAML → CBOR, expression bytecode) |

## Framework choice: esp-idf-svc (`std`), not esp-hal

The hub needs, on the S3: Wi-Fi and W5500 Ethernet, TLS, an HTTP server with
WebSocket upgrade, PSRAM-backed heap, NVS/OTA, a USB device stack and a UART
driver with an IRAM/DMA RX path. ESP-IDF ships all of them as maintained,
production-used components (`esp_wifi`, `esp_eth` W5500 driver, mbedTLS,
`esp_http_server` with WebSocket support, SPIRAM malloc, `app_update`,
TinyUSB, UART driver with `CONFIG_UART_ISR_IN_IRAM`), and esp-idf-svc gives
safe Rust access with `std` (threads, `std::sync`, `std::net`). `zigbee-zrhp`
already has a `std` feature for exactly this host. esp-hal + embassy is
attractive (no C, async), but the WebSocket hub would have to assemble Wi-Fi
(esp-radio), W5500 (embassy-net-wiznet), TLS and an HTTP/WS server from
younger crates, so esp-idf-svc is the practical base. The same choice is
already recorded in the ZRHP spec (12.4).

esp-idf-svc is pinned to exactly `=0.54.2` in every firmware crate (the
images' sizes, stacks and atomics are checked against that build). The MQTT
transport (`record_error` in `firmware/espapp/src/mqtt.rs`) takes the cause
of an esp-mqtt error event (CONNACK return code, ESP-TLS error, socket
errno) from 0.54's `EventPayload::Error(&EspMqttError)`.

## Device support (design summary)

Specification (draft, design only): [`docs/device-support.md`](device-support.md),
example definitions: [`definitions/examples/`](../definitions/examples/),
measurement tools: [`tools/herdsman-coverage/`](../tools/herdsman-coverage/),
compiler prototype: [`tools/zdefc-proto/`](../tools/zdefc-proto/).

- **Three tiers, none of them needs a hub reflash.** (a) Generic ZCL: after the
  interview the hub creates entities from the standard clusters (On/Off, Level,
  Color, sensors, IAS, metering, battery, thermostat, covers, locks…) and sets up
  binding/reporting, like ZHA. (b) Declarative definitions (data, not code):
  match on manufacturer/model/fingerprint (masks included), manufacturer
  attributes, Tuya EF00 datapoints, commands/events, and a small expression
  language compiled to verifiable loop-free bytecode. (c) YAML → deterministic,
  hashed CBOR; YAML is compiled on the client only (CLI and WASM in the UI), the
  hub accepts CBOR; a generator from zigbee-herdsman-converters reports its
  coverage.
- **Layer precedence:** user definition > device self-description > catalog >
  generic; the catalog may demote the self-description of a known-broken
  firmware.
- **Catalog:** separate repository `faronov/zigbee-rs-definitions`, GitHub
  releases (manifest, 256 shards, banks for 4 MB and 8 MB), Ed25519 signature
  with a key kept in GitHub Actions secrets. The 4 MB bank holds only fully
  translated definitions, chosen by popularity (model mentions in Z2M/ZHA
  issues, `tools/herdsman-coverage/popularity.py`); 4 MB boards also get
  64 KiB for user and downloaded definitions, 8 MB boards get 2 × 576 KiB banks
  and 128 KiB of local definitions.
- **zigbee-rs uses manufacturer code 0x6D6B** (no CSA registration planned; the
  collision risk is documented): self-description cluster Device Schema 0xFC6B,
  settings 0xFC6C. The schema is served in 48-byte chunks through plain Read
  Attributes and generated at build time from `#[derive(ZclSettings)]`.
- **Green Power:** the sink runs on the NCP (`NCP_SINK`, security level 0x00
  with a UI warning for unsecured GPDs); the hub parses `EVT_GP_*`:
  identification by SrcID/DeviceID/Manufacturer+Model ID, a generic GP tier,
  GP definitions (FlowerX GP, BGT1 GP, the zigbee-rs GP sensor and switch), a
  Model ID allocation table under 0x6D6B; every report refreshes last_seen and
  state. Translation on the NCP is only a possible future local fallback.
- **Entity model maps 1:1 onto Home Assistant** (platforms, device/state class,
  units, config/diagnostic), so a future HA integration is a thin bridge.
- **Measured** on zigbee-herdsman-converters 26.130.0 (4,664 definitions):
  55.1 % fully declarative (generic 41.7 % + Tuya 13.4 %), another 26.1 % need
  vendor templates (order: Hue light — one template covers 583 —, then Lumi,
  then Tuya specifics), 18.8 % are arbitrary JS. Tuya DP tables are 79 %
  declarative.
- **Sizes:** simple definitions are 120–320 B of CBOR; a 256 KiB bank holds
  ~2,000 compressed definitions (~83 B per definition in a deflate block,
  ~226 KiB total); on 8 MB a 576 KiB bank holds everything translatable
  (~365 KiB).
- **Engine** ([`crates/hub-devices`](../crates/hub-devices/README.md), host
  tests only so far): interview → fingerprint → resolution → entities with
  stable uids `<device>:<endpoint>:<key>`, the generic ZCL tier with
  reporting defaults, definitions loaded as zdefc CBOR through `zdef`
  (expressions on the zdef VM), Tuya EF00 with time sync and the magic
  packet, self-description over ZRDS chunks, Green Power (generic tier, GP
  definitions, GP bindings, which the hub runs), availability, events, and the WebSocket API model. It is
  sans-IO behind a `ZigbeeTransport` trait; the adapter to the phase-1 host
  core is the next step.

## Phase 1: ZRHP host (`hub-ncp`, `hubctl`, `tbr-hub`)

One host core, two places: on macOS against the real NCP through the
bridge (fast development loop) and on the S3 talking to UART1 directly.

```text
 hubctl (macOS)  ── serial ── tbr-bridge CDC 0 ── UART ──┐
                                                         ├── H2: ZRHP NCP
 tbr-hub (S3, hub mode) ── UART1 921 600 RTS/CTS ────────┘
      both: hub-ncp = driver (zigbee-zrhp Link) + lifecycle (Hub) + store
```

### `crates/hub-ncp`

| Piece | What it does |
|---|---|
| `transport` | `PortRx` (reader thread) / `PortTx` (driver: writes, line rate, RTS/CTS; `line_rate` for the link's pacing: a UART's rate, also behind a USB bridge; 0 on the NCP's own USB), `NcpControl` (EN/BOOT), in-memory pipe |
| `driver` | One thread owns `zigbee_zrhp::link::Link<8, 8>` (embedded profile: RX window 8, LOG credit 0, BULK 2; credits returned on delivery). Once a session is up it grants LOG 2, so the NCP's log reaches the hub's (`network/ncp_log`; not the backend probe, which leaves the NCP's boot records to the backend). It answers `EVT_NCP_READY` with `SYS_NEGOTIATE` + `SYS_GET_INFO` itself (a second `SYS_NEGOTIATE` sets `host_caps` bit 4, `EVT_CHILD_POLL`, when the first answer shows NCP capability bit 25), then reports the session. Requests are **gated** until the lifecycle has resumed the NCP, bounded by the 20 s resume budget. A dropped session makes transmitted requests "in doubt": same NCP cookie (`PEER_RESYNC`) ⇒ re-sent with the same TID and `RETRY` (the NCP's retry cache answers), new cookie ⇒ `LINK_RESET` (delivery unknown, spec 6.5). Two-phase commands wait for their completion event (`EVT_APS_DATA_CONFIRM`, `EVT_NETWORK_STATE`). Without a session the driver cycles 921 600 + RTS/CTS → 460 800 without flow control; on a UART the link paces itself by the line rate (ZRHP ACK-first, RTO floor) |
| `lifecycle` (`Hub`) | Seamless resume on every session: UART flow-control mismatch (NCP without RTS/CTS ⇒ host flow off), store identity (`ncp_ieee`), NCP cookie, `table_epoch`, NCP flash size (`SYS_GET_INFO.flash_size`, decision N4: picks the H2 slot size, 1.875 MiB on 4 MB, 896 KiB on 2 MB, so oversized images are refused before `FW_BEGIN`); network ownership (adopt into an empty store, refuse to touch a different network, report a lost one); `NWK_INIT` with the checkpoint-log floors (`last + 9 × fc_stride`); replay of host endpoints and the permit-join remainder; `TBL_SYNC`; NCP firmware check. Operations: `form` (PAN ID, EPID and key chosen and persisted by the hub, then `NWK_FORM`), `permit_join`, `add_endpoint`, `send_aps`, `fw_update`, `fw_confirm`, `reset_ncp` (soft/EN), `enter_rom_loader`. Maintenance (`netops`): `energy_scan`, `change_channel` (store follows the new channel and update ID), `set_tx_power` (persisted, replayed on every resume), `diag_counters`, `ncp_status`, the coordinator's neighbours/routes/children (all pages), `backup_export` / `backup_restore` (ZRHP record streams, spec 9; the restored network is adopted with its counters as floors), `leave_reset` |
| `inventory` | Devices the NCP already knows: `TBL_READ` of the `DEVICE` table, `DIAG_GET_CHILDREN` and `DIAG_GET_NEIGHBORS` (paged; previous children skipped; `UNSUPPORTED_COMMAND` tolerated and reported), merged by IEEE with the store's device records, the coordinator left out |
| `fw` | `FW_BEGIN` → `FW_WRITE` (two in flight, resynchronised on `next_offset`) → `FW_FINISH` → `FW_ACTIVATE`, straight from the source (file, upload); the S3 keeps no NCP image. The next session confirms the hub's own trial image with `FW_CONFIRM` after the network resumed, or reports the H2 bootloader rollback. Trial images the hub did not activate are not confirmed (another host may own them) |
| `store` | Host store journal (spec 3.4/8.8): 32 × 4 KiB ring, records `len, type, commit, payload, CRC-32C`, committed by clearing the commit byte after a read-back; two-generation snapshot + deltas, compaction above half the ring. Holds the store identity, the owned network (incl. key), the FC checkpoint log (every 4th checkpoint persisted), a device registry, the pending NCP update and the host endpoints. Backends: `hubdata` partition, a file, RAM |
| `sim` | Simulated NCP (the real link on the NCP side, scripted command set incl. A/B slots, trial boot and rollback, energy scan, channel change, TX power, DIAG tables and counters, backup export/restore, remote routers answering Mgmt_Lqi/Mgmt_Rtg; any command can be made `UNSUPPORTED_COMMAND`) for the tests and `hubctl --sim` |

Phase 1 sets `FC_CHECKPOINTS | RETRY_CACHE`, not `HOST_TABLES`
(host-backed tables and link keys are phase 2): `TBL_LOOKUP` is answered
`NOT_FOUND`, `TBL_WRITEBACK` `STORAGE_ERROR`.

### `tbr-hub` (S3)

| Mode | What runs |
|---|---|
| **bridge** (default; no NVS key) | `tbr-bridge` (0.2.7) unchanged: same USB identity and ports, CDC 0 bridge, console on CDC 1 |
| **hub** | `hub-ncp` on UART1 (921 600 + RTS/CTS, IRAM ISR, 16 KiB RX ring), H2 EN/BOOT on GPIO7/8; CDC 0 idle; console on CDC 1 with `hub …` commands; the bridge commands that touch the H2 UART or EN/BOOT are refused. An H2 that has not answered 10 s after the hub's start (left in its ROM loader by a flash cut short) gets one EN pulse with BOOT released, logged; never when it answered, after `hub rom`, or over an NCP image being activated. Later the NCP health watchdog resets an H2 that stops answering (device-support 14.6) |

Console additions: `mode`, `mode bridge|hub` (persisted in NVS `hub/mode`,
reboot), `mode hub once` (one boot in hub mode, any later reset returns to
the persisted mode), `hub [status]`, `hub echo [n]`, `hub form [channel]`,
`hub permit <s>`, `hub fw slots`, `hub fw confirm`, `hub ncp reset [hard]`,
`hub crash` (a deliberate panic), `hub rom` (manual NCP recovery: reboot into the bridge with the H2 in its ROM
loader, then esptool on CDC 0 with an operator-supplied image). USB recovery
(`s3 usj`, 1200 bps touch, mount timeout, crash safe mode) is the bridge's,
in both modes; a persisted hub restarts after a crash and leaves it to the
safe mode only in a crash loop. Back to the bridge: `mode bridge` on the
console (CDC 1), or `s3 usj` and reflash.

The host store uses the `hubdata` partition when the table has one
(`firmware/hub/partitions-4mb.csv`, `partitions-8mb.csv`; the 4 MB / 8 MB
layouts in [S3 flash layout](thread-br-board.md#s3-flash-layout)) and checks that the table fits the detected flash; with the
stock table on the hwlab board it falls back to RAM. Flashing a new
partition table is a separate, explicit step.

### `hubctl` (desktop)

```sh
cargo run -p hubctl -- --sim status                     # simulated NCP
cargo run -p hubctl -- --sim form --channel <11-26>
hubctl --serial /dev/cu.usbmodem<MAC>1 --read-only status   # real NCP, observe only
hubctl --serial … --store hubdata.bin form --channel <11-26>      # store in a file
hubctl --serial … fw-update ncp.bin --version 0x00010100           # stream, trial boot, confirm
hubctl --serial … soak 60                                          # echoes across NCP resets
hubctl --serial /dev/ttyACM0 --baud 1000000 soak 60 --echo-size 64 --echo-depth 8   # larger frames, 8 echoes batched
```

`--read-only` sends nothing that changes the NCP: handshake, negotiation
and read-only queries only (no `NWK_INIT`, `TBL_SYNC` or replay). The bridge
follows the host's rate and does RTS/CTS towards the H2 itself.

### Sizes (release, Xtensa Rust 1.90.0.0, ESP-IDF v5.5.1)

| Image | App image |
|---|---:|
| `tbr-bridge` 0.2.4 | 456 256 B |
| `tbr-hub` 0.1.0, ZRHP host core only (`--no-default-features`) | 664 560 B |

(Fat LTO at opt-level `z` since stage 2; 501 744 B and 738 416 B before. The
application build is in "Stage 2".)

The stock table's `ota_0` (1.6 MB) holds either.

### Phase 1 status

- Host tests (`hub-ncp`, against the simulated NCP over the shared link):
  negotiation and `SYS_GET_INFO`; formation with host parameters, NCP
  reboot with a request held across it, `NWK_INIT` with the floors of the
  logged checkpoint, endpoint replay; `RETRY` after a resync; `LINK_RESET`
  after a restart; APS data with its confirm; `FW_*` staged, trial boot,
  `FW_CONFIRM`; a rolled-back update reported; the store surviving a hub
  restart; journal compaction, power cuts at every 7th programmed byte and
  a torn record.
- Hardware, 2026-11-20, `hubctl --read-only` on macOS through bridge 0.2.2
  to the shared H2 NCP (quick checks only): session at 921 600 in ~15 ms,
  `SYS_NEGOTIATE`/`SYS_GET_INFO` (fw 0.1.0, 4 MB flash, RTS/CTS), the
  network up, slots (0: 0x00010000 running, 1: 0x00010001 inactive),
  frame counters; 200 `SYS_ECHO`s, mean 11.4 ms, worst 15 ms, no
  retransmissions (the NCP's ACK arrives ~7 ms after a request over the USB
  bridge; the host core adds < 1 ms, 0.7 ms against the simulated NCP).
- Hardware, 2026-11-20 (board handed over for the hub runs; H2 = master
  NCP BR image, its network formed, a C6 test sensor joined):
  - `hubctl` with a store on macOS through the bridge: adopted the NCP's
    network; a 600 s soak with three H2 EN resets from the bridge console
    found that a rebooted NCP reports its network **formed but down**
    (`network_state` 1) and `NWK_GET_INFO` has no PAN/EPID until
    `NWK_INIT`, so the hub took it for a foreign network and left it down.
    Fixed: a formed-down network is started first (`NWK_INIT` with floors),
    then compared. After the fix: 330 s soak with three EN resets, 28 856
    echoes, 0 failures, 3 echoes interrupted by the resets (outcome unknown,
    as specified), each resume ~200 ms with `NWK_INIT` from the store's
    floors; `reset` (SYS_RESET) and `reset --hard` (EN) resumed in < 1 s;
    the frame-counter floors move forward. The ~3 000 bad frames per run
    are the H2 boot log at the wrong baud during resets (2 without resets).
  - Permit join (30 s) and listen: the C6's temperature and humidity reports
    every 10–60 s. `hubctl serve` against the real NCP: WebSocket API up,
    but the engine knows no devices: devices that joined before the hub
    adopted the network are not imported from the NCP tables yet (gap).
  - `FW_*` with an ECDSA-P256-signed envelope (master 33cdace BR build,
    726 200 B, ~30.8 s at 921 600): staged in slot 1, trial boot, held
    unconfirmed (`--hold-trial`), reset → the H2 rolled back to slot 0 with
    the network and counters kept; second run with `FW_CONFIRM` → slot 1
    confirmed, survives a reset. Fixed: rollback is detected by slot and
    version (the NCP reports the digest of the staged ESP image, not of the
    envelope), and `Hub::shutdown` waits for a store commit in progress.
    H2 backup before the update: `esp32h2-br-flash-…-40f581eccab2`.
  - `tbr-hub` 0.1.0 core-only (521 632 B) in S3 `ota_0` of the stock table
    (hwlab backup and program, RTS reset): boots in bridge mode (the bridge
    works for the Mac as before); `mode hub once`: ZRHP session at 921 600
    with RTS/CTS, network owned (host store in RAM: the stock table has no
    `hubdata`), 200 echoes mean 11.3 ms / worst 15 ms (same as through the
    bridge: the NCP's ACK delay dominates), `hub ncp reset` resumed;
    `s3 reset` → bridge mode again.
- Not run on hardware yet: formation by the hub, joins handled by the
  engine, the application build on the S3 (needs the 4 MB dev partition
  table).

## Stage 2: the application on the host core (`hub-app`, branch `stage2`)

The device engine (`hub-devices`) runs on the ZRHP host core (`hub-ncp`):

| Piece | What it does |
|---|---|
| `convert` | ZRHP events → engine inputs (APS indications with source IEEE and group, admitted joins, `EVT_GP_*` incl. commissioned sink records and remote sink/translation tables); engine APS/GP requests → wire (`APS_DATA_REQUEST`, `GP_*` 0x0A01–0x0A0D) |
| `transport` | The engine's `ZigbeeTransport` on `hub_ncp`: APS data non-blocking (`Client::start`, held across an NCP resume, outcomes counted), GP/group/remove/permit-join as calls only while the session is ready |
| `registry` | Device registry in the host store journal (device-support 16.1): `dev/<id>` = deflated JSON `DeviceSnapshot` (identity, fingerprint, descriptors, attribute support and the values resolution reads, self-description fragment as zdef CBOR, user settings and entity overrides, configure hash/results, GP sink record), `udef/<id>` = user definitions. Written on device changes (2 s coalescing) and in a 30 s sweep; identical values are skipped and snapshots hold no measured values, so reports never write flash. The journal stores values > 2000 B as parts, applied only when complete |
| `laststate` | Last known values (`st/<id>`: entity states, `last_seen`, LQI, RSSI; 0.2–0.5 KB per device): a device at most every 15 min when its states changed, every 6 h for diagnostic-only changes, everything on a clean reboot or stop; restored at start with `attributes.restored: true` until the next report (the web UI shows them faded, HA gets the attribute) |
| `app` | One thread: engine, `ApiServer` sessions (any `SessionSink`), registry, 1 s tick; registers the hub endpoint 1 (HA profile) once (replayed by `hub-ncp` on every resume) and the coordinator IEEE; built-in catalog = the definition examples until a bank is installed (the catalog store and service: `catalog`); once per NCP session imports devices the NCP knows and the engine does not (joined before the hub adopted the network) and interviews them; after a start, reads the still-unknown states of restored devices once per NCP session, and again when a restore or adoption loads stored devices later (`refresh_unknown`, `hub/startup.rs`: at most 16 of these requests unanswered at a time, a mains device each second; a sleepy device gets the reads right after its next frame), since snapshots hold no measured values and a device may report only on change (the C6 sensor: temperature only after a 0.5 °C change or 15 min) |
| `catalog` | Trusted keys of the definitions catalog: **slot 0** = `keys/zdef-catalog-ed25519.pub.pem` (`ff931767…63c6a2`, kid `66f64ac1cbfc9e27`), **slot 1** reserved for a rotation (add the successor in a firmware release, sign with it, retire slot 0 later); `verify_manifest` / `verify_bank` (COSE_Sign1 Ed25519, `zdef`); the store in `hubdata` (`store`: bank slots A/B, active-bank record, manifest; `local`: fetched definitions; `data`: the partition, memory-mapped) and the service (`service`: chunked uploads of manifest, banks, web tools and shards, what clients should fetch, `catalog/*` API); `web`: the web tools served at `/zdefc/` |
| `admin` | Network and hub maintenance (API 1.2, device-support 14.6): energy scan with a channel recommendation that avoids the hub's own Wi-Fi channel, channel change, TX power, NCP diagnostics, the network map, Open Coordinator Backup export/restore, reset + form; Wi-Fi credentials, API token rotation, reboot, boot mode, system facts and a log tail through the platform. NCP work runs on job threads in two lanes, one job each (heavy: scans, map, channel change, backup/restore/reset; light: diagnostics, TX power; `busy` otherwise), so the app thread keeps serving |
| `jobs` | The job board: running jobs per lane, progress (time estimate, measured passes, the NCP's optional `EVT_SCAN_PROGRESS`), cancellation, the last result of each kind for clients that connect later |
| `ocb` | `zigpy/open-coordinator-backup` v1 ⇄ ZRHP record streams (byte orders and Z2M/zigpy quirks of ZRHP 9.1); the export is written as text, not a JSON tree (RAM) |
| `topology` | Network map: the coordinator's `DIAG_GET_NEIGHBORS`/`ROUTES`/`CHILDREN`, then Mgmt_Lqi_req/Mgmt_Rtg_req to every router found, breadth first; the passive map merged in |
| `paths` | Passive network map ([docs/network-map.md](network-map.md)): each device's path to the coordinator from Route Records and the last hop of its frames, no airtime; bounded (`Resources::passive_paths`), RAM only, aged out after 24 h |
| `automations` | Local automations (API 1.3, device-support 14.8): rules of triggers (entity state equals/not equals/above/below/changed (to a value)/reported (every report, for buttons that repeat a value), entity events incl. remotes and GP commands, device availability, a cron schedule, hub start), conditions (state, local time window, weekday, and/or/not) and actions (entity command, any allowed API request for groups/scenes, delay, notify, enable/disable a rule) on the app thread, sans-IO through a `World`; bounded (rules, runs, traces, runs per minute) with self-trigger loops stopped through a causal chain; delays on the monotonic clock, schedules wait for a synchronised wall clock; rules in the journal as `auto/<id>` (compact JSON, format `v` 1, or 2 for `reported` and `changed` to a value) |
| `platform` | `Platform` (what the app needs from the S3 or the desktop) and `LogRing` (a fixed-size ring of recent log lines) |

`hub-devices` gained `persist` (`snapshot_device` / `restore_device`) and
`ApiServer::pump_events`; `hub-ncp` gained key/value records, PTA
`coex_enable` following the Wi-Fi state (decision N7, replayed on resume),
`group_membership`, `remove_device`, `permit_join_on`. All zigbee-rs crates
are pinned to one revision (master `25de86d3`, tag ncp-v0.1.5).

**Desktop.** `hubctl --serial … --store hubdata.bin serve [--listen
127.0.0.1:8099] [--token T] [--hubdata FILE]` runs the application with its WebSocket JSON
API (`ws://…/`) and the catalog store in a 1 MiB `hubdata` image (RAM
without `--hubdata`); `hubctl catalog-push URL --token T [--from URL | --dir
DIR]` uploads the signed catalog to a hub; `hubctl ws-call URL --token T JSON…` is a minimal client;
`hubctl catalog-verify FILE…` checks catalog banks and `manifest.cose` with
the firmware's keys. `--sim` works for all of them.

**S3.** `tbr-hub` (hub mode) runs the application, the
WebSocket API on `ws://<ip>/api` (esp_http_server, one session per socket,
pushes through detached senders) once Wi-Fi credentials are stored
(console `wifi set <ssid> <password>`, `wifi`, `token`, `catalog`), and the
same API as JSON lines on CDC 0 while a host holds the port (a test path
without network).
`hub/info` returns the hub name, API version, features, current `seq`,
device/entity counts and, once the NCP session is up, `coordinator_ieee`,
`ncp_board` and `ncp_product` (the Home Assistant integration's unique ID).
The S3 implements the hub side of the maintenance API (1.2,
`firmware/hub/src/platform.rs`): `hub/wifi/set` stores the credentials in
NVS and the station reconnects with them at once, or starts if the hub
booted without any (console `wifi set` does the same in hub mode);
`hub/token/rotate` stores the new token in NVS; `hub/reboot`;
`hub/mode/set`; `hub/system` (internal heap free, minimum and largest block,
uptime, Wi-Fi SSID/IP/RSSI/channel, reset reason and kind); `hub/logs` from a 3 KiB
RAM ring of Rust log lines up to Info (Warn in an image built with the
feature `log-warn`; ESP-IDF's C logs are not in it),
stamped with the local time once SNTP has set the clock and the time
zone is applied, else with the uptime (`+S.mmm`). **Time:** SNTP
(`esp_sntp`, default `pool.ntp.org`, up to three servers) starts with the
first Wi-Fi connection; the S3 keeps its clock over a software restart, so
after the first synchronisation the time is known at boot (`source`
`rtc`). The engine's clock stays monotonic for its timers; API times
(`time`, `last_seen`, events) become Unix time through an offset once the
time is known (`time_synced`, `time_utc`). The hub endpoint serves the ZCL
Time cluster (0x000A: Time, TimeStatus Master|Synchronized|MasterZoneDst,
TimeZone, DstStart/End/Shift, StandardTime, LocalTime, LastSetTime) to
thermostats and clocks, and Tuya devices' time requests (EF00 0x24) get the
local time of the configured zone. **Crash reports** (API 1.7,
[`docs/crash-reports.md`](crash-reports.md)): a crash leaves a report
with the firmware that crashed (version, commit, ELF SHA-256), the crashed
boot, the reason, a backtrace, the log before it and, on the S3, its core
dump (`hub/crash*`; Settings › Diagnostics › Crashes); each release has
the ELFs that decode them. The energy-scan advice avoids the AP's channel. Maintenance jobs run on one
long-lived 12 KiB worker thread started with the app; a job that starts
while another runs (a diagnostics read during a scan) gets a thread of its
own, only while the internal heap has its stack in one block plus 16 KiB
(`busy`, "low memory", otherwise). Before, every job got a new thread: after
10 h of uptime the hwlab board had 51 KB free but no 12 KiB block, so every
job failed with `job thread: Not enough space (os error 12)`, and each
thread left about 300 B behind. With the worker (hwlab, 2026-11-22) the
heap stays level over repeated jobs; the jobs use at most 4 KiB of the
stack (high water logged after each job); a 5-pass scan with two sessions
reading diagnostics meanwhile runs, the extra reads are refused as low
memory. Kept job results take at most 8 KB. On the hwlab board (2026-11-21): `hub/system`, `hub/logs`,
`hub/reboot`, the network map (the C6 as the coordinator's child), backup,
and channel change to another channel and back (about 9 s each; the C6 followed within a
minute) work; `hub/wifi/set` and `hub/mode/set` were not tried on the shared
board. The first try of `network/diagnostics` there ran the heap out
(minimum free 12.7 KB, then an abort and a reboot: its result was a
serde_json tree, about 0.7 KB per counter object); maintenance results are
now written as text into the result frame with fallible allocation
(`no_space` instead of an abort). Afterwards: 46 counters in a 4 KB frame in
170 ms, minimum free heap 27.5 KB, 22 KB with the web UI's map scan and
three sessions.

**Definitions catalog.** The hub keeps the signed catalog of
`faronov/zigbee-rs-definitions` in `hubdata`, in one of two modes (API
1.11, device-support 9.6): `full` (the whole catalog as a bank: the
default on the 8 MB S3, the Dongle Max and the Linux hub) or `on demand`
(only the definitions of the devices present: without PSRAM, and the only
mode on the 4 MB S3 and the lite edition). Images with TLS (the 8 MB S3,
the Dongle Max, the Linux hub) download and update it themselves, with
pinned roots; for the others the release is mirrored to GitHub Pages
(`faronov.github.io/zigbee-rs-definitions/latest/`), and clients with
Internet access — the web UI, the Home Assistant integration, `hubctl
catalog-push` — fetch the files and upload them in resumable chunks
(`catalog/upload_chunk` + `catalog/commit`, targets `manifest`, `bank`,
`web`, `shard`; the Home Assistant integration does this in the background
for hubs without TLS). The hub streams each upload into flash (one chunk in RAM),
checks it in place (Ed25519 COSE signature of the manifest with the
built-in key and its version; the SHA-256 the manifest lists for every
other file; a bank also by its own signature and body hash, its
definitions when a lookup loads them) and switches banks A/B atomically (`hub_core::layout::HubdataMap`,
device-support 9 and 16). `catalog/status` tells clients what to fetch:
`wants` (a newer bank for this slot size, the web tools) and `missing`
(devices that resolve to generic only, with the shards holding their
keys; event `definition_needed`). Shards are checked against the installed
manifest, so the web UI installs the mirror's newer manifest (and the bank
and web tools it then wants) before fetching shards — for Find definition,
Fetch, and for `definition_needed` and on opening the Catalog tab when
`auto_update` is on — and once more after a shard refused as not matching,
retrying the shards once; an older or the same manifest is not uploaded,
an interrupted bank or web tools install of the installed release
continues where it stopped, and a busy hub gets one retry 30 s later.
Lookups read the memory-mapped bank:
format 2 banks (zdefc default since 2026-11-21) keep even their string
table in flash, so a lookup only allocates the inflater, a 4 KiB block
buffer and the decoded candidates (7.3 KB median, 33.7 KB for the largest
of 2 289 definitions). Tested on the host end to end (all upload targets,
an interrupted upload resumed, restart, anti-rollback, a corrupted bank;
`hubctl catalog-push` installed the real signed `catalog-2026.11.21` on the
simulated hub). On the BR board (S3 without PSRAM, 2026-11-21) `hubctl
catalog-push` installed the same release in 4 KiB chunks (the 218 KB bank in
about 10 s, commit 0.6 s; lowest free heap 24 KB with Wi-Fi, the NCP and a
joined device running); manifest and bank survive a reboot and
`definitions/get` reads the bank in place. Not yet run on hardware: the web
tools upload and a device resolved from the bank. Cost on the S3: app image
+119.5 KB (Ed25519/COSE verification ~32 KB, bank reader ~15 KB, store and
upload service ~50 KB), static RAM +32 B.

**Web UI.** `http://<ip>/` serves a static page (`crates/hub-web/web/index.html`:
HTML, CSS and JS, no framework, no CDN) that talks only to the WebSocket API
on `/api`: network (state, PAN ID, channel, extended PAN ID, NCP firmware,
IEEE and link), permit join with a countdown, compact device cards (picture,
name, availability; right under the title, in the same place on every card
and in the device page's order, battery, a signal dot and LQI, RSSI, last
seen and power source; then the main sensors, controls and events — a
remote's last action and when — with their live states; subscription to `devices`,
`entities` and `network`; every entity, here and on the device page, with an
icon of its kind as in Home Assistant and the Zigbee2MQTT frontend: Material
Design Icons, inline SVG in the text's colour, by device class, else key,
unit and platform, and by state for open doors, unlocked locks, alarms, low
batteries and lights that are on) and, one click on a card away, the device page
`#/device/<id>` (model, IEEE, NWK, LQI/RSSI, last seen, power source,
definition — its model and source, partial when the catalog could not
translate all of it —, every entity under a section header: sensors,
controls, events, configuration and diagnostic; rename, re-interview, find definition, bindings, reporting per
attribute — min and max in seconds, the change in the entity's units —,
diagnostics — what the device reported (Basic: manufacturer, model ID,
application/stack/HW version, SW build ID, date code, ZCL version, power
source; logical type, endpoints and clusters) and what the hub made of it
(definition and layers, catalog definitions this firmware cannot run,
unknown attributes, Tuya DPs), with the JSON of `devices/diagnostics`,
the record, entities and states to copy or download — and
remove with confirmation — the device is asked to leave and removed once
it confirms, "removing…" with Cancel meanwhile, "remove failed" with Force
remove when it does not answer —; back returns to the list where it was), controls for switches and lights (on/off, brightness), numbers,
selects and buttons, connection status with automatic reconnect; mobile
layout, light/dark from `prefers-color-scheme`. The page is split into
tabs (`#/devices`, …), listed in a sidebar on screens 900 px wide or more
and, on narrower ones, in a menu that the button ☰ (with the open tab's
title) opens over the page: each `<div class="tab" data-tab="id" data-title="…">`
in `<main>` becomes one, in document order, and `onTab[id]` runs when it is
shown, so a feature adds its own tab without touching the others. Every
page is a link to a hash route — `#/<tab>` (`#/automations` too, and
`#/definitions`, 0.5's `#/converters` and `#/conv` for the Catalog), a device's page `#/device/<id>` (0.4.3's
`#device/<id>` too), a group's `#/group/<id>`; any other shows Devices —:
the sidebar, device cards and names, groups, Green Power devices, binding
targets, the network log's and the map's device names and the back
arrows open in a new tab with Ctrl/Cmd/Shift, the middle button or "Open
in new tab", which lands on the page once it connects (after the token
prompt if needed); a plain click stays in the page (`hashchange`), and
Back and Forward work. Each tab is a WebSocket session of its own: the
hub (with PSRAM) serves 7 connections — tabs, Home Assistant, hubctl,
page loads — and drops the least recently used one for a new one, so a
tab dropped twice within a minute (reconnected at once in between, none
up 30 s since) says too many hub tabs or clients may be open, or the link
is weak (the hub also drops a client too slow for its queues), and
retries once a minute instead of dropping another at once (Reconnect: now)
until a connection stays up 30 s. The
rarely used tabs — Catalog (with the device definitions), the ZCL console and Updates — and
rarely used parts of others — Settings' migration wizard, the device page's
Diagnostics — are modules (`crates/hub-web/web/ui/<name>.html`: the tab's markup, then its
script; the tab's `data-mod`) that the page loads when the tab is first
opened, or when it needs one: the device page's Find definition and a
`definition_needed` event with fetching for new devices on load the
Catalog's code. They come from the hub (`/ui/<build>/<name>.js`, never
from the internet) as classic scripts run in the page's scope, and only of
the page's own build: the build hash is in the path (cached for good,
`immutable`) and in the module's first line, which the page checks before
running it, so a page left open over a firmware update reloads once instead
of mixing builds (an unknown path answers 404). An image without a module's
feature has neither the module nor its tab.
The **Green Power** tab (`#/gp`) opens and closes the GP commissioning
window (duration, proxies, exit on first pairing) with a countdown, lists the
GPDs in bidirectional commissioning, recent failures with their reason and the
GP devices (ID, type, security level, frame counter, sink mode, an
`unsecured` badge, remove with or without the proxies), and manages GP
bindings (create, edit, delete; the targets one still waits for) and the sink's security level and communication
mode (topic `gp`); API 1.2 added `gp/commissioning/status` and
`gp/config/get` for it.
The **ZCL** tab (`#/zcl`) is a console for writing and debugging
definitions: per device, endpoint and cluster (or any cluster ID) with an
optional manufacturer code it reads and writes attributes (the type comes
from a read or the resolved definition, or is given), configures and reads
reporting, discovers attributes and received/generated commands and sends
any cluster or foundation command with a hex payload; answers are shown
decoded. A live frame tail (topic `frames`, filter by cluster) and a Tuya
EF00 datapoint viewer (DP, type, value; send DP) follow the device; read
attributes and seen DPs can be copied as definition snippets
(device-support 14.7). In the standard images (feature `advanced`: the 8 MB
ones and the gateway) it is a developer tool: the tab appears with
**Developer mode** (Settings › Hub; `hub/developer/set`, kept by the hub,
`developer_mode` in `hub/info`, a `hub_updated` event tells the other open
pages) and the hub serves its module only then (403 otherwise,
`Cache-Control: no-cache` so a browser asks again). Developer mode only
shows the tab and serves its module: the console's API (`zcl/*`,
`tuya/send`, topic `frames`) stays available with the API token, which
already grants full control (Home Assistant services may use it). The
**developer edition** ("devtools": cargo feature `dev`, the
`tbr-hub-<ver>-8mb-devtools[-opi]` and Dongle-M devtools images; `edition`
`devtools` in `hub/info`, `standard` otherwise) always has it, without
the switch, and adds **Device Lab** to ZCL. It records the selected
device's live `frames` in the browser, not on the hub. The 4 MB images
have no developer tools.

The **Groups** tab (`#/groups`) creates, renames and deletes Zigbee groups,
adds and removes member endpoints (ZCL Groups, with their state: pending,
ok, failed, or waiting for a sleepy device to wake), switches the group's
light or switch entity (one groupcast per command), stores the members'
current state as a scene, recalls, re-captures and removes scenes, and
identifies the group; each device page has a **Bindings** section: the
device's binding table (read with Mgmt_Bind_req), pending requests, and
bind/unbind of a source endpoint's clusters (presets remote → light: On/Off,
Level, Color) to a device endpoint or a group (topic `groups`,
device-support 14.9).
It asks for the API token
once (console `token`; a link ending in `#token=…` stores it too) and keeps
it in the browser. `build.rs` minifies the page line by line (indentation,
blank lines and `//` comment lines in the script and style; `src/minify.rs`,
which refuses constructs it cannot keep intact) and the modules alike, gzips
each at build time (deterministic, pure Rust, no node toolchain) and derives
strong ETags and the build hash (in every image variant the page must stay
within 48 KiB gzipped, `hub_web::PAGE_BUDGET`, each module within its
`MODULE_BUDGETS` entry and the page with all its modules within
`TOTAL_BUDGET`, 77 KiB — `DEV_TOTAL_BUDGET`, 79 KiB, in the developer
edition, devtools; 81 and 83 KiB, `REPORT_TOTAL_BUDGET` and
`REPORT_DEV_TOTAL_BUDGET`, in the variants with the problem reports,
feature `report`, which the 4 MB images leave out —, checked by the crate's tests, which also run every module in
Node in one scope with the page); the hub answers
`Content-Encoding: gzip`, `Cache-Control: no-cache` for the page and `304` on a matching
`If-None-Match`. `hubctl serve` serves the same page on `/` and its modules
(the WebSocket on `/api`; `--features dev` builds the developer edition,
devtools), so the UI can be tried on a desktop, also with `--sim`. API 1.1
added what the page needed: `network/info`, the `network` topic
(`permit_join`, `network_state`), `time` in it for relative times, and `nwk`
in device records (device-support 14.2); the header and the hub facts
(coordinator IEEE, API version, counts) come from `hub/info`.

**Maintenance API (1.2).** Network settings and upkeep over the same
WebSocket (device-support 14.6): `network/energy_scan` (per-channel energy,
the channels under the hub's own Wi-Fi channel marked, a recommendation),
`network/active_scan` (the Zigbee networks around: PAN ID, EPID, LQI, permit
join; the scans and the map run as background jobs: the request answers
with a job ID, progress and results come as events, `network/jobs` lists
the running ones, `network/job/cancel` stops them), `network/change_channel`, `network/set_tx_power` (re-applied after every NCP
restart), `network/diagnostics` (NCP status incl. PTA, DIAG counters, frame
counters, host link counters), `network/topology` (map from the
coordinator's tables and Mgmt_Lqi/Mgmt_Rtg over the air), `network/paths`
(the passive map: each device's path from the traffic, no airtime;
[docs/network-map.md](network-map.md)), `network/health` and
`devices/health` (each device's hourly LQI/RSSI, route changes, rejoins
and failed deliveries, a weak-link flag, a score with its reasons, and
outside the 4 MB image the NCP's counters, tables and energy scans; the
web UI's Health tab;
[docs/network-health.md](network-health.md)),
`network/backup` / `network/backup/last` / `network/restore` (Open ZigBee
Coordinator Backup, as zigpy/ZHA and Z2M write it; restore in device batches to a
fresh NCP), `network/reset` (confirm `RESET`: automatic backup, leave,
form with chosen channel(s), PAN ID, EPID, TX power), and the hub itself:
`hub/system`, `hub/logs`, `hub/wifi/set`, `hub/token/rotate`, `hub/reboot`,
`hub/mode/set`, `hub/time` / `hub/time/set` (time zone as a POSIX TZ
string with an optional IANA name, SNTP servers; the web page picks an IANA
zone and converts it in the browser), `hub/developer/set` (developer mode: the web UI's
developer tools, images with the advanced console; event `hub_updated`).
`hubctl serve` implements the hub side for a desktop
(credentials and token in memory, its own log tail; `--wifi-channel N` for
the scan advice); `hubctl --sim --sim-demo serve` forms a network on the
simulated NCP with three routers that answer Mgmt_Lqi/Mgmt_Rtg, and
`--sim-unsupported 0x0106,0x0108` mimics an NCP image without energy scan
and TX power. The web UI has a **Map** tab (an SVG drawn by the page: the
coordinator in the middle, rings by hop count, end devices next to their
parent, links coloured by LQI, a table with the best LQI per node) and a
**Settings** tab (network facts, channel change, TX power with the applied
and requested value, the chip's range and a regulatory note, a channel scan:
utilization in % per channel over 1–10 rounds with a progress bar
(pass k of N, elapsed, time left) and a Stop button, averaged or peak, the hub's
Wi-Fi channel and any others the user lists marked, a recommendation with
its reasons and the Zigbee networks heard per channel, backup download,
the last automatic backup, restore from a file in device batches, a new-network form
that needs `RESET` typed, hub facts, Wi-Fi, token rotation, reboot, bridge
mode, NCP diagnostics and the log tail); controls the hub or its NCP lack
are hidden (`maintenance` in `hub/info`); the page stays usable while a
scan runs, and a page opened meanwhile follows it. The page is 21.9 KB minified and gzipped
with the other tabs (Green Power included; 23.3 KB without the minification).

**Automations (API 1.3).** Rules that run on the hub itself, without Home
Assistant or the internet (device-support 14.8): `automations/list`, `get`,
`validate`, `create`, `update`, `delete`, `enable`, `disable`, `run` (a test
run) and `traces` (the last 20 runs: trigger, conditions evaluated, each
action's result, also results that arrive later), events on the
`automations` topic, `automations` in `hub/info`. A rule is triggers →
conditions → actions (example: motion after 18:00 → light on, 90 s, off;
`mode` single or restart; `max_per_min`). Runs are deterministic and
bounded: 64 rules, 16 actions each, 16 runs waiting in delays, a rate limit
per rule, and a rule that would trigger itself (directly or through other
rules, within 10 s of its command) is stopped as a loop. Delays use the
monotonic clock; `time` triggers (cron) and time/weekday conditions wait
until the wall clock is synchronised (the list says so: `time_synced`,
`suspended`). Rules are journaled in `hubdata` and restored at start;
`start` triggers run once the NCP session is up. The web UI has an
**Automations** tab (the rules with an enable toggle, Run and Edit, a form
with a row per trigger, condition and action — state (changed, received,
compared), event, availability, time and hub-start triggers; state, time
and weekday conditions; commands with their parameter, waits,
notifications, enabling and disabling rules —, into which Edit loads the
rule as it is (an item the form has no row for, such as an `and`/`or`
condition or a `request` action, stays as it is and is edited in the JSON
of the whole rule below it), run history with the trace of each run);
the Home Assistant integration shows each rule as a switch (enabled) and a
Run button on the hub device. `hubctl --sim --sim-devices serve` adds two
simulated On/Off plugs and a temperature sensor (the engine's device
simulator answering interview, reads and commands) for trying them on a
desktop; `tools/hubctl/tests/automations_e2e.rs` drives a rule chain, a
loop, a delay and a hard restart through it. Cost on the S3: app image +62.5 KB (2 568 464 → 2 630 992 B: code +55.5 KB, read-only
data +7.0 KB, of which the web page +2.7 KB, now 25.5 KB gzipped), no static
RAM; heap about 1.2 KB per rule and as much per trace with its waiting run
(nothing without rules); a hub with less than 48 KiB of free data heap takes
no new rules.

**RAM.** Until hub 0.1.3 the hwlab board's S3 ran **without PSRAM** (its
N4R8 module has 8 MB of octal PSRAM, which the quad-only builds did not
enable), so the application lived in ~295 KB of internal heap. On the first hardware run
(2026-11-20, 4 MB dev table) it ran out of memory within a second: the
registry's deflate compressor (~250 KB) and the decoded example catalog
(~90 KB). Now the registry stores plain JSON (deflated values of earlier
builds are still read), the example catalog loads only with PSRAM, the app
thread has 32 KiB of stack and the hub-mode UART rings are 4/2 KiB. In hub
mode, after the C6 sensor was imported and interviewed: ~106 KB internal
heap free (minimum 103 KB), Wi-Fi not yet started. PSRAM support is on
(`CONFIG_SPIRAM`, ignored when absent). ESP-IDF fixes the PSRAM mode at build
time, so from 0.1.4 every layout has two images: quad (`…-app.bin`, N4R2/N8R2,
S3FH4R2, or no PSRAM) and octal (`…-opi-app.bin`, N4R8/N8R8/N16R8, the lab
board); the web flasher picks by the chip's embedded PSRAM, a wrong pick boots
without PSRAM. In 0.1.3 a board *with* PSRAM ran out of internal RAM (N4R2:
4 KB free a minute after boot, every maintenance request refused): `malloc`
keeps requests below `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL` internal, and the
hub's data are many small Rust allocations, while 2 MB of PSRAM stayed empty.
From 0.1.4 Rust allocations prefer PSRAM (`firmware/espapp/src/alloc.rs`; C
mallocs above 1 KiB and Wi-Fi/lwIP buffers too; thread stacks stay internal).
On PSRAM the S32C1I instruction behind every atomic read-modify-write is
not atomic between the two cores (ESP-IDF builds its C code without it,
`CONFIG_STDATOMIC_S32C1I_SPIRAM_WORKAROUND`). Rust code used it for every
`Arc` count, channel slot and lazily created `Mutex` in that heap; cross-core
races there corrupt memory, which fits the crashes after 40–80
`network/diagnostics` in a row (a zeroed channel `Sender`, failed mutex
unlocks, cache and MMU faults). The hub is now built with `-C target-feature=-s32c1i`
(`firmware/hub/.cargo/config.toml`): Rust atomics call ESP-IDF's `__atomic_*`
functions, which lock for PSRAM addresses (+2.6 KB image, +1 KB IRAM).
`hub atomics` on the console counts lost updates of adds from both cores.
Hardware (2026-11-24, lab Thread BR board, ESP32-S3 N4R8 with 8 MB octal
PSRAM, 4 MB dev layout, image af13d65 with the fix): 1,000 consecutive
`network/diagnostics` calls over the WebSocket and USB without a crash,
where the 0.2.0 image crashed after 40–80; `hub atomics` on the same board:
Rust `AtomicU32` on PSRAM 200,000 of 200,000 increments, a bare S32C1I
loop on PSRAM lost 15,562 of 200,000 (another run 3,268), on internal RAM
none.
Measured on an ESP32-S3 SuperMini (S3FH4R2, 2 MB quad) in hub mode without an
NCP, Wi-Fi up: 0.1.3 8.4 KB internal free; 0.1.4 120 KB internal free
(minimum 119 KB while installing the whole catalog), PSRAM 160 KB used. For the next
crash, `info` shows the previous boot's start-up stage, free heap per stage,
the last stack/heap watch, the last Rust panic message and the crash reset
reason (RTC memory; hub-mode logs go to UART0, which the lab host cannot
see); `hub stacks` shows the live picture. In 0.1.9 the main task ends
after start-up (its 8 KiB stack returns to the heap) and lwIP has no IPv6:
+13 KB internal heap. Measured on the lab board (2026-11-23, Wi-Fi, two
devices, one API session): octal build 117.8 → 131.0 KB free (minimum
113.0 → 125.9 KB, largest block 45 → 55 KB); the quad build on the same
board, i.e. without PSRAM, 23.5 → 36.5 KB free after boot (minimum 17.3 →
30.0 KB). Without PSRAM a catalog search (`definitions/list` with a query)
made 0.1.8 fail a 10.5 KB allocation and restart; 0.1.9 answers it (minimum
5 KB free while searching, backup and energy scan included).

With Wi-Fi (2026-11-21): the default Wi-Fi configuration left 14–22 KB of
internal heap, so the hub build uses fewer Wi-Fi buffers (4 static RX,
8 dynamic RX/TX, no A-MPDU) and keeps Wi-Fi, FreeRTOS and heap code in
flash (`firmware/hub/sdkconfig.defaults`): with Wi-Fi, the HTTP server and
a WebSocket session up, **~65 KB free (minimum 57 KB)**. `ws://<ip>/api` from
the Mac: `devices/list` (the C6), `entities/states` with live temperature
and humidity, `network/permit_join` — all answered. Found on the way: the
first WebSocket connection deadlocked the app, because the app sent the
`auth_required` frame through esp_http_server's detached sender (which
needs the server thread) while that thread waited in the handler for the
app's reply. `App::connect` now never waits for the app thread (the session
ID comes from a shared counter), since any blocking send of the app (events,
keepalive pings) can meet the server thread in a handler; sessions of
closed connections are dropped on a Close frame, when the sender reports
the socket closed, or when the 30 s WebSocket ping fails. The `/api`
endpoint is registered on raw esp_http_server calls (`firmware/espapp/src/ws.rs`)
with control frames passed to the handler: with esp-idf-svc's `ws_handler`
(0.53) esp_http_server leaves the rest of a client PONG unread, the next
frame is parsed from inside it: the connection drops, or esp-idf-svc panics
on a reserved opcode — a client answering the hub's ping (browsers, the HA
integration) could crash the hub. Wi-Fi modem sleep (the ESP-IDF default)
is off: the hub is mains powered, and with it frames to the hub waited for
the next DTIM beacon — ping from the Mac avg 91 ms (max 334 ms), `hub/info`
round trip median 144 ms / p90 456 ms; with `WIFI_PS_NONE` ping avg 23 ms
(max 90 ms), `hub/info` median 68 ms / p90 134 ms. API frames are queued to
the server thread without waiting (a client that stopped reading held up
every other client for 1–2 s; now it is closed when 32 frames behind or
after a 2 s blocked send), WebSocket sockets use `TCP_NODELAY`, and page
responses close their socket (idle browser keep-alive sockets made the
server purge the least recently used socket — the Home Assistant
WebSocket — at its limit, now 7). Then: WebSocket ping/pong median 27 ms,
`hub/info` median 57 ms / p90 73 ms (the Mac's own Wi-Fi: ~17 ms to the
access point). PTA: the H2 NCP image does not implement it (no `PTA_COEX`
capability), so `coex_enable` is not sent; Wi-Fi and Zigbee were on
channels that do not overlap. On macOS, Local Network privacy
may block an unsigned `hubctl` from reaching LAN addresses ("No route to
host" while `curl` works): allow it in System Settings, or relay through
`nc` on localhost.

**Recorded release 0.2.0 sizes.** The application targets the 8 MB production layout (3 MiB
slots; images with the MQTT bridge, feature `mqtt`) and the 4 MB dev layout
(2 944 KiB; without it). `tools/build-hub-firmware.sh` builds all four
images (quad and octal PSRAM).

| Build (hub 0.2.0) | App image | 3 MiB slot | 2 944 KiB dev slot |
|---|---:|---:|---:|
| 8 MB image: `tbr-hub --features mqtt` (octal: +1 168 B) | 2 858 192 B | 91 % | — |
| 4 MB dev image: `tbr-hub` (application, default; octal: +1 184 B) | 2 618 688 B | — | 87 % |
| `tbr-hub --no-default-features` (ZRHP host core only) | 543 168 B | 17 % | 18 % |

Over 0.1.10 (2 488 544 B) the 4 MB image grew 130 KB: about 179 KB for
time, last values, the ZCL console, automations and groups, less 49 KB of
silent ESP-IDF asserts; the MQTT bridge with esp-mqtt adds 240 KB in the
8 MB images.

`tools/size-report.py` breaks an ELF down by owner. Application build:
Rust code 1.49 MB (`hub-devices` 432 KB, `core` 232 KB, `alloc` 151 KB, `std`
148 KB, `zdef` 113 KB, `hub-app` 108 KB, `hub-ncp` 93 KB, serde and
`serde_json` 76 KB, `ed25519-compact` 17 KB), C 0.61 MB (Wi-Fi libraries
175 KB, mbedTLS 56 KB, `wpa_supplicant` 54 KB, lwIP 51 KB, newlib 29 KB,
httpd and its parser 22 KB, TinyUSB 13 KB), and 0.43 MB of constants and
literal pools no symbol covers (mostly Rust strings and tables). The largest
single items are the thread bodies (101 KB), the API request parser (serde,
internally tagged: 66 KB), `ApiServer::dispatch` (53 KB) and 11 copies of
std's stable sort (45 KB, most from `BTreeMap`/`BTreeSet` `collect()`).

Size work: fat LTO at opt-level `z` (both firmwares; `s` is 81 KB larger),
std without backtrace symbolisation (−138 KB, panic messages kept), the
smaller `zdef` (zdef-size), and in 0.1.9 the C printf family from ROM
(newlib "nano", −27 KB; only ESP-IDF's own UART0 log lines use it; after
0.7.4 without its floating point, which nothing uses: −16 KB,
`firmware/espapp/src/nofloat.rs`), no IPv6
in lwIP (the hub never had an IPv6 address; −20 KB) and the minified page,
together −55 KB (2 568 416 B before); in 0.1.10 the `zdef` encoders and the
fingerprint order their few keys with `zdef::small_sort` (a stable
insertion sort, same order) instead of 8 copies of std's sort (−25 KB). Not used: std's `optimize_for_size`
(−63 KB of sort code, but its stable sort is inlined into each caller with a
4 KiB stack buffer: the app thread needed 13 KB more stack, and two
start-ups crashed on the hardware), `panic_immediate_abort` (~250 KB, no panic
messages) and `-Zlocation-detail=none` (−57 KB, panics without file and
line; used after 0.7.1 in every `tbr-hub` image and the lite edition's,
[crash-reports.md](crash-reports.md)). ESP-IDF's C `assert` is silent
(`CONFIG_COMPILER_OPTIMIZATION_ASSERTIONS_SILENT`: −49 KB flash, −5 KB
internal RAM): a failed one aborts at its PC without the expression and
file; the UART0 backtrace and the core dump still locate it with the ELF.
Rust panics keep their messages.

**Toolchain workaround.** The Xtensa LLVM of Rust 1.90.0.0 fails
instruction selection ("Cannot select: i32 = Constant<5376>") on the btree
node code of `resolve`'s merge map (5 376-byte leaf nodes); its values are
boxed.

**Tests (host).** `hub-app`: event and GP translation-payload conversion,
an API session against the simulated NCP (auth, `devices/list`,
subscription, a join reaching the engine and its Node_Desc_req going out
as `APS_DATA_REQUEST`), the registry surviving an app restart (name
override restored, removal deletes the record), the catalog key slots
(slot 0 = the committed PEM; a foreign key is refused by its kid).
`hub-devices`: snapshot round trip, measured values excluded, restore of a
self-describing device without traffic. `hub-ncp`: multi-part values
across compaction and a torn put.
