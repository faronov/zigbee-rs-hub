**English** | [Русский](esp32-c5.ru.md)

# ESP32-C5 hub (spike: the S31's in-process NCP on a single-core chip)

`firmware/c5hub` (`zrh-c5hub`) runs the hub alone on an **ESP32-C5**: the
hub application and the zigbee-rs ZRHP NCP **in process** on the C5's own
IEEE 802.15.4 radio, exactly as the ESP32-S31's H4 build
([esp32-s31.md](esp32-s31.md), "H4: the in-process NCP"). The question it
answers: how well does the "one chip, no separate NCP" design hold up on a
much smaller part, with one core and one 2.4 GHz RF shared by Wi-Fi and
Zigbee?

Status: **spike, lab-tested.** On the board the hub with the in-process
NCP formed a network, took a router through join, interview and Identify,
resumed after resets and in-process restarts, and was measured for RX
loss during flash writes and Wi-Fi scans. Internal RAM once Wi-Fi starts
blocks a product on this chip. The NCP's CPU use on the single core was the
other limit; with zigbee-rs #125 an idle NCP takes about 4 % of it
("Results"). Wi-Fi association was not tested.

## Board

Espressif **ESP32-C5-DevKitC-1** with the ESP32-C5-WROOM-1 module.

| Part | | Source |
|---|---|---|
| Chip | ESP32-C5 revision v1.0: one RISC-V HP core (RV32IMAC) at 240 MHz, 384 KB HP SRAM, Wi-Fi 6 on 2.4 and 5 GHz, Bluetooth LE 5, IEEE 802.15.4 | ESP-IDF v6.1.1 `soc/esp32c5` |
| Flash | 8 MB | the lab board's flash read (an 8 MiB XMC part) |
| PSRAM | quad SPI, 4 MB (N8R4) or 8 MB (N8R8; the only variant in the v1.2 user guide). The boot report prints what is fitted | user guide v1.2, ordering table |
| Console | USB-Serial-JTAG (the "ESP32-C5 USB" Type-C) | |
| BOOT | GPIO28 (boot-mode strapping pin), active low: the link button | zigbee-rs ESP32 platform guide (DevKitC-1 schematic v1.1) |
| RGB LED | GPIO27 (strapping pin), not driven | user guide v1.2 |

No Ethernet and no USB host: the Wi-Fi station is the only network.

The board is described in `firmware/c5hub/src/board.rs` (hardware id
`c5-devkitc1`, status `untested`) and in a draft RFC 0001 board file,
`firmware/c5hub/board.toml`. The draft is not in `boards/` yet. As with the
S31, `tools/boardc` has no boards without an NCP and no `esp32c5` chip
file, and `hub_core::profile::BoardProfile` needs a link. The draft marks
the keys it would add (`radio = "integrated-802154"`, the console
`usb-serial-jtag`).

## What is shared with the S31

`firmware/c5hub` is a Cargo workspace of its own, as `firmware/s31hub`. It
uses the same ESP-IDF v6.1.1, nightly toolchain, zigbee-rs revision and
`Cargo.lock`. The in-process NCP and most of the image are the S31's
sources, compiled in through `#[path]` modules (one copy of the code):
`ncp/` (the composition, the pipe, the `zbnv` journals, restarts and the
reset guard), the console API (`api`, `api-listen`), `flashtest`,
`hubdata`, the entropy source, settings, the absent-radio stub and the
button. The chip's facts (model `ESP32-C5-Hub`, board
`esp32-c5-devkitc-1`, the core, the TX power range) come from each image's
`board::inproc`.

The C5 has its own main, board, network, console, platform and
coexistence (`src/coex.rs`).

| | ESP32-S31 (H4) | ESP32-C5 (spike) |
|---|---|---|
| Cores | 2 (NCP pinned to core 1) | 1 (everything on core 0) |
| HP SRAM | 512 KiB | 384 KB |
| PSRAM | 16 MB octal, 250 MHz | 4 or 8 MB quad, 80 MHz |
| Flash | 16 MB | 8 MB |
| Rust target | `riscv32imafc-esp-espidf` | `riscv32imac-esp-espidf` |
| Network | Ethernet (RGMII), Wi-Fi | Wi-Fi only (2.4 or 5 GHz) |
| Backends | ZRHP in process; USB dongle (ZRHP, EZSP) | ZRHP in process |
| `SYS_NEGOTIATE.chip` | 13 | 0: zigbee-rs's ZRHP chip table has no ESP32-C5 yet |

