**English** | [Русский](egony-s3-mg21.ru.md)

# Egony S3-MG21: installing the hub

**Status: untested on hardware.** No S3-MG21 has run the hub yet. The
image (`zrh-s3-mg21`) and its updater build in CI with size and stack
gates. The pins come from Egony's V5LAN schematic and from the board
file's planned harness (sources below). The release lists the image as
experimental and untested, and the web flasher asks before it installs
it. Keep the backup this page makes: it is the way back. A V5LAN rev1.1S,
which has no CH340C, has run the hub with this harness and its console on
the Super Mini's USB-C: its image is `zrh-s3-mg21-usj`
([below](#v5lan-rev11s-without-the-ch340c)).

The S3-MG21 is Egony's V5LAN coordinator carrier with an **ESP32-S3FH4R2
Super Mini** as its network module, in place of the Ebyte NT1 or a
WT32-ETH01. It has:

- the Super Mini's **ESP32-S3FH4R2**: **4 MB** of flash (DIO, 80 MHz) and
  **2 MB of quad PSRAM** in the package, Wi-Fi only (no Ethernet);
- the carrier's **Ebyte E104** radio module, an **EFR32MG21** with a
  Gecko bootloader, running an EmberZNet NCP;
- the carrier's **CH340C** on the S3's UART0: the console and the
  flashing port, through the carrier's USB-C;
- the Super Mini's BOOT button (GPIO0): the hub's button.

The hub's image for it is **`zrh-s3-mg21`** (`firmware/s3mg21`): the
gateway firmware (`firmware/gateway`) with the **EZSP backend** alone, on
the S3's 4 MB safeboot table (`firmware/hub/partitions-4mb.csv`) with its
own bootloader and its own updater. Its board id is `s3-mg21`: the host
name and the setup access point are `zrh-s3-mg21-xxxx`. It has the MQTT
bridge (its own client), the Zigbee device OTA server for images a client
streams, and the radio's firmware update through its Gecko bootloader.
It has no TLS (updates come through the updater), no remote radio, no
advanced console, and the catalog on demand only (256 KiB `hubdata`).

## Wiring

From the board file (`boards/boards/egony/s3-mg21.toml`; the harness is
planned, not yet measured on a unit):

| Signal | ESP32-S3 | V5LAN | EFR32MG21 |
|---|---|---|---|
| NCP TX (UART1) | GPIO1 | NT1 pin 8 (TXD) | PA05 (RX) |
| NCP RX (UART1) | GPIO2 | NT1 pin 9 (RXD) | PA06 (TX) |
| RTS (to the radio's CTS) | GPIO4 | NT1 pin 7 (RTS) | PB01 (CTS) |
| CTS (from the radio's RTS) | GPIO5 | NT1 pin 11 (CTS) | PB00 (RTS) |
| Radio reset, active low, 100 ms | GPIO6 | ESP_IO pin 6 (RST_Z) | nRST |
| Gecko bootloader entry, active low | GPIO7 | ESP_IO pin 5 (FLASH_Z) | PA00 |
| Console TX (UART0) | GPIO43 | ESP_UART pin 1 (to the CH340C's RX) | |
| Console RX (UART0) | GPIO44 | ESP_UART pin 2 (from the CH340C's TX) | |
| Power | 5V | ESP_IO pin 12 (5 V), or 3V3(OUT) from NT1 pin 1 (3.3 V) | |
| Button (BOOT), active low | GPIO0 | | |

The NT1 socket's RST pad is not connected on rev1.1: the radio's reset
comes from the ESP_IO header. The NCP link runs at **115 200 Bd with
RTS/CTS hardware flow control**; the hub turns the flow control off while
the radio's Gecko bootloader runs. The Super Mini's own USB-C stays
unplugged while the V5LAN powers it (especially when it feeds 3.3 V into
3V3(OUT)). Its WS2812 LED (GPIO48) is not driven.

## The radio's firmware

The hub expects an **EmberZNet NCP** on the E104 with **hardware flow
control (RTS/CTS) at 115 200 Bd**, as Egony's firmware for the board.
The EZSP backend speaks **EZSP 8 to 18** (EmberZNet 6.7 to 8.2), checked
against the SDK sources ([ezsp-backend.md](ezsp-backend.md#versions)); a
newer NCP is accepted with the EZSP 18 layout, unverified. An older one
(before EZSP 8) is refused.

A network the radio already stores (from Zigbee2MQTT, ZHA or another
hub) is not brought up by the hub on its own: Settings › Network shows it
as held, with **Adopt network** and **New network**
([ezsp-backend.md](ezsp-backend.md#stored-networks)).

**From the hub** (untested on hardware): Settings › **Zigbee radio
firmware** takes a `.gbl` file. The file goes up twice, as on the
ZB-GW03 ([zb-gw03.md](zb-gw03.md#the-radios-firmware-from-the-hub)):
first checked (a plain EFR32MG21 application image from 0x4000, its
vector table an MG21's; no bootloader upgrade), then written while it
uploads again. Before the write the hub backs up the network the radio
holds, resets the radio into its Gecko bootloader (GPIO7 low across a
GPIO6 reset pulse) and reads its menu. A plain image goes only to an open
bootloader (2.0 or newer); otherwise the hub starts the old firmware,
nothing written. This board has no pinned image: the page offers no
online install.

## Install

You need the V5LAN's USB-C port (the CH340C) and, for esptool, esptool 5
(esptool 4.x spells the commands with underscores). The harness has no
DTR/RTS reset line: **hold the Super Mini's BOOT button, press and release
its RESET button, then release BOOT** to start the ROM loader, before the
web flasher connects and before every esptool command.

1. **Back up** the whole flash twice and compare the copies:
   `esptool --chip esp32s3 -p PORT -b 460800 read-flash 0 ALL s3mg21-a.bin`,
   then `s3mg21-b.bin`.
2. **Web flasher**: pick the Egony S3-MG21, confirm that the board is
   untested, choose the CH340C's port. It erases the flash and writes the
   full image, then offers Wi-Fi through Improv Serial. Press RESET after
   the install.
3. **Or esptool**:
   `esptool --chip esp32s3 -p PORT erase-flash`, then
   `esptool --chip esp32s3 -p PORT -b 460800 write-flash 0x0 zrh-s3-mg21-<version>-full.bin`
   (the whole 4 MB). The parts: `zrh-s3-mg21-<version>-bootloader.bin` at
   0x0, `-partitions.bin` at 0x8000, `-otadata.bin` at 0xE000,
   `zrh-safeboot-<updater version>-s3mg21.bin` at 0x10000, `-app.bin` at 0xE0000.

## First boot

The console is on the same port at 115200 8N1: `wifi set <ssid>
<password>` joins your Wi-Fi, `token` prints the API token. Without Wi-Fi
settings the hub opens its setup access point `zrh-s3-mg21-XXXX`. Then
the web UI is at `http://zrh-s3-mg21-xxxx.local/` or at the address your
router shows. A short press of BOOT opens the network for joining.

## Updates

Settings › Firmware or Home Assistant's update entity: the hub reboots
into its updater (`zrh-safeboot` for this board, the `factory` slot),
which installs the release from GitHub or the uploaded app file
(`zrh-s3-mg21-<version>-app.bin`) and boots it on trial
([safeboot.md](safeboot.md)). It takes `zrh-s3-mg21-` images for 4 MB
only: a Thread BR board's `tbr-hub` image is refused. The updater logs on
UART0 too. Its USB upload (`tools/safeboot-upload.py`) is on the S3's
USB-Serial-JTAG, the Super Mini's own USB-C: **use it only with the
V5LAN unpowered or the Super Mini off the carrier**, never while the
carrier feeds the module (two supplies on one rail, especially with the
3.3 V wiring). With the board assembled, recover over the CH340C with
esptool through the ROM loader (hold BOOT, press RESET) instead.

## V5LAN rev1.1S without the CH340C

On the **V5LAN rev1.1S** the CH340C is not fitted (its 16-pin footprint
is empty): the carrier's USB-C is power only and nothing reaches the S3's
UART0. The console is the S3's own **USB-Serial-JTAG**, the Super Mini's
USB-C. ESP-IDF fixes its console when the image is built, so this
revision has an image of its own, **`zrh-s3-mg21-usj`**
(`firmware/s3mg21-usj`): `zrh-s3-mg21` with the same features, table and
radio side, its console, logs and USB install on the Super Mini's USB-C.
Its board file is `boards/boards/egony/s3-mg21-usj.toml`, its board id
`s3-mg21-usj` (host name and setup access point `zrh-s3-mg21-usj-xxxx`),
its updater `zrh-safeboot-<updater version>-s3mg21-usj.bin` (the feature
`board-s3mg21-usj`: its console and the USB upload on the same port).

**Status: field-reported.** kirovilya's V5LAN rev1.1S with an
ESP32-S3FH4R2 Super Mini ran an equivalent build, `zrh-s3-mg21` with
ESP-IDF's console on USB-Serial-JTAG (zigbee-rs-hub#351): the hub works,
and the console enumerates on the Super Mini's USB-C and takes commands.
No full checklist yet ([questions](#questions-for-the-first-run)); the
release image itself and the radio's update from the hub are not yet
confirmed on it.

- **Wiring**: the table [above](#wiring) without the two console rows
  (no UART0 wire).
- **Power**: the 5 V wiring (the Super Mini's 5V pin to ESP_IO pin 12,
  not 3.3 V into 3V3(OUT)) and one USB-C at a time. While the Super
  Mini's port is connected to a computer (the console, an install), leave
  the V5LAN's USB-C unplugged: the 5 V wire joins the two supplies.
- **Install**: the same steps as [above](#install) on the Super Mini's
  USB-C port. esptool resets the S3 into its ROM loader through it; if the
  port does not show up (another firmware turned it off), hold BOOT, press
  and release RESET, then release BOOT. The web flasher lists the image as
  the S3-MG21 on a V5LAN rev1.1S; it writes
  `zrh-s3-mg21-usj-<version>-full.bin` (or esptool the parts at the same
  offsets as above). It offers no Improv Wi-Fi setup: the port
  re-enumerates when the S3 resets.
- **First boot**: the console on the Super Mini's USB-C (any serial
  terminal; `wifi set <ssid> <password>`, `token`), or the setup access
  point `zrh-s3-mg21-usj-XXXX`, then `http://zrh-s3-mg21-usj-xxxx.local/`.
- **Updates**: as [above](#updates); the updater logs and takes the USB
  upload on the same USB-C. Both updaters take `zrh-s3-mg21-` images, so
  an app file of the other image installs too: the two differ only in
  their console port.

## Size

CI builds the image and gates it: the app within the 2 944 KiB app slot
with at least 64 KiB left, the updater within its 832 KiB slot, and the
stacks of the main task, the hub's start, the app, the EZSP worker, the
network thread, the HTTP server and the radio's flasher.

CI's numbers (ESP-IDF v5.5.6): the app image is 2 913 280 B, 101 376 B left in
its slot; the updater (`zrh-safeboot`, `board-s3mg21`) is 828 288 B of
832 KiB. To keep the 64 KiB with the updater's own install
([safeboot.md](safeboot.md#updating-the-updater)), the image is built
without panic locations (`-Zlocation-detail=none` in
`firmware/s3mg21/.cargo/config.toml`, about 56 KB, as `zrh-gw03`): a
crash report's panic message names no file and line
([crash-reports.md](crash-reports.md)); its backtrace and the release's ELF
archive still locate the panic.

Both console variants leave mbedTLS's SHA-512 and GCM out of the app
(about 2.9 KB on ESP-IDF 5.5.6). WPA2-Personal and protected management
frames retain SHA-1, SHA-256 and AES-CMAC. Ed25519 uses its own SHA-512
in Rust, and the updater keeps its separate HTTPS configuration. ARIA is
left out too, by `zrh-gw03`'s component `firmware/gw03/mbedtls_lite`, and
lwIP's outgoing IP fragmentation, which the hub never needs. Names in
`.local` (an MQTT broker's) are still looked up.

As in the other ESP32 and ESP32-S3 images, C's printf and scanf come without floating point
(16 KB; `firmware/espapp/src/nofloat.rs`): the hub formats and parses its
numbers in Rust, and no ESP-IDF code in the images prints one.

## Questions for the first run

- Do the radio's UART, RTS/CTS, reset and bootloader entry work on the
  planned pins? Does the EZSP session start (`ncp ezsp info` in a
  bring-up boot)?
- Which Gecko bootloader version does the E104 have (`ncp bootloader`)?
- Does the hub find PSRAM, and do Wi-Fi, the setup access point and the
  web UI come up?
- Do an update through the updater and the radio's update from the hub
  work end to end?

## Sources

- egony/EFR32_Zigbee_Devices: `images/V5LAN_Schematic.png` and
  `V5LAN_Layout.png` (V5LAN rev1.1): the E104's UART, RTS/CTS, nRST and
  PA00 (FLASH_Z); the NT1 socket's 3.3 V and its unconnected RST pad; the
  ESP_IO header's pins 5 and 6.
- egony/EFR32_Zigbee_Devices: `firmware/ESP32/Egony_Gateway_2025-04-26.yaml`
  (the WT32-ETH01 variant of the same board): 115 200 Bd with hardware
  flow control.
- Espressif's ESP32-S3 datasheet and the ESP32-S3FH4R2 Super Mini's
  pinout.
