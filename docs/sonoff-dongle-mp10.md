**English** | [Русский](sonoff-dongle-mp10.ru.md)

# SONOFF Dongle Max CC2674P10 (Dongle-MP10): installing the hub

**Status: field-reported (0.7.x).** A user's Dongle-MP10 runs the hub with
SONOFF's radio firmware and a paired device
([#491](https://github.com/faronov/zigbee-rs-hub/issues/491)). There is no full
checklist yet. The pins come from SONOFF's ESPHome guide for the board and from
SONOFF's own images (sources below). The releases up to 0.7.11 still list the
image as untested, so the web flasher asks before it installs it. Keep the
backup this page makes: with SONOFF's factory image it is the way back.

The Dongle-MP10 is SONOFF's "Dongle Max" with a TI radio. It has:

- an **ESP32-S3R8** (two cores at 240 MHz) with **16 MB** of flash (DIO,
  80 MHz) and **8 MB of octal PSRAM** in the package;
- a **TI CC2674P10** radio (1 MB flash, 256 KB RAM; a CC13x4/CC26x4,
  Cortex-M33) with SONOFF's **Z-Stack 3.x.0 ZNP coordinator** (the build
  20250321, at 115 200 Bd);
- a **WCH CH390** Ethernet controller (MAC and PHY) on SPI, with PoE;
- an RGB LED and one button;
- one USB-C port: the ESP32-S3's own **USB-Serial-JTAG** (it shows up as
  "USB JTAG/serial debug unit"), the console and the flashing port.

The hub's image for it is **`zrh-mp10`** (`firmware/mp10`): the gateway
firmware (`firmware/gateway`) with the **ZNP backend**
([znp-backend.md](znp-backend.md)), on the S3's 16 MB safeboot table
(`firmware/hub/partitions-16mb.csv`, the ZBBridge-PR2's) with its own
bootloader and its own updater. Its board id is `sonoff-dongle-mp10`: the
host name and the setup access point are `zrh-sonoff-dongle-mp10-xxxx`.
It has the full edition's features: the MQTT bridge, the advanced
console, the full catalog with its own download, the Zigbee device OTA
server with its image store, and the radio's firmware update through the
CC2674P10's ROM bootloader. Ethernet and Wi-Fi run together: Ethernet is
the default route whenever it has an address, the Wi-Fi station the
fallback.

## Pinout

From the board file (`boards/boards/sonoff/dongle-mp10.toml`; SONOFF's
GPIO table and ESPHome configuration):

| Function | ESP32-S3 | Notes |
|---|---|---|
| Radio UART RX (from the CC2674P10) | GPIO18 | UART1, 115 200 Bd, no flow control |
| Radio UART TX (to the CC2674P10) | GPIO17 | |
| Radio reset, active low | GPIO21 | 100 ms pulse |
| Radio bootloader (BSL), active low | GPIO16 | the CC2674P10's DIO_15, held across the reset pulse |
| RGB LED red | GPIO10 | LEDC PWM, active high |
| RGB LED green | GPIO11 | LEDC PWM, active high |
| RGB LED blue | GPIO12 | LEDC PWM, active high |
| Button, active low | GPIO0 | also the S3's download strap |
| Ethernet SPI CLK (CH390) | GPIO42 | SPI2, 40 MHz |
| Ethernet SPI MOSI | GPIO41 | |
| Ethernet SPI MISO | GPIO39 | |
| Ethernet SPI CS | GPIO2 | |
| Ethernet interrupt | GPIO38 | |
| USB D-/D+ (USB-Serial-JTAG) | GPIO19/GPIO20 | the console |

The CH390's reset is not wired to the S3 (SONOFF's configuration has no
reset pin). The ESP32-S3's octal PSRAM takes GPIO33 to GPIO37. The
bootloader line's level: SONOFF's GPIO table says active low; of the
guide's two ESPHome configurations the all-in-one one ("works like the
stock firmware") inverts the line, the CC2674P10 snippet does not; the ZNP
build's CCFG names DIO_15 active low. The hub drives it active low and
idles it high.

## Why the hub's own table

SONOFF's stock firmware (V2.0.0, ESP-IDF v5.5.4) has a table with two
6 MiB app slots and a 3 968 KiB `files` region (nvs at 0x9000, otadata at
0x19000, phy_init at 0x1B000, `ota_0` at 0x20000, `ota_1` at 0x620000,
`files` at 0xC20000). The hub does not use it: `zrh-mp10` comes with the
hub's 16 MB safeboot table (the updater in `factory`, one 6 MiB app slot,
8 MiB of `hubdata` for the catalog and the Zigbee OTA image store) and its
own bootloader, as on the ZBBridge-PR2. So the install is a USB install
with an erase, and SONOFF's web console's "Firmware › ESP32-S3R8" upload
cannot install it (another table). The way back is SONOFF's factory
image, which is the whole flash from 0x0 (bootloader, table, blank nvs and
otadata, the application), or your backup.

## Install

