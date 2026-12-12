**English** | [Русский](zbbridge-pro.ru.md)

# SONOFF Zigbee Bridge Pro: installing the lite edition

**Status: untested.** One tester's unit has run `zrh-zbbp` 0.6.0 and its
updater, which showed the PSRAM problem described under
[Known issues](#known-issues); nothing else about this board has been
confirmed on hardware, and its board profile stays `untested`. The image
(`zrh-zbbp`) and its updater build in CI with size gates, and the board
profile is host-tested against Tasmota's template. The pins come from
Tasmota's template, Tasmota's radio flasher and Tasmota discussion #14419
(sources below). The chips are from a tester's photos of a V1.1 board
(2021.11.12). Keep the backups this page makes: they are the way back.

The SONOFF Zigbee Bridge Pro (ZBBridge-P) has:

- an ESP32-D0WD-V3 (revision 3);
- 4 MB of SPI flash (a Zbit ZB25VQ32 on the tester's unit);
- an ESP-PSRAM16H, 2 MB of PSRAM;
- a CoolKit SM-031 radio module (TI CC2652P1F).

It has Wi-Fi only (no Ethernet). Its micro-USB socket is for power only:
there is no USB-serial chip, so the ESP32 is flashed through header J3
with a USB-UART adapter.

The hub's image for it is the **lite edition's ZNP image built with PSRAM
support**, `zrh-zbbp`:

- it uses the ZNP backend and has no MQTT, like `zrh-lite-znp`;
- it runs on the lite safeboot table, with an updater of its own;
- the 2 MB of PSRAM give it the hub's PSRAM profile: no device cap, and
  every device's interview knowledge kept in RAM.

The general notes are in [lite-edition.md](lite-edition.md); the HMG-01
Plus has its own page ([hmg01-plus.md](hmg01-plus.md)).

## Why an image of its own

The HMG-01 Plus's `zrh-lite-znp` is built without PSRAM support. One image
for both boards was the plan, but it does not work, for these reasons:

- **The PSRAM's pins are fixed when the image is built, and the two boards
  disagree on them.** This board's PSRAM is on GPIO18 (chip select) and
  GPIO5 (clock), not on ESP-IDF's GPIO16/17. Tasmota's `tasmota32-zbbrdgpro`
  build sets `CONFIG_D0WD_PSRAM_CS_IO=18` and `CONFIG_D0WD_PSRAM_CLK_IO=5`.
  On the HMG-01 Plus those pins are the LAN8720's MDIO and its power
  switch. ESP-IDF probes for PSRAM on them at every boot, before the
  firmware runs.
- **The board must be known before the first pin is driven.** The HMG-01
  Plus's radio reset (GPIO16) and Ethernet pins are this board's radio
  UART, bootloader line, LED, RTC and button. Its updater (Ethernet) would
  drive them too.
- **The no-PSRAM image builds its memory decisions in.** About 30 places
  in the gateway firmware, plus the Wi-Fi and lwIP buffer counts, are
  sized at build time for a board without PSRAM. Examples are one network
  interface at a time, smaller stacks, and the HTTP server started at
  boot. That sizing is what the HMG-01 Plus's device caps were measured
  with.
- **Rust atomics.** With PSRAM, the Rust heap moves to PSRAM, where the
  ESP32's S32C1I compare-and-set is not atomic between the cores. So a
  PSRAM image builds its Rust code with `-s32c1i`, and every atomic calls
  ESP-IDF's lock-checked functions. That is harmless but slower, and the
  HMG-01 Plus does not need it.
- **Chip revision.** Without the PSRAM cache workaround the image needs
  ESP32 revision 3 (`CONFIG_ESP32_REV_MIN_3`). This board has it; the
  lite images keep no minimum.

Measured (local build, ESP-IDF v5.5.1, the same source; CI prints its
own numbers in the `zbbp` job):

| Bytes | `zrh-lite-znp` (no PSRAM support) | `zrh-zbbp` (PSRAM support) | Difference |
|---|---:|---:|---:|
| App image | 2 782 256 | 2 781 616 | −640 |
| `.flash.text` + `.flash.rodata` | 2 669 088 | 2 663 416 | −5 672 |
| IRAM (`.iram0.text`) | 95 235 | 100 111 | +4 876 |
| Static internal DRAM (`.dram0.data` + `.bss`) | 33 288 | 33 708 | +420 |
| Left in the 2 880 KiB app slot | 166 864 | 167 504 | |

Its updater (Wi-Fi only, no Ethernet driver) is 831 056 B of the 896 KiB
factory slot; the HMG-01 Plus's is about 875 KB.

PSRAM support itself costs about 5 KB of IRAM (ESP-IDF's PSRAM driver)
and 0.4 KB of static DRAM. The PSRAM build leaves out the no-PSRAM
code paths (the Rust heap's counters, the exclusive network's
switching), so its flash is slightly smaller. On a board without PSRAM
the IRAM would be lost from the heap. The size was never the obstacle;
the pins, the board detection and the measured no-PSRAM sizing are.

## Board profile

`hub_core::profile::ZBBRIDGE_PRO` (console `board`). Tasmota's template
(below) lists the components by its own GPIO order: positions 0–5 are
GPIO0–5, then GPIO9, 10, 12–27, 6–8, 11 and 32–39. A component is its
Tasmota index × 32 plus the instance. The host test
`the_zigbee_bridge_pro_has_tasmotas_pins` decodes it.

```json
{"NAME":"Sonoff Zigbee Pro","GPIO":[0,0,576,0,480,0,0,0,0,1,1,5792,0,0,0,3552,0,320,5793,3584,0,640,608,32,0,0,0,0,0,1,0,0,0,0,0,0],"FLAG":0,"BASE":1}
```

| Function | ESP32 | Source |
|---|---|---|
| Radio UART | ESP32 TX GPIO19 → radio, radio → ESP32 RX GPIO23; 115 200 Bd 8N1, no flow control | template: Zigbee Tx (3552) / Zigbee Rx (3584); `cc2652_flasher.be` "Rx=23 Tx=19"; Tasmota's Zigbee docs: "Communication is always 115200 bps 8N1" |
| Radio reset | GPIO15, active low (the MTDO strap: pulled up at an ESP32 reset, so the radio stays out of reset) | template: Zigbee Rst 1 (5792); `cc2652_flasher.be` "Rst-1=15" |
| Radio ROM bootloader (BSL) | GPIO22 → the radio's DIO_8, active low, held across a reset | template: Zigbee Rst 2 (5793); `cc2652_flasher.be` "Rst-2=22", "reset the MCU with DIO_8 low"; `sonoff_zb_pro_flasher.be` CCFG `0xC5FE08C5` ("BSL … DIO_8 LOW") |
| LED (driven) | GPIO2, blue (Wi-Fi), on when low: the hub's state patterns ([lite-edition.md](lite-edition.md#led-and-button)) | template: LedLink_i (576); colour: discussion #14419 |
| LED, not driven | GPIO21, green (Zigbee), on when low | template: Led_i 1 (320) |
| Button S1 | GPIO27, pressed = low, internal pull-up on | template: Button 1 (32) |
| Buzzer | GPIO4, passive: held low from the first instructions, never sounded | template: Buzzer (480); "will need PWM" (#14419) |
| PSRAM | chip select GPIO18, clock GPIO5 (`firmware/zbbp/sdkconfig.defaults`); reserved, like flash GPIO6–11. The updater holds the chip select high and the clock low ([Known issues](#known-issues)) | Tasmota `platformio_tasmota_env32.ini`, env `tasmota32-zbbrdgpro`; #14419: "PSRAM CS: GPIO18 - PSRAM CLK: GPIO5 … GPIO 16/17 seem not connected" |
| RTC, not driven | a DS1302-type 3-wire RTC with a coin cell: CE GPIO14, SCLK GPIO25, I/O GPIO26 (Tasmota names GPIO25/26 "I2C SDA/SCL"; it is not I2C) | template (I2C SDA 640, SCL 608, User on GPIO13/14/33); #14419 (PCB reading) |
| Console | UART0 (GPIO1/GPIO3) on header J3, 115 200 Bd | |

Sources:

- Tasmota's template `Sonoff_ZBPro.autoconf`, in
  [`tools/fw_SonoffZigbeeBridgePro_cc2652`](https://github.com/arendst/Tasmota/tree/development/tools/fw_SonoffZigbeeBridgePro_cc2652).
  It is decoded on
  [templates.blakadder.com](https://templates.blakadder.com/sonoff_ZBBridge-P.html).
- Tasmota's radio flasher:
  [`cc2652_flasher.be`](https://github.com/arendst/Tasmota/blob/development/tasmota/berry/zigbee/cc2652_flasher.be)
  and
  [`sonoff_zb_pro_flasher.be`](https://github.com/arendst/Tasmota/blob/development/tasmota/berry/zigbee/sonoff_zb_pro_flasher.be).
- Tasmota's
  [`platformio_tasmota_env32.ini`](https://github.com/arendst/Tasmota/blob/development/platformio_tasmota_env32.ini).
- [Tasmota's Zigbee docs](https://tasmota.github.io/docs/Zigbee/).
- [Tasmota discussion #14419](https://github.com/arendst/Tasmota/discussions/14419).

Overrides of the radio wiring (`board set tx=… rx=… reset=… baud=…`)
apply at the next boot. Holding the button while the gateway starts
ignores them for that boot. The PSRAM's pins are refused there.

## What you need

- A **3.3 V USB-UART adapter**: CH340, CP210x, FTDI or similar. The web
  flasher's console sees these too.
- Dupont wires or a 5-pin header for **J3** (GND, GPIO0, RXD0, TXD0, 3V3)
  inside the case. Check the order on your board's silkscreen.
- A computer with Python 3 and esptool 5 (`pip install "esptool>=5,<6"`).
  With **esptool 4.x**, write the commands with underscores:
  `read_flash`, `erase_flash`, `write_flash`.
- The hub's files, from the release or a CI run (artifact
  `zbbp-firmware`, the same names). The web flasher lists them without an
  install button.
  - `zrh-zbbp-<version>-full.bin` is the whole 4 MB image, written at 0x0.
  - Or its parts:

    | File | Offset |
    |---|---|
    | `zrh-zbbp-<version>-bootloader.bin` | 0x1000 |
    | `zrh-zbbp-<version>-partitions.bin` | 0x8000 |
    | `zrh-zbbp-<version>-otadata.bin` | 0xE000 |
    | `zrh-safeboot-<version>-zbbp.bin` (the updater, Wi-Fi only) | 0x10000 |
    | `zrh-zbbp-<version>-app.bin` (also the file for updates) | 0xF0000 |

  Neither the bootloader nor the updater is the HMG-01 Plus's: this
  board's are built for its pins.
- For the radio: Tasmota's `tasmota32-zbbrdgpro.factory.bin` and the
  coordinator firmware, both from Tasmota ([step 2](#2-the-radio)).

Wiring:

- adapter GND to J3 GND;
- adapter TX to RXD0, adapter RX to TXD0;
- for esptool only: adapter 3V3 to 3V3, with the micro-USB unplugged
  (the ROM loader draws little);
- GPIO0 to GND **while the board powers up**: that starts the ESP32's ROM
  loader. Release it afterwards.

Every esptool command below needs that power-up with GPIO0 low (no
DTR/RTS reset on this board). In the commands, `PORT` is the adapter's
port.

## 1. Identify and back up (nothing is written)

```sh
esptool --chip esp32 -p PORT chip-id          # ESP32-D0WD-V3 (revision v3.x)
esptool --chip esp32 -p PORT flash-id         # expect "Detected flash size: 4MB"
```

Read the whole ESP32 flash **twice** (power-cycle with GPIO0 low before
each) and compare:

```sh
esptool --chip esp32 -p PORT -b 460800 read-flash 0 0x400000 zbbp-esp32-a.bin
esptool --chip esp32 -p PORT -b 460800 read-flash 0 0x400000 zbbp-esp32-b.bin
cmp zbbp-esp32-a.bin zbbp-esp32-b.bin        # Windows: fc /b zbbp-esp32-a.bin zbbp-esp32-b.bin
```

Keep `zbbp-esp32-a.bin`: it holds SONOFF's firmware with its settings
(Wi-Fi password, eWeLink pairing) and is private, so never share it. It
is the way back for the ESP32.

## 2. The radio

**SONOFF's own radio firmware is not usable.** It answers Z-Stack's MT
protocol at 115 200 Bd. In Tasmota's log (#14419) its `SYS_VERSION` reads
MT 2.7.11 with build revision 0 ("The pre-flashed version is ZNP
2.7.11"). No published Z-Stack 3.x.0 coordinator build reports revision
0, so the hub's ZNP backend refuses it at the first session: "the NCP's
Z-Stack reports no build revision (…): a vendor's own radio firmware, not
a Z-Stack 3.x.0 coordinator build; flash one, …". Tasmota users also
report that devices do not pair on it.

The radio needs a **Z-Stack 3.x.0 coordinator built for this module**:
Tasmota's `SonoffZBPro_coord_<date>.hex`. These are Koenkk's
`CC1352P2_CC2652P_launchpad_coordinator` builds with the radio's
bootloader pin set back to DIO_8, the one wired to the ESP32's GPIO22.
Take **`SonoffZBPro_coord_20240710.hex`** (Koenkk's 20240710, the build
the hub's ZNP backend is verified with) from
[`tools/fw_SonoffZigbeeBridgePro_cc2652`](https://github.com/arendst/Tasmota/tree/development/tools/fw_SonoffZigbeeBridgePro_cc2652).
Tasmota's PR for the 20240710 file calls its bootloader patch untested.
The 20230507 build is the one reported working; it runs on the hub with
a warning (older than 20240710).

**Do not flash Koenkk's unpatched images.** They move the bootloader pin
to DIO_15, which is not wired on this board, so the radio could only be
reflashed with an external probe afterwards.

The radio firmware is not part of the hub's releases. The TI SDK's
license is "without modification" for binaries, and Tasmota's files have
no stated license, so get them from their sources.

There are two ways to flash it.

**From the hub** (the simplest; untested on hardware):

1. Install the hub first ([step 3](#3-the-esp32-the-hubs-lite-edition))
   and set its Wi-Fi.
2. In Settings › **Zigbee radio firmware**, upload
   `SonoffZBPro_coord_20240710.hex`.

The hub then:

- resets the radio into its ROM bootloader through DIO_8 (GPIO22 low).
  SONOFF's firmware keeps that entry enabled: Tasmota's flasher and its
  dump use it too;
- refuses a file whose bootloader pin is not DIO_8 low before it writes
  anything, as Tasmota's `check()` does;
- writes the file, compares the chip's CRC32 with the file's, and
  restarts on the new firmware.

SONOFF's firmware gives the hub no session, so there is no network to
back up: the page says so and asks before it writes anyway. It takes
about a minute. If the upload is cut short, the radio waits in its ROM
bootloader: upload the file again. The hub does not read the radio's
flash out, so it makes no copy of SONOFF's firmware. Details:
[lite-edition.md](lite-edition.md#flashing-the-radio-from-the-hub).

**Through Tasmota**, before the hub. This way also gives a copy of
SONOFF's radio firmware (step 4):

1. Flash Tasmota over J3 (after step 1's backup):
   `esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 tasmota32-zbbrdgpro.factory.bin`,
   from [ota.tasmota.com](http://ota.tasmota.com/tasmota32/release/tasmota32-zbbrdgpro.factory.bin).
2. Power it up normally, join its access point, set its Wi-Fi, and open
   its web UI.
3. Upload `SonoffZBPro_coord_20240710.hex` with **Manage File System**.
4. Optionally back up the radio first. In **Berry Scripting Console**:
   `import sonoff_zb_pro_flasher as cc` then
   `cc.dump_to_file("cc2652-sonoff.bin")` (3 minutes). Then download that
   file: it is SONOFF's radio firmware, the radio's way back.
5. In **Berry Scripting Console**:

   ```berry
   import sonoff_zb_pro_flasher as cc
   cc.load("SonoffZBPro_coord_20240710.hex")
   cc.check()
   cc.flash()
   ```

   This takes 5–8 minutes. `check()` refuses a file whose bootloader pin
   is not DIO_8.
6. Tasmota's Zigbee status should then show `"MajorRel":2,"MinorRel":7`
   and the revision 20240710.

Step-by-step with pictures:
[NotEnoughTech](https://notenoughtech.com/home-automation/tasmota-on-sonoff-zb-bridge-pro/#flash).
A Zigbee network formed under Tasmota stays in the radio's NV: the hub
starts on it (`NcpNv`), and the network keeps its channel, PAN ID and
key.

## 3. The ESP32: the hub's lite edition

Over J3 with esptool, GPIO0 low at power-up before each command:

```sh
esptool --chip esp32 -p PORT erase-flash
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 zrh-zbbp-<version>-full.bin
```

Or write the parts:

```sh
esptool --chip esp32 -p PORT -b 460800 write-flash 0x1000 zrh-zbbp-<version>-bootloader.bin \
  0x8000 zrh-zbbp-<version>-partitions.bin 0xE000 zrh-zbbp-<version>-otadata.bin \
  0x10000 zrh-safeboot-<version>-zbbp.bin 0xF0000 zrh-zbbp-<version>-app.bin
```

The erase removes SONOFF's (or Tasmota's) table, settings and file
system. The hub starts with blank `nvs` and `hubdata`, and makes its API
token and its data at the first boot.

The web flasher does not install this board. It lists the release's
files and these steps; its console (115 200 Bd) works with the adapter.

**Flash layout:** the lite safeboot table, as on the HMG-01 Plus
([hmg01-plus.md](hmg01-plus.md#flash-layout)):

| Partition | Offset | Size |
|---|---|---|
| bootloader | 0x1000 | |
| partition table | 0x8000 | 4 KiB |
| `nvs` | 0x9000 | 20 KiB |
| `otadata` | 0xE000 | 8 KiB |
| `safeboot` (the updater) | 0x10000 | 896 KiB |
| `app` (`ota_0`) | 0xF0000 | 2 880 KiB |
| `hubdata` | 0x3C0000 | 256 KiB |

**Updates** come over Wi-Fi, without the adapter:

- Settings › Firmware in the web UI;
- Home Assistant's update entity;
- the console's `safeboot`.

The hub reboots into its updater (Wi-Fi only on this board). The updater
installs the signed release's `zrh-zbbp` app or an uploaded app file. It
refuses the lite images (`zrh-lite-*`: no PSRAM support, the HMG-01
Plus's pins); the HMG-01 Plus's updater likewise refuses `zrh-zbbp`.
Recovery: six quick resets in a row boot the updater, and the full image
over J3 installs everything again.

## 4. First boot

Remove the GPIO0 wire **and the adapter's 3V3**, keep its RX/TX/GND, power
the board from its **micro-USB** (a 5 V supply of 1 A or more), and open
the adapter's port at 115 200 Bd. A USB-UART adapter's 3.3 V output cannot
carry the ESP32's Wi-Fi: its radio calibration and transmit peaks take a
few hundred mA, and the board resets the moment Wi-Fi starts
(`phy_init: phy_version …` as the last line, then `rst:0x1
(POWERON_RESET)`; the updater, which starts Wi-Fi too, resets the same
way). After six such resets in a row the updater starts instead of the
hub; on micro-USB power it boots the hub again after 10 minutes without a
client, or at once with **Boot** on its page. With 0.6.0 that start fails
its PSRAM test: see [Known issues](#known-issues) for the way back. Expect:

```text
zrh-gateway … on SONOFF Zigbee Bridge Pro (untested), reset: power-on
SONOFF Zigbee Bridge Pro (untested): untested board profile (pins from vendor sources, not run on a unit)
app zrh-zbbp-<version> (ESP-IDF v5.5.6), chip model 1 package … rev v3.x, 2 cores, …
memory mode psram (… KiB PSRAM; the board has 2048 KiB)
flash 4096 KiB, table Ok(Lite), running app @0x0F0000, boot app @0x0F0000
NCP UART1: tx 19 rx 23 at 115200 Bd, no flow control
hub: application started on the ZNP backend
```

Then:

```text
info     firmware, memory, partitions, straps, hub status
board    the pins in use (buzzer: GPIO4 held low (silent))
net      Wi-Fi state
hub      the ZNP session, Zigbee network, devices, store
ncp bsl  the radio's ROM bootloader: chip ID, flash (352 KiB), IEEE (read only)
token    the API token for the web UI and Home Assistant
```

Wi-Fi: run `wifi set <ssid> <password>`, or after 30 s without a network
the hub opens the setup access point `zrh-zbbridge-pro-XXXX`. Join it from
a phone (it offers to sign in to the network and opens the page; else
open `http://192.168.71.1/`), pick the network, and hold the button (S1)
for 3–10 s when the page asks, until the blue LED blinks fast, then
release it; a short press opens joining instead. The page then shows the
hub's address and `http://zrh-zbbridge-pro-xxxx.local/`. Open it and get
the API token with the hub's button: click **Get the token with the hub's
button** on the token prompt and hold S1 3–10 s within a minute; the page
takes the token by itself (from a browser on the hub's subnet; one on another VLAN gets `forbidden`). `token` on the
console prints it too. Then add the hub to Home Assistant.

**What to check first**, in this order:

1. **Boot log.** The board is named, no panic, the reset reason is
   `power-on`, and `table Ok(Lite)`. "image requires chip rev" means the
   chip is older than revision 3; report it.
2. **PSRAM.** Look for `memory mode psram` with about 2 MB of PSRAM, and
   in `info` the PSRAM line.
   - `memory mode no-psram (0 KiB PSRAM; the board has 2048 KiB)` means
     PSRAM was not found on GPIO18/GPIO5. The hub then does not start;
     the console says why. Report the boot log's first lines (ESP-IDF's
     `esp_psram` messages).
3. **Radio on ZNP.** `hub` shows the ZNP session with Z-Stack 3.x.0 and
   build 20240710; the web UI's Network card shows it too.
   - "reports no build revision" means the radio still runs SONOFF's
     firmware: flash it from Settings › Zigbee radio firmware
     ([step 2](#2-the-radio)).
   - No answer at all: run `ncp bsl`. A chip ID means the wiring and the
     bootloader line are right and the firmware is the problem.
4. **Wi-Fi and the web UI.** `net` shows the station up with an address,
   or the setup access point when none is set.
5. **LED and button.**
   - The blue LED shows the hub's state; the green one stays off.
   - A short press of S1 opens joining (`button: pressed …` in the log).
   - Holding S1 at power-up ignores board overrides.
   - The buzzer stays silent.
6. **Updater.** Run `safeboot` on the console: the updater comes up on
   Wi-Fi with its page at `http://<address>/`, then reboots into the hub.
   With 0.6.0 that reboot fails its PSRAM test
   ([Known issues](#known-issues)); with the fix, the boot log shows
   `zbbp_psram:` and `SPI SRAM memory test OK`.

## Known issues

### 0.6.0: the PSRAM fails after a software reset

Seen on a unit with `zrh-zbbp` 0.6.0 and its updater 0.1.1. After every
power-on the hub passed ESP-IDF's PSRAM memory test
(`esp_psram: SPI SRAM memory test OK`). Started by the updater with a
software reset (after 10 minutes without a client, its Wi-Fi up all the
time), the same image found the chip, then failed the test:

```text
rst:0xc (SW_CPU_RESET),boot:0x13 (SPI_FAST_FLASH_BOOT)
…
I (1134) esp_psram: Found 2MB PSRAM device
E (1591) esp_psram: SPI SRAM memory test fail. 65536/65536 writes failed, first @ 3F800000
E (1592) cpu_start: External RAM failed memory test!
abort() was called at PC 0x402844ff on core 0
```

The bootloader then takes the image's trial as failed and starts the
updater again: `hub firmware Some("zrh-zbbp-0.6.0") (Aborted), plan
Upload: 0.6.0 did not confirm itself`.

What is known:

- A software reset does not power the PSRAM off, and ESP-IDF v5.5.1's
  PSRAM driver for the classic ESP32 never resets the chip. It sends
  "exit quad mode", reads the ID in SPI mode, enters quad mode and sets the
  cache up (`components/esp_psram/esp32/esp_psram_impl_quad.c`,
  `esp_psram_impl_enable`). Its ESP32-S2/S3 drivers also reset the chip
  (0x66, 0x99) before they enter quad mode.
  The chip answered its ID in SPI mode and still failed every quad
  access. A chip merely left in quad mode is not the cause: the driver
  leaves quad mode before it reads the ID.
- 0.6.0's updater never touched the PSRAM's pins: its chip select (GPIO18,
  no pull at a reset) floated while the updater ran.
- Every way out of the updater ends in a software reset: **Boot**,
  **Install from GitHub**, an upload, and its own start of the hub after
  10 minutes. So do the hub's `restart` and `safeboot`. No log shows the
  hub restarting itself yet; treat `restart` as affected too. Only a
  power-cycle is known to clear the chip.

**Recovery**, until the board runs the fix: select the hub's slot over J3,
then power-cycle the board. The app at 0xF0000, `nvs` and `hubdata` stay
as they are.

1. Download `zrh-zbbp-0.6.0-otadata.bin` from the 0.6.0 release. It is
   the `otadata` of a USB install (8 KiB): its first sector selects
   `ota_0`, the hub's slot (sequence 1, valid, so no trial), the second is
   blank. It replaces the aborted entry, which the bootloader skips (with
   no other entry it starts the updater).
2. Wire J3 as for the install: micro-USB unplugged, the adapter's 3V3
   connected, GPIO0 to GND while the board powers up.
3. Write it:

   ```sh
   esptool --chip esp32 -p PORT write-flash 0xE000 zrh-zbbp-0.6.0-otadata.bin
   ```

4. Disconnect the adapter's 3V3 and the GPIO0 wire (keep RX, TX and GND
   for the log), then plug in the micro-USB. The bootloader loads the app
   at 0xF0000 without `Defaulting to factory image`, and the log shows
   `esp_psram: SPI SRAM memory test OK`.

Until the fix runs, restart the board only by unplugging it: no
`restart`, no `safeboot`, none of the updater's buttons. Let the hub run
at least 10 s before you unplug it again: six quicker restarts in a row
start the updater. If the hub
restarts over and over at `External RAM failed memory test!` (a valid
image boots again after an abort), unplug the micro-USB and plug it back.
If the updater comes up with "did not confirm itself", do the recovery
again.

**The fix** (after 0.6.0):

- The hub resets the PSRAM chip at every boot, between two runs of
  ESP-IDF's bring-up: "exit quad mode" (0xF5 in quad mode), then reset
  enable and reset (0x66, 0x99) in SPI mode, as ESP-IDF's ESP32-S3 driver
  does (`firmware/zbbp/components/zbbp_psram`). A quad write and read back
  of four 32-byte blocks before and after the reset goes to the log
  (`zbbp_psram:`); ESP-IDF's memory test still decides.
- If the memory test fails anyway, the image's next boot within seconds
  (a valid image restarting after the abort) leaves the PSRAM off instead
  of stopping at the test again: the console and the "PSRAM not detected"
  page for that boot; a power-cycle brings the PSRAM back.
- The updater (0.1.2 and later) holds the PSRAM's chip select high and
  its clock low from its first instructions; the levels stay through its
  software reset until the hub's bring-up takes the pins.

The fix reaches the hub as an app update. The updater's part needs the
updater written over J3 (`zrh-safeboot-0.1.2-zbbp.bin` or later at
0x10000; an app update leaves the updater as it is).

## Back to the original firmware

```sh
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 zbbp-esp32-a.bin
```

Do this over J3, with GPIO0 low at power-up. SONOFF's ESP32 firmware
expects SONOFF's radio firmware. Before that, upload the radio backup of
[step 2](#2-the-radio) (`cc2652-sonoff.bin`, a whole-flash image with
SONOFF's DIO_8 bootloader) in the hub's Settings › Zigbee radio firmware,
or bring it back through Tasmota's `cc2652_flasher`, or keep the
radio on Z-Stack for Tasmota, ZHA or Zigbee2MQTT.
