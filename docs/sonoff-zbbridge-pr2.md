**English** | [Русский](sonoff-zbbridge-pr2.ru.md)

# SONOFF Zigbee Bridge Pro Gen2 (ZBBridge-PR2): installing the hub

**Status: experimental.** One lab unit runs the hub (`zrh-pr2`) with the
zigbee-rs ZRHP NCP on its H2: the hub's start, Wi-Fi, the H2 updater over
SONOFF's radio firmware, a network formed, its backup and restore, the
hub's own update through its updater, a 44-minute soak (no restart, no
crash record, the NCP never restarted, free heap flat), RTS/CTS at
2 Mbaud on the spare lines with stall tests and a 31-minute soak. The pins come from
the stock firmware's registers on that unit (below), the LEDs from a test
at the unit, the rest from the FCC filing's internal photos; no schematic.
Not yet checked: a device joined to the PR2's network. Keep
the backups this page makes: they are the only way back.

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
| S3 ↔ H2 UART | S3 TX GPIO18, RX GPIO17; RTS/CTS on the reserved links (S3 GPIO4/5 ↔ H2 GPIO5/4) | **swapped**: S3 TX GPIO17, RX GPIO18; RTS/CTS on two spare lines (S3 GPIO15/16 ↔ H2 GPIO12/11) |
| ZRHP line | 921 600 with RTS/CTS (460 800 without) | 921 600 with RTS/CTS at the NCP's start, then **2 000 000** (`SYS_SET_UART`); 460 800 without flow control for NCP images from before the lines |
| Network | Wi-Fi (W5500 daughter board not driven) | Wi-Fi only |
| Boot mode without a stored one | bridge | **hub** |
| LEDs, buzzer | none | blue "Wi-Fi" LED GPIO5 and green "Zigbee" LED GPIO6 (the hub's state); buzzer GPIO14: `beep`, `hub/identify` |
| Clock | none | BL8563 RTC on I2C (GPIO2/3, address 0x51) with a 2 F supercapacitor: not used yet |
| Button | BOOT (GPIO0) | the pinhole button, on GPIO0 (BOOT): a short press opens joining, held 3–10 s it confirms the setup page's change or the API token's request |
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
- **At the unit**: the hub's bring-up commands (below) with someone looking:
  `led test` named the LEDs (GPIO5 the blue "Wi-Fi" LED2 top right, GPIO6
  the green "Zigbee" LED1 top left, with the USB-C port at the bottom;
  both lit while high); `pins watch` found the pinhole button: GPIO0 went
  low at each press, nothing else changed.
- **The FCC filing's internal photos**: U9 a BL8563 real-time clock (a
  PCF8563 clone, I2C address 0x51) with a 32.768 kHz crystal (X3) and a
  2 F supercapacitor (BAT1) as its backup: the I2C device on GPIO2/3; B1
  the buzzer (GPIO14); U7 the ESP32-H2 with its own antenna (ANT2). Test
  pads on the bottom: GND, +5V, +3.3V, VBUS, FLASH_VCC, CHIP_PU (the S3's
  reset), ESP_TXD/ESP_RXD (the S3's UART0, GPIO43/44), USBD+/USBD− (the
  S3's USB, the USB-C port's), KEY (the pinhole button's net), BUZZER,
  ZB_TXD/ZB_RXD (the H2's UART0), ZB_RST, ZB_BOOT, ZB_3.3V and
  **ZB_USBD+/ZB_USBD−: the H2's own USB-Serial-JTAG**.
- **The other S3 ↔ H2 lines**: a throwaway H2 image (esp-hal, not
  released) toggled every H2 GPIO that is safe to drive, all at once, each
  at its own rate (half period (index + 1) × 20 ms), while the S3's
  `pins watch 30` counted the changes on its pads. Not driven: GPIO8,
  GPIO9 and GPIO25 (straps), GPIO23/24 (the UART), GPIO26/27 (USB); the
  in-package flash is not bonded out. The H2 was backed up first and
  restored afterwards (only the three sectors the probe used differed).

  | S3 | H2 | Changes in 30 s | On the Thread BR board |
  |---|---|---|---|
  | GPIO12 | GPIO0 | 1499 | PTA (R23) |
  | GPIO13 | GPIO1 | 749 | PTA (R24) |
  | GPIO10 | GPIO2 | 500 | PTA (R21) |
  | GPIO11 | GPIO3 | 374 | PTA (R22, the fourth wire) |
  | GPIO16 | GPIO11 | 187 | — |
  | GPIO15 | GPIO12 | 167 | (there S3 GPIO6, R18) |

  H2 GPIO4, 5, 10, 13, 14 and 22 reach none of the S3's readable pads:
  the Thread BR board's RTS/CTS links (H2 GPIO4/5, R19/R20) are not wired.
  The last two lines carry RTS/CTS now (below, "The H2 link").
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
| GPIO5 | LEDC low-speed channel 0, 1 kHz, 10 bits: duty 0 with short flashes to 100 % | the blue "Wi-Fi" LED (LED2), active high: the network and the hub (below) |
| GPIO14 | LEDC low-speed channel 2, 2.7 kHz, 13 bits, duty 0; `gw_buzzer_alarm.c`, `LEDC_CHANNEL_BUZZER` | the buzzer: held low, never sounded |
| GPIO6 | GPIO output, push-pull, low (pull-up on) | the green "Zigbee" LED (LED1), active high: the Zigbee network (below) |
| GPIO2, GPIO3 | I2C1 SCL, SDA (open drain); the last transaction: a register written, a repeated start, 7 bytes read (the time) | the BL8563 RTC (U9, address 0x51): not driven |
| GPIO0 | GPIO input with pull-up, high (the BOOT strap; set up by SONOFF's firmware, not left at reset) | the pinhole button (KEY), low while pressed: joining (short press), the setup page's and the link button's confirmation (held 3–10 s) (the Thread BR board's BOOT button takes the hold only) |
| GPIO1 | GPIO input with pull-up, high | not used |
| GPIO15, GPIO16 | idle (nothing routed; spare lines to H2 GPIO12/GPIO11) | UART1 RTS → H2 GPIO12 (its CTS) and CTS ← H2 GPIO11 (its RTS), pulled down |
| GPIO47, GPIO48 | inputs without pull, low | not used |

SONOFF's firmware routes no UART RTS/CTS signal in the matrix; the hub
puts them on the two spare lines (below). No Ethernet. The profile is
`hub_core::profile::ZBBRIDGE_PR2` (pins in `hub_core::board::pr2`); a host
test checks it.

## The H2 link

| Signal | S3 | H2 | Notes |
|---|---|---|---|
| UART host → NCP | GPIO17 (U1TXD) | GPIO23 (U0RXD) | |
| UART NCP → host | GPIO18 (U1RXD, pull-up) | GPIO24 (U0TXD) | also the H2's ROM boot log at 115 200 |
| S3 RTS → H2 CTS | GPIO15 (U1RTS, GPIO matrix) | GPIO12 (U0CTS, matrix, pull-down) | XTAL_32K_P on the S3 (unused) |
| H2 RTS → S3 CTS | GPIO16 (U1CTS, matrix, pull-down) | GPIO11 (U0RTS, matrix) | XTAL_32K_N on the S3 (unused) |
| H2 reset | GPIO7 (open drain) | EN | |
| H2 boot strap | GPIO8 (open drain) | GPIO9 | low across a reset: the ROM loader |

The flow-control lines are no strapping, flash, PSRAM or USB pins on
either chip (ESP32-H2 datasheet v1.3: its straps are GPIO8, GPIO9 and
GPIO25; ESP32-S3: GPIO0, 3, 45, 46); H2 GPIO11/12 have no pull at reset
and float in the ROM loader. Both CTS inputs are pulled down, so a side
that does not drive its RTS (the H2's ROM loader, an NCP image without the
lines, the hub's H2 updater, which turns flow control off) never stops the
other's transmitter.

- **The NCP** (zigbee-rs `examples/esp32-ncp`, features
  `esp32h2,transport-uart,zbbridge-pr2,flash-2mb`; release board
  `sonoff-zbbridge-pr2-h2-ncp`; ZRHP spec 11.6, decision N11) starts at
  **921 600 with RTS/CTS** and reports the board `sonoff-zbbridge-pr2`.
- **The hub** opens UART1 at 921 600 with RTS/CTS (threshold 100 of the
  128-byte FIFO). Once the session is up and the NCP reports RTS/CTS on,
  it moves the line to **2 000 000** with `SYS_SET_UART` (the profile's
  `uart.boost`): both sides switch 50 ms after the answer, the hub
  reopens the link at the new rate; with no session there within 2 s the
  hub goes back and the NCP reverts by itself after 3 s, and that NCP
  instance is not asked again. After an NCP restart (its default, 921 600
  again) the hub finds it on the first line within 4 s and switches again.
- **Older NCP images** (before the lines: 460 800 without flow control)
  are found on the second line (4 s after the start), so the hub never
  loses the radio over the update; the H2 updater's ROM-loader path
  (115 200, then 460 800, flow control off) is unchanged.
- **Hunting order:** 921 600 with RTS/CTS, 2 000 000 with RTS/CTS (an NCP
  left there by a hub that restarted), 460 800 without, 4 s each.

**Measured on the lab unit** (2026-12-08; hub `hub echo`/`hub flood`,
SYS_ECHO of 32 B for latency, 60 s floods unless noted; error counters
from both sides: the host link, the S3's UART driver, the NCP's link):

- **The lines.** In bridge mode, S3 GPIO15 driven high held the NCP's
  RESET_ACK back until it went low again (the H2's CTS); with the S3's
  pull-up on GPIO16 the pad read 1 while the H2 was held in reset and 0
  once the NCP ran (its RTS driving the line).
- **Latency** (idle echo, mean / worst): 19.1 / 25.6 ms at 460 800
  without flow control (0.6.0 and NCP 0.1.8), 13.0 / 25.0 ms at 921 600,
  12.9 / 24.3 ms at 1 500 000, 12.9 / 22.6 ms at 2 000 000 with RTS/CTS.
  Above 921 600 the line no longer counts: the rest is the two sides'
  processing.
- **Floods** (64 B echoes, 8 in flight; 30 s): 131/s at 460 800 without
  flow control with 14 S3 FIFO overflows and 21 bad frames; 193/s at
  921 600, 215/s at 1 500 000, 225/s at 2 000 000, all three without a
  line error. Large frames both ways (480-byte requests, ~400-byte
  answers, 4 in flight): 33 KiB/s each way at 2 000 000, no line error;
  at 460 800 without flow control 22 KiB/s with 22 FIFO overflows and 27
  bad frames in 30 s.
- **Stalls at 2 000 000 with RTS/CTS:** the S3's UART receive interrupts
  off 50 ms every 250 ms: 10 983 echoes, no FIFO overflow, no bad frame
  (the same at 460 800 without flow control: 191 FIFO overflows and 68
  bad frames in 30 s); the hub's reader stopped 200 ms every second with
  large frames: no error; the NCP's lab image (`uart-stall-lab`: its run
  loop stopped 20 ms every 250 ms with interrupts masked, and its RTS held
  "not ready" 300 ms every 2 s) with the S3's interrupt stalls at once:
  no line error, and the echoes' worst case (316 ms) showed the S3
  holding its transmitter while the H2's RTS was up.
- **Soak:** 31 minutes of 64-byte echoes at 2 000 000 with the S3's
  receive interrupts off 20 ms every 500 ms: 402 129 echoes, none lost,
  no FIFO overflow, no bad frame on either side, no NCP restart.
- **Fallback:** an NCP built without the lines (460 800, no flow control)
  was found on the second line; updating it back brought the line to
  2 000 000 again. A hub restart with the H2 left at 2 000 000 found it
  there without resetting it.

Console commands for the link (hub mode, the second serial port):
`hub line` (the line now), `hub line <baud>` (move it with
`SYS_SET_UART`: 921600, 1500000 or 2000000), `hub flood <s> [size]
[inflight]` (echo flood: throughput, latency and the line's errors on both
sides), `hub stall reader|isr <ms> <every_ms>` (the S3 stops receiving
periodically: its reader, or its UART's receive interrupts), and in
bridge mode `flow on|off`, `gpio` and `gpio 15|16 high|low|in|pu|pd`
(drive or sense the lines, flow control off).

## The H2's firmware

The hub talks ZRHP to a zigbee-rs NCP; SONOFF's RCP speaks spinel. The
hub's H2 updater (`ncp/update/*`, the web UI's Settings › Zigbee radio
firmware) replaces it through the H2's ROM loader over the same UART. Once
the H2 runs a zigbee-rs NCP, updates go over its own link instead (`FW_*`,
the release's `…-fw-signed.bin`: the H2 keeps running, the hub does not
restart; [ncp-update.md](ncp-update.md)); the ROM loader stays the
recovery path. The PR2's H2 needs:

- **the 2 MB layout** (zigbee-rs feature `flash-2mb`: two 896 KiB slots,
  `zbnv` at 0x1D0000). The Thread BR board's release image (`h2-br`) is
  built for 4 MB and does not start its stack on a 2 MB part;
- **RTS/CTS on the PR2's lines** (`zbbridge-pr2`: 921 600 at its start;
  images built without it start at 460 800 without flow control, which
  the hub still finds);
- **the ESP32-H2 v1.2 RNG fix** (zigbee-rs #68): on ECO5 the RNG's data
  register moved, and without the fix every zigbee-rs image hangs at boot
  before its ZRHP session (it draws a non-zero link cookie in a loop).

The zigbee-rs release asset for it is the board `sonoff-zbbridge-pr2-h2-ncp`
(`zrhp-ncp-h2-pr2-<version>-*.bin`, first published with NCP 0.1.9:
`ncp-v0.1.9-rc.1` is a pre-release with it, 0.1.8 has none); the PR2's hub
asks the web UI for that board (`ncp/update/status` `release_board`),
never for the Thread BR board's. Without such a release, upload the
release candidate's files or build it from zigbee-rs (`examples/esp32-ncp`, features
`esp32h2,transport-uart,zbbridge-pr2,flash-2mb`; `espflash save-image
--chip esp32h2 --flash-size 2mb --partition-table
products/esp32-zigbee-ncp/partitions/esp32h2-ncp-2mb.csv
--target-app-partition ota_0`) and upload it.

The first update over SONOFF's RCP writes all four parts: the app, the
bootloader, the 2 MB partition table and a blank `otadata` (SONOFF's table
has neither `ota_0` nor `otadata`). The hub cannot back up a network from
an RCP, so `ncp/update/start` needs `force`. The web UI does all of this
with one button
([A radio that does not answer](updating.md#a-radio-that-does-not-answer)). Later updates need the app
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
21 432 + `.dram0.bss` 33 696), IRAM 57 743 B. Stacks
(`tools/check-hub-stacks.sh`, CI: `pr2` job): the main task, which starts
the hub and ends, has 12 KiB (the hub's start with its first records'
journal compaction and log lines, the logger's ROM stdio allowed for);
the app thread's and the HTTP server's paths as the 8 MB `tbr-hub`'s.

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
a confirmation: hold the pinhole button 3–10 s, until the blue LED blinks
fast, then release it (or `setup confirm` on the console). The page then
shows the hub's address and `http://zrh-sonoff-zbbridge-pr2-xxxx.local/`.
Or set the Wi-Fi on the console directly: `wifi set <ssid> <password>`.
The API token: click **Get the token with the hub's button** on the web
UI's token prompt and hold the pinhole button 3–10 s within a minute; the
page takes the token by itself (from a browser on the hub's subnet; one on another VLAN gets `forbidden`). `token` on the console prints it too (or `link
confirm` there answers the request). Then the H2's firmware (above), then
form a network; a short press of the pinhole button opens joining for
3 minutes, as the web UI's *Permit join*.

**The pinhole button is the S3's BOOT strap (GPIO0).** Do not hold it
while the PR2 powers up or resets: the S3 then starts its ROM loader
(download mode) instead of the hub, and stays there until the next reset
without it (unplug and plug in again).

## Updates

The updater (`zrh-safeboot` with `board-pr2`) installs `zrh-pr2-` images
for 16 MB built for octal PSRAM only: an upload (Settings › Firmware, or
`firmware/safeboot {"for": "upload"}` then `POST /upload`) or the signed
release of the board `sonoff-zbbridge-pr2` (`sonoff-zbbridge-pr2-matter`
for the experimental Matter image, whose own channel it is; an upload of
either image's app switches between them). A Thread BR board's `tbr-hub`
image is refused (its UART pins are the PR2's swapped), and the Thread BR
board's updater refuses `zrh-pr2`. The lab unit's round trip: the updater
up 8 s after the hand-over, a 3.2 MB upload in 45 s, the hub back 8 s
later, its trial confirmed after 60 s; a `tbr-hub` upload refused with
"is not a zrh-pr2 image".

## LEDs, buzzer and clock

Both LEDs show the hub's state from the start of hub mode (off in bridge
mode), each lit while high:

| Blue "Wi-Fi" LED (GPIO5, LED2) | Meaning |
|---|---|
| blinking fast while the pinhole button is held | held 3 s with a setup page's change or a request for the API token waiting: release it now |
| on | the Wi-Fi has an address |
| a short flash every 2 s | no network yet (connecting, or the setup access point open) |
| blinking fast (4 Hz) | the hub did not start (a partition table it refuses, the wrong image, no app 30 s after the boot) |

| Green "Zigbee" LED (GPIO6, LED1) | Meaning |
|---|---|
| on | the Zigbee network is up |
| blinking (1 Hz) | joining open |
| a short flash every 2 s | the radio answers, no Zigbee network |
| blinking fast (4 Hz) | the H2 does not answer (no ZRHP session for 30 s) |
| off | the hub is starting, or did not start (the blue LED says which) |

On the lab unit with the network up both pins read high (`pins`: GPIO5
and GPIO6 outputs at 1). The buzzer (B1, GPIO14, passive, 2.7 kHz in
SONOFF's firmware) is held low from the start and sounds only when asked:
`beep [ms] [hz]` on the console (hub and bridge mode; 200 ms at 2700 Hz by
default, at most 3 s, 200–8000 Hz; LEDC timer 1, channel 2, then the pin
an output low again) and the API's `hub/identify` {`duration_s`: 1–30}
("find my hub": short beeps; `hub/system` has `identify: "buzzer"`), the
hook for a Home Assistant identify button or siren entity later. Other
boards answer `hub/identify` with `unsupported`.

The BL8563 real-time clock (U9, I2C GPIO2/3, address 0x51, its supercap
keeps it running for a while without power) is not used: the hub takes the
time from SNTP. Before a clock from it, the hub would have to set it
itself (SONOFF's firmware's time base, UTC or local, is not known) and
check its "voltage low" flag.

## Back to SONOFF's firmware

1. While the hub still runs: put the H2's backup back through the bridge
   (`hub rom`, then `esptool --chip esp32h2 -p <FIRST PORT> -b 460800
   --before no-reset --after no-reset write-flash 0x0 pr2-h2.bin`).
2. Then the S3's backup: console `s3 usj` hands the USB port back to the
   S3's USB-Serial-JTAG (the hub keeps running until the reset), then
   `esptool --chip esp32s3 -p <PORT> -b 921600 write-flash 0x0 pr2-s3-a.bin`.

The order matters: once SONOFF's firmware runs on the S3, nothing exposes
the H2's ROM loader any more, except its pads (below).

**The H2 without the S3.** The H2's own USB-Serial-JTAG is on two bottom
test pads, ZB_USBD+ and ZB_USBD− (with GND and ZB_3.3V or the board's
power): wired to a USB cable, esptool reaches the H2 directly (`--chip
esp32h2`, its ROM loader through ZB_BOOT low across a ZB_RST pulse, or its
USB-Serial-JTAG's own reset), whatever the S3 runs. That is the way back
for an H2 the hub's bridge mode cannot reach (or SONOFF's firmware after
the S3's restore without the H2's), and a path to flash the zigbee-rs NCP
without the hub. It needs the case open and the pads soldered or probed;
not tried on the lab unit.

## Bring-up commands

The stock firmware's registers left two questions, the second LED and the
pinhole button (the KEY test pad's net). The `zrh-pr2` console (the second
serial port, hub and bridge mode) has the commands that settled them at
the unit (`led test`: GPIO6 the green LED; `pins watch 20` with the button
pressed five times: GPIO0, nine changes, nothing else but the UARTs'
traffic):

- `pins`: every listed pad's level (`GPIO_IN`/`GPIO_IN1`) with its IO_MUX
  input enable, pulls and function, and whether it is an output. Read
  only. A `*` marks a level that changed since the previous `pins`: run
  it, hold the button, run it again.
- `pins watch [s]`: samples the levels every 5 ms for `s` seconds (10 by
  default, up to 60) and lists the pads that changed: press the button
  meanwhile (the UART lines to the H2 and UART0 change with their traffic).
  A button that restarts the S3 is on its EN (reset) line.
- `pins ie`: turns on the input buffer, nothing else, of the unused pads
  that have it off (GPIO4 and 21 here; GPIO15/16 are RTS/CTS now), so
  `pins` can read them.
- `led test [gpio]`: blinks the two LEDs (GPIO5, GPIO6) one at a time for
  5 s each, naming each on the console first, then puts each back. Only
  these two pins.

## Matter bridge (experimental image)

SONOFF's own firmware for this board is a Matter bridge (esp-matter); the
hub's experimental image **`zrh-pr2-matter`** (`--layout pr2-matter`,
feature `matter-bridge`) is one too: the hub's Zigbee devices as bridged
devices of a Matter Aggregator over the PR2's Wi-Fi, on rs-matter,
commissioned on the network with the pairing code (Settings › Matter,
console `matter`). Matter test certificates, not certified: Home
Assistant needs its Matter Server's test-net DCL option. It is released
next to `zrh-pr2` as its own update channel (board id
`sonoff-zbbridge-pr2-matter`); switching either way is an upload of the
other image's app file: [matter-bridge.md](matter-bridge.md#installing-zrh-pr2-matter).

## Known limitations and open questions

- The pinhole button is the BOOT strap: held at power-up or reset it starts
  the S3's ROM loader (above); there is no factory reset from it.
- The BL8563 real-time clock is not used (the time comes from SNTP).
- PTA (Wi-Fi/802.15.4 coexistence): the Thread BR board's four PTA lines
  are wired the same (above); not enabled or tried on the PR2.
- No device joined to the PR2's network yet (the lab had none free; a
  sniffer recorded the network's beacon and its periodic broadcasts).
- The PR2's hub takes the NCP images named `sonoff-zbbridge-pr2` (the
  current build) and, for the older PR2 builds, `esp-thread-br-zigbee-gw`:
  the Thread BR board's `h2-br` app carries that name too, so an upload of
  it is accepted and then does not start its stack (4 MB layout). The
  Thread BR board's hub refuses the PR2 build.
- SONOFF's eWeLink and Matter bridge are gone with the install (the
  backup brings them back).