You need the dongle's USB-C port and, for esptool, esptool 5 (esptool 4.x
spells the commands with underscores). Under SONOFF's firmware the ROM
loader is entered by hand: **hold the button, plug the USB cable in,
release the button**. Under the hub esptool's reset reaches the ROM
loader through the same port.

1. **Back up** the whole flash twice and compare the copies:
   `esptool --chip esp32s3 -p PORT -b 921600 read-flash 0 ALL mp10-a.bin`,
   then `mp10-b.bin`. SONOFF also publishes its factory image in the
   SONOFF Dongle Flasher (`donglemp10_esp32-s3_factory_2.0.0_115200.bin`);
   the backup keeps what your unit had.
2. **Web flasher**: pick the SONOFF Dongle-MP10, confirm the question about an
   untested board, choose the dongle's port ("USB JTAG/serial debug unit"). It
   erases the flash and writes the full image. Unplug the dongle and plug
   it in again afterwards.
3. **Or esptool**:
   `esptool --chip esp32s3 -p PORT erase-flash`, then
   `esptool --chip esp32s3 -p PORT -b 921600 write-flash 0x0 zrh-mp10-<version>-full.bin`
   (the whole 16 MB). The parts: `zrh-mp10-<version>-bootloader.bin` at
   0x0, `-partitions.bin` at 0x8000, `-otadata.bin` at 0xE000,
   `zrh-safeboot-<updater version>-mp10.bin` at 0x10000, `-app.bin` at
   0x200000.

The radio keeps its firmware: the install writes only the ESP32-S3's
flash.

## First boot

- **Ethernet**: plug a cable in (PoE or USB power); the hub asks for an
  address over DHCP with its name.
- **Wi-Fi**: the console is on the same USB port (any baud rate): `wifi
  set <ssid> <password>` joins your Wi-Fi, `token` prints the API token.
  Without Ethernet or Wi-Fi settings the hub opens its setup access point
  `zrh-sonoff-dongle-mp10-XXXX`.
- Then the web UI is at `http://zrh-sonoff-dongle-mp10-xxxx.local/` or at
  the address your router shows. A short press of the button opens the
  network for joining; held at power-up the button starts the S3's ROM
  loader instead (its download strap).

The web flasher does not offer Wi-Fi through Improv Serial on this board:
the USB-Serial-JTAG port goes away and comes back at every reset.

## Ethernet

The CH390 is driven by Espressif's CH390 driver from esp-eth-drivers
(component `espressif/ch390` 0.4.1), vendored as
`firmware/components/ch390` with one change from SONOFF's ESPHome build
(the PHY's polarity recovery while the link is down;
`firmware/components/ch390/VENDORED.md`). `firmware/ch390` installs it on
SPI2 at 40 MHz (SONOFF's clock) with its interrupt on GPIO38, gives it the
S3's own Ethernet MAC address, and attaches a DHCP client interface; the
gateway (feature `eth-ch390`) and the updater (`board-mp10`) both use it.
The console's `net` shows the link (`up <address> (100 Mbit/s full)`,
`link up, waiting for DHCP`, `down (no link)`); `net eth off` keeps
Ethernet off for Wi-Fi only.

## The radio's firmware

