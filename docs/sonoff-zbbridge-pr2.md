# SONOFF Zigbee Bridge Pro Gen2 (ZBBridge-PR2): installing the hub

**Status: experimental.** One lab unit runs the hub (`zrh-pr2`) with the
zigbee-rs ZRHP NCP on its H2: the hub's start, Wi-Fi, the H2 updater over
SONOFF's radio firmware, a network formed, its backup and restore, the
hub's own update through its updater, a 44-minute soak (no restart, no
crash record, the NCP never restarted, free heap flat). The pins come from the
stock firmware's registers on that unit (below), not from a schematic. Not
yet checked: the LED's colour and active level, the button, a device
joined to the PR2's network. Keep the backups this page makes: they are
the only way back.

The ZBBridge-PR2 ("Zigbee Bridge Pro Gen2") is a Wi-Fi gateway: an
**ESP32-S3** (16 MB flash, 8 MB octal PSRAM) runs SONOFF's firmware, the
Zigbee stack included, and an **ESP32-H2** is its 802.15.4 radio (an
OpenThread RCP spoken to over UART). Its USB-C port is the S3's native USB.
That is the design of Espressif's Thread Border Router / Zigbee Gateway
board ([`hub_core::board`](../crates/hub-core/src/board.rs)), so the hub
runs on it as on that board: `tbr-hub` built with the feature `board-pr2`,
released as **`zrh-pr2`**, with the zigbee-rs ZRHP NCP replacing SONOFF's
RCP on the H2.

