**English** | [Русский](avatto-gw90.ru.md)

# AVATTO GW90-TI: installing the hub

**Status: field-reported (0.7.x).** A tester's GW90-TI runs the hub: it
was installed with 0.7.0 and updated online through its updater. There is
no full checklist yet, so the release still lists the image as
experimental. The image builds in CI with its size and stack gates, the
board profile is host-tested against the vendor's pin definitions, and
its wiring is the one the HamGeek HMG-01 Plus runs with
([hmg01-plus.md](hmg01-plus.md), the same UZG-01 design). Keep the backup
this page makes, it is the way back. Has yours run it? See
[Report a problem](../README.md#report-a-problem).

The GW90-TI is a PoE gateway: an **ESP32-D0WDR2-V3** with **16 MB** of
flash, a **LAN8720** Ethernet PHY, a USB-serial bridge on the ESP32's
UART0, and a **TI CC2652P** radio running a Z-Stack 3.x.0 ZNP coordinator.
The hub's image for it is **`zrh-gw90`** (`firmware/gw90`): the lite
edition's ZNP image ([lite-edition.md](lite-edition.md), the same
application as `zrh-lite-znp`) on a 16 MB table of its own, with what the
16 MB give it:

| | `zrh-lite-znp` (HMG-01 Plus, 4 MB) | `zrh-gw90` (GW90-TI, 16 MB) |
|---|---|---|
| Backend | ZNP (TI's Z-Stack on the radio) | the same |
| Limits | `Resources::LITE_ZNP`: 33 devices on Ethernet, about 24 on Wi-Fi | the same (the same ESP32 without PSRAM) |
| Network | Ethernet **or** Wi-Fi (one at a time), the setup access point, Improv Serial | the same |
| MQTT, TLS | no | no |
| Updates | its updater (`firmware/safeboot`) in `factory` | the same updater built for this board (`zrh-gw90-` images, 16 MB) |
| `hubdata` | 256 KiB: journal 128 KiB, catalog on demand only | **8 MiB**: journal 128 KiB + 192 KiB it extends into, the full catalog's two bank slots and the web tools, and a **6 272 KiB Zigbee OTA image store** |
| App slot | 2 880 KiB | **6 MiB** |
| Device catalog | on demand only | on demand by default (no PSRAM), **`full` offered** (the Catalog tab) |
| Zigbee device OTA | images streamed from a client | streamed, or **kept in the hub's image store** |

## Why no PSRAM

The D0WDR2-V3 has 2 MB of PSRAM in its package. ESP-IDF drives it with
the flash's clock (GPIO6) and **GPIO16 as its chip select** (v5.5.1
`esp_psram_impl_quad.c`, `D0WDR2_V3_PSRAM_CS_IO`; yoziru's notes on the
stock firmware say "GPIO16/17"). On this board GPIO16 is the CC2652P's
reset line, so the PSRAM cannot be used: the stock firmware leaves it off
too. `zrh-gw90` is a no-PSRAM build (`firmware/gateway/sdkconfig.no-psram`:
`CONFIG_SPIRAM` off, ESP-IDF never probes it) with the no-PSRAM profile's
limits ([no-psram.md](no-psram.md)); GPIO17 is the Ethernet clock it
drives. Part of the Rust heap is in the ESP32's IRAM, and the hub runs on
one core ([iram-heap.md](iram-heap.md)).

### The radio reset is the PSRAM's chip select

A radio reset (GPIO16 low) also selects the unused PSRAM, which sits on
the flash's clock (GPIO6) and data lines (GPIO7–10). Selected in the
middle of a flash transfer, it could take the rest of that transfer for
one of its own read commands (0x03, 0x0B, 0xEB, 0x9F …) and drive a data
line until GPIO16 rises: the ESP32 would read corrupted code or data and
crash. The stock firmware takes that chance at every radio reset.

The hub does not: on an ESP32-D0WDR2-V3 (read from its eFuses) whose
reset line is GPIO16 (`BoardProfile::psram_cs_line`), every falling edge
of that line is written between two flash transfers, inside the guard
ESP-IDF takes for its own flash operations (the default flash chip's
`start`/`end` hooks: the scheduler stopped, the interrupts outside IRAM and the
cache off, on the one core the hub runs on; a few microseconds, from IRAM:
`firmware/gateway/src/lines.rs` `write_with_flash_idle`, its code checked
in CI by `tools/check-iram-fn.py`). The rising edge needs nothing. The
boot report says so (`GPIO16: also the in-package PSRAM's chip select …`).