**Why ESP-IDF v6.1.1 and not v5.5.** zigbee-rs's `esp-idf-radio`
declares the ESP-IDF v6.1.1 C API by hand (its `src/sys.rs`) and is only
built against it. The C5 is supported by both versions, but the
in-process NCP is not.

## Build

```sh
cd firmware/c5hub
ESP_IDF_INSTALL_CLANG=false cargo build --release   # ESP-IDF v6.1.1 into firmware/c5hub/.embuild
cd ../..
PY="$(ls -d $PWD/firmware/c5hub/.embuild/espressif/python_env/*/bin/python)"
CHIP=esp32c5 TARGET_DIR=firmware/c5hub/target FLASH_SIZE=8MB MAX_APP_BYTES=4194304 \
  ESPTOOL="$PY -m esptool" tools/make-app-image.sh release target/zrh-c5hub-app.bin zrh-c5hub
EMBUILD=firmware/c5hub/.embuild tools/make-partition-table.sh firmware/c5hub/partitions.csv target/c5-partitions.bin 8MB
tools/check-s31-placement.py "$(dirname "$(find firmware/c5hub/.embuild -name riscv32-esp-elf-nm | head -1)")" \
  firmware/c5hub/target/riscv32imac-esp-espidf/release/zrh-c5hub esp32c5
```

The toolchain notes in [esp32-s31.md](esp32-s31.md) ("Toolchain") apply.
`.embuild` can be a copy (or an APFS clone) of `firmware/s31hub`'s: both
images use the same ESP-IDF and RISC-V tools. CI does not build this
image yet, so a change to the shared S31 sources can break it unnoticed.
Build it locally after such a change.

## Flash (8 MB)

`firmware/c5hub/partitions.csv`: the S31's table with one app slot and no
`otadata`. The bootloader is at 0x2000 on the C5 and the table at 0x8000.

| Name | Offset | Size | Use |
|---|---|---|---|
| nvs | 0x9000 | 24 KiB | settings (`zrh`: Wi-Fi, API token, `coex`, `wifi_band`) |
| (free) | 0xF000 | 8 KiB | the S31's `otadata`; left free so the offsets match |
| scratch | 0x11000 | 60 KiB | `flashtest` only |
| factory | 0x20000 | 4 MiB | the image (3.30 MB, 78.8 %) |
| zbnv | 0x420000 | 192 KiB | the in-process NCP's journals (the S31's windows) |
| coredump | 0x450000 | 64 KiB | |
| hubdata | 0x460000 | 3 712 KiB | the S31's map: journal, catalog, converter banks, web tools, Zigbee OTA store |

### Firmware updates: over USB only

Two app slots and the gateways' `hubdata` do not both fit in 8 MB. The
C5 keeps the full `hubdata` and one 4 MiB `factory` slot, so it **updates
over USB only**:

- No updater, no second slot, no `otadata`: the image never calls the OTA
  API.
- `hub/system` `firmware` is `{"method": "usb", "layout": "single-slot",
  "note": …, "version": …}`. It has no `board`, because there is no release for this
  board.
- The web UI's **Settings › Firmware** shows the running version and says
  that this board has one app slot, so it updates over USB only. There is
  no release check and no upload.
- `firmware/*` is not served: no firmware hook is registered, and those
  requests answer `unsupported`.
- To update, flash the new app image at 0x20000 over USB. The bootloader,
  the table, `zbnv` and `hubdata` stay as they are.

The rejected alternative: two 3.25 MiB slots (about 100 KB of headroom
for this image) and a 1 152 KiB `hubdata`, with 256 KiB converter banks
and no Zigbee OTA store.

## Memory

### Sizes

