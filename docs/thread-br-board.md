**English** | [Русский](thread-br-board.ru.md)

# Espressif Thread Border Router / Zigbee Gateway board

Espressif's Thread Border Router / Zigbee Gateway board has two chips. An
ESP32-S3 runs the hub. An ESP32-H2 is its Zigbee radio: it runs the
[zigbee-rs](https://github.com/faronov/zigbee-rs) NCP firmware. The two talk
over the board's UART with ZRHP, the zigbee-rs host protocol (its
specification is `docs/book/src/advanced/host-protocol.md` in zigbee-rs).

**Status:** the 4 MB board with 8 MB of octal PSRAM passed the 0.5.0
hardware checklist. The 8 MB images have not run on an 8 MB board yet
([Compatibility and recovery](compatibility.md)).

**Install in short:**

1. Back up the flash of both chips first, for example with
   `esptool read-flash`. It is your way back to the stock firmware.
2. Open the web flasher <https://faronov.github.io/zigbee-rs/flasher/> in
   Chrome or Edge on a computer.
3. Flash the S3 through the **USB2** port with the entry *Thread Border
   Router board, S3*. For the first install, tick **Erase**.
4. Flash the H2 through the **USB1** port with the entry *Thread Border
   Router board, H2* (the zigbee-rs NCP). The H2 module has **2 MB or 4 MB**
   of flash, and each needs its own NCP image: see
   [The H2's flash: 2 MB or 4 MB](#the-h2s-flash-2-mb-or-4-mb). You can
   also skip this step: once the hub runs, its web UI installs the H2's
   firmware
   ([A radio that does not answer](updating.md#a-radio-that-does-not-answer)).
5. After the install, the S3 starts as a USB bridge, not as a hub. Open the
   browser console <https://faronov.github.io/zigbee-rs/flasher/console/>
   and use **Set up Wi-Fi**. It stores your Wi-Fi, switches the board to
   hub mode and gives you a link to the web UI with the API token.

The details follow. Everything after "Installing" is developer
documentation: board facts, the USB bridge and its measurements.

## Installing with the web flasher

| Flasher entry | Port | Image |
|---|---|---|
| Thread Border Router board, S3 (4 MB / 8 MB, detected) | S3, USB2 | `tbr-hub` on the safeboot layout of its flash size: the updater in `factory`, the hub in its app slot ([docs/safeboot.md](safeboot.md)) |
| Thread Border Router board, H2 | H2, USB1 | ZRHP NCP, UART 921 600 with RTS/CTS |

- **Flash size:** the S3 entry first reads the chip's flash ID and partition
  table (*Connect and read the flash size*) and selects the largest image
  that fits; an 8 MB image is never offered for a 4 MB chip (it would not
  boot). A different partition table on the chip (e.g. 4 MB dev → 8 MB)
  forces erase: back up the network first (web UI or `network/backup`).
- **Update (default)** writes the bootloader, partition table, blank
  `otadata` (8 MB) and the app; `nvs` (Wi-Fi credentials, boot mode, API
  token) and `hubdata` (device registry, ZRHP host store) stay. Leave *Erase
  device* unticked in the ESP Web Tools dialog.
- **Erase** (tick it on the page) for the first install over Espressif's
  firmware or tbr-bridge on the stock layout, or to reset the hub. The H2 and
  its network are not touched.
- While tbr-hub or tbr-bridge runs, USB2 shows the bridge's two ports, not
  the S3's USB-Serial-JTAG: switch first with the page's button (1200 bps
  touch on the second, console port) or the console command `s3 usj`. After
  the install the S3 starts in bridge mode; `mode hub` and
  `wifi set <ssid> <password>` on the console make it a hub. The browser
  console <https://faronov.github.io/zigbee-rs/flasher/console/> does this
  with a form (*Set up Wi-Fi*: credentials, hub mode, address and API token
  as a link to the web UI) and is a terminal for the second (console) port.
- The 8 MB images have not run on an 8 MB board yet (only the 4 MB sample
  so far).

### Over USB with esptool

A first install (erases the S3), with the files of the
[release](https://github.com/faronov/zigbee-rs-hub/releases/latest):

```sh
esptool --chip esp32s3 --port PORT read-flash 0 ALL tbr-s3-backup.bin   # keep it private
esptool --chip esp32s3 --port PORT write-flash 0x0 tbr-hub-<version>-<4mb|8mb>[-opi]-merged.bin
```

`-opi` is for modules with octal PSRAM (`esptool chip-id` shows "Embedded
PSRAM 8MB" or more), the files without it for all others. The wrong choice
starts, but without PSRAM.

An update that keeps `nvs` and `hubdata` (8 MB: `otadata` at 0xF000, the
updater at 0x20000, the app at 0x120000):

```sh
esptool --chip esp32s3 --port PORT write-flash 0x0 tbr-hub-<version>-4mb[-opi]-bootloader.bin \
  0x8000 tbr-hub-<version>-4mb[-opi]-partition-table.bin 0xE000 tbr-hub-<version>-4mb[-opi]-otadata.bin \
  0x10000 zrh-safeboot-<version>-4mb.bin 0xE0000 tbr-hub-<version>-4mb[-opi]-app.bin
```

## The H2's flash: 2 MB or 4 MB

The board's ESP32-H2-MINI-1 module comes with 2 MB or 4 MB of flash. The
hwlab board (an early sample with a 4 MB S3) has 4 MB; a retail board with
an 8 MB S3 was seen with 2 MB. The size does not follow the S3's.

| H2 flash | zigbee-rs NCP image (release board) |
|---|---|
| 4 MB | `thread-br-h2-ncp` (`zrhp-ncp-h2-br-…`): every NCP release so far |
| 2 MB | `thread-br-h2-ncp-2mb`: from zigbee-rs NCP 0.1.11 on |

**How to see yours:** the web UI's Settings › Network, row *NCP* ("…
2048 KiB flash" or "4096 KiB flash"), or the console's `info` (`ncp: …
flash 2048 KiB`). The hub reads it from the NCP (`SYS_GET_INFO`): Settings ›
Zigbee radio firmware offers the NCP image for that size (`ncp/update/status`
`release_board`), and an image or partition table built for more flash
than the H2 has is refused before anything is written. When the running
image does not fit, *Install from GitHub* flashes the whole set (with the
partition table) through the H2's ROM loader where the release mirror has
its app, bootloader and partition table (the hub writes a blank otadata);
otherwise use the web flasher or upload the release's
`…-merged.bin` on that card. The 4 MB image on a 2 MB H2 starts,
answers the hub and reports its size, but keeps its Zigbee stack off: see
*layout mismatch* below.

The board registry (`boards/boards/espressif/thread-br.toml`) lists both
sizes (`[[ncp.flash_variants]]`).

## Troubleshooting

- **"the radio's firmware is built
  for a 4 MB chip but this radio has 2 MB of flash"** (`network/info`
  `fault` `ncp_layout_mismatch`; hub 0.7.1 and earlier showed only the Hub card's
  "NCP error: NCP fatal kind 1 code 0x00200000: layout mismatch", while
  *Permit join* answered "ZRHP status 0x05"). The H2 has 2 MB of flash and
  runs the NCP image built for 4 MB ([above](#the-h2s-flash-2-mb-or-4-mb)):
  it refuses to start its Zigbee stack, so no network can be formed and
  nothing can join. The hub refuses `network/form`, `network/reset`,
  `network/restore` and *Permit join* with that message. Install the 2 MB
  NCP image (zigbee-rs NCP 0.1.11 or later): Settings › Zigbee radio
  firmware, or the web flasher's H2 entry on **USB1**. Nothing on the S3
  has to change, and no network was lost: there never was one.
- **"Permit join: there is no Zigbee network yet"** (`network_not_up`,
  `reason` `no_network`). A fresh install has no network until the hub
  forms one: click **Create network** on the Network card (Devices page),
  or Settings › New network, then *Permit join*.
- **`ownership` `lost`, "the NCP has no network but the store has one:
  restore needed", right after forming a network.** Hub releases up to
  0.7.1 stored a new network before the radio formed it and kept it when
  the radio refused (for example the layout mismatch below). Update the
  hub: at the next start it drops a stored network no radio confirmed
  and nothing used (no device paired, no frame counter), so
  `network/info` says `ownership` `no_network` and a network can be
  formed again. A network the radio did run and lost still needs a
  restore from a backup (`network/restore`) or a new network.

## Board facts (checked against Espressif sources)

Sources: esp-thread-br docs "Hardware Platforms" (GPIO allocation) and the
board schematic v1.3 (`esp_thread_br_zigbee_gw_schematics_v1.3.pdf`,
"Interface" block). Both agree with the ZRHP spec table:

| Signal | S3 | Link | H2 |
|---|---|---|---|
| UART S3 TX → H2 RX | GPIO18 | R17 | GPIO23 (U0RXD) |
| UART S3 RX ← H2 TX | GPIO17 | R16 | GPIO24 (U0TXD) |
| H2 reset | GPIO7 | R14 | EN (R2 10 kΩ pull-up, C5 1 µF) |
| H2 boot strap | GPIO8 | R15 | GPIO9 (button + internal pull-up; GPIO8 has R3 10 kΩ pull-up) |
| PTA request / priority / grant / tx_line | GPIO12 / 10 / 13 / 11 | R23 / R21 / R24 / R22 | GPIO0 / 2 / 1 / 3 |
| Reserved (fitted, verified both ways; used for RTS/CTS) | GPIO6 / 5 / 4 | R18 / R19 / R20 | GPIO12 / 4 / 5 |
| W5500 (daughter board, SPI2) | SCLK 21, MOSI 45, MISO 38, CS 41, INT 39, RST 40 | | |

Measured on the hwlab board (early sample):

- S3 flash: **4 MB** (Zbit 5e4016, SFDP agrees), not 8 MB — Espressif's
  ordering table notes 4 MB "in some early samples"; retail boards have 8 MB.
  The stock image is laid out for 4 MB (ota_0/ota_1 1.6 MB each, `rcp_fw`
  500 KB). The hub must therefore support both sizes (see [S3 flash layout](#s3-flash-layout)).
  PSRAM: the lab board's module is an **ESP32-S3-WROOM-1 N4R8** (marking
  M0N4R8: 4 MB flash, **8 MB octal PSRAM** in the ESP32-S3R8 die). Builds up
  to hub 0.1.3 were quad-PSRAM only, so it ran without PSRAM. Other boards
  carry N4R2 (2 MB quad, seen at a user) and, at retail, N8R2/N8R8; the
  module marking or `esptool chip-id` ("Embedded PSRAM 8MB"/"2MB") tells.
- H2: ESP32-H2 **rev v0.1**, flash **4 MB** (GigaDevice c84016) on this
  board. Other boards carry a 2 MB H2 (a retail board with an 8 MB S3), so
  the size is not fixed for the board: the NCP detects it at runtime (spec
  decision N4) and the hub picks the NCP image for it
  ([The H2's flash](#the-h2s-flash-2-mb-or-4-mb)).
- R18, R19 and R20 are fitted (2026-11-19, `tools/flow/reserved_lines.py`):
  each S3 pin driven low/high was read on the H2 (ROM loader, `GPIO_IN`),
  and each H2 pin driven high/low was read on the S3.
- Stock firmware: `esp_ot_br` in S3 ota_0; `esp_ot_rcp` (OpenThread RCP,
  built for 2 MB) on the H2 and a copy in the S3 `rcp_fw` partition.

### S3 flash layout

The S3 stores **no NCP images** in flash: NCP rollback lives on the H2 (A/B
app slots, `FW_*` into the inactive slot, trial boot, `FW_CONFIRM`, H2
bootloader rollback; ZRHP decision N6 as amended 2026-11-18). The H2
updater through its ROM loader (`ncp/update/*`, [Updating the hub and its
radio](updating.md#updating-the-hub-and-its-radio)) keeps the image it flashes in RAM only.

**8 MB boards are the product** (decision 2026-11-20): two 3 MiB app slots
with A/B OTA and one data partition. **4 MB early samples** (the hwlab
board) get a **development layout**: one app slot, no OTA (flashing and
recovery through hwlab / USB-Serial-JTAG), the phase-0 bridge kept as a
separate image for H2 work. The hub detects the flash size at boot and
checks that the table belongs to it (`hub_core::layout`): a hub table for
another size, or partitions beyond the flash, is fatal (the hub does not
start); a foreign table (the stock one during bring-up) runs with the host
store in RAM. Tables: `firmware/hub/partitions-8mb.csv`,
`partitions-4mb-dev.csv`; binaries with `tools/make-partition-table.sh`.

| Partition | 8 MB production | 4 MB dev |
|---|---|---|
| bootloader | 0x000000, 32 KiB | same |
| partition table | 0x008000, 4 KiB | same |
| `nvs` (Wi-Fi, PHY calibration, small settings) | 0x009000, 24 KiB | same |
| `otadata` | 0x00F000, 8 KiB | — |
| `phy_init` | 0x011000, 4 KiB | 0x00F000, 4 KiB |
| core dump | 0x012000, 56 KiB | 0x2F0000, 64 KiB |
| hub app | `ota_0` 0x020000 and `ota_1` 0x320000, **3 MiB** each | `factory` 0x010000, **2 944 KiB** |
| `hubdata` (log-structured store) | 0x620000, 1 920 KiB | 0x300000, 1 MiB |

`hubdata` on the dev layout holds the 896 KiB areas of device-support 16.1
(ZRHP host store journal 128 KiB, configuration 32 KiB, converter database
2 × 256 KiB, local definitions 64 KiB) plus spare. CI checks the hub app
against both slots (3 MiB and 2 944 KiB); the application build is
2.1 MiB (see [Stage 2](architecture.md#stage-2-the-application-on-the-host-core-hub-app-branch-stage2)). The stock `esp_ot_br` is 1.6 MB *with* OpenThread,
which the hub does not need.

**Converter database.** Device definitions are declarative data, updated
without an app OTA: compact CBOR records (model/manufacturer ids, exposes,
cluster/attribute mappings, value scaling and enum maps, reporting, and
references to generic handlers compiled into the app). No code in the
database. Capacity estimate per 256 KiB bank, with dictionaries for keys,
vendors and handler ids and an index of about 18 B per definition:

| Definition kind | CBOR size | Per bank, raw | Per bank, 4 KiB-block deflate (≈ 2–2.5×) |
|---|---:|---:|---:|
| Simple (lights, plugs, sensors on standard clusters) | 150–250 B | ~1 000–1 500 | ~2 500–3 500 |
| Tuya-style datapoint mappings | 600–1 200 B | ~200–400 | ~500–1 000 |
| Realistic mix (≈ 300 B average) | | **~800** | **~1 600–2 000** |

The full zigbee-herdsman-converters catalogue (≈ 4 500+ definitions,
roughly 1.3–1.5 MB raw) does not fit a 4 MB board, even compressed with
two banks. On 4 MB: a curated subset plus definitions fetched on demand for
paired devices (a home rarely has more than ~100 distinct models). On 8 MB
(`hubdata` 1 920 KiB) the whole catalogue fits compressed, with two banks.

**Option (not decided): H2 spare flash as host storage over ZRHP BULK.**
With the spec's 4 MB H2 layout (two 1.875 MiB slots) almost nothing is
spare; ~1.8–2 MB becomes spare only if the 4 MB H2 keeps 896 KiB–1 MiB slots.

- Pros: about 2 MB more without hardware changes; survives hub reflashes
  and S3 partition changes; could hold the converter catalogue, backups or
  logs; S3 flash stays free for the app.
- Cons: hub data then depends on the NCP (a ROM-path reflash, chip swap or
  layout change can lose it); 460 800 baud is about 40 KB/s, shared with
  Zigbee traffic and credits, so random access needs an S3-side cache;
  flash erases on the single-core H2 stall flash fetches and can hurt MAC
  timing; new BULK object type, capacity negotiation and power-loss rules in
  the spec; only on 4 MB H2 modules; not portable to other NCPs.

## The USB bridge: `tbr-bridge` (phase 0)

### Why USB OTG and not USB-Serial-JTAG

The S3's USB-Serial-JTAG (USJ) unit gives firmware no DTR/RTS state and no
line coding (the S3 register map has none; the C6/H2 added them), and its
CDC endpoint FIFO is 64 bytes. The bridge therefore runs the S3's USB OTG
controller with TinyUSB (`espressif/esp_tinyusb` 1.7.6), which reports
SET_CONTROL_LINE_STATE and SET_LINE_CODING. Both share the one internal USB
PHY on the USB2 connector, so **while the bridge runs, the USJ (and with it
hwlab's JTAG/flash access to the S3) is gone** — see Recovery.

### USB interface

VID 0x303a, PID 0x4002, serial = the S3's factory MAC (12 hex digits, `<MAC>` below).
macOS names the ports after the serial and interface number:

| Port (this board) | Function |
|---|---|
| `/dev/cu.usbmodem<MAC>1` | CDC 0: transparent bridge to the H2 UART |
| `/dev/cu.usbmodem<MAC>3` | CDC 1: control console (text, any baud) |

CDC 0:

- Bytes pass through in both directions. H2 → host: UART driver with ISR in
  IRAM, 16 KiB RX ring, RX FIFO threshold 64 B and timeout 2 symbols, read by a
  priority-20 thread into the 4 KiB TinyUSB TX FIFO. Host → H2: TinyUSB RX
  FIFO (4 KiB) → 8 KiB UART TX ring; when it is full the bridge stops reading
  and USB NAKs the host (back-pressure, no loss).
- Host line coding sets the UART rate, data bits, parity and stop bits
  (applied only when it changes, see [Bridge status and history](#bridge-status-and-history)).
- DTR/RTS drive the H2 like esptool's classic auto-reset circuit:
  `EN low = RTS && !DTR`, `BOOT low = DTR && !RTS`; (0,0) and (1,1) leave the
  H2 running, so opening (both asserted) or closing a port never resets it.
  EN and BOOT are open-drain with pull-ups, so they never fight the H2
  buttons. Disable the mapping with console `lines off` if a host toggles
  modem lines for other reasons.
- After every reset the H2 ROM prints its boot log at 115 200; the stock RCP
  and the ZRHP NCP then use 460 800 8N1.
- Hardware flow control (RTS/CTS) is **on by default** since 0.2.0; see
  [UART flow control](#uart-flow-control-rtscts). With it on and the host port open, H2 → host data is
  never dropped: the bridge waits for the host and RTS pauses the H2.

Console (CDC 1): `help`, `info` (rate, framing, EN/BOOT levels, byte and
drop counters), `h2 reset`, `h2 boot` (ROM loader: BOOT low, EN pulse 20 ms,
BOOT released 100 ms after EN), `h2 hold` / `h2 release`, `baud <rate>`,
`lines on|off`, `flow on|off`, `stats reset`, `gpio` / `gpio <4|5|6>
high|low|in|pu|pd` (test access to the reserved lines; turns flow off),
`diag` (thread breadcrumbs and the last supervisor restart), `s3 usj` (alias
`s3 download`: hand the USB PHY back to USB-Serial-JTAG, app keeps running
with the bridge off), `s3 reset`. `info` also shows the flow-control pins and
the UART RX FIFO overflow, ring-full, frame and parity error counters.

A supervisor thread restarts the S3 if the console loop stops for 15 s or a
TinyUSB callback is stuck in bridge code for 5 s; it first saves the
breadcrumbs and FreeRTOS task states to RTC memory for `diag`.

### UART flow control (RTS/CTS)

The "reserved" 0 Ω links carry hardware flow control (all fitted, see Board
facts):

| Signal | S3 | Link | H2 |
|---|---|---|---|
| S3 RTS → H2 CTS | GPIO4 (UART1 RTS) | R20 | GPIO5 (U0CTS via GPIO matrix, pull-down) |
| H2 RTS → S3 CTS | GPIO5 (UART1 CTS, pull-down) | R19 | GPIO4 (U0RTS via GPIO matrix) |
| spare | GPIO6 | R18 | GPIO12 |

- S3: ESP-IDF `uart_set_hw_flow_ctrl(CTS_RTS)`, RTS deasserted at 100 of the
  128 RX FIFO bytes. CTS has a pull-down, so an H2 image without flow control
  (pin undriven) never blocks the S3. `flow off` holds S3 RTS low ("ready")
  and ignores CTS.
- H2 (what the NCP's BR variant configures): U0RTS on GPIO4, U0CTS on GPIO5
  with a pull-down, `rx_flow_en` with a threshold of about 96 bytes,
  `tx_flow_en`. Both GPIOs are inputs in the H2 ROM loader and neither is a
  strapping pin (ESP32-H2 datasheet v1.3: GPIO8, GPIO9, GPIO25), so esptool
  through the bridge is unaffected. GPIO4/5 are the MTCK/MTDI pads; pad JTAG
  is not selected by default (USB-JTAG is), so using them as GPIO costs
  nothing.

**Measurements** (2026-11-19, bridge 0.2.2, `tools/flow/flow_test.py`; the H2
runs a RAM-only test program loaded through the ROM loader, nothing written to
its flash; 256 KiB bulk transfers, 128 KiB for the stall case):

| Baud | Flow | S3→H2 bulk | S3→H2, H2 stalls 30 ms every 4 KiB (interrupts off) | H2→S3 bulk | H2→S3, host pauses 1 s every 32 KiB |
|---:|---|---:|---|---:|---|
| 460 800 | off | 43.8 KiB/s, 0 lost | **30 018 B lost** (27 FIFO overflows) | 45.1 KiB/s, 0 lost | 0 lost |
| 460 800 | on | 43.9 KiB/s, 0 lost | **0 lost**, 33.9 KiB/s | 45.1 KiB/s, 0 lost | 0 lost |
| 921 600 | off | 87.8 KiB/s, 0 lost | **50 063 B lost** (20 overflows) | 90.2 KiB/s, 0 lost | 0 lost |
| 921 600 | on | 87.6 KiB/s, 0 lost | **0 lost**, 50.5 KiB/s | 90.2 KiB/s, 0 lost | 0 lost |
| 2 000 000 | off | 176.0 KiB/s, 0 lost | **76 296 B lost** (13 overflows) | 196.0 KiB/s, 0 lost | 0 lost |
| 2 000 000 | on | 176.0 KiB/s, 0 lost | **0 lost**, 77.3 KiB/s | 196.0 KiB/s, 0 lost | 0 lost |

- Bulk runs at about 95 % (H2→S3) and 88 % (S3→H2, USB scheduling) of the
  line rate; the S3 UART never overflowed (`info`: 0 FIFO overflows, 0
  dropped, 0 frame errors over all runs).
- Without flow control an H2 that stops reading for 30 ms loses data at every
  rate (its RX FIFO is 128 bytes: 2.8 ms at 460 800, 0.64 ms at 2 Mbaud).
  With RTS/CTS nothing is lost and the S3 simply waits.
- The host-pause case shows no loss either way: macOS keeps reading the CDC
  endpoint into its tty buffer while the application sleeps, so it does not
  reach the S3. An S3-side stall is covered by design (the bridge waits for
  the host, the 16 KiB ring fills, RTS pauses the H2) but was not measured.


### Flashing the H2 through the bridge (for the zrhp-ncp work)

Port `/dev/cu.usbmodem<MAC>1`, esptool's default reset (the bridge is
not PID 0x1001, so esptool uses its classic/UnixTight DTR/RTS sequence, which
the bridge maps to EN/BOOT). The ROM syncs at 115 200, then esptool switches
to `-b`:

```sh
esptool --chip esp32h2 --port /dev/cu.usbmodem<MAC>1 flash-id
esptool --chip esp32h2 --port /dev/cu.usbmodem<MAC>1 -b 460800 \
  write-flash --flash-size 4MB 0x0 bootloader.bin 0x8000 partition-table.bin 0x10000 app.bin
# --after hard-reset (default) boots the new image: RTS pulse with DTR released.
```

Equivalent manual sequence (console port): `h2 boot` → talk ROM protocol at
115 200 on CDC 0 → `h2 reset` for a normal boot. Afterwards open CDC 0 at
460 800 (pyserial defaults DTR=RTS=1, no reset) for the NCP; `h2 reset` or an
RTS pulse with DTR low resets the NCP.

Back up the stock H2 image first.

### Flashing the S3 (hwlab only, no buttons)

Phase 0 keeps the stock partition table and bootloader and replaces only
**ota_0 at 0x20000** (otadata already selects ota_0). Verified cycle
(0.1.2 → 0.1.3 on 2026-11-18):

1. Bridge console: `s3 usj` (or `s3 download`, or `stty -f
   /dev/cu.usbmodem<MAC>3 1200`). The bridge ports vanish and
   `espusbjtag/303a:1001:<MAC_WITH_UNDERSCORES>` / `uart/cu.usbmodem…`
   appear within about 1 s. The app keeps running with the bridge off.
2. hwlab's program guard needs a verified backup that matches the current
   flash, so take one first (both cores are halted for it), then program:

   ```sh
   hwlab target flash backup --yes --device espusbjtag/303a:1001:<MAC_WITH_UNDERSCORES> --arg dir=$DIR
   hwlab target flash program --yes --device espusbjtag/303a:1001:<MAC_WITH_UNDERSCORES> \
     --config allow_flash=true --config allow_erase=true \
     --arg path=$HOME/.hwlab/artifacts/zigbee-rs-hub/tbr-bridge-<ver>-app.bin --arg address=0x20000 \
     --arg confirm=program-flash --arg backup=$DIR/esp-flash-5e4016-4096K-<sha>.bin
   ```
3. Boot it with the USJ's RTS reset through hwlab's `uart` plugin (MCP):
   `capture_start` on `uart/cu.usbmodem…` (the S3's USJ) (baud 115200, no `dtr`/`rts`
   config), then `device_invoke uart SerialTransport.set_lines {dtr:false,
   rts:false}`. Opening the port asserts both lines; dropping DTR first
   passes through (DTR=0, RTS=1) = reset, and releasing RTS boots the app.
   The USJ port disappears and the bridge ports come back. (hwlab refuses a
   SoC reset on the S3, so this is the only button-free reset.)

Through the hwlab **MCP** server a hub image (2.4–2.5 MB) does not fit one
call: programming runs at about 11 KB/s and the MCP request times out after
about 110 s, leaving a half-written slot (verified 2026-11-21). Program it
in parts instead: the image from offset 0x1000 on in raw parts of at most
640 KiB (`raw: true`, at 0x11000, 0xB0000, …), then take a fresh backup and
program the whole image at 0x10000; hwlab skips identical sectors, so only
the header sector is written (about 40 s). Do not `halt` the running app
first: a halted core trips the watchdog and the S3 resets.

**Do not reboot the S3 into ROM download mode from firmware.**
`RTC_CNTL_FORCE_DOWNLOAD_BOOT` (0x6000812C bit 0) survives USJ chip resets
(`rst:0x15`) and the S3 ROM does not clear it. Bridge 0.1.0–0.1.2 used it for
`s3 download`, and afterwards every RTS reset came back in `boot:0x23
DOWNLOAD`. If that happens: with the S3 in the ROM loader, send the loader
`SYNC` and then `WRITE_REG 0x6000812C = 0` through the hwlab `uart` plugin
(`SerialTransport.write`, SLIP frames), then do the RTS reset. Done once on
2026-11-18. The same symptom after BOOT + RESET comes from the latched boot
strap; only a plain RESET or a power cycle clears that. For ROM download mode
without buttons, use the USJ's esptool sequence instead (DTR=1/RTS=0, then
DTR=0/RTS=1, then both 0), which is not sticky.

### Recovery (getting hwlab back to the S3)

The PHY routing bits live in RTC_CNTL and survive software and panic resets,
so the bridge hands the PHY back to the USJ explicitly:

| Path | Result |
|---|---|
| console `s3 usj` / `s3 download`, or the console port set to 1200 baud | PHY → USJ, the app keeps running with the bridge off (verified) |
| USB not enumerated within 20 s of boot | PHY → USJ |
| boot after a crash (a panic, or a watchdog reset the panic handler saw; not a debugger's or flash tool's watchdog reset) | persisted hub mode: the hub restarts (`info` shows the panic, the last ESP-IDF panic with its firmware, PC, caller, task, backtrace and how many boots ago (RTC memory), and the crash streak; the crash report: [`docs/crash-reports.md`](crash-reports.md)); bridge mode, or a fourth crash in a row each within 10 min of boot: safe mode, TinyUSB never starts, PHY → USJ |
| power cycle, or S3 BOOT held + RESET pressed | cold boot / ROM download on USJ |

The hand-back makes the host see a real detach and a new attach. It drops the
D+ pull-up (TinyUSB `tud_disconnect` + pull overrides) for 500 ms, re-routes
the PHY, then puts the USJ pull-up registers back to their reset state
(`DP_PULLUP` = 1, no override).

### Bridge status and history

- Verified on hardware with 0.1.0: enumeration, console, H2 boot log at
  115 200, spinel round trip with the stock RCP at 460 800, `esptool
  flash-id` through the auto-reset, a full 4 MB H2 `read-flash`.
- Found on hardware with 0.1.0, fixed in 0.1.1:
  1. pyserial re-sends SET_LINE_CODING on every timeout change; 0.1.0
     re-programmed the UART each time (6 269 times during two reads), which
     broke a second 4 MB read. 0.1.1 applies line coding only on change.
  2. 0.1.0's `s3 download` switched the PHY without a detach: the host kept
     the stale OTG device (transaction errors) and never enumerated the USJ;
     recovering needed S3 BOOT + RESET by hand. 0.1.1 detaches first.
- 0.1.1 (`bd5ac931…`) ran on hardware: three full H2 reads (two of them
  through 0.1.1), identical SHA-256, 8.4 MB bridged with 0 bytes dropped
  despite 10 802 SET_LINE_CODING requests.
- 0.1.1's hand-back detached but the USJ never re-attached: it left the USJ
  `DP_PULLUP` bit at 0 (reset value 1). Fixed in 0.1.2, verified: the USJ is
  back within about 1 s.
- 0.1.2's `s3 download` left `FORCE_DOWNLOAD_BOOT` set (see "Flashing the
  S3"). In **0.1.3** (`b3406de0…`) `s3 download` is a
  plain hand-back. Verified without buttons: hand-back → hwlab backup and
  program in app mode → RTS reset → bridge → hand-back → RTS reset → bridge;
  `esptool flash-id` on the H2 afterwards.
- Buttons are only needed for a stuck boot strap (after BOOT + RESET: plain
  RESET), or if the bridge firmware itself no longer runs (BOOT + RESET for
  ROM download).
- **0.2.x** (2026-11-19): RTS/CTS on the reserved lines, `gpio` test command,
  UART error counters, `diag` and the hang supervisor. 0.2.0 hung in
  `h2 boot`: the console called `uart_flush_input`, which waits for
  the UART driver's RX mutex, and the priority-20 reader thread re-took that
  mutex every time it released it (a FreeRTOS mutex is not handed to a
  waiting lower-priority task), so the console starved. The 0.2.1 supervisor
  caught it (`console loop stalled`, console blocked in a command); 0.2.2
  lets the reader thread do the flush on request. **0.2.2** (`7797265d…`) is
  on the board, flashed without buttons.
- **0.2.3** (not flashed): the bridge became a library as well, so `tbr-hub`
  runs it as its default mode; a console extension hook and a CDC 0
  "bridge enabled" switch (always on in `tbr-bridge`). No functional change.
- **0.2.4** (not flashed yet): fix for the "5 s silence after opening the
  bridge port" (zigbee-rs Z14). With flow control on and DTR set, the UART
  reader kept retrying a CDC 0 write while the host had not drained the TX
  FIFO, so it stopped reading the UART until the port was reopened. Now it
  waits at most 200 ms without progress, then flushes the TX FIFO, counts
  a stall and goes on; a DTR edge (port opened or closed) flushes the FIFO
  too. `info` shows both counters (`stalls`, `DTR flushes`).
- **0.2.5** (hub release 0.3.0): no change in the bridge's code or in the
  `hub-core` parts it uses. Rebuilt with the release, its bytes differ
  from the 0.2.4 asset of hub release 0.2.0 (build metadata, dependency
  versions), so it gets its own version: one name, one image.
- **0.2.6** (hub release 0.4.0): esp-idf-svc pinned to 0.53.0, as in every
  firmware crate; no functional change. The image no longer carries a
  build time (`CONFIG_APP_COMPILE_TIME_DATE=n`; until 0.2.5 every release
  build stamped its commit time, so the file changed with each release):
  two clean builds with different `SOURCE_DATE_EPOCH` gave byte-identical
  images and ELFs, and `tools/release-images.py` refuses a bridge image
  with a build time. The bridge now changes version only with its code.
- **0.2.7** (hub release 0.4.2): no change in the bridge's code or in the
  `hub-core` parts it uses (board wiring, reset lines). `hub-core` gained
  modules the bridge does not link (the Gecko bootloader updater) and its
  optional ZRHP dependency moved to zigbee-rs `cb9b5c0e`, and the rebuilt
  image differs from 0.2.6 in code layout (same size), so it
  gets its own version: one name, one image. The bridge changes version
  with its code or its dependencies' code.