What is left: while GPIO16 is low (a 100 ms reset pulse, longer while the
radio's bootloader is entered) the PSRAM takes the first command clocked
after the edge and then the rest of that selection as its data. That
command is a flash DIO read (0xBB, the cache and `esp_flash` reads in the
image's DIO mode) or an `esp_flash` write, erase or status command (0x06,
0x02, 0x20, 0xD8, 0x05). None is one of the PSRAM's read commands; 0x02 is
its write, which takes data and drives nothing. So the PSRAM stays quiet,
provided it ignores commands it does not know until it is deselected (as
the APS1604-class PSRAM in this package is specified to; not measured on a
unit). The image never switches the flash to QIO (its 0xEB read is the
PSRAM's quad read too) and reads no flash ID at run time (0x9F).

## Board profile

`hub_core::profile::AVATTO_GW90` (console `board`). Sources: the vendor's
open firmware, AVATTO-smart/avatto-gw90-firmware `src/config.h` (the pins)
and `src/main.cpp` (`setup()`: the levels; `initLan()`: the PHY reset),
and yoziru/avatto-gw90-firmware `ARCHITECTURE.md` (the chip read from its
eFuses, the stock table); ESP-IDF v5.5.1 for the PSRAM's pins.

| Function | ESP32 | Source |
|---|---|---|
| Ethernet | LAN8720, MDIO address 0, MDC GPIO23, MDIO GPIO18, 50 MHz clock **out** on GPIO17 (`ETH_CLOCK_GPIO17_OUT`) | `config.h` `ETH_*_1` |
| Ethernet PHY reset | GPIO5, the LAN8720's nRST: pulsed (10 ms low) right before the EMAC starts, at every boot (a software restart included: the stock firmware's fix for a PHY that fails after `ESP.restart()`), and **again by ESP-IDF's PHY driver** (its reset pin, 150 µs) once the EMAC drives the 50 MHz clock on GPIO17, so the PHY never leaves reset without its clock (yoziru's fork found that clockless gap harmful) | `config.h` `ETH_POWER_PIN_ALTERNATIVE_1` ("8720 reset pin"), `main.cpp` `initLan()`; `firmware/gateway/src/eth.rs` |
| Ethernet data (fixed) | TXD0 19, TX_EN 21, TXD1 22, RXD0 25, RXD1 26, CRS_DV 27 | ESP32 EMAC |
| Radio UART | ESP32 TX GPIO4 → radio RX, radio TX → ESP32 RX GPIO36 (input only), 115 200 Bd 8N1, no flow control | `CC2652P_TXD`, `CC2652P_RXD`, `Serial2.begin(115200, SERIAL_8N1, …)` |
| Radio reset | GPIO16, active low (idle high) | `CC2652P_RST`, `setup()` |
| Radio ROM bootloader (BSL) | GPIO32 → DIO_15, active low, held across a reset | `CC2652P_FLASH`, `NEED_BSL_PIN 15`, `NEED_BSL_LEVEL 0` |
| UART switch | GPIO33 driven **low** from the first instructions: the radio's UART to the ESP32 (high: the radio straight to the USB bridge, the stock firmware's Serial mode) | `MODE_SWITCH`, `setup()` |
| Button | GPIO35, pressed = low, the board's pull-up | `BTN`, `setup()` (`!digitalRead(BTN)`) |
| LED | GPIO14, the blue `LED_PWR`, on when high: the state patterns ([lite-edition.md](lite-edition.md#led-and-button)) | `LED_PWR`, `main.cpp` |
| LED, not driven | GPIO12, the red `LED_USB`: the ESP32's MTDI strap (flash voltage at reset) | `LED_USB` |
| Console | UART0 (GPIO1/GPIO3) through the USB bridge, 115 200 Bd; esptool's DTR/RTS reset works | |

These are the HMG-01 Plus's pins (`HMG01_PLUS`), a host test checks it
and the vendor's defines. Overrides of the radio wiring (`board set tx=…
rx=… reset=… baud=…`) apply at the next boot; holding the button while
the gateway starts ignores them for that boot.

## Flash layout

`firmware/gw90/partitions.csv`, `hub_core::layout::safeboot16`: the lite
edition's front, then room the 4 MB tables lack.

| Partition | Offset | Size | Contents |
|---|---|---|---|
| bootloader | 0x1000 | | this image's ESP-IDF bootloader (16 MB, DIO 40 MHz, app rollback) |
| partition table | 0x8000 | 4 KiB | |
| `nvs` | 0x9000 | 20 KiB | settings (`zrh`: Wi-Fi, the API token), the updater's handoff (`sb`) |
| `otadata` | 0xE000 | 8 KiB | which slot boots, the trial state |
| `safeboot` (factory) | 0x10000 | 1 984 KiB | the updater (861 KB today: room to grow; written over USB or by the hub, [safeboot.md](safeboot.md#updating-the-updater)) |
| `app` (ota_0) | 0x200000 | 6 MiB | the hub (2.85 MB today; the stock firmware's slots are 6 MiB too) |
| `hubdata` | 0x800000 | 8 MiB | the hub's data, below |

`hubdata` (`HubdataMap::for_size`): host store journal 128 KiB, catalog
state 8 KiB, manifest 24 KiB, two converter bank slots of 576 KiB,
fetched definitions 128 KiB, scratch 32 KiB, web tools 256 KiB, 192 KiB
the journal extends into (to 0x1E0000: the Dongle Max's and SLZB-06's
`files` window, the S3's 8 MB map), then the Zigbee OTA image store,
**6 272 KiB** (up to 16 images). The catalog maps only the first 1 920 KiB
(the classic ESP32 has 4 MB of data mappings, the app's constants take
some); the store and the journal are read through `esp_partition`.

The stock table (nvs 20 KiB at 0x9000, otadata 8 KiB at 0xE000, app0 and
app1 6 MiB at 0x10000 and 0x610000, LittleFS 4 032 KiB at 0xC10000) is
not a hub layout: an install erases the chip and writes this one, and the
backup is the way back.

## Size and memory

Local build of this change (`firmware/gw90`, Xtensa Rust 1.90, ESP-IDF
v5.5.1):

| | Bytes | Slot | Left |
|---|---:|---:|---:|
| `zrh-gw90` app image | 2 850 032 | 6 291 456 | 3 441 424 |
| its updater (`zrh-safeboot`, feature `board-gw90`) | 861 024 | 2 031 616 | 1 170 592 |

Static RAM: `.dram0.data` 17 208 B, `.dram0.bss` 16 512 B, IRAM code
94 959 B (the flash-idle write of the radio reset, 20 B, is shared by
every gateway image). Against `zrh-lite-znp` built from the same tree
(measured on this change's first revision): +60 416 B of app image (the
full catalog's bank code, the OTA image store) and the same static RAM.
Stacks (`tools/check-gateway-stacks.sh`, with the recursions' stated
depths of `tools/stack-recursion.txt`; 0.7.3's code with the stacks as
sized since): the main task's deepest path 6 480 B of its 7 168 B budget,
the hub's start thread 5 712 B of 11 264 B, the network thread 4 880 B
of 5 120 B (6 KiB), the application thread 22 464 B of 24 576 B (its 28 KiB less 4 KiB for the calls through trait objects the
check does not see), the HTTP server 3 568 B of 4 096 B (5 KiB: a setup
page's POST, its JSON 2 deep at most), the ZNP worker 6 176 B of 7 168 B
(11 KiB). The first test build's application thread, 28 KiB as now, ran
past the end of its stack on a unit: after a catalog commit, resolving
the device again decoded its new definition 33 KB deep (CHANGELOG,
Fixed). That path takes 20.4 KB now and is in the check
([no-psram.md](no-psram.md#the-application-threads-28-kib)).

Memory was not measured on a GW90-TI. The ESP32 is the HMG-01 Plus's
(no PSRAM), and so are the limits (`Resources::LITE_ZNP`, measured on the
lite proxy, [lite-edition.md](lite-edition.md#memory)). The full catalog
is offered, not the default: without PSRAM a bank lookup's block buffer
and decoding come out of the heap ([device-support.md](device-support.md),
9.6). The OTA image store keeps no image in RAM: uploads stream into
flash and devices read blocks from there.

## What you need

- A computer with Python 3 and esptool 5 (`pip install "esptool>=5,<6"`).
  **esptool 4.x** spells the commands with underscores: `read_flash`,
  `erase_flash`, `write_flash`, `chip_id`, `flash_id`.
- A USB cable to the gateway's USB port: its USB-serial bridge
  (`/dev/ttyUSB0` or `/dev/ttyACM0` on Linux, `/dev/cu.usbserial-*` on
  macOS, `COMx` on Windows). esptool resets the ESP32 into its ROM loader
  through the bridge's DTR/RTS lines (it did on the first unit inspected:
  no button needed).
- The hub's files from the release (the web flasher's entry, or the
  assets) or a CI run (artifact `gw90-firmware`, the same names):
  `zrh-gw90-<version>-full.bin`, the whole 16 MB flash image (bootloader,
  partition table, otadata, the updater and the hub; written at 0x0), or
  its parts: `zrh-gw90-<version>-bootloader.bin` (0x1000),
  `zrh-gw90-<version>-partitions.bin` (0x8000),
  `zrh-gw90-<version>-otadata.bin` (0xE000),
  `zrh-safeboot-<version>-gw90.bin` (the updater, 0x10000) and
  `zrh-gw90-<version>-app.bin` (0x200000; also the file for updates).

In the commands below `PORT` is the bridge's port.

## 1. Identify and back up (nothing is written)

```sh
esptool --chip esp32 -p PORT chip-id          # ESP32-D0WDR2-V3, revision v3.x
esptool --chip esp32 -p PORT flash-id         # expect "Detected flash size: 16MB"
```

Read the whole ESP32 flash **twice** and compare:

```sh
esptool --chip esp32 -p PORT -b 460800 read-flash 0 ALL gw90-esp32-a.bin
esptool --chip esp32 -p PORT -b 460800 read-flash 0 ALL gw90-esp32-b.bin
cmp gw90-esp32-a.bin gw90-esp32-b.bin && echo same    # Windows: fc /b
```

Keep `gw90-esp32-a.bin` (16 MB): it is the gateway's firmware with its
settings (Wi-Fi password, MQTT and web credentials) — private, never
share it. The stock firmware is open source and the ESP32 holds no
factory calibration, so this backup is all the way back needs.

**Back up the Zigbee network** in Zigbee2MQTT or ZHA (coordinator backup,
`coordinator_backup.json`) if the gateway served one. Z-Stack keeps the
network in the radio's own flash, which the install does not touch: the
hub starts on it.

## 2. The radio

Nothing to do in the usual case: the GW90-TI ships a Z-Stack 3.x.0 ZNP
coordinator (a 20240710 build) on its CC2652P, which `zrh-gw90` runs on as
it is (115 200 Bd, no flow control). The stock web UI shows the radio's
revision; the hub logs it at its first session (`hub` on the console). A
3.x.0 build older than 20240710 runs with a warning, a firmware that
reports no build revision is refused ([znp-backend.md](znp-backend.md)).

**Later, from the hub itself:** Settings › Zigbee radio firmware writes a
radio firmware file (a Z-Stack coordinator `.hex`, or a whole-flash
`.bin`) through the radio's ROM bootloader (GPIO32 → DIO_15, the reset on
GPIO16), keeping and restoring the network. It refuses an image whose
bootloader pin is not DIO_15 active low (the image's CCFG), so a build
for another board cannot lock the radio out of its bootloader.
`ncp bsl` on the console reads the chip ID, the flash size and the IEEE
address through the bootloader (read only).
[lite-edition.md](lite-edition.md#flashing-the-radio-from-the-hub).

## 3. Install

**From the browser:** the web flasher's AVATTO GW90-TI entry
(<https://faronov.github.io/zigbee-rs/flasher/>, Chrome or Edge) installs
the full image at 0x0 **with an erase**, after the backup of step 1 (its
page asks for it). After the install it offers *Connect to Wi-Fi*
(Improv Serial). Or over USB with esptool:

```sh
esptool --chip esp32 -p PORT erase-flash
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 zrh-gw90-<version>-full.bin
```

(or the parts: `write-flash 0x1000 zrh-gw90-<version>-bootloader.bin
0x8000 zrh-gw90-<version>-partitions.bin 0xE000
zrh-gw90-<version>-otadata.bin 0x10000 zrh-safeboot-<version>-gw90.bin
0x200000 zrh-gw90-<version>-app.bin`). The erase removes the stock table,
its settings and its LittleFS; the hub starts with blank `nvs` and
`hubdata` and makes its API token and its data at the first boot. The
full image is padded to 16 MB, so even a write without the erase leaves
nothing of the stock firmware behind.

**Not through the stock firmware's update page:** it takes the
`-app.bin` but keeps the stock table, and the hub then runs without its
data ([only the app installed](#only-the-app-installed-the-stock-firmwares-update-page)).

## 4. First boot

Open the console at 115 200 Bd (`screen PORT 115200`, `picocom -b 115200
PORT`, PuTTY) and press reset (or replug). Expect lines like:

```text
zrh-gateway 0.2.0 on AVATTO GW90-TI, reset: power-on
app zrh-gw90-<version> (ESP-IDF v5.5.6), chip model 1 package … rev v3.1, 2 cores, …
memory mode no-psram (0 KiB PSRAM; the board has 0 KiB)
flash 16384 KiB, table Ok(Safeboot16), running app @0x200000, boot app @0x200000
hubdata (8192 KiB): …
NCP UART1: tx 4 rx 36 at 115200 Bd, no flow control
hubdata: 8192 KiB, the hub's data
host store: hubdata journal …
catalog: hubdata at 0x0 mapped at 0x3f… (1920 KiB)
catalog: store open (1920 KiB of hubdata, bank slots 576 KiB, 0 fetched definitions)
hub: application started on the ZNP backend (115200 Bd)
ethernet: up 192.168.x.y
```

Then `info`, `board`, `net`, `hub`, `ncp bsl`, `mem`, `stacks`, `token`
(the API token for the web UI and Home Assistant) and `safeboot` (restart
into the updater), as on the HMG-01 Plus
([hmg01-plus.md](hmg01-plus.md#4-first-boot)).

**Network.** Ethernet first (DHCP; PoE or USB power). Without a cable:
`wifi set <ssid> <password>` (or the web flasher's *Connect to Wi-Fi*);
the station starts after 10 s without an Ethernet address and only with
68 KiB of internal heap free, and stops once Ethernet has had an address
for 5 s: one interface at a time ([lite-edition.md](lite-edition.md#network-ethernet-or-wi-fi)).
Without either, 30 s after boot the hub opens the setup access point
`zrh-avatto-gw90-XXXX`: join it (the phone offers to sign in to the
network and opens the page; else open `http://192.168.71.1/`), pick the
network, hold the button 3–10 s when the page asks, until the blue LED
blinks fast, then release it (a short press opens joining), or choose
**Ethernet only**. The page then shows the hub's address on your network
and `http://zrh-avatto-gw90-xxxx.local/` (the console prints them too),
and the setup network closes two minutes later. The access point is
open: do it close to the gateway and briefly. The API token is never
shown there.

Open `http://<address>/` and get the API token with the hub's button:
click **Get the token with the hub's button** on the token prompt and hold
the button 3–10 s within a minute; the page takes the token by itself
(from a browser on the hub's subnet; one on another VLAN gets `forbidden`). `token` on the console prints it too. The network Z-Stack already has
comes up on its own. Settings › Migrate from Zigbee2MQTT or ZHA imports a Z2M/ZHA backup (names
and settings of the devices); add the hub to Home Assistant (the
zigbee-rs-hub integration, same address and token).

**What the LED says.** The blue LED (`LED_PWR` in the stock firmware)
is the hub's state, not a power light
([lite-edition.md](lite-edition.md#led-and-button)): on with a network
and a Zigbee network; on with a short gap every 2 s without a Zigbee
network yet; **a short flash every 2 s: no network** (no Ethernet
address, the Wi-Fi station not connected: it tries again every 10 s;
after the hub had a network in this boot no setup access point opens
until a restart); blinking at 1 Hz: joining open; **blinking fast (4 Hz)
without a press: the radio does not answer** (no ZNP session for 30 s)
or the hub did not start. A restart shows in the console's first line
(`reset: power-on`, `panic`, `task_watchdog`, `brownout`, …) and a crash
in the web UI's crash report. If it drops off the network: the console's
`net` and `hub`, and the log since the last good minute, tell which.

### Only the app installed (the stock firmware's update page)

Uploading `zrh-gw90-<version>-app.bin` through the stock firmware's own
firmware update (or writing it alone over USB) starts the hub from the
stock table's `app1`: Zigbee, Ethernet and Wi-Fi work, but that table has
no `hubdata` and no updater. The boot log says

```text
flash 16384 KiB, table Foreign, running app1 @0x610000, …
hubdata: none (the hub's data stay in RAM)
hubdata: the partition table is not this board's (Foreign; only the app installed?): do the erase install of the release's full image (firmware/gw90/partitions.csv); the hub's data stay in RAM
catalog: none: hubdata not used: …
```

and the hub runs without its data region: **the devices, their names and
settings and the automations are lost at every restart**, the catalog is
off (the Catalog tab says `Catalog: none: hubdata not used: …`), and the
web UI shows a red banner saying so (`hub/system` `storage.warning`;
`hub` on the console: `store: !!! RAM only`, `catalog: !!! none`).
Fix: back up (step 1; your Z2M/ZHA backup or the hub's
Settings › Backup and restore for the devices' names), then do the erase install of
the full image (step 3). The radio's network stays on the CC2652P.

Other reasons the Catalog tab can give on the right table (`hubdata mmap
(…)`, `window … beyond hubdata`, `store: esp_partition: …`) mean the
flash mapping or the flash itself failed: please report them with the
boot log.

## Updates

As the lite edition's ([lite-edition.md](lite-edition.md#updates)): the
web UI's Settings › Firmware (**Check for update**, **Install**: the
updater downloads the signed release from GitHub, the hub has no TLS; or
**Upload firmware file** with `zrh-gw90-<version>-app.bin`), Home
Assistant's **Hub firmware** entity, or `safeboot` on the console. A new
image runs on trial and confirms itself after a minute with an address
and its app answering; one that does not within 10 minutes brings the
updater back, which puts the last good release back. The updater takes
`zrh-gw90-` images for 16 MB only. Recovery without the network: six
quick resets in a row (each within 10 s of the start) or four crashes in a
row boot the updater; over USB `esptool --chip esp32 -p PORT erase-region
0xE000 0x2000` (otadata) makes the bootloader start it, and
`write-flash 0x200000 zrh-gw90-<version>-app.bin` (no erase) replaces the
app keeping settings and data.

## Back to the stock firmware

```sh
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 gw90-esp32-a.bin
```

The backup is the whole 16 MB: it writes the stock bootloader, table,
firmware and its settings back (no erase needed). The radio was not
touched by the hub unless you flashed it from the hub's web UI; then put
the radio firmware you want back the same way, or through the stock
firmware's own Zigbee update. Restore the coordinator backup in Z2M/ZHA if
the network moved.

## Known limitations

- **No full checklist**: the pins and levels come from the vendor's
  source; a tester's unit runs the hub, but not every function has been
  checked on it.
- **No PSRAM**: the no-PSRAM limits (33 devices on Ethernet, about 24 on
  Wi-Fi; joining stops below 48 KiB free), Ethernet or Wi-Fi one at a
  time, no MQTT bridge, no TLS in the hub (the updater, the web UI and
  Home Assistant fetch releases and catalog shards).
- The red LED (GPIO12, the flash-voltage strap) is never driven.
- No serial passthrough: the hub keeps the radio's UART switch towards
  the ESP32 (the stock firmware's Serial mode has no equivalent; a
  remote radio is not in this image).

## Questions for the first run

Please send these back as text, with addresses, MAC and IEEE addresses
and network names removed:

1. The console from reset to the first `ethernet: up` (or `wifi`), then
   `info`, `board`, `net` and `hub`: does Ethernet get an address (the
   LAN8720 on the ESP32's clock out of GPIO17, its reset on GPIO5, pulsed
   again by ESP-IDF with the clock running)? Does
   it come back after `restart` and after `safeboot` (the updater starts
   after a software restart too: the stock firmware's PHY problem)?
2. The radio: does the boot report have the line `GPIO16: also the
   in-package PSRAM's chip select …` (the chip's package read right)? Does
   the ZNP session come up on GPIO4/GPIO36 at 115 200 Bd,
   which Z-Stack revision does `hub` show, does `ncp bsl` identify the
   CC2652P (then the radio is back in its application on its own)? And
   `ncp reset` twenty times in a row, with the web UI open: no crash, the
   session back each time (each one drives GPIO16 low).
3. Button and LED: does a short press (GPIO35) open joining (`hub` shows
   `permit join 180 s`)? Is the LED that shows the state the blue one
   (GPIO14), and does the red one stay off?
4. Wi-Fi: with `wifi set …` and the cable pulled, does the station start
   after 10 s, and does Ethernet take over again with the cable back?
5. The updater: `safeboot`, its page at `http://<address>/`, and an upload
   of the same `-app.bin` through Settings › Firmware: back with
   `firmware/status` `trial: confirmed` a minute later?
6. `mem` and `stacks` after an hour with Home Assistant connected, and
   how many devices the network has.
7. The catalog: the boot log's `catalog:` lines, the `catalog:` line of
   `hub`, and the Catalog tab after **Update now** (the bank and the web
   tools installed, or the reason it has none: see
   [only the app installed](#only-the-app-installed-the-stock-firmwares-update-page)).