Local builds of this branch (main 3eac296a plus the spike), ESP-IDF v6.1.1,
nightly-2026-07-27. The S31 column is the S31 image of the same tree. It
also has the USB host and EZSP backend, which the C5 does not.

| | ESP32-C5 | ESP32-S31 |
|---|---:|---:|
| App image | **3 304 384** of 4 194 304 (78.8 %) | 3 560 864 of 6 291 456 (56.6 %) |
| `.flash.text` | 2 747 440 | 2 961 692 |
| `.flash.rodata` | 447 316 | 499 744 |
| `.iram0.text` (+ `_end`) | 86 508 (+ 20) | 75 622 (+ 26) |
| `.dram0.data` | 22 444 | 23 128 |
| `.dram0.bss` | 15 160 | 18 088 |
| Static internal RAM (heap start − SRAM start) | **124 144** of 393 216 | 116 880 of 524 288 |
| Static PSRAM (`.ext_ram.bss`) | 154 224 | 153 344 |
| Bootloader | 19 872 | 19 824 |

The NCP's composed objects are the same 133 722 B in PSRAM as on the S31,
and the radio callbacks and their state are in internal SRAM
(`check-s31-placement.py ... esp32c5` passes):

| Symbol | Address | Bytes | Region |
|---|---|---:|---|
| `on_rx_done` … `on_enh_ack_generator` (7) | 0x408002A4 … 0x40800482 | 2–210 each | IRAM |
| `SHARED` / `TX_FRAME` | 0x40817E24 / 0x40818E5C | 4 152 / 128 | internal DRAM |
| `APP` / `NCP` / `DEVICE` | 0x42310088 / 0x4231A3F8 / 0x423206A8 | 41 840 / 24 776 / 56 720 | PSRAM |
| `PORT` / `SECURITY` / `GREEN_POWER` / `PROFILE` | 0x423204C0 / 0x4232E440 / 0x42310000 / 0x4232E438 | 488 / 9 756 / 136 / 6 | PSRAM |

### Internal RAM budget (estimate, to be measured)

The heap runs from 0x4081E4F0 to below the ROM's stack (0x4085E5A0):
**about 250 KiB at boot**, plus the ROM's reserved area (about 14 KiB)
once the start is done. The S31 has about 397 KiB.

