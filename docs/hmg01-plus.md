**English** | [Русский](hmg01-plus.ru.md)

# HamGeek HMG-01 Plus: installing the lite edition

**Status: experimental.** A first unit has run `zrh-lite-znp` 0.5.0
([below](#what-the-first-unit-showed)); the rest is untested. The pins come
from XZG's board presets and the zigbee-rs radio guide; a first unit has
been inspected under its stock firmware ([What the first unit
showed](#what-the-first-unit-showed)), which confirms the chip, the flash,
the Ethernet wiring, the radio firmware and the USB reset. Keep the backups
this page makes: they are the way back.

The HMG-01 Plus (PCB "HMG01 PLUS CC2652P7 V1.5") is the ZigStar UZG-01
design: an ESP32-WROOM-32 (ESP32-D0WD-V3, 4 MB flash, no PSRAM), a LAN8720
Ethernet PHY, a CH340C USB-serial bridge on USB-C, and an RF-star
RF-BM-2652P4I radio module (CC2652P7). The hub's images for it are the
**lite edition** ([lite-edition.md](lite-edition.md)): the hub runs on the
gateway's ESP32 and talks to the coordinator firmware on the CC2652P7.
Pick the image by that firmware
([which one](lite-edition.md#two-images-zrhp-or-znp)):

| Image | The radio runs | Radio step |
|---|---|---|
| `zrh-lite-<version>` (ZRHP, default) | the zigbee-rs NCP 0.1.7 or later | flash it once ([step 2](#2-the-radio)) |
| `zrh-lite-znp-<version>` (ZNP) | Koenkk's Z-Stack 3.x.0 coordinator, `CC1352P7_coordinator_20240710` or `_20250321` | none if XZG already put it there (check the build; the first unit shipped with 20240710) |

Not sure? `zrh-lite-znp` keeps the radio as it is (and the way back is
the ESP32 backup alone); `zrh-lite` needs the radio flashed, and the
zigbee-rs CC2652P7 NCP has not run on hardware yet.

## What the first unit showed

A unit as shipped (identifiers left out here), read with esptool and
espefuse and inspected on its PCB, under its stock firmware:

| | |
|---|---|
| Firmware | XZG 20240928 with its **UZG-01** board preset: Ethernet and Wi-Fi both work there. The preset's pins are the ones `HMG01_PLUS` copies (LAN8720 at address 0, MDC 23, MDIO 18, XZG's PHY "power" GPIO5, the LAN8720's nRST, the clock out on GPIO17) |
| Radio | Koenkk's Z-Stack 3.x.0 coordinator **20240710** (the CC2652P7 build): `zrh-lite-znp` runs on it without touching the radio |
| ESP32 | ESP32-D0WD-V3, revision v3.1, no PSRAM |
| Flash | Puya, 4 MB; DIO at 40 MHz (the lite images' setting) works |
| USB | esptool's DTR/RTS auto-reset through the CH340C works: no BOOT button needed |
| eFuses | no flash encryption, no secure boot, UART download enabled; VDD_SDIO comes from the **GPIO12 strap** (no eFuse override): the hub never drives GPIO12 (XZG's "mode" LED on it stays unused) |
| PCB | the LAN8720A has **no 50 MHz oscillator** of its own: the clock comes from the ESP32 (GPIO17 out, as the profile has it); the ESP32's JTAG pads on the back (TDI is GPIO12, the flash-voltage strap: attach a JTAG probe only after the ESP32 has booted); a PoE footprint, not populated (USB power) |
| Stock partition table | XZG's: `nvs` 20 KiB at 0x9000, `otadata` 8 KiB at 0xE000, `app0` 1 280 KiB at 0x10000, `app1` 1 280 KiB at 0x150000, `spiffs` 1 408 KiB at 0x290000, `coredump` 64 KiB at 0x3F0000. The hub's install erases the chip and writes its own ([Flash layout](#flash-layout)); the flash backup is the way back to XZG |

**First run of the hub (`zrh-lite-znp` 0.5.0, the interim table,
Koenkk's 20240710 on the radio).** The USB install worked; the hub booted,
the ZNP session came up on GPIO4/GPIO36, the network on the radio was
adopted, and the web UI worked over Ethernet. Its boot log had three
error lines, gone since: a pull-up asked for on GPIO36 (an input-only pad:
`gpio_pullup_en … GPIO number error`), an Ethernet stop before the first
start (`esp_eth_stop … driver not started yet`, from esp-idf-svc's netif
attach) and `not found otadata` twice (the interim table has none; the
hub no longer makes OTA calls there). Without a network it had no way to
set up Wi-Fi but the console: since then the setup access point and
Improv Serial ([First boot](#4-first-boot)).

Still open: the button (GPIO35) and the LED (GPIO14) as the profile has
them, Wi-Fi under the hub, the setup access point, the updater
([questions](#questions-for-the-first-run-of-the-hub)).

## Board profile

`hub_core::profile::HMG01_PLUS` (console `board`):

| Function | ESP32 | Source |
|---|---|---|
| Ethernet | LAN8720, MDIO address 0, MDC GPIO23, MDIO GPIO18, 50 MHz clock **out** on GPIO17, the PHY's nRST on GPIO5 (XZG's "power" pin): pulsed right before the EMAC starts and, since the GW90-TI's board support, again by ESP-IDF's PHY driver once the clock on GPIO17 runs (before, only the first pulse: the PHY left reset without its clock) | XZG `hw.cpp` Ethernet config 2 ("UZG-01 / HamGeek POE Plus"); the first unit: Ethernet works with XZG's UZG-01 preset, its LAN8720A has no oscillator; the GW90-TI (the same design) names GPIO5 the LAN8720's reset |
| Ethernet data (fixed) | TXD0 19, TX_EN 21, TXD1 22, RXD0 25, RXD1 26, CRS_DV 27 | ESP32 EMAC |
| Radio UART | ESP32 TX GPIO4 → radio DIO12, radio DIO13 → ESP32 RX GPIO36, 115 200 Bd, no flow control | XZG Zigbee config 0; zigbee-rs `rf-bm-2652p4i` |
| Radio reset | GPIO16, active low | XZG |
| Radio ROM bootloader (BSL) | GPIO32 → DIO15, active low, held across a reset | XZG; zigbee-rs CC26x2 guide |
| UART switch | GPIO33, driven **low** from the first instructions: radio ↔ ESP32, CH340C ↔ ESP32 UART0 (high: CH340C ↔ radio) | XZG "mist" config 1; zigbee-rs CC26x2 guide (RS2099) |
| Button | GPIO35, pressed = low, external pull-up | XZG "mist" config 1 |
| LED | GPIO14 (XZG's "power" LED), active high: state patterns ([lite-edition.md](lite-edition.md#led-and-button)) | XZG |
| LED, not driven | GPIO12 (XZG's "mode" LED): it is the ESP32's MTDI strap (flash voltage at reset; the first unit has no eFuse override, so it must never be driven) | XZG; as on the SLZB-06; the first unit's eFuses |
| Console | UART0 (GPIO1/GPIO3) through the CH340C, 115 200 Bd | |

Overrides of the radio wiring (`board set tx=… rx=… reset=… baud=…`)
apply at the next boot; holding the button while the gateway starts
ignores them for that boot.

## What you need

- A computer with Python 3 and esptool 5 (`pip install "esptool>=5,<6"`).
  **esptool 4.x** spells the commands with underscores: `read_flash`,
  `erase_flash`, `write_flash`, `chip_id`, `flash_id`, `read_mac`
  (the options are the same).
- The USB-C cable; the CH340C's port (`/dev/ttyUSB0` on Linux,
  `/dev/cu.usbserial-*` or `/dev/cu.wchusbserial*` on macOS, `COMx` on
  Windows).
- The hub's files from the release (the web flasher's HMG-01 Plus
  entries install the full image, step 3; or the release assets) or a CI
  run (artifact `lite-firmware`, the same
  names): `<image>-<version>-full.bin`, the whole 4 MB flash image
  (bootloader, partition table, otadata, the updater and the hub; written
  at 0x0), or its parts: `zrh-lite-<version>-bootloader.bin` (0x1000),
  `zrh-lite-<version>-partitions.bin` (0x8000),
  `zrh-lite-<version>-otadata.bin` (0xE000),
  `zrh-safeboot-<version>-lite.bin` (the updater, 0x10000) and
  `<image>-<version>-app.bin` (0xF0000; also the file for updates). The
  bootloader, table, otadata and updater are shared by both images.
- `zrh-lite` only: the radio firmware, zigbee-rs NCP 0.1.7 or later,
  `zrhp-ncp-cc2652p7-rf-bm-2652p4i-<version>.bin` (GitHub release
  `ncp-v<version>` of faronov/zigbee-rs).

In the commands below `PORT` is the CH340C's port. esptool resets the
ESP32 into its ROM loader through the CH340C's DTR/RTS lines (it does on
the first unit: no BOOT button needed).

## 1. Identify and back up (nothing is written)

```sh
esptool --chip esp32 -p PORT chip-id
esptool --chip esp32 -p PORT flash-id        # expect "Detected flash size: 4MB"
esptool --chip esp32 -p PORT read-mac
espefuse -p PORT summary > hmg01-efuse.txt   # VDD_SDIO: XPD_SDIO_FORCE, XPD_SDIO_REG, XPD_SDIO_TIEH
```

Read the whole ESP32 flash **twice** and compare:

```sh
esptool --chip esp32 -p PORT -b 460800 read-flash 0 ALL hmg01-esp32-a.bin
esptool --chip esp32 -p PORT -b 460800 read-flash 0 ALL hmg01-esp32-b.bin
shasum -a 256 hmg01-esp32-a.bin hmg01-esp32-b.bin    # must be equal
```

Keep `hmg01-esp32-a.bin`: it is the gateway's firmware with its settings
(Wi-Fi password, MQTT credentials) — private, never share it. It holds
XZG's whole flash, its partition table included (the first unit's is in
[What the first unit showed](#what-the-first-unit-showed)).

**Back up the Zigbee network** in Zigbee2MQTT or ZHA (coordinator backup,
`coordinator_backup.json`), and back up the radio's own flash: the
zigbee-rs CC26x2 guide, "RF-BM-2652P4I gateways › Flashing", steps 1–2
(`cc2538-bsl.py … -r radio-backup.bin`, 704 KiB). The ZRHP NCP starts with
an empty network; the hub can import the Z2M/ZHA network afterwards
(Settings › Migrate from Zigbee2MQTT or ZHA, [migration.md](migration.md)).

## 2. The radio

Do this **while the gateway still runs XZG** (or the vendor firmware with
a USB mode): its ESP32 does the radio's bootloader entry, and XZG's
Zigbee page shows what the radio runs now.

**For `zrh-lite` (ZRHP):** flash the zigbee-rs NCP. Follow the zigbee-rs
CC26x2 guide, "RF-BM-2652P4I gateways › Flashing" (over the network with
XZG's "flash Zigbee from URL", or over USB-C in USB mode with
`cc2538-bsl.py`). Keep the Zigbee serial speed at 115 200.

**For `zrh-lite-znp` (ZNP):** keep Koenkk's Z-Stack 3.x.0 coordinator. If
XZG shows a revision older than 20240710 (the hub runs it with a
warning), update it from XZG's Zigbee page to `CC1352P7_coordinator_20250321`
(or `_20240710`; `Koenkk/Z-Stack-firmware`, `coordinator/Z-Stack_3.x.0`,
the CC1352P7 build is the one for CC2652P7 modules). 115 200 Bd, no flow
control (the builds' defaults).

Each image speaks only its own protocol: `zrh-lite` with Z-Stack on the
radio (or `zrh-lite-znp` with the zigbee-rs NCP) starts, finds no NCP it
speaks and says so (`hub`, `ncp`); flash the other image or the other
radio firmware.

**Later, from the hub itself:** once the hub runs, Settings › Zigbee
radio firmware writes a radio firmware file (Koenkk's `.hex`, or a
whole-flash `.bin`) through the radio's ROM bootloader (GPIO32 → DIO_15).
No XZG or USB mode is needed. It refuses an image whose bootloader pin
is not DIO_15 low, and keeps and restores the network.
[lite-edition.md](lite-edition.md#flashing-the-radio-from-the-hub).

## 3. The ESP32: the hub's lite edition

**From the browser:** the web flasher's HMG-01 Plus entries
(<https://faronov.github.io/zigbee-rs/flasher/>, Chrome or Edge) install
the full image at 0x0 with an erase, after the backup of step 1; the
CH340C's port shows in the browser (and in the flasher's console). After
the install it offers *Connect to Wi-Fi* (Improv Serial; from the first
release with it). Or over USB with esptool:

```sh
esptool --chip esp32 -p PORT erase-flash
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 zrh-lite-znp-<version>-full.bin   # or zrh-lite-<version>-full.bin
```

(or the parts: `write-flash 0x1000 zrh-lite-<version>-bootloader.bin
0x8000 zrh-lite-<version>-partitions.bin 0xE000
zrh-lite-<version>-otadata.bin 0x10000 zrh-safeboot-<version>-lite.bin
0xF0000 zrh-lite-znp-<version>-app.bin`). The erase removes XZG's table,
its settings and its file system; the hub starts with blank `nvs` and
`hubdata` and makes its API token and its data at the first boot.

### Flash layout

The lite edition's safeboot table (`firmware/lite/partitions-safeboot.csv`,
[safeboot.md](safeboot.md#the-classic-esp32-lite-edition)):

| Partition | Offset | Size | Contents |
|---|---|---|---|
| bootloader | 0x1000 | | ESP-IDF's, with app rollback |
| partition table | 0x8000 | 4 KiB | |
| `nvs` | 0x9000 | 20 KiB | settings (`zrh`: Wi-Fi, the API token), the updater's handoff (`sb`) |
| `otadata` | 0xE000 | 8 KiB | which slot boots, the trial state |
| `safeboot` (factory) | 0x10000 | 896 KiB | the updater |
| `app` (ota_0) | 0xF0000 | 2 880 KiB | the hub |
| `hubdata` | 0x3C0000 | 256 KiB | the hub's data (journal, catalog) |

### Updates

Once the hub runs, it updates through its updater and keeps its settings,
the network and the devices ([safeboot.md](safeboot.md)):

- **Web UI:** Settings › Firmware: **Check for update** (the browser reads
  the release list) and **Install** (the updater downloads the signed
  release from GitHub; the hub has no TLS), or **Upload firmware file** with an app file
  (`<image>-<version>-app.bin`). The page follows the updater until the
  hub is back (30–90 s; longer on a slow link).
- **Home Assistant:** the hub's **Hub firmware** update entity (the
  zigbee-rs-hub integration), the same way.
- **Console:** `safeboot` restarts into the updater, which waits on the
  same address (its page at `http://<address>/`, `/status`) for an upload
  or an install.

A new image runs on trial: it confirms itself after a minute with an
address on Ethernet or Wi-Fi (whichever runs) and its app answering; one
that does not within 10 minutes, or resets before, brings the updater
back, which puts the last good release back. The updater takes both lite
images (`zrh-lite-` in the image name): uploading the other image's app
switches between them (the radio's firmware has to match; the hub's
device records belong to the backend that made them, so the network
moves through a backup, Settings › Backup and restore). Over USB the same is
`write-flash 0xF0000 <image>-<version>-app.bin` (no erase).

Recovery without the network: six quick resets in a row (each within
10 s of the start) boot the updater; so do four crashes in a row; over
USB `esptool --chip esp32 -p PORT erase-region 0xE000 0x2000` (otadata)
makes the bootloader start the updater, and the full image (with an
erase) installs everything again.

### From 0.5.0's interim table

Hub 0.5.0 installed the lite images with a table that had no updater (the
app in `factory` at 0xF0000). To move such a unit without losing its
settings and data, write over USB, **without an erase**, the new
bootloader, table, otadata and updater **and the new app** (`nvs` and
`hubdata` stay where they are; the app goes to the same 0xF0000). The app
is needed: the 0.5.0 app left in `ota_0` has no `firmware/*` and would
never hand itself to the updater.

```sh
esptool --chip esp32 -p PORT -b 460800 write-flash 0x1000 zrh-lite-<version>-bootloader.bin \
  0x8000 zrh-lite-<version>-partitions.bin 0xE000 zrh-lite-<version>-otadata.bin \
  0x10000 zrh-safeboot-<version>-lite.bin 0xF0000 zrh-lite-znp-<version>-app.bin
```

## 4. First boot

Open the console at 115 200 Bd (`screen PORT 115200`, `picocom -b 115200
PORT`, PuTTY) and press reset (or replug). Expect lines like:

```text
zrh-gateway 0.2.0 on HamGeek HMG-01 Plus (untested), reset: power-on
app zrh-lite-<version> (ESP-IDF v5.5.6), chip model 1 package … rev v3.1, 2 cores, …   (zrh-lite-znp-<version>)
memory mode no-psram (0 KiB PSRAM; the board has 0 KiB)
flash 4096 KiB, table Ok(Lite), running app @0x0F0000, boot app @0x0F0000
hubdata (256 KiB): …
NCP UART1: tx 4 rx 36 at 115200 Bd, no flow control
hub: application started on the ZRHP backend (zigbee-rs NCP)      (zrh-lite-znp: on the ZNP backend)
ethernet: up 192.168.x.y
```

Then:

```text
info        firmware, memory, partitions, straps, hub status
board       the pins in use
net         Ethernet and Wi-Fi state
hub         NCP session, Zigbee network, devices, store
ncp bsl     the radio's ROM bootloader: chip ID, flash (704 KiB), IEEE (read only)
mem         internal heap in bytes
token       the API token for the web UI and Home Assistant
safeboot    restart into the updater (updates, above)
```

Without an Ethernet cable: `wifi set <ssid> <password>`; the station
starts after 10 s without an Ethernet address. With a cable the station
stays off (lite: one network interface at a time). Without either, 30 s
after boot the hub opens the setup access point `zrh-hmg01-plus-XXXX`:
join it from a phone (it offers to sign in to the network and opens the
page; else open `http://192.168.71.1/`), pick the network, hold the hub's
button for 3–10 s when the page asks, until the LED blinks fast, then
release it (a short press opens joining), and the hub joins it (or choose
**Ethernet only**). The page then shows the hub's address on your network
and `http://zrh-hmg01-plus-xxxx.local/`, and the setup network closes two
minutes later; the console prints the address too. The access point is
open: the Wi-Fi password crosses it unencrypted, so do it close to the
hub and briefly. The API token is never shown there.

Open `http://<address>/` and get the API token with the hub's button:
click **Get the token with the hub's button** on the token prompt and hold
the button 3–10 s within a minute; the page takes the token by itself
(from a browser on the hub's subnet; one on another VLAN gets `forbidden`). The console's `token` prints it too. Then form a network
(**Create network** on the Devices page) or import the old one (Settings ›
Migrate from Zigbee2MQTT or ZHA),
and add the hub to Home Assistant (the zigbee-rs-hub integration, same
address and token). With `zrh-lite-znp` the network Z-Stack already has
comes up on its own; the import brings the devices' names and settings.

## Back to the original firmware

```sh
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 hmg01-esp32-a.bin
```

and, after `zrh-lite`, the radio back to Koenkk's Z-Stack (zigbee-rs
CC26x2 guide, "Back to Koenkk's Z-Stack"; `zrh-lite-znp` left it as it
was), then restore the coordinator backup in Z2M/ZHA.

## Questions for the first run of the hub

The questions before the first flash are answered ([What the first unit
showed](#what-the-first-unit-showed)). For the first run of the hub,
please send these back as text, with addresses, MAC and IEEE addresses
and network names removed:

1. The console from reset to the first `ethernet: up` (or `wifi`), then
   `info`, `board`, `net` and `hub`: which image (`zrh-lite-znp` expected),
   whether Ethernet gets an address (the LAN8720 on the ESP32's clock out
   of GPIO17), whether the ZNP session comes up on Z-Stack 20240710 and
   keeps the network the radio has.
2. Button and LED: does a short press of the button (GPIO35) open joining
   (`hub` shows `permit join 180 s`)? What does the LED on GPIO14 show
   ([lite-edition.md](lite-edition.md#led-and-button)), and is it the
   one XZG called "power"?
3. Wi-Fi: with `wifi set <ssid> <password>` and the cable pulled, does
   the station start after 10 s (`wifi`; it needs 68 KiB free), and does
   Ethernet take over again when the cable is back?
4. The updater: `safeboot` on the console, then the updater's page at
   `http://<address>/` (Ethernet and, without the cable, Wi-Fi): does it
   answer, and does an upload of the same `-app.bin` through the web UI
   (Settings › Firmware › Upload firmware file) bring the hub back with
   `firmware/status` `trial: confirmed` a minute later?
5. `mem` and `stacks` after an hour with Home Assistant connected, and
   how many Zigbee devices the network has.