The hub expects a **Z-Stack 3.x.0 ZNP coordinator** at **115 200 Bd
without flow control**: SONOFF's build 20250321 the dongle ships with.
SONOFF publishes it in the SONOFF Dongle Flasher's list
(`donglemp10_cc2674p10_zigbee_stable_20250321_115200.hex`), with builds at
460 800 and 921 600 Bd; the hub's line is 115 200 (`board set
baud=460800` for another build). SONOFF's Zigbee router and OpenThread RCP
builds are no coordinators: the hub does not run on them. Koenkk's
Z-Stack-firmware releases have no CC2674P10 build (up to 20250321), so
this board has no pinned image and the page offers no online install (the
SONOFF host sends no CORS header: the browser cannot download it for the
hub).

**From the hub** (untested on hardware): Settings › **Zigbee radio
firmware** takes the build's **Intel HEX file** (a `.bin` cannot carry the
CC2674P10's CCFG). The CC2674P10 is a CC13x4/CC26x4: its ROM bootloader
speaks the CC2652's protocol on another memory map (2 KiB sectors, the
CCFG of 124 bytes in a sector of its own at 0x50000000, the chip's
registers at other addresses: `hub_core::tibsl::Family::Cc26x4`;
cc2538-bsl does not know this family, XZG-MT does). The page sends the
main image as it uploads and the CCFG with the plan; the hub checks the
CCFG first (the bootloader and its backdoor kept on DIO_15 active low, the
image valid, nothing write-protected, the bank erase enabled) and refuses
anything else before a byte is erased. Then it backs up the network the
radio holds, resets the radio into its ROM bootloader (GPIO16 low across a
GPIO21 reset pulse), checks the chip (wafer 0xBB78, 1 MiB flash) and its
current CCFG (no sector nor the CCFG's own write-protected, the bank erase
enabled: a bank erase skips protected sectors, and only the new CCFG,
written last, could lift that; a radio locked so is refused, nothing
erased, and needs TI's tools first), erases the main bank (the old firmware's NV too), writes the
image as it arrives, compares its CRC32 with the chip's, and only then
erases the CCFG's sector, writes the new CCFG and checks it. Until then
the old CCFG keeps the bootloader behind its backdoor: an update cut short
is uploaded again. The hub restarts on the new firmware and puts the
network back ([ncp-update.md](ncp-update.md)).

## Updates

Settings › Firmware or Home Assistant's update entity: the hub reboots
into its updater (`zrh-safeboot` for this board, the `factory` slot),
which installs the release from GitHub or the uploaded app file
(`zrh-mp10-<version>-app.bin`) and boots it on trial
([safeboot.md](safeboot.md)). The updater has the CH390 and Wi-Fi (with
the hub's Wi-Fi settings), so it reaches GitHub over Ethernet or Wi-Fi. It takes `zrh-mp10-` images for
16 MB only: a Thread BR board's or the ZBBridge-PR2's image is refused.
Its console and USB upload (`tools/safeboot-upload.py`) are on the same
USB port.

## Back to SONOFF's firmware

- **SONOFF Dongle Flasher** (web, Home Assistant add-on or Docker): it
  writes the official ESP32-S3 firmware (the factory image from 0x0)
  through the dongle's USB port; hold the button while you plug it in.
- **Or your backup**: `esptool --chip esp32s3 -p PORT -b 921600
  write-flash 0x0 mp10-a.bin`.

Restoring the ESP32-S3 leaves the radio's firmware as it is (a Z-Stack
coordinator from the hub's radio update stays on it).

## Size

CI builds the image and gates it: the app within the 6 MiB app slot with
at least 64 KiB left, the updater within its 1 984 KiB slot, and the
stacks of the main task, the hub's start, the app, the ZNP worker, the
network thread, the HTTP server and the radio's flasher. A local build
(ESP-IDF v5.5.6) made a 3 121 680 B app image (3 169 776 B left in its
slot) and an 888 464 B updater (`zrh-safeboot`, `board-mp10`, of
1 984 KiB).

## Questions for the first run

The hardware checklist for a tester:

1. **Boot**: the hub's boot report on the USB console; PSRAM found
   (8 MB octal); the board `sonoff-dongle-mp10`; no reset loop.
2. **Radio**: the ZNP session starts at 115 200 Bd on GPIO17/18 (`ncp`
   on the console, Settings › Network); a network forms; a device joins
   and reports.
3. **BSL lines**: `ncp bsl` identifies the CC2674P10 (chip ID
   0x120AF000, wafer 0xBB78, 1024 KiB) and resets it back into Z-Stack;
   if it does not answer, check GPIO16's level (the snippet in SONOFF's
   guide drives it the other way).
4. **Radio update**: SONOFF's 20250321 HEX at 115 200 from Settings ›
   Zigbee radio firmware: written, checked, the network restored; then
   once more cut short (close the page during the upload) and uploaded
   again.
5. **Ethernet**: link and DHCP address on the CH390 (10 and 100 Mbit/s,
   PoE power), the web UI over it, the link lost and back, Wi-Fi as the
   fallback without the cable.
6. **LED and button**: the colours (active high?), a short press opens
   joining, the button held at power-up starts the ROM loader.
7. **Updates**: an update through the updater over Ethernet only and over
   Wi-Fi only; the trial confirmed.
8. **Way back**: SONOFF's Dongle Flasher restores the stock firmware.

## Sources

- SONOFF's guide "Running ESPHome firmware on Dongle-MP10"
  (dongle.sonoff.tech/guide/dongle-mp10/running-esphome-firmware-on-dongle-mp10/):
  its GPIO table and ESPHome configurations (the CH390 at 40 MHz, the
  radio's UART, reset and bootloader lines, the RGB LED, the button, the
  CH390 driver it builds with).
- The SONOFF Dongle Flasher's firmware list
  (dongle.sonoff.tech/dongle-flasher/dongle-hardware/FIRMWARE_LIST.json):
  `donglemp10_esp32-s3_factory_2.0.0_115200.bin` (its headers and
  partition table) and
  `donglemp10_cc2674p10_zigbee_stable_20250321_115200.hex` (its CCFG:
  BL_CONFIG 0xC5FE0FC5, the backdoor on DIO_15, active low).
- TI's SimpleLink F2 SDK `source/ti/devices/cc13x4_cc26x4/inc`
  (`hw_memmap.h`, `hw_ccfg.h`, `hw_fcfg1.h`, `hw_flash.h`) and
  xyzroe/XZG-MT `web-page/src/tools/ti.ts` (its CC2674P10 flasher):
  the CC13x4/CC26x4 memory map and order of writing.
- Espressif esp-eth-drivers `ch390` and LWPkmmt/esp-eth-drivers `5a203d5d`
  (the driver SONOFF's ESPHome configuration uses).