- On the S31 the start (the hub's threads, the 48 KiB NCP stack, the
  driver's buffers) took about 137 KiB: 260 KiB was free after it.
- The same start on the C5 would leave **about 115–125 KiB**.
- The Wi-Fi station (its tasks, static RX buffers and lwIP) is the
  remaining large user. The S31's build puts its static cost at about
  45 KB of internal RAM.
- Expected after the start with Wi-Fi joined: roughly **60–80 KiB free**.
  This is workable, but less margin than the S31's 188 KiB minimum.

Levers if it is short:
- the NCP stack, 48 KiB → 32 KiB (the S31 used at most 20 560 B);
- `CONFIG_SPIRAM_MALLOC_RESERVE_INTERNAL` (32 KiB kept for DMA);
- fewer Wi-Fi static RX buffers;
- the lite resource profile's smaller stacks and limits
  ([lite-edition.md](lite-edition.md)).

PSRAM (4 MB at least) has ample room: the S31 runs with about 16 MB free.
The quad PSRAM at 80 MHz is several times slower than the S31's octal
PSRAM at 250 MHz. This shows in the NCP's passes (its state is in PSRAM)
and in the catalog.

## One core

On the S31 the NCP thread `zrhp-ncp` owns core 1. On the C5 it shares the
only core with everything:

| Task | Priority |
|---|---|
| Wi-Fi | 23 |
| `esp_timer` (the NCP's wake-ups) | 22 |
| lwIP | 18 |
| `zrhp-ncp` | 10 |
| hub threads (app, ZRHP host, HTTP server) | 5 |

- **The 200 µs receive poll.** esp-idf-radio polls its receive ring every
  200 µs, so a running stack wakes the NCP thread about 5 000 times a
  second, each time through the `esp_timer` task. On the S31 that costs
  core 1; here it costs the core the Wi-Fi, lwIP and the hub run on. `cpu
  5000` measures it (gate C7).
  - The fix would wake the NCP from the radio's RX callback instead of
    polling. That is an esp-idf-radio change: its callbacks take no waker
    today, by design.
- **Preemption.** Wi-Fi, lwIP and `esp_timer` preempt the NCP. A burst of
  web or API traffic delays the NCP's passes: MAC retries, CSMA and
  indirect transmissions get later.
  - Reception does not depend on the passes: the interrupt copies each
    frame into the ring (its depth is `RX_RING_DEPTH`), and the hardware
    sends the automatic ACK. `ring-full` in `radio` shows a ring that
    overflowed.
- **Radio interrupt latency.** The 802.15.4 and Wi-Fi interrupts share
  the core. ESP-IDF v6.1.1 allocates the 802.15.4 interrupt without
  `ESP_INTR_FLAG_IRAM`, as on the S31.
- **Flash erase and program.** These stop everything outside IRAM. On the
  C5 the PSRAM shares the cache with the flash, so the NCP's state is out
  of reach as well.
  - The RX loss is expected to follow the S31's measurement: the first
    frame is kept, later frames are lost while the operation runs. Gate
    C6 measures it.
  - The C5 has flash auto-suspend (`SOC_SPI_MEM_SUPPORT_AUTO_SUSPEND`).
    Whether ESP-IDF supports it for this board's XMC flash is open; it is
    a variant to try in gate C6.

## Coexistence: Wi-Fi and Zigbee on one RF

The C5 has one 2.4 GHz radio front end. A coordinator keeps its receiver
on all the time, so Wi-Fi and 802.15.4 compete for every millisecond. On
the S31 the same applies, but the S31 has Ethernet as its main network.
On the C5, Wi-Fi is the only path to the hub.

ESP-IDF's **software coexistence** (`CONFIG_ESP_COEX_SW_COEXIST_ENABLE`)
arbitrates the RF in time by priority. This image sets
(`src/coex.rs`):

1. **802.15.4 in the arbiter.** `esp_coex_wifi_i154_enable()` once the
   station has started, as ESP-IDF's Zigbee gateway and Thread border
   router examples do. Without it the arbiter does not count 802.15.4 as
   active. The S31 image does not call it yet: its Wi-Fi and 802.15.4
   results may change once it does.
2. **Wi-Fi modem sleep, minimum** (`WIFI_PS_MIN_MODEM`, set explicitly).
   The station wakes for each DTIM beacon and its traffic, and leaves the
   RF to 802.15.4 in between. ESP-IDF's coexistence guide expects Wi-Fi in
   modem sleep while it shares the RF (ESP-IDF's Zigbee gateway example
   sets the same).
3. **802.15.4 priorities** (`esp_ieee802154_set_coex_config`, setting
   `coex`, console `coex coordinator|idf`, from the next restart):

   | Profile | Idle | RX/TX | ACK-awaited RX/TX | Automatic ACK |
   |---|---|---|---|---|
   | `coordinator` (default) | low | **middle** | **high** | middle (driver) |
   | `idf` (ESP-IDF's default) | idle | low | middle | middle (driver) |

   A coordinator's radio is almost always in RX, so the RX/TX priority
   decides. `coordinator` puts it above a sleeping, beacon-listening
   Wi-Fi; `idf` lets any Wi-Fi activity take the RF. Gate C8 measures
   both.
4. **Wi-Fi band** (setting `wifi_band`, console `wifi band 2g|5g|auto`). On
   5 GHz the Wi-Fi does not occupy the Zigbee channel on air, but the RF
   is still shared in time. Gate C8 compares the bands.

`hub/system` `wifi.coex` and the console's `coex` show the profile, the
priorities in effect, the band and the power-save mode. `wifi scan` runs
one scan (count and time only, no names) for the scan row of gate C8.

**Option, not built: Wi-Fi on demand.** If the measurements show that a
joined Wi-Fi costs Zigbee too much, the C5 could keep Wi-Fi off by default
and give the RF to 802.15.4 alone. The station would come up for a window
(BOOT pressed, or a schedule) for the web UI, the API and updates, then
stop. The cost: no permanent network path, so no MQTT, no live web UI and
no remote API outside the window. It is only worth building if gate C8
shows real loss.

## Hardware gates

The S31 H4 gates on the C5, plus the coexistence gate. Flash the build's
`bootloader.bin` at 0x2000, `partition-table.bin` at 0x8000 and the app
image at 0x20000. Erase `zbnv` once (0x420000, 0x30000). Back up the whole
flash first.

1. **C1. Boot with the radio.** `ncp: session 1: ESP32-C5-Hub … composed
   in PSRAM` and the hub's ZRHP session up. The boot report gives the
   PSRAM size (N8R4 or N8R8). Record the internal heap free, its minimum
   and its largest block, and PSRAM free.
2. **C2. Form** through the console API (`api {"type": "network/form", …}`).
3. **C3, C4. Router join, interview, Identify**, as the S31's gates 3 and
   4: an EFR32MG24 zigbee-rs router.
4. **C5. Resets.** A chip reset resumes the network from `zbnv` and
   `hubdata` without rejoining. `ncp restart 100` shows no heap drift.
5. **C6. RX loss during flash erase.** The S31's `flashtest` procedure
   with the nRF52840 radio lab sending ACK-request frames.
6. **C7. One core.** `cpu 5000` with the network idle, during a join, and
   with Wi-Fi traffic: what `zrhp-ncp` and `esp_timer` cost. `stacks` for
   the NCP's stack.
7. **C8. Coexistence.** The nRF52840 radio lab sends 100 ACK-request data
   frames to the coordinator, 50 ms apart and then 10 ms apart. Compare
   frames sent, ACKed and received (`radio` `rx frames`) in each Wi-Fi
   state, with the `coordinator` profile (and `idf` for comparison):

   | Wi-Fi | 100 × 50 ms | 100 × 10 ms |
   |---|---|---|
   | off (no network stored) | | |
   | associated, idle | | |
   | busy (web UI and API traffic, a download) | | |
   | scanning (`wifi scan` repeated) | | |

   The same table is run on the S31, for a side-by-side comparison.
8. **C9. Wi-Fi station and web UI**, with credentials already on the board.
   **Settings › Firmware** says USB only, `hub/system` `firmware` has
   `method` `usb`, and `firmware/status` answers `unsupported`.
9. **C10. Soak.** 30 minutes with the router joined and Wi-Fi up: the
   internal heap's minimum and largest block, and no resets.

### Results

ESP32-C5 v1.0, N8R4 (4 MB quad PSRAM, 8 MB flash), the image of this
branch (PVT and the end-of-stack watchpoint off), coexistence profile
`coordinator`. The radio-lab sender was an nRF52840 sending ACK-request
data frames to the coordinator; "ACKed / received" are the sender's ACKs
and the C5's `radio` `rx frames`. The S31 column is the ESP32-S31 H4 run of
the same gates.

| Gate | ESP32-C5 | ESP32-S31 |
|---|---|---|
| C1. Boot with the radio: internal heap after the hub's start | **101 KiB free, least 54 KiB, largest block 54 KiB** (246 / 192 / 192 KiB before the hub starts); PSRAM 3 804 KiB free | 255 KiB free, least 180 KiB, largest block 184 320 B |
| Internal heap with the Wi-Fi station started (not associated) | **32 KiB free, least 19 KiB, largest block 19 KiB** | – |
| C2. Form | Passed (console API) | Passed |
| C3, C4. Router join, interview, Identify (EFR32MG24 zigbee-rs router) | Passed: association, network key, Device_annce, unique TCLK (Confirm-Key SUCCESS); interview `complete`; Identify answered (identifying on, then off). 3 "frame counter replay" warnings during the join | Passed; 2 replay warnings during the join |
| C5. Chip reset (console `restart`) and resume | Passed: registry 1 device, 1 child restored from `zbnv`, resumed in 313–319 ms; Identify worked after it | Passed, resumed in 142 ms |
| C5. In-process NCP restarts | 120 (`ncp restart` 20, then 100): sessions serving again in 27–35 ms, the hub resumed in 467–596 ms; internal heap +0 B (largest block +0) over 20, unchanged after 120 | sessions in 29–38 ms, the hub resumed in about 91 ms; +0 B over 100 |
| NCP stack, most used | 29 544 of 49 152 B | 32 044 of 49 152 B |
| C6. Flash erase and program times (`flashtest`) | erase 23.0–29.4 ms (avg 25.4), program 77.9–147.9 ms (avg 102) | erase 14.2–19.9 ms, program 15.8–28.6 ms |
| C6. RX during `flashtest`, 100 frames 50 ms apart | 100/100 ACKed and received | 100/100 |
| C6. RX during `flashtest`, 100 frames 10 ms apart | 91/100 ACKed and received | 86/100 |
| C7. CPU, network idle (`cpu 5000`) | **`zrhp-ncp` 79.8 % of the only core**, `esp_timer` 4.6 %, idle 13.2 % (the same with the Wi-Fi station started) | on core 1 (its own) |
| C7. CPU, network idle, event-driven radio (zigbee-rs #111, 7e296611) | `zrhp-ncp` 76.2 %, idle 20.0 %; `ncp echo` median 24.9 ms (37 ms apart), 31.8 ms (back to back) | 76.2 % of core 1 |
| C7. CPU, network idle, idle wake-up and maintenance (zigbee-rs #125) | **`zrhp-ncp` 4.2–4.4 %, idle 93.9–94.2 %**; `ncp echo` median 8.3 ms (37 ms apart), 12.0 ms (back to back); RX 100/100 (50 ms), 200/200 (10 ms) ACKed | not measured |
| C7. The same after the #125 review (zigbee-rs 60acef5a) | `zrhp-ncp` 4.5–4.7 %, idle 93.4–93.8 %; `ncp echo` median 9.3 ms (37 ms apart), 13.0 ms (back to back); RX 100/100 (50 ms), 100/100 (10 ms) ACKed; Beacon Requests 20/20 answered, median 2.8 ms (at most 4.4 ms) | not measured |
| C8. Wi-Fi off, 100 × 50 ms | 100/100 ACKed and received | 96–99 |
| C8. Wi-Fi off, 100 × 10 ms | 99/100 ACKed and received | 97/97 |
| C8. Wi-Fi scanning, 50 ms | 98/100 and 58/60 ACKed and received | 95 |
| C8. Wi-Fi scanning, 10 ms | 87/100 and 90/100 ACKed and received | 99/98 |
| C8. Wi-Fi associated (idle, busy) | Not run: no Wi-Fi credentials in the lab | – |
| C8. Profile `idf` | Not run | – |
| C9. Wi-Fi station and web UI | Not run (no credentials) | – |
| C10. Soak, 30 min | Passed, router joined, Wi-Fi off: internal heap 101 KiB free, least 54 KiB, largest block 54 KiB at every reading; PSRAM least 3 786 KiB; no reset, the router available, an Identify at 15 min answered | – |

"Wi-Fi scanning" is the station searching for a network that is not
there: its connect scan covers every 2.4 and 5 GHz channel, the frames
were sent while it ran. In every C5 run the frames the sender saw ACKed
were exactly the frames the C5 received (no ACK without a delivery, none
lost in the ring).

**What the numbers say.**

- **Internal RAM is the limit.** The hub with the in-process NCP leaves
  54 KiB at its lowest; starting the Wi-Fi station takes about 69 KiB
  more and leaves 19 KiB. That is below what the hub's join and API paths
  assume (`join_min_free`), before any association, TLS or API session.
  The quad PSRAM has plenty of room (3.7 MB free); what has to move is
  internal: the NCP's 48 KiB stack (it uses 29.5 KiB), Wi-Fi's static
  buffers, the hub's thread stacks.
- **The receive poll takes the core.** esp-idf-radio's 200 µs receive
  poll keeps `zrhp-ncp` at about 80 % of the C5's only core with the
  network idle; the FreeRTOS idle task gets 13 %, and during the NCP
  restarts it was starved long enough for the task watchdog to report it
  (9 times, logged only). On the S31 the same poll runs on a core of its
  own. The event-driven receive (zigbee-rs #111) alone left 76 %: every
  pass of the loop (a 2 ms receive slice, then the stack's maintenance
  over its tables in PSRAM, about 5 ms of CPU) ran 140 times a second.
  zigbee-rs #125 (issue #115) ends an idle receive when the pipe's bell
  rings and runs the maintenance 4 times a second while nothing happens:
  `zrhp-ncp` 4.2–4.4 %, idle 94 %, and the host's round trip shorter
  (`ncp echo` median 8.3 ms instead of 24.9 ms).
- **Coexistence is workable but costs frames under scanning.** With Wi-Fi
  off the C5 receives as well as the S31. While Wi-Fi scans, frames 10 ms
  apart lose 10–13 %, more than the S31; frames 50 ms apart, the more
  common Zigbee load, lose 2–3 %. Associated Wi-Fi (beacons, traffic) is
  not measured.
- **Flash writes are slow.** A 4 KiB program takes about 100 ms (the S31
  about 17 ms), so the radio's blind windows during journal writes are
  longer; at 10 ms spacing the loss was similar to the S31's, at 50 ms
  nothing was lost.
- **Restarts and resume work** as on the S31; the hub's resume after an
  in-process restart takes about five times as long, consistent with the
  CPU the NCP leaves to the rest.

**Bring-up findings.**

- **End-of-stack watchpoint.** With `CONFIG_FREERTOS_WATCHPOINT_END_OF_STACK`
  the first boot panicked as the scheduler started: on RISC-V ESP-IDF sets
  the watchpoint through a semihosting call when the debug module looks
  attached. It is off in this image (the stack canary stays).
- **PVT.** `CONFIG_ESP_ENABLE_PVT` is off. The board's eFuse block version
  is below 2, so ESP-IDF would skip it anyway; a ROM "saved PC" in
  `pvt_func_enable` had made it a suspect, but the image with PVT on boots
  and runs the console as well.
- **The "dead USB" states were a wedged USB link, not a dead chip.** Twice
  a reset made by the debug module (`reset kind=soc`, the RTC-watchdog
  reset) was "armed but never observed" by the probe; afterwards the
  C5's USB-Serial-JTAG answered nothing (console, ROM loader, JTAG) while
  the host still listed the device as attached. The host's kernel log
  shows the link: from the second the reset was armed, every transfer to
  the device's CDC endpoints fails (`pipe stalled` on 0x81, `transaction
  error` on 0x82), about 2 300 errors a second, continuously, until the
  device re-enumerates; tools that open the port block meanwhile. The
  chip itself was alive: after the host was recovered, the same image was
  found running at its console prompt. The likely cause is a C5 reset that
  restarts the USB-Serial-JTAG controller without dropping the D+ pull-up,
  so the host never sees a disconnect. Recovery is a USB re-enumeration (a
  port power cycle or replug) or the board's RESET; avoid the debug
  module's SoC reset on this board.
- **Force download boot persists.** The trace build's self-recovery
  (`LP_AON` force download boot, then a restart) works: after its minute
  the chip was in the ROM loader without a button. But the bit survives
  every reset short of a chip (power-on or RTC) reset, so the chip keeps
  entering the loader until then; the trace build is for bring-up only.

## Risks

- **Internal RAM (measured).** 54 KiB at the lowest with the hub and the
  radio, 19 KiB once the Wi-Fi station starts: not enough for a hub on
  Wi-Fi without moving internal RAM users out (see "Results").
- **CPU (measured).** The 200 µs receive poll keeps the NCP at about 80 %
  of the only core; an interrupt-driven receive path in esp-idf-radio is
  needed.
- **Coexistence.** Zigbee frames lost while Wi-Fi holds the RF (beacons,
  traffic, scans), or Wi-Fi throughput lost to a coordinator's continuous
  RX. Gate C8 decides; Wi-Fi on demand is the fallback.
- **Flash.** One app slot: updates over USB only, no A/B and no rollback.