| | Thread BR board (`tbr-hub`, 8 MB) | ZBBridge-PR2 (`zrh-pr2`) |
|---|---|---|
| Host | ESP32-S3, 4 or 8 MB flash, quad or octal PSRAM | ESP32-S3, 16 MB flash (GigaDevice), 8 MB octal PSRAM |
| Radio | ESP32-H2-MINI-1 (4 MB) | ESP32-H2 v1.2 (ECO5) with 2 MB of flash (Fudan) |
| S3 ↔ H2 UART | S3 TX GPIO18, RX GPIO17; RTS/CTS on the reserved links | **swapped**: S3 TX GPIO17, RX GPIO18; **no RTS/CTS** |
| ZRHP line | 921 600 with RTS/CTS (460 800 without) | 460 800 without flow control (921 600 tried next) |
| Network | Wi-Fi (W5500 daughter board not driven) | Wi-Fi only |
| Boot mode without a stored one | bridge | **hub** |
| LED, buzzer | none | LED GPIO5 (the hub's state); buzzer GPIO14 held silent |
| Table | 8 MB safeboot: updater 1 MiB, app 4 MiB, `hubdata` 2 944 KiB with a 1 MiB OTA store | **16 MB safeboot** (the GW90-TI's): updater 1 984 KiB, app **6 MiB**, `hubdata` **8 MiB** with a **6 272 KiB** OTA store |
| Core dumps | `coredump` partition | none (the crash record and its log stay) |
| Features | MQTT, the advanced console, the catalog's own download, the OTA image store | the same (no 0.4.x JSON reader: no PR2 ran 0.4.x) |

## How the board was read

Nothing was written for this: the unit ran SONOFF's firmware (project
`esp32_fw` 1.0.1, ESP-IDF v5.4.1) and was read through the S3's
USB-Serial-JTAG with hwlab (`espusbjtag`: memory reads with the cores
briefly halted; `esprom`: the ROM loader over the same USB port).

- **Chip and flash**: ESP32-S3 (JTAG IDCODE 0x120034e5, ROM word 0x9,
  revision v0.2), embedded PSRAM 8 MB (eFuse; the IO_MUX gives GPIO33–37
  to octal PSRAM), flash JEDEC c84018 (GigaDevice, 16 MB), images in DIO at
  80 MHz. Flash encryption and secure boot off, download mode enabled.
- **Pins**: the GPIO matrix (0x60004000: output and input routing, levels)
  and the IO_MUX (0x60009000: function, pulls, input enable) against the
  ESP32-S3 datasheet's IO MUX table; the LED controller (0x60019000) and
  the I2C1 controller (0x60027000) for what drives GPIO5, GPIO14 and
  GPIO2/3; strings of the stock firmware image for their names.
- **H2**: identified through the hub's own bridge mode (below): ESP32-H2
  v1.2 (ROM `esp32h2-eco5-20240613`), 2 MB Fudan flash (JEDEC a14015);
  SONOFF's `esp_ot_rcp` in `factory` at 0x10000 behind a table of `nvs`,
  `phy_init` and `factory`. Its ROM loader answering through S3 GPIO17/18
  and GPIO7/8 confirmed the UART and EN/BOOT.

| S3 pin | SONOFF's firmware | The hub |
|---|---|---|
| GPIO17 | IO_MUX function 2 (U1TXD), input off | UART1 TX → H2 U0RXD (GPIO23) |
| GPIO18 | IO_MUX function 2 (U1RXD), input on, idles high | UART1 RX ← H2 U0TXD (GPIO24) |
| GPIO7 | GPIO output, open drain, pull-up, released | H2 EN (reset), open drain |
| GPIO8 | GPIO output, open drain, pull-up, released | H2 GPIO9 (boot strap), open drain |
| GPIO5 | LEDC low-speed channel 0, 1 kHz, 10 bits: duty 0 with short flashes to 100 % | the LED: the hub's state (below) |
| GPIO14 | LEDC low-speed channel 2, 2.7 kHz, 13 bits, duty 0; `gw_buzzer_alarm.c`, `LEDC_CHANNEL_BUZZER` | the buzzer: held low, never sounded |
| GPIO6 | GPIO output, push-pull, low (pull-up on) | held low as SONOFF's firmware holds it (its function is not known) |
| GPIO2, GPIO3 | I2C1 SCL, SDA (open drain); the last transaction: a register written, a repeated start, 7 bytes read (an RTC's time?) | not driven |
| GPIO0 | GPIO input with pull-up, high (the BOOT strap; set up by SONOFF's firmware, not left at reset) | the setup page's confirmation (held 3–10 s), as on the Thread BR board; the case's button? not confirmed |
| GPIO1 | GPIO input with pull-up, high | not used (the case's button? not confirmed) |
| GPIO47, GPIO48 | inputs without pull, low | not used |

No UART RTS/CTS signal is routed in the matrix: the chips have no flow
control between them. No Ethernet. The profile is
`hub_core::profile::ZBBRIDGE_PR2` (pins in `hub_core::board::pr2`); a host
test checks it.

## The H2's firmware

The hub talks ZRHP to a zigbee-rs NCP; SONOFF's RCP speaks spinel. The
hub's H2 updater (`ncp/update/*`, the web UI's Settings › Zigbee radio
firmware) replaces it through the H2's ROM loader over the same UART. The
PR2's H2 needs:

- **the 2 MB layout** (zigbee-rs feature `flash-2mb`: two 896 KiB slots,
  `zbnv` at 0x1D0000). The Thread BR board's release image (`h2-br`) is
  built for 4 MB and does not start its stack on a 2 MB part;
- **no RTS/CTS** (it then starts at 460 800, the hub's first line here);
- **the ESP32-H2 v1.2 RNG fix** (zigbee-rs #68): on ECO5 the RNG's data
  register moved, and without the fix every zigbee-rs image hangs at boot
  before its ZRHP session (it draws a non-zero link cookie in a loop).

The zigbee-rs release asset for it is the board `sonoff-zbbridge-pr2-h2-ncp`
(`zrhp-ncp-h2-pr2-<version>-*.bin`, from the first NCP release with #68);
the PR2's hub asks the web UI for that board (`ncp/update/status`
`release_board`), never for the Thread BR board's. Until such a release
exists, build it from zigbee-rs (`examples/esp32-ncp`, features
`esp32h2,transport-uart,thread-br-h2,flash-2mb`; `espflash save-image
--chip esp32h2 --flash-size 2mb --partition-table
products/esp32-zigbee-ncp/partitions/esp32h2-ncp-2mb.csv
--target-app-partition ota_0`) and upload it.

The first update over SONOFF's RCP writes all four parts: the app, the
bootloader, the 2 MB partition table and a blank `otadata` (SONOFF's table
has neither `ota_0` nor `otadata`). The hub cannot back up a network from
an RCP, so `ncp/update/start` needs `force`. Later updates need the app
only.

## Flash layout

`firmware/hub/partitions-16mb.csv`, `hub_core::layout::safeboot16`: the
AVATTO GW90-TI's 16 MB safeboot table ([avatto-gw90.md](avatto-gw90.md)),
the same on the S3.

| Partition | Offset | Size | Contents |
|---|---|---|---|
| bootloader | 0x0 | | this image's ESP-IDF bootloader (16 MB, DIO 80 MHz, app rollback) |
| partition table | 0x8000 | 4 KiB | |
| `nvs` | 0x9000 | 20 KiB | Wi-Fi, the API token, the boot mode, the updater's handoff |
| `otadata` | 0xE000 | 8 KiB | which slot boots, the trial state |
| `safeboot` (factory) | 0x10000 | 1 984 KiB | the updater, `zrh-safeboot` built with `board-pr2` (811 KB) |
| `app` (ota_0) | 0x200000 | 6 MiB | `zrh-pr2` (3.23 MB) |
| `hubdata` | 0x800000 | 8 MiB | host store journal (128 KiB + 192 KiB it extends into), the catalog's state, bank slots and web tools (the 1 920 KiB the hub maps), then the Zigbee OTA image store (6 272 KiB) |

Sizes of a local build (0.6.0 + this board): the app image 3 231 024 B
(3.0 MiB left in its slot), static internal RAM 55 128 B (`.dram0.data`
21 432 + `.dram0.bss` 33 696), IRAM 57 743 B; the main task's worst stack
path 6 016 of its 7 168 B budget (CI: `pr2` job).

## Backups first

The install erases the whole flash. SONOFF's firmware keeps the device's
own eWeLink and Matter credentials and factory data on it (`esp_secure_cert`
at 0xD000, `fctry`, `zb_fct`): nothing but a backup of this unit restores
them.

1. **The S3, whole flash** (16 MB), before anything is written: the PR2's
   USB-C port shows the S3's USB-Serial-JTAG under SONOFF's firmware, whose
   DTR/RTS reset starts the ROM loader:

   ```
   esptool --chip esp32s3 -p <PORT> -b 921600 read-flash 0 ALL pr2-s3-a.bin
   esptool --chip esp32s3 -p <PORT> -b 921600 read-flash 0 ALL pr2-s3-b.bin
   cmp pr2-s3-a.bin pr2-s3-b.bin   # or fc /b on Windows; keep both private
   ```

   Two reads of the lab unit agreed (and with a JTAG read made earlier,
   but for three sectors of `nvs` the running firmware had written).

2. **The H2** (2 MB), after the hub runs and **before** its first NCP
   update: SONOFF's firmware cannot put its RCP back by itself (the
   partition it would take an RCP image from, `ot_rcp_fct`, was empty on
   the unit read). The hub's bridge mode exposes the H2's ROM loader on the
   first serial port: console `hub rom` (the S3 reboots into the bridge
   with the H2 in its ROM loader), then

   ```
   esptool --chip esp32h2 -p <FIRST PORT> -b 460800 --before no-reset --after no-reset read-flash 0 ALL pr2-h2.bin
   ```

   twice, compared; `s3 reset` on the console then boots the hub again.

## Install

The release's full image (`zrh-pr2-<version>-full.bin`: bootloader,
table, `otadata` selecting the app, the updater, the app; padded to 16 MB)
at 0x0 after an erase, over the USB-C port:

```
esptool --chip esp32s3 -p <PORT> erase-flash
esptool --chip esp32s3 -p <PORT> -b 921600 write-flash 0x0 zrh-pr2-<version>-full.bin
```

or the web flasher (it asks for the backup first and installs with an
erase only). The lab unit was written the same way through hwlab's
`esprom` over the USB-Serial-JTAG port (16 MB in 63 s).

**First boot.** The S3 starts the hub (hub mode is the default on this
board). The USB-C port now shows the hub's two serial ports (the first: the
JSON API and, in bridge mode, the H2; the second: the console). Without
Wi-Fi settings the hub opens the setup access point
`zrh-sonoff-zbbridge-pr2-XXXX` after 30 s: join it from a phone (it offers
to sign in to the network and opens the page; else open
`http://192.168.71.1/`) and pick the network. Each change made there needs
a confirmation: `setup confirm` on the console, or GPIO0 (the S3's BOOT)
held low 3–10 s; whether the PR2's case button is on GPIO0 is not verified
(below), so plan on the console. The page then shows the hub's address and
`http://zrh-sonoff-zbbridge-pr2-xxxx.local/`. Or set the Wi-Fi on the
console directly: `wifi set <ssid> <password>`. The API token: `token` on
the console, or **Get the token with the hub's button** on the web UI's
token prompt, confirmed with `link confirm` on the console (or GPIO0 held
3–10 s, with the same caveat). Then the
H2's firmware (above), then form a network.

## Updates

The updater (`zrh-safeboot` with `board-pr2`) installs `zrh-pr2-` images
for 16 MB built for octal PSRAM only: an upload (Settings › Firmware, or
`firmware/safeboot {"for": "upload"}` then `POST /upload`) or the signed
release of the board `sonoff-zbbridge-pr2`. A Thread BR board's `tbr-hub`
image is refused (its UART pins are the PR2's swapped), and the Thread BR
board's updater refuses `zrh-pr2`. The lab unit's round trip: the updater
up 8 s after the hand-over, a 3.2 MB upload in 45 s, the hub back 8 s
later, its trial confirmed after 60 s; a `tbr-hub` upload refused with
"is not a zrh-pr2 image".

## LED and buzzer

The LED on GPIO5 shows the hub's state with the gateways' single-LED
patterns, from the start of hub mode: blinking fast (4 Hz) when the H2
does not answer for 30 s, or when the hub did not start (a partition table
it refuses, the wrong image, no app 30 s after the boot); 1 Hz while
joining is open; a short flash every 2 s without a network address; on
with a short gap every 2 s without a Zigbee network (also while the app
starts); on when both are up. Off in bridge mode. Its active level is assumed high (lit while
high): the pin's levels were checked (steady high with the network up, a
1 Hz square wave while joining was open), not the light. The buzzer
(GPIO14, passive, 2.7 kHz in SONOFF's firmware) is held low from the
start and never sounded.

## Back to SONOFF's firmware

1. While the hub still runs: put the H2's backup back through the bridge
   (`hub rom`, then `esptool --chip esp32h2 -p <FIRST PORT> -b 460800
   --before no-reset --after no-reset write-flash 0x0 pr2-h2.bin`).
2. Then the S3's backup: console `s3 usj` hands the USB port back to the
   S3's USB-Serial-JTAG (the hub keeps running until the reset), then
   `esptool --chip esp32s3 -p <PORT> -b 921600 write-flash 0x0 pr2-s3-a.bin`.

The order matters: once SONOFF's firmware runs on the S3, nothing exposes
the H2's ROM loader any more.

## Bring-up commands: the button and the second LED

The case has a pinhole button and two LEDs; the stock firmware's registers
showed one LED (GPIO5) and two button-like inputs (GPIO0, GPIO1). The
`zrh-pr2` console (the second serial port, hub and bridge mode) has
commands to settle the rest at the unit:

- `pins`: every listed pad's level (`GPIO_IN`/`GPIO_IN1`) with its IO_MUX
  input enable, pulls and function, and whether it is an output. Read
  only. A `*` marks a level that changed since the previous `pins`: run
  it, hold the button, run it again.
- `pins watch [s]`: samples the levels every 5 ms for `s` seconds (10 by
  default, up to 60) and lists the pads that changed: press the button
  meanwhile. A button that restarts the S3 is on its EN (reset) line.
- `pins ie`: turns on the input buffer, nothing else, of the unused pads
  that have it off (GPIO4, 15, 16, 21 here), so `pins` can read them.
- `led test [gpio]`: blinks GPIO5, GPIO6 and GPIO14 (the outputs SONOFF's
  firmware drove that may be lights) one at a time for 5 s each, naming
  each on the console first, then puts each back. Only these three: never
  the H2's lines, the I2C pair, straps, USB, flash or PSRAM. GPIO14 is the
  stock firmware's 2.7 kHz LEDC channel: a buzzer clicks, an LED blinks.

## Known limitations and open questions

- The LED's colour and active level: not identified.
- The button: not identified. SONOFF's firmware sets both GPIO0 (the S3's
  BOOT strap) and GPIO1 up as GPIO inputs with pull-ups, both high at rest
  (its IO_MUX: GPIO function, input, weak pull-up; no interrupt), so the
  case's button is most likely on one of them; nobody pressed it while the
  registers were read, so which one is open. The hub reads GPIO0 for the
  setup page's confirmation and the link button's (the API token for the
  web UI, `hub/link/start`), held 3–10 s; without a button reachable on
  GPIO0, `setup confirm` and `link confirm` on the USB console (the second
  serial port) are the way, and the setup page and the token prompt say
  so.
- GPIO6: held low as SONOFF's firmware does; what it switches is not
  known.
- The I2C device on GPIO2/GPIO3 (7-byte reads: an RTC for the time?) is not
  identified and not used.
- No flow control between the chips: the link runs at 460 800 and relies
  on ZRHP's credits and retransmissions.
- No device joined to the PR2's network yet (the lab had none free; a
  sniffer recorded the network's beacon and its periodic broadcasts).
- The hub cannot tell a 4 MB NCP image from a 2 MB one by its bytes: the
  web UI offers the PR2's own release only, an upload of the Thread BR
  board's `h2-br` app is accepted and then does not start its stack.
- SONOFF's eWeLink and Matter bridge are gone with the install (the
  backup brings them back).
