**English** | [Русский](zb-gw03.ru.md)

# eWeLink ZB-GW03: installing the hub

**Status: field-reported (0.7.x).** A tester's ZB-GW03 runs the hub
(0.7.x); its radio was reflashed over SWD with an open Gecko bootloader
3.2.1 and EmberZNet 9.0.2 (EZSP 18, see
[open bootloader](#open-bootloader-reflashed-over-swd)). There is no full
checklist yet, so the release still lists the image as experimental. The
image (`zrh-gw03`) and its updater build in CI with size and stack gates,
and the board profile is host-tested against Tasmota's template. The pins
come from Tasmota's template and from a unit's Tasmota 9.5.0.8 settings
(sources below). Keep the backup this page makes: it is the way back.
Has yours run it? See [Report a problem](../README.md#report-a-problem).

The ZB-GW03 is also sold as the EACHEN eWeLink ZbBridge Pro (Ethernet) and
the SmartWise Zigbee Bridge Pro; this page was written for board
ZB-GW03-V1.2 (the radio's firmware differs on V1.4: [board
revisions](#board-revisions-and-the-radios-firmware)). It has:

- an **ESP32-D0WDQ6-V3** (revision 3) with **4 MB** of flash (Zbit) and
  **no PSRAM** (none in the package, none on the board);
- a **LAN8720** Ethernet PHY;
- a CoolKit **SM-011** radio module: an **EFR32MG21A020F768IM32** with
  Silicon Labs' Gecko Bootloader (1.3.x on V1.2, 1.9.x on V1.4), running
  an EmberZNet NCP;
- a T24C512A I²C EEPROM (Tasmota keeps its Zigbee devices there; the hub
  does not use it);
- two LEDs and a pinhole button;
- USB-C for power only: the ESP32's UART0 is on debug pads, there is no
  USB-serial chip.

The hub's image for it is **`zrh-gw03`** (`firmware/gw03`): the lite
edition ([lite-edition.md](lite-edition.md)) with the **EZSP backend
alone** (gateway feature `lite-ezsp`):

- no ZRHP host core, no ZNP;
- none of the Dongle Max's MG24 tools, no `files` region;
- no MQTT and no TLS;
- Ethernet or Wi-Fi, one at a time;
- data on the 256 KiB `hubdata` partition;
- updates through its updater on the lite safeboot table.

## The radio first: EmberZNet 6.7 or newer

The hub's EZSP backend speaks **EZSP 8 and newer** (EmberZNet 6.7 and
newer; `hub_ezsp::ezsp::version`, docs/ezsp-backend.md). EZSP 13
(EmberZNet 7.4) and EZSP 9 (EmberZNet 7.1.1, on other sticks) are the
versions verified on hardware; EZSP 8
(EmberZNet 6.7.8, Tasmota's image) is supported from the SDK sources and
the simulator, **not yet verified on a unit**: the hub's log then says
`EZSP 8 is supported from the SDK sources and the simulator, not yet
verified on hardware`. Older radios (EZSP 7 and below, EmberZNet ≤ 6.6)
are refused with `NCP speaks EZSP 7, at least 8 (EmberZNet 6.7) is
required`, and the hub does nothing on the radio.

You cannot build your own image for this radio: its stock Gecko bootloader
takes only images signed (and encrypted) with the key of its board
revision. The one way out is to replace that bootloader over SWD with an
open one: [a third state](#open-bootloader-reflashed-over-swd), with its
own risks.

### Board revisions and the radio's firmware

| Board | SM-011 bootloader | Images it takes | With the hub |
|---|---|---|---|
| **ZB-GW03 V1.2** | Gecko Bootloader 1.3.x, SONOFF ZBBridge's key | Tasmota's `ncp-uart-sw_6.7.8_115200.ota` (EmberZNet 6.7.8, EZSP 8) and `ncp-uart-nsw_6.7.9`; nothing newer is signed for it | **`ncp-uart-sw_6.7.8`**: supported, not yet verified on hardware. CoolKit's 7.4.x images are refused by this bootloader (GBL error 0x50, a key mismatch) |
| **ZB-GW03 V1.4** | Gecko Bootloader 1.9.x, CoolKit's key | CoolKit's builds from [xsp1989/zigbeeFirmware](https://github.com/xsp1989/zigbeeFirmware/tree/master/firmware/ZigbeeBridge_SM-011-signed/EZSP), folder `ZigbeeBridge_SM-011-signed/EZSP` | **`ncp-uart-sw-7.4.5.0_115200.ota`** (EZSP 13, the version the hub's backend is verified with) |
| **Either, reflashed over SWD** ([open bootloader](#open-bootloader-reflashed-over-swd)) | Gecko Bootloader 2.0 or newer, open (Nerivec's `easyiot_zb-gw04_bootloader`, 3.x) | plain EFR32MG21 images: Nerivec's `easyiot_zb-gw04-1v1_zigbee_ncp_…_115200_sw_flow.gbl` | **EmberZNet 8.2.2.0** (Nerivec's stable release, EZSP 18) or 9.0.2 (its pre-release, EZSP 18) |

The bootloader's menu names its version (console `ncp bootloader` in a
bring-up boot: `Gecko Bootloader v1.3.1` or `v1.9.1`); the board's print
names the revision. The V1.4 images (CoolKit, xsp1989):

| File | EmberZNet | EZSP | With the hub |
|---|---|---|---|
| `ncp-uart-sw-7.4.5.0_115200.ota` | 7.4.5 | 13 | **use this one** (V1.4): the version the hub's EZSP backend is verified with (the Dongle Max's) |
| `ncp-uart-sw_7.4.3.0_115200.ota` | 7.4.3 | 13 | works too |
| `ncp_uart_sw-9.1.2.0_115200.ota` | 9.1.2 | newer than the hub verifies | refused (`not among the verified versions`) |
| `ncp-uart-sw_6.x`, `ncp-uart-nsw_6.5.5` | 6.x | 8 or older | 6.7 and newer: supported (EZSP 8); 6.5.5: refused |

The `ncp-uart-sw` images use software flow control (XON/XOFF) at 115 200
Bd. That is what this board needs: the module's RTS/CTS pins are not wired
to the ESP32. The hub's ASH link handles XON/XOFF. An `nsw` image has no
flow control at all: prefer the `sw` one.

**Flash it through Tasmota, before the hub, without opening the case:**

1. A V1.2 that runs Tasmota's Zigbee already has `ncp-uart-sw_6.7.8`:
   nothing to flash. Otherwise, in Tasmota's web UI open **Firmware
   Upgrade**. Under *Upgrade by file upload*, choose the board's image
   (V1.2: `ncp-uart-sw_6.7.8_115200.ota`; V1.4:
   `ncp-uart-sw-7.4.5.0_115200.ota`) and start the upgrade.
2. Tasmota recognises a radio image by its first byte. It resets the radio
   into its bootloader with its "Zigbee Rst 2" line (GPIO12) held low
   across a "Zigbee Rst 1" pulse (GPIO13), then sends the file over
   XMODEM. Expect a few minutes. Keep the power on.
3. Tasmota restarts. After 7.4.5 its Zigbee (a v8 host) no longer talks
   to the radio: that is expected, the hub takes over next.

Tasmota 9.5 is known to flash the module. Blakadder's page warns that
newer Tasmota builds fail (Tasmota issue #23001). If the upload is cut
short, the radio stays in its bootloader: upload the file again. A
network that Tasmota formed usually survives the update in the radio's
NVM3. The hub does not bring up a stored network its records do not own:
it stays off the air, and Settings › Network shows it as held (its
channel, PAN ID and child count) with two choices: **Adopt network**
(type `ADOPT`; `network/adopt`) brings it up as the hub's and imports the
devices the radio knows, **New network** forms another one over it
(docs/ezsp-backend.md "Stored networks"). The hub does not read Tasmota's
device list (in the EEPROM): devices then show up as they talk, or pair
them again.

The hub can flash the radio from its own web UI too, once installed:
[the radio's firmware from the hub](#the-radios-firmware-from-the-hub),
with the file from your computer or
[online](#online-install-the-pinned-image), without looking for the
file. That is also the way when Tasmota is already gone.

### Open bootloader (reflashed over SWD)

A third state of the radio: the SM-011's keyed bootloader replaced over
SWD with an open Gecko bootloader, which takes plain (unencrypted,
unsigned) images. One unit runs the hub this way. Its owner flashed, with a
J-Link, the bootloader and then the NCP of
[Nerivec/silabs-firmware-builder](https://github.com/Nerivec/silabs-firmware-builder)'s
pre-release `v2025.12.3-pre1`, both built for the ZB-GW04 USB stick (the
same EFR32MG21A020F768IM32):

- `easyiot_zb-gw04_bootloader_2025.12.3_3.2.1.gbl`: Gecko Bootloader
  3.2.1, UART XMODEM, not keyed;
- `easyiot_zb-gw04-1v1_zigbee_ncp_2025.12.3_9.0.2_115200_sw_flow.gbl`:
  EmberZNet 9.0.2, EZSP 18, XON/XOFF at 115 200 Bd.

The hub's EZSP session comes up on it (EZSP 18). Nerivec's latest stable
release, `v2025.6.2-update1`, has the same pair as
`easyiot_zb-gw04_bootloader_3.1.2.gbl` and
`easyiot_zb-gw04-1v1_zigbee_ncp_8.2.2.0_115200_sw_flow.gbl` (EmberZNet
8.2.2.0, EZSP 18).

**Why the ZB-GW04's builds fit.** Nerivec's manifests
(`manifests/easyiot/easyiot_zb-gw04_bootloader.yaml`, `…-1v1_zigbee_ncp.yaml`)
build the bootloader for USART0 with TX on PB01 and RX on PB00 at
115 200 Bd without flow control, and its GPIO activation (the
`bootloader_gpio_activation` component: the pin is read at every reset) on
**PA00, active low**. That is the SM-011's wiring: ESP32 GPIO2 → PB00,
PB01 → GPIO4, GPIO12 → PA00, GPIO13 → nRST. So the hub enters this
bootloader exactly as the keyed one (PA00 low across a reset pulse) and
needs no EZSP `launchStandaloneBootloader`. Its NCP images are the `1v1`
`sw_flow` ones: XON/XOFF, as the board needs (RTS/CTS are not wired).

**Risks. Read them before you start.**

- You open the case and solder to or clip onto the module's SWD lines
  (SWCLK = PA01, SWDIO = PA02, with GND, 3.3 V and nRESET): small pads
  next to a live board. Find them on your unit with a meter. The probe
  senses 3.3 V (VTref) and powers nothing; the board runs from its USB-C.
- **There is no way back to the keyed bootloader** unless you read the
  whole flash first. Neither CoolKit nor SONOFF publishes it, and the hub
  never writes a bootloader. After the swap, CoolKit's and Tasmota's
  sealed images may no longer load: the open bootloader takes them only
  if it finds their key, and nothing guarantees that.
- If the module refuses to be read over SWD (debug-locked), unlocking it
  erases the whole flash: no backup is possible, and the keyed bootloader,
  its keys and the radio's network are gone for good. Stop there if a
  backup matters to you.
- A wrong or interrupted bootloader write leaves a radio that does not
  start until it is written again over SWD.

**Steps** (a J-Link with SEGGER's J-Link Commander, or Silicon Labs'
Simplicity Commander, which drives the same probe):

1. Save a network backup first (the web UI's **Download backup**: the
   network's keys and devices), as for any radio update.
2. Unplug, open the case, wire the probe: GND, VTref to the module's
   3.3 V, SWCLK, SWDIO and, if you can, nRESET. Hold the ESP32 in its ROM
   loader (GPIO0 to GND at power-up) so that nothing resets the radio
   meanwhile. Power the board from its USB-C.
3. **Read the whole flash** (768 KiB) and keep the file, twice, and
   compare the two: `JLinkExe -device EFR32MG21A020F768IM32 -if SWD
   -speed 4000`, then `connect` and `savebin sm011-full.bin 0x0 0xC0000`
   (Simplicity Commander: `commander readmem --device
   EFR32MG21A020F768IM32 --range 0x0:0xC0000 --outfile sm011-full.bin`).
   This file is the only way back: written whole at 0x0, it restores the
   keyed bootloader, its keys, the old firmware and its network.
4. **Write the bootloader** at 0x0 (16 KiB, below the application at
   0x4000). The `.gbl` holds it as a bootloader-upgrade record whose data
   follow an 8-byte version and address (address 0). Simplicity Commander
   writes a `.gbl`'s contents over SWD, or take the bytes out with a few
   lines of Python and write the binary:

   ```python
   import struct, sys
   d = open(sys.argv[1], "rb").read(); o = 0
   while o + 8 <= len(d):
       tag, n = struct.unpack_from("<II", d, o)
       if tag == 0xF50909F5:  # bootloader: version, address, data
           assert struct.unpack_from("<I", d, o + 12)[0] == 0
           open("bootloader.bin", "wb").write(d[o + 16:o + 8 + n]); break
       o += 8 + n
   ```

   then `loadbin bootloader.bin 0x0` in J-Link Commander (or `commander
   flash bootloader.bin --address 0x0 --device EFR32MG21A020F768IM32`).
5. **Write the NCP**: `commander gbl3 parse
   easyiot_zb-gw04-1v1_zigbee_ncp_8.2.2.0_115200_sw_flow.gbl --app ncp.s37`
   and `commander flash ncp.s37 --device EFR32MG21A020F768IM32`. Or leave
   the old application in place and let the hub write the NCP through the
   new bootloader (below). Do not mass-erase: the radio's network in NVM3
   stays.
6. Reset the radio, release GPIO0, power-cycle the board and start the
   hub. Its log shows the EZSP session (EZSP 18 for 8.2.2.0 and 9.0.2); in
   a bring-up boot `ncp bootloader` prints the new bootloader's menu
   (version 3.x).

**Updates afterwards** go through the hub, as below. Settings › Zigbee
radio firmware takes a plain `easyiot_zb-gw04-1v1_zigbee_ncp_…_115200_sw_flow.gbl`
from your computer. The first pass checks it for this chip (next section);
the write enters the bootloader with PA00, reads its version from the menu
and sends a plain image only to an open bootloader (2.0 or newer).
`ncp/update/status` (and `hub/system` `ncp_update`) says what this radio
takes: `takes` is `sealed` (a keyed 1.x), `sealed_or_plain` (an open
bootloader) or `unknown` (no update has seen its menu yet), and
`takes_rule` says it in words. The version comes from the last update's
menu, so on a radio reflashed after an earlier update the record may
still name 1.9.x: the check then passes a plain image anyway and says so
(`refused`), and the write reads the menu again before it sends
anything. The online list has Nerivec's stable 8.2.2.0 for this state, as a
link to download ([online install](#online-install-the-pinned-image)).
A bootloader is never written by the hub: a newer bootloader goes over
SWD again.

## The radio's firmware from the hub

**Untested on hardware**: the two passes and the transfer run against
`hub_core::gecko`'s simulated Gecko bootloader only.

In the web UI open Settings › **Zigbee radio firmware** (EFR32MG21),
choose the `.ota` (or `.gbl`) file and click **Upload**. The card is
there from the hub's start, also while the radio gives the hub no EZSP
session (a radio left in its bootloader, or one older than EmberZNet
6.7): it is the way out then. The hub has no room to store the file, so
it goes up twice:

1. **Checked, nothing written.** The hub reads the whole file through its
   GBL validator. It must be a sealed image: the header says encrypted
   and signed, then one encryption init, encrypted data whose lengths add
   up to the init's, one signature, the end tag with the file's CRC-32,
   nothing after it.
   That is exactly the layout of CoolKit's files and of Tasmota's
   `ncp-uart-sw_6.7.8`. Or a plain image for an
   [open bootloader](#open-bootloader-reflashed-over-swd): a Zigbee
   application whose program records stay inside the MG21's application
   area (from 0x4000, above the 16 KiB bootloader, up to 0xB0000: the top
   64 KiB hold NVM3 and the bootloader's key page), whose vector table at
   0x4000 is an MG21's (the stack pointer in its 64 KiB of RAM, the reset
   handler inside the area), the end tag's CRC-32, at most 768 KiB.
   Anything else is refused before the radio is touched: a bootloader
   upgrade (always, whatever the bootloader), an image for another chip
   (the Dongle Max's MG24, a zigbee-rs NCP), an OpenThread RCP, a
   compressed or encrypted-only file, a truncated file or a file with
   extra records. The hub keeps the CRC-32 of every 4 KiB block. The page
   then asks whether to write it.
2. **Written while it uploads again.** The hub first backs up the network
   the radio holds and keeps it, as a TI radio's update does. A radio
   that does not answer the hub (one left in its bootloader, or one older
   than EmberZNet 6.7, EZSP before 8, which the hub refuses) gives no
   backup: the page then asks to go on without one. The hub then
   resets the radio into its Gecko bootloader (GPIO12 low across a GPIO13
   pulse) and takes its menu. If that fails, the radio is reset into its
   old firmware and nothing was written. The menu's version decides
   whether the bootloader gets the file: a plain image only an open
   bootloader (2.0 or newer), a pinned image only the bootloaders its
   entry names. Otherwise the hub starts the old firmware (`2. run`),
   nothing written, and restarts on it. Then the page uploads the file
   again, and each 4 KiB block goes to the bootloader over XMODEM only once
   it is complete and equal to the checked one. A different file stops
   before its first different block reaches the radio. The bootloader
   decrypts a sealed image and checks CoolKit's signature itself; a plain
   image goes up to its end tag (padding after it is not sent). Then the
   hub starts the new firmware and restarts on it.

EmberZNet keeps its network in the radio's NVM3 across such an update, so
the hub normally finds its own network there again and brings it up (a
network the hub did not own before stays held, as above). The kept backup goes onto the radio
only if the new firmware has no network (Settings › Zigbee radio firmware
shows the restore). Keep the page open and the power on: about 30 s for
the check, about a minute for the write.

**If it fails during the write** because the bootloader refused the
image's key (`GBL: key error`, 0x50), nothing was written: the bootloader
checks the key at the image's start, before any program data. The hub then
asks it to start the old firmware (menu `2. run`), checks that it answers
(an ASH reset), and restarts on it. Every other failure (the page closed, a
block that differs, a signature or CRC the bootloader refuses at the end, a
power cut) may have overwritten part of the old firmware, so the hub does
not start it: Silicon Labs' bootloader may jump into a half-written
application. The radio waits in its bootloader, and the hub says so. Upload
the file again: the next attempt enters the bootloader the same way and
cancels a transfer still waiting. The bootloader itself is never written.
The console's `ncp update` prints the last update and the bootloader's
version, and in a bring-up boot `ncp bootloader` prints the bootloader's
menu.

**`GBL: key error` (0x50) or `signature check failed` (0x45)**: the image
is signed for another bootloader, i.e. another board revision (after 0x45
the radio stays in its bootloader: upload the right image). The SM-011
of a ZB-GW03 V1.2 has Gecko bootloader 1.3.x and takes only Tasmota's
`ncp-uart-sw_6.7.8_115200.ota`. A V1.4 has 1.9.x and takes CoolKit's
`ncp-uart-sw-7.4.5.0_115200.ota`. The hub's message names the radio's
bootloader version and the image to use.

### Online install: the pinned image

**Untested on hardware**, as the upload above.

Settings › **Zigbee radio firmware** shows the firmware the radio runs
(`Running`, from the radio's EZSP version answer; `unknown` while the
radio does not answer the hub) and the image the hub recommends. When
they differ, it says **Available online** and offers **Install**.

The ZB-GW03's SM-011 comes in two revisions whose Gecko bootloaders take
images signed with different keys, and a third state after an SWD reflash:

| Board | Gecko bootloader | Takes | Pinned image |
|---|---|---|---|
| V1.4 | 1.9.x | CoolKit's builds (xsp1989/zigbeeFirmware) | `ncp-uart-sw-7.4.5.0_115200.ota`, EmberZNet 7.4.5.0 (EZSP 13), from [xsp1989/zigbeeFirmware](https://github.com/xsp1989/zigbeeFirmware/tree/f0cac398c30dacc60277a761ea1cba9089d78e11/firmware/ZigbeeBridge_SM-011-signed/EZSP) at commit `f0cac398c30d`; 235 580 B, SHA-256 `4b0f74cd01c61c9c402a0c14bfc490dbc7101615258d63a5027a636ebc697848` |
| V1.2 | 1.3.x (SONOFF ZBBridge's key) | Tasmota's 6.7.x only; CoolKit's images fail with `GBL: key error` (0x50) at the first block | `ncp-uart-sw_6.7.8_115200.ota`, EmberZNet 6.7.8 (EZSP 8), from [arendst/Tasmota](https://github.com/arendst/Tasmota/tree/f607152aa17cd5aa2e472b35239edc160b6474da/tools/fw_SonoffZigbeeBridge_ezsp) at commit `f607152aa17c`; 190 756 B, SHA-256 `b665638e4b0850b1bf3ff51b2edfeabefeae1040911904a2438253e875611b41` |
| Reflashed over SWD | 2.0 or newer (open) | plain EFR32MG21 images | **manual**: `easyiot_zb-gw04-1v1_zigbee_ncp_8.2.2.0_115200_sw_flow.gbl`, EmberZNet 8.2.2.0 (EZSP 18), Nerivec's stable release [`v2025.6.2-update1`](https://github.com/Nerivec/silabs-firmware-builder/releases/tag/v2025.6.2-update1); 213 908 B, SHA-256 `a99fe1a9d967ccebddba0ef3e547f2e7af3d5949b30fe77b1c756a13997fdcc6` |

The first two files come through `raw.githubusercontent.com`. The third is
a GitHub release asset: `github.com`'s download answers with a redirect
that carries no `Access-Control-Allow-Origin`, so no web page can fetch
it. The page shows its link instead of **Install**: download it, then
upload it as a file; the check names it (`known`) and the hub takes it
only from an open bootloader. The hub learns the
bootloader's version when an update enters the bootloader (its menu
prints it). It keeps that version in the update record (`ncp/update/status`
`update.bootloader`; the console's `ncp update`):

- **Version unknown** (no update yet): the page offers CoolKit's 7.4.5.0
  and says it needs a V1.4 (Gecko bootloader 1.9.x). On a V1.2 the
  bootloader refuses it at the first block, and it now knows the version.
- **1.9.x (V1.4)**: CoolKit's 7.4.5.0.
- **2.0 or newer (open)**: Nerivec's 8.2.2.0, as a link (above). A radio
  that already runs 8.2.2.0 or newer (9.0.2) is not offered it: the page
  offers no downgrade.
- **1.3.x (V1.2)**: the page says that this bootloader does not take
  CoolKit's image, and it offers Tasmota's 6.7.8 as the V1.2's
  **repair image** (for example for a radio left in its bootloader). It
  is not an upgrade: the hub runs on EmberZNet 6.7.8 (EZSP 8) only if its
  EZSP backend speaks EZSP 8 ([ezsp-backend.md](ezsp-backend.md)). The
  hub also refuses an online install whose image a known bootloader does
  not take (`ncp/update/begin` with `online`: `unsupported`).

1. Your browser downloads the file once and keeps it in memory. The hub
   itself has no TLS and no room for the file. The URL names a commit,
   not a branch, so the bytes cannot change behind the pin.
2. The page runs the same two passes as an upload. In the first pass the
   hub also computes the file's SHA-256 and takes the file only if its
   length and SHA-256 are the ones compiled into the hub
   (`hub_core::gecko::pinned`; `ncp/update/begin` with `online`). Any
   other bytes are refused before the radio is touched.
3. The second pass writes the file from the same copy in memory. Each
   block must equal the checked one, as for an upload.

Progress shows as for an upload: `downloading`, `checking` with a
percentage, then the job's phases and the write's percentage. Uploading
a file of your own still works as before, whatever the bootloader. When
that file is a pinned one, the check names it (`known`).

## Board profile

`hub_core::profile::ZB_GW03` (console `board`, id `eachen-zb-gw03`),
generated from the board registry's
[`boards/boards/eachen/zb-gw03.toml`](../boards/boards/eachen/zb-gw03.toml)
(`cargo run -q --bin boardc -- gen`; `inspect eachen-zb-gw03` shows it);
the release image is [`boards/images/zrh-gw03.toml`](../boards/images/zrh-gw03.toml).
Tasmota's template, in Tasmota's GPIO order (positions 0–5 are GPIO0–5,
then GPIO9, 10, 12–27, 6–8, 11 and 32–39; a component is its Tasmota
index × 32 plus the instance):

```json
{"NAME":"ZB-GW03-V1.2","GPIO":[0,0,3552,0,3584,0,0,0,5793,5792,320,544,5536,0,5600,0,0,0,0,5568,0,0,0,0,0,0,0,0,608,640,32,0,0,0,0,0],"FLAG":0,"BASE":1}
```

The host test `the_zb_gw03_has_tasmotas_pins` decodes it.

| Function | ESP32 | Source |
|---|---|---|
| Radio UART | ESP32 TX GPIO2 → the module's PB00, PB01 → ESP32 RX GPIO4; 115 200 Bd 8N1; XON/XOFF from the NCP, no RTS/CTS | template: Zigbee Tx (3552) / Zigbee Rx (3584); xsp1989's EZSP README: TX PB01, RX PB00, "CTS / RTS PD03 / PD04 (not used by the images in this folder)" |
| Radio reset (nRST) | GPIO13, active low, 100 ms | template: Zigbee Rst 1 (5792); Tasmota's `ZigbeeUploadSetBootloader` (100 ms); ESPHome (syssi): "SM-011 V1.0 nRST", inverted |
| Gecko bootloader entry (PA00) | GPIO12, active low, held across a reset; high otherwise | template: Zigbee Rst 2 (5793); Tasmota: `digitalWrite(bootloader pin, 0)`, then the reset; ESPHome: "SM-011 V1.0 PA00", inverted, off at boot |
| Ethernet | LAN8720 at address **1**; MDC GPIO23, MDIO GPIO18; the 50 MHz clock **out on GPIO17**; the PHY's power GPIO16 (high = on); RMII data on the fixed pins 19/21/22/25/26/27 | template: ETH MDC (5568), ETH MDIO (5600), ETH POWER (5536); the unit's settings: `eth_type` 0 (LAN8720), `eth_address` 1, `eth_clk_mode` 3 (`ETH_CLOCK_GPIO17_OUT`); ESPHome `ethernet.yaml` |
| LED (driven) | GPIO14, green, on when low: the hub's state patterns ([lite-edition.md](lite-edition.md#led-and-button)) | template: Led_i 1 (320); ESPHome `green_led.yaml`, inverted |
| LED, not driven | GPIO15, red (the MTDO strap) | template: LedLink (544, active high); ESPHome `status_led.yaml`: inverted. The two disagree, so it is left alone |
| Button | GPIO34, the pinhole on the case; pressed = low; the board's pull-up (GPIO34 has none) | template: Button 1 (32); ESPHome: inverted |
| EEPROM, not driven | I²C SCL GPIO32, SDA GPIO33 (T24C512A) | template: I2C SCL (608) / SDA (640); blakadder: `USE_ZIGBEE_EEPROM // T24C512A` |
| Console | UART0 (GPIO1/GPIO3) on debug pads, 115 200 Bd | |

**GPIO12 is the ESP32's MTDI strap:** high at a reset would select 1.8 V
for the flash. The hub drives it high (the bootloader line released) only
once it runs, as Tasmota and ESPHome do. At any ESP32 reset the pin falls
back to its internal pull-down, so the flash keeps 3.3 V. The radio may
then see its entry line low at power-up and stay in its bootloader. For
that case `zrh-gw03` resets it into its firmware before it starts the EZSP
backend: the bootloader line released, then a reset pulse.

Sources:

- [templates.blakadder.com/ewelink_ZB-GW03](https://templates.blakadder.com/ewelink_ZB-GW03),
  the same template as in a unit's Tasmota 9.5.0.8 settings (decoded with
  tasmota/decode-config), with that unit's Ethernet settings;
- Tasmota 9.5.0 `tasmota/xdrv_23_zigbee_9a_upload.ino` and
  `xdrv_23_zigbee_9_serial.ino` (the radio's reset and bootloader lines);
- [syssi/esphome-zb-gw03](https://github.com/syssi/esphome-zb-gw03)
  (`packages/*.yaml`; `docs/flashing.md`: the Gecko Bootloader v1.9.1.04
  menu);
- [xsp1989/zigbeeFirmware](https://github.com/xsp1989/zigbeeFirmware)
  `firmware/ZigbeeBridge_SM-011-signed` (the module, its UART pins, the
  signed and encrypted images);
- the owner's esptool report: ESP32-D0WDQ6-V3 rev v3.0, 40 MHz crystal,
  4 MB flash.

## Size and memory

CI's numbers (the `gw03` and `lite` jobs, ESP-IDF v5.5.6, with the
updater's own install and without panic locations, below):

| | `zrh-gw03` (EZSP) | `zrh-lite-znp` (ZNP, CI) |
|---|---:|---:|
| App image | 2 793 056 B | 2 694 480 B |
| Left in the 2 880 KiB slot | 156 064 B | 254 640 B |
| Static internal DRAM (`.dram0.data` + `.bss`) | 34 692 B | 34 868 B |
| IRAM (`.iram0.text`) | 95 339 B | 95 339 B |
| Its updater (`zrh-safeboot`, `board-gw03`) | 876 368 B of 896 KiB | |

Since the release after 0.7.4 `zrh-gw03` runs on one core and keeps its
devices, entities and definitions in the ESP32's IRAM as far as they fit,
which leaves the DRAM for the network and the clients: with 33 devices of
six models about 100 KB more were free, and answers took 1.2 to 1.4 times
as long (measured without a radio, [iram-heap.md](iram-heap.md)). The IRAM
figure in the table is from before.

CI fails the build when less than 128 KiB of the app slot is left. To keep
that with the updater's own install ([safeboot.md](safeboot.md#updating-the-updater),
about 35 KB here), `zrh-gw03` is built without panic locations
(`-Zlocation-detail=none` in `firmware/gw03/.cargo/config.toml`, about
53 KB; as the other constrained images, among them `zrh-s3-mg21`,
[egony-s3-mg21.md](egony-s3-mg21.md#size)): a crash report's panic
message names no file and line ([crash-reports.md](crash-reports.md)); its
backtrace and the release's ELF archive still locate the panic.
Its sdkconfig (`firmware/gw03/sdkconfig.defaults`) also leaves out what it
does not use (about 2.5 KB): outgoing IP fragmentation, static leases on the
setup access point, `.local` names through DNS, Wi-Fi power saving while
disconnected, and the SPI flash vendor drivers (the generic driver runs
its DIO 40 MHz flash).
On ESP-IDF 5.5.6 the app's `firmware/gw03/mbedtls_lite` component saves
another 5.8 KB. It removes ARIA from mbedTLS's cipher table and uses the
smaller, slower SHA-256 software fallback when the hardware is busy. Wi-Fi
keeps AES-CMAC, SHA-1 and SHA-256; the updater has its own TLS build.
It is also built with derived Debug shallow (`-Zfmt-debug=shallow`, about
15 KB: logs, console output and error messages name an error's kind
without its fields; what the hub stores or sends as data is unchanged,
CI tests the engine, the EZSP backend and the app built so) and std's
`optimize_for_size` (about 1 KB).

An image with both ZRHP and EZSP (the Dongle Max's backend detection)
does not fit the 4 MB table: 3 115 312 B measured, 166 KB over the slot.
Hence the EZSP-only image.

**Devices** (`Resources::LITE_EZSP`, an estimate until measured on a
unit; [lite-edition.md](lite-edition.md#device-caps)):

| | EZSP | ZNP |
|---|---:|---:|
| Heap at the start, a session up (the host's measurement, `crates/hub-app/tests/backend_heap.rs`, `HUB_HEAP_BACKENDS=ezsp`) | 21 762 B | 21 107 B |
| Heap per device (12 devices) | 4 544 B | 4 555 B |
| The backend's own share at the start | 991 B | 395 B |
| Worker thread stack | 12 KiB (`hub::EZSP_WORKER_STACK`; deepest path 7.8 KB) | 11 KiB |

From `zrh-lite-znp`'s room at peak (~100 KB on Ethernet, ~78 KB on Wi-Fi),
take away the worker's 1 KiB more and the 0.7 KB more heap. That leaves
about 98 KB and 76 KB. At 2.57 KB per catalog device (2.14 KB per
generic one) after the 5.0 KB fixed, that is about **36 catalog / 43
generic devices on Ethernet** and **27 / 33 on Wi-Fi**. The cap is held
at `zrh-lite-znp`'s **33** until a unit is measured. On Wi-Fi the
joining guard (48 KiB free) stops at about 25 catalog devices.

## What you need

- A **3.3 V USB-UART adapter**: CH340, CP210x, FTDI or similar.
- Wires soldered (or pogo pins) to the ESP32's **debug pads**: GND, 3V3,
  TX, RX and GPIO0. The pads are on the board under the bottom lid, which
  pries off. syssi's [flashing.md](https://github.com/syssi/esphome-zb-gw03/blob/main/docs/flashing.md)
  has photos.
- Python 3 and esptool 5 (`pip install "esptool>=5,<6"`). With
  **esptool 4.x**, write the commands with underscores: `read_flash`,
  `erase_flash`, `write_flash`.
- The hub's files, from the release (or a CI run's artifact
  `gw03-firmware`). The web flasher lists them, without an install
  button.
  - `zrh-gw03-<version>-full.bin` is the whole 4 MB, written at 0x0.
  - Or the parts:

    | File | Offset |
    |---|---|
    | `zrh-gw03-<version>-bootloader.bin` | 0x1000 |
    | `zrh-gw03-<version>-partitions.bin` | 0x8000 |
    | `zrh-gw03-<version>-otadata.bin` | 0xE000 |
    | `zrh-safeboot-<version>-gw03.bin` (the updater) | 0x10000 |
    | `zrh-gw03-<version>-app.bin` (also the file for updates) | 0xF0000 |

  Neither the bootloader nor the updater is the HMG-01 Plus's. This
  board's updater knows its LAN8720's address and power line and takes
  `zrh-gw03-` images only.

Wiring:

- adapter GND to GND;
- adapter TX to the board's RX, adapter RX to the board's TX;
- adapter 3V3 to 3V3, for esptool only, with the USB-C unplugged;
- GPIO0 to GND **while the board powers up**: that starts the ESP32's ROM
  loader. Release it afterwards.

There is no DTR/RTS reset: every esptool command below needs a power-up
with GPIO0 low.

## 1. Back up (nothing is written)

```sh
esptool --chip esp32 -p PORT chip-id     # ESP32-D0WDQ6-V3 (revision v3.0)
esptool --chip esp32 -p PORT flash-id    # Detected flash size: 4MB
esptool --chip esp32 -p PORT -b 460800 read-flash 0 0x400000 gw03-esp32-a.bin
esptool --chip esp32 -p PORT -b 460800 read-flash 0 0x400000 gw03-esp32-b.bin
cmp gw03-esp32-a.bin gw03-esp32-b.bin    # Windows: fc /b gw03-esp32-a.bin gw03-esp32-b.bin
```

Keep `gw03-esp32-a.bin`. It holds Tasmota (or the stock firmware) with
its settings, including the Wi-Fi password and the MQTT credentials. It
is private, so never share it. It is the way back for the ESP32.

## 2. The radio

The board's image through Tasmota (V1.2: Tasmota's 6.7.8, usually there
already; V1.4: CoolKit's 7.4.5), as in
[the radio first](#the-radio-first-emberznet-67-or-newer). Or install the
hub first and flash it from the hub's web UI:
[the radio's firmware from the hub](#the-radios-firmware-from-the-hub).

## 3. Install

```sh
esptool --chip esp32 -p PORT erase-flash
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 zrh-gw03-<version>-full.bin
```

The erase removes Tasmota's table, settings and file system. The hub
starts with blank `nvs` and `hubdata` and makes its API token and its
data at the first boot.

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

## 4. First boot and the API token

Remove the GPIO0 wire and the adapter's 3V3, but keep its RX/TX/GND for
the log. Plug in Ethernet and power the board from its USB-C. On the
adapter's port at 115 200 Bd, expect:

```text
zrh-gateway … on eWeLink ZB-GW03, reset: power-on
app zrh-gw03-<version> (ESP-IDF v5.5.6), chip model 1 package … rev v3.0, 2 cores, …
memory mode no-psram (0 KiB PSRAM; the board has 0 KiB)
flash 4096 KiB, table Ok(Lite), running app @0x0F0000, boot app @0x0F0000
NCP UART1: tx 2 rx 4 at 115200 Bd, no flow control
hub: application started on the EZSP backend (115200 Bd)
ethernet: up 192.168.x.y
```

**The API token, without the console.**

1. Open `http://zrh-eachen-zb-gw03-xxxx.local/`, or the address your
   router lists for the hub.
2. On the token prompt click **Get the token with the hub's button**.
3. Within a minute, hold the **pinhole button** with a paperclip for
   3–10 s, until the green LED blinks fast, then release it.

The page takes the token by itself (`hub/link/start`, API 1.12). It works
from a browser on the hub's own subnet: a browser on another VLAN gets
`forbidden`, and then `token` on the console is the way. Home Assistant
on the same subnet gets the token with the same button hold
([The API token without the console](setup.md#the-api-token-without-the-console-link-button)).

**Without Ethernet**, 30 s after boot the hub opens the setup access
point `zrh-eachen-zb-gw03-XXXX`:

1. Join it from a phone. It offers to sign in and opens the page; else
   open `http://192.168.71.1/`.
2. Pick the network.
3. Hold the pinhole button 3–10 s when the page asks.

The page then shows the hub's address. The API token never crosses the
access point: get it as above once the hub is on your network. Or set
the Wi-Fi on the console: `wifi set <ssid> <password>`.

Then form a network (Settings › Zigbee network), or keep the one the
radio has (a network the hub does not own yet is held until you adopt it:
**Adopt network**, above), and add the hub to Home Assistant (the zigbee-rs-hub
integration, same address and token). A short press of the button opens
joining for 3 minutes.

**What to check first**, in this order:

1. **Boot log.** The board is named, no panic, the reset reason is
   `power-on`, and `table Ok(Lite)`.
2. **Ethernet.** `net` shows an address. If not, send the log: the
   LAN8720 at address 1, clocked from GPIO17 and powered by GPIO16, is
   this page's assumption from Tasmota's settings.
3. **The radio.** `hub` shows an EZSP session (`ezsp: 1 session(s)`) and
   EmberZNet 6.7.8 (V1.2, EZSP 8) or 7.4.5 (V1.4, EZSP 13).
   - `NCP speaks EZSP 7, at least 8` (or older) means a radio older than
     EmberZNet 6.7: flash the board's image first.
   - No answer at all (ASH resets that time out): in a bring-up boot
     (`restart bringup`), `ncp bootloader` should print the Gecko
     bootloader's menu (`Gecko Bootloader v1.3.1…` on V1.2, `v1.9.1…` on
     V1.4, `BL >`). That proves
     the UART and the reset and bootloader lines; `ncp ezsp info` then
     probes the firmware.
4. **LED and button.** The green LED shows the hub's state, and the red
   one stays as the board leaves it. A short press opens joining
   (`button: pressed …` in the log).
5. **Updater.** `safeboot` on the console. The updater comes up with its
   page at `http://<address>/` (Ethernet with the same pins), then boots
   the hub again.

## Updates

As the lite edition's ([lite-edition.md](lite-edition.md#updates)):

- the web UI's Settings › Firmware: the updater downloads the signed
  release, or you upload `zrh-gw03-<version>-app.bin`;
- Home Assistant's **Hub firmware** entity;
- `safeboot` on the console.

The updater takes `zrh-gw03-` images for 4 MB only. Recovery without the
network: six quick resets in a row, or four crashes in a row, boot the
updater. Over the adapter, `write-flash 0xF0000 zrh-gw03-<version>-app.bin`
(no erase) replaces the app and keeps the settings and data.

## Back to Tasmota

```sh
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 gw03-esp32-a.bin
```

Do this over the debug pads, with GPIO0 low at power-up. Tasmota's
Zigbee needs EmberZNet 6.7.x (EZSP 8). A V1.2 keeps it (the hub runs on
the same image). On a V1.4 flash Tasmota's `ncp-uart-sw_6.7.8_115200.ota`
back through Tasmota's Firmware Upgrade page if its bootloader takes it,
or keep 7.4.5 for ZHA or Zigbee2MQTT over Tasmota's TCP bridge.

## Known limitations

- **No full checklist**: the pins and levels come from Tasmota's template
  and the ESPHome configuration; a tester's unit runs the hub, but not
  every function has been checked on it.
- **The radio's firmware must be signed for the board's bootloader**
  (V1.2: Tasmota's 6.7.8 / 6.7.9; V1.4: CoolKit's builds), unless the
  bootloader was replaced over SWD with an open one
  ([open bootloader](#open-bootloader-reflashed-over-swd): plain
  EFR32MG21 NCPs, no way back without a flash backup). No zigbee-rs NCP
  runs on this module yet. EZSP 8 (V1.2) is
  supported but not yet verified on hardware. Flashing it from the hub is
  untested on hardware.
- **No PSRAM**: the lite limits (33 devices; joining stops below 48 KiB
  free). Ethernet or Wi-Fi one at a time, no MQTT bridge, no TLS in the
  hub.
- The red LED (GPIO15) and the EEPROM are not used.
- The board has no USB-serial chip, so a USB recovery needs the debug
  pads. Installing from Tasmota's OTA page without opening the case is
  not supported yet: Tasmota's app slot holds at most 1.85 MB, the
  updater would fit but the hub would not, and the move to the hub's
  partition table is a separate, riskier step.

## Questions for the first run

Please send these back as text, with MAC addresses, IEEE addresses,
network names and the like removed:

1. The console from reset to `ethernet: up`, then `info`, `board`, `net`
   and `hub`.
2. `ncp bootloader` and `ncp ezsp info` in a bring-up boot
   (`restart bringup`): the bootloader's banner, and EmberZNet's version
   and the EUI-64 line without the address; the board revision (V1.2 or
   V1.4, printed on the board).
3. `mem` after a minute with the web UI open, and again with Home
   Assistant connected.
4. Does the green LED follow the patterns, and is the red one on or off?
