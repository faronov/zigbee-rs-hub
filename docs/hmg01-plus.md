# HamGeek HMG-01 Plus: installing the lite edition

**Status: untested.** No HMG-01 Plus has run the hub. The pins come from
XZG's board presets and the zigbee-rs radio guide, not from a unit. Read
[the checklist](#questions-before-the-first-flash) first, and keep the
backups this page makes: they are the way back.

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
| `zrh-lite-znp-<version>` (ZNP) | Koenkk's Z-Stack 3.x.0 coordinator, `CC1352P7_coordinator_20240710` or `_20250321` | none if XZG already put it there (check the build) |

Not sure? `zrh-lite-znp` keeps the radio as it is (and the way back is
the ESP32 backup alone); `zrh-lite` needs the radio flashed, and the
zigbee-rs CC2652P7 NCP has not run on hardware yet.

## Board profile

`hub_core::profile::HMG01_PLUS` (console `board`):

| Function | ESP32 | Source |
|---|---|---|
| Ethernet | LAN8720, MDIO address 0, MDC GPIO23, MDIO GPIO18, 50 MHz clock **out** on GPIO17, PHY power GPIO5 (high = on) | XZG `hw.cpp` Ethernet config 2 ("UZG-01 / HamGeek POE Plus") |
| Ethernet data (fixed) | TXD0 19, TX_EN 21, TXD1 22, RXD0 25, RXD1 26, CRS_DV 27 | ESP32 EMAC |
| Radio UART | ESP32 TX GPIO4 → radio DIO12, radio DIO13 → ESP32 RX GPIO36, 115 200 Bd, no flow control | XZG Zigbee config 0; zigbee-rs `rf-bm-2652p4i` |
| Radio reset | GPIO16, active low | XZG |
| Radio ROM bootloader (BSL) | GPIO32 → DIO15, active low, held across a reset | XZG; zigbee-rs CC26x2 guide |
| UART switch | GPIO33, driven **low** from the first instructions: radio ↔ ESP32, CH340C ↔ ESP32 UART0 (high: CH340C ↔ radio) | XZG "mist" config 1; zigbee-rs CC26x2 guide (RS2099) |
| Button | GPIO35, pressed = low, external pull-up | XZG "mist" config 1 |
| LED | GPIO14 (XZG's "power" LED), active high: state patterns ([lite-edition.md](lite-edition.md#led-and-button)) | XZG |
| LED, not driven | GPIO12 (XZG's "mode" LED): it is the ESP32's MTDI strap (flash voltage at reset) | XZG; as on the SLZB-06 |
| Console | UART0 (GPIO1/GPIO3) through the CH340C, 115 200 Bd | |

Overrides of the radio wiring (`board set tx=… rx=… reset=… baud=…`)
apply at the next boot; holding the button while the gateway starts
ignores them for that boot.

## What you need

- A computer with Python 3 and esptool 5 (`pip install "esptool>=5,<6"`;
  older versions spell the commands with underscores: `read_flash`).
- The USB-C cable; the CH340C's port (`/dev/ttyUSB0` on Linux,
  `/dev/cu.usbserial-*` or `/dev/cu.wchusbserial*` on macOS, `COMx` on
  Windows).
- The hub's files from the release (hub 0.5.0 and later; the web flasher
  lists them without an install button) or a CI run (artifact
  `lite-firmware`): for `zrh-lite`, `zrh-lite-full.bin` (the whole flash
  image: bootloader, partition table, app; written at 0x0) or the parts
  `bootloader-lite.bin` (0x1000), `partitions-lite.bin` (0x8000) and
  `zrh-lite-app.bin` (0xF0000); for `zrh-lite-znp` the same with
  `zrh-lite-znp-full.bin` / `zrh-lite-znp-app.bin` (the bootloader and
  table are shared). Release names: `<image>-<version>-full.bin`,
  `<image>-<version>-app.bin`, `zrh-lite-<version>-bootloader.bin`,
  `zrh-lite-<version>-partitions.bin`.
- `zrh-lite` only: the radio firmware, zigbee-rs NCP 0.1.7 or later,
  `zrhp-ncp-cc2652p7-rf-bm-2652p4i-<version>.bin` (GitHub release
  `ncp-v<version>` of faronov/zigbee-rs).

In the commands below `PORT` is the CH340C's port. esptool resets the
ESP32 into its ROM loader through the CH340C's DTR/RTS lines; if it
cannot connect, see question 5 of the checklist.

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
(Wi-Fi password, MQTT credentials) — private, never share it. Also save the
partition table on its own for the checklist:

```sh
esptool --chip esp32 -p PORT read-flash 0x8000 0x1000 hmg01-pt.bin
```

**Back up the Zigbee network** in Zigbee2MQTT or ZHA (coordinator backup,
`coordinator_backup.json`), and back up the radio's own flash: the
zigbee-rs CC26x2 guide, "RF-BM-2652P4I gateways › Flashing", steps 1–2
(`cc2538-bsl.py … -r radio-backup.bin`, 704 KiB). The ZRHP NCP starts with
an empty network; the hub can import the Z2M/ZHA network afterwards
(Settings › Migration, [migration.md](migration.md)).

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

## 3. The ESP32: the hub's lite edition

```sh
esptool --chip esp32 -p PORT erase-flash
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 zrh-lite-full.bin       # or zrh-lite-znp-full.bin
```

(or the parts: `write-flash 0x1000 bootloader-lite.bin 0x8000
partitions-lite.bin 0xF0000 zrh-lite-app.bin`, or `zrh-lite-znp-app.bin`).
The erase leaves blank `nvs` and `hubdata`: the hub makes its API token
and its data at the first boot. Changing between the two images later:
`write-flash 0xF0000 <the other>-app.bin` (no erase: the settings stay;
the hub's device records belong to the backend that made them, so the
network moves through a backup and Settings › Migration).

## 4. First boot

Open the console at 115 200 Bd (`screen PORT 115200`, `picocom -b 115200
PORT`, PuTTY) and press reset (or replug). Expect lines like:

```text
zrh-gateway 0.2.0 on HamGeek HMG-01 Plus (untested), reset: power-on
app zrh-lite-<version> (ESP-IDF v5.5.1), chip model 1 package … rev v3.1, 2 cores, …   (zrh-lite-znp-<version>)
memory mode no-psram (0 KiB PSRAM; the board has 0 KiB)
flash 4096 KiB, table Ok(Lite), running factory @0x0F0000 …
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
```

Without an Ethernet cable: `wifi set <ssid> <password>`; the station
starts after 10 s without an Ethernet address. With a cable the station
stays off (lite: one network interface at a time).

Open `http://<address>/`, enter the token, form a network
(Settings › Zigbee network) or import the old one (Settings › Migration),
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

## Questions before the first flash

Please send these back (text output and photos):

1. `esptool chip-id`, `flash-id` (manufacturer, device, **detected size**)
   and `read-mac` output.
2. `hmg01-pt.bin` (the stock partition table) or the output of
   `python3 -m esptool image-info`-style tools on it; and which firmware
   the ESP32 runs now (XZG version, ZigStar, the vendor's own).
3. `espefuse summary` (`hmg01-efuse.txt`): whether VDD_SDIO is fixed by
   eFuse. If it is, GPIO12's LED can be driven safely.
4. In XZG's web UI: the selected board ("HG POE Plus", "UZG-01", …) and a
   screenshot of the hardware settings (Ethernet address/power/MDC/MDIO/
   clock, Zigbee TX/RX/RST/BSL, button, UART select, LED pins). Does
   Ethernet work there (it confirms LAN8720 at address 0, power GPIO5,
   clock out on GPIO17)?
5. Does `esptool` reset the ESP32 into its ROM loader over USB-C by itself
   (the CH340C's DTR/RTS wired to EN/GPIO0)? If not: is there a BOOT/IO0
   button or pad?
6. Photos of both PCB sides, sharp, with close-ups of: the area around the
   LAN8720 (is there a 50 MHz oscillator? then the clock goes **into**
   GPIO0, not out of GPIO17), the resistors on GPIO0, GPIO2, GPIO5, GPIO12
   and GPIO15 (the strapping pins), the button(s) and LEDs (how many,
   which colour), the USB switch chip next to the CH340C.
7. Button and LEDs: which GPIO the button is on (expected 35) and which
   LED is on GPIO14 / GPIO12 (power / mode in XZG).
8. The radio: its current firmware (XZG's Zigbee page: Z-Stack revision,
   e.g. 20240710; it decides whether `zrh-lite-znp` runs without flashing
   the radio), its IEEE address, and the CCFG word `MODE_CONF` at
   `0xAFFB4` of the radio backup (which Z-Stack build the board shipped
   with).
9. Power: PoE or USB? (The hub draws the same either way; PoE boards
   sometimes reset when the PoE switch renegotiates.)
10. Network: Ethernet only, or Wi-Fi too? The lite edition runs one at a
    time; Wi-Fi as a fallback needs 68 KiB of free RAM, i.e. about 7
    devices or fewer with `zrh-lite`, 15 with `zrh-lite-znp`
    ([lite-edition.md](lite-edition.md#device-caps)); on Ethernet the hub
    takes 12 and 20.
11. How many Zigbee devices, and which image (radio firmware) you would
    rather start with: the ZNP image takes more devices today.
