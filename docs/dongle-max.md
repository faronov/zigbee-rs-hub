**English** | [Русский](dongle-max.ru.md)

# SONOFF Dongle Max (Dongle-M)

**Status: tested** on our unit with SONOFF's EmberZNet (7.4.5 and 9.1.0) and
with the zigbee-rs NCP; the releases still list the image (`zrh-donglem`) as
experimental. The results below are the first ones; what is left of the HIL
checklist is at the end. It runs the hub
application on SONOFF's stock EmberZNet NCP through
the EZSP backend (`docs/ezsp-backend.md`), with its data on SONOFF's
`files` partition once claimed, on SONOFF's unchanged partition table.
The image also carries the ZRHP backend and can replace the MG24's
firmware with the zigbee-rs NCP and back through the Gecko bootloader
(run on the lab unit in both directions with zigbee-rs NCP 0.1.3:
"Replacing the MG24 firmware").
The board bring-up image (0.1.0) ran on one unit. Nothing here is a Zigbee
or interoperability claim.

**Hardware results of the bring-up image** (0.1.0; lab unit, ESP32-D0WDR2-V3 rev v3.1, image in `ota_1`
flashed over USB with hwlab esprom, SONOFF's bootloader and `ota_0` kept):

- Boots from SONOFF's v5.2.1 bootloader; the bootloader itself prints
  nothing on the CP2102N, and it leaves UART0 off GPIO1/3, so the
  application re-routes the console first (`console::route`).
- Console, `info`, `net` (Ethernet driver up, no cable; Wi-Fi not set),
  `atomics` (0 lost on PSRAM and internal RAM), `stock`; LED blinks blue
  without network, button press flashes white.
- MG24 (stock "1.0.0"): ASH v2, EZSP 13 after two version exchanges,
  EmberZNet 7.4.5.0, the dongle's EUI-64, mfg "SONOFF", board
  "Dongle-M", `networkInit` NOT_JOINED (no stored network), no ASH
  retransmissions or errors at 115200 Bd without flow control.
- Gecko Bootloader v2.04.02 at 115200 Bd (menu: upload gbl / run / ebl
  info).
- Heap at the console: internal 247 KiB free (largest block 92 KiB), PSRAM
  2039 / 2048 KiB.
- Not yet run: Ethernet link, `stock confirm`, installation through
  SONOFF's web console (HIL checklist at the end).

**Hardware results of the hub image** (0.2.0, the same unit, `ota_1`):

- First boot: the automatic claim of `files` (4 blocks of SONOFF's data
  copied, 2.4 s); the app on the EZSP backend; internal heap 170 KiB free
  after start (minimum 166), PSRAM 1903 / 2048 KiB; no panic. Wi-Fi station
  from the stored credentials; the hub formed its network and
  runs as a second hub in Home Assistant.
- **EZSP session start: 2.6 s** from the app's start to the session up
  with the network up (reset 2.2 s: an RST, the NCP's boot RSTACK, the RST
  again, its answer after the NCP's ~1.1 s reboot; version 10 ms,
  configuration 0.2 s, the rest 0.1 s). It took ~52 s at first: the UART
  read waited for 256 bytes or a whole timeout of silence, up to 1 s per
  command (`uart.rs`). `hub` on the console shows the phases and the link:
  94 commands, ASH retransmissions, NAKs, CRC errors, ACK timeouts and UART
  overruns all 0.
- The NCP's memory holds the multicast table at its own 8 (16 refused:
  the hub endpoint's groups are limited to 8), the address table at 12 of
  16 asked, no trust center address cache (`docs/ezsp-backend.md`).
- A sleepy end device (the lab's ESP32-C6 zigbee-rs sensor) joins with
  permit join and is interviewed `complete`: Basic, endpoint 1 with
  temperature and humidity, bindings and reporting; its reports arrive.
  Before the fix its interview ended `partial` with nothing learned: the
  NCP appends a byte to the incoming messages of a device that joined in
  its session, and the backend refused them (`docs/ezsp-backend.md`, "On
  the Dongle Max").
- Network backup export and a restore onto the same network (hub 0.3.0):
  OK, the joined sensor kept working.
- On main 21354727 (2026-11-26): the hub name carries the image version
  (#91); a Zigbee2MQTT-format import of its own network
  (`docs/migration.md`): preview `action: same`, apply `stored: true`, the
  names from `devices.yaml` applied, the devices `complete` and available.

## Features

Decided 2026-11-24; `zrh-donglem` 0.2.0 (0.3.0: the version of the hub release):

| Feature | In the image |
|---|---|
| Hub application: devices, catalog, groups, bindings, reporting, automations | yes: `hub-app` on `Backend::ezsp` or `Backend::zrhp` (features `ezsp`, `zrhp`, `advanced`, `ota-store`) |
| Web UI with the advanced console, WebSocket API | yes: the page with the gateway cards (`hub-web` feature `gateway`, 31,117 B of the 36 KiB budget; with its five tab modules 44,932 B of the 48 KiB total); the ZCL console with developer mode (Settings › Hub); a developer edition (devtools, feature `dev`, CI-built) has it always |
| MQTT with Home Assistant discovery | yes (esp-mqtt, plain TCP; off until enabled, settings in NVS `zrh/mqtt`) |
| Zigbee device OTA | yes: the 1 MiB image store in the claimed `files` region (`ota_store`), larger images streamed from a client; streamed only until the claim |
| ESP32 self-update | yes: `firmware/*` requests, Settings › Firmware; into the other app slot (the first one replaces SONOFF's application, after a confirmation) |
| Ethernet (also PoE-powered) and Wi-Fi | yes: Ethernet first, the Wi-Fi station after 10 s without an Ethernet address |
| Network backup/restore (Open Coordinator Backup) | yes: `network/backup` and `network/restore` on the EZSP backend, in the format zigpy/ZHA and Zigbee2MQTT use (`docs/ezsp-backend.md`, "Backup and restore"); host-tested against the simulated NCP (EZSP 8–19); an export and a restore onto the same network ran on the lab unit (0.3.0, the joined sensor kept working) |
| Green Power through EZSP | yes: the hub's own sink ([device-support 13.1](device-support.md#131-division-of-work-with-the-ncp)) |
| MG24 firmware update through the Gecko bootloader | yes, run on the lab unit in both directions (0.4.2, zigbee-rs NCP 0.1.3): a GBL uploaded into the `radio` area, validated, flashed over XMODEM after a kept network backup; SONOFF's EmberZNet ⇄ the zigbee-rs ZRHP NCP ("Replacing the MG24 firmware") |
| Coordinator backend | EZSP (SONOFF's EmberZNet NCP) or ZRHP (the zigbee-rs NCP): both in the image, the boot picks one (`ncp_backend`: `auto` asks the MG24) |
| Installation through SONOFF's web console | yes: **SONOFF's partition table and bootloader never change** |
| TCP bridge to the MG24 UART (port 6638, as the stock firmware) | **no** |
| Bluetooth / BLE | **no** (`CONFIG_BT_ENABLED=n`, its RAM stays with the heap) |

## Hardware

| Item | Value |
|---|---|
| Host | ESP32-D0WDR2-V3 rev v3.1: dual core, 240 MHz, 2 MB in-package quad PSRAM |
| Flash | 16 MiB (Puya, JEDEC 85 20 18), no flash encryption, no secure boot |
| Console | CP2102N USB-UART on UART0; its DTR/RTS drive EN/GPIO0 (classic auto-reset); USB product "SONOFF Dongle Max MG24" |
| Radio | EFR32MG24A420F1536IM48; stock firmware "1.0.0" (EmberZNet NCP, EZSP over ASH), 115 200 Bd, no RTS/CTS; Gecko bootloader at 115 200 |
| Stock ESP32 firmware | "Dongle-M" 1.0.7, ESP-IDF v5.2.1, in `ota_0`; second-stage bootloader ESP-IDF v5.2.1, which logs on UART1, the MG24's UART, not on the console (the hub clears what it leaves in that UART: `firmware/gateway/src/uart.rs`) |

Pins (`hub_core::profile::DONGLE_M`, the single source the firmware uses;
SONOFF's guide "Running ESPHome firmware on Dongle-M" and its ESPHome
configuration):

| Function | ESP32 GPIO | Notes |
|---|---|---|
| MG24 UART RX (MG24 → ESP32) | 13 | UART1, internal pull-up |
| MG24 UART TX (ESP32 → MG24) | 17 | |
| MG24 nRESET | 15 | active low, 100 ms pulse; MTDO strap (pull-up at reset: the MG24 runs while the ESP32 boots) |
| MG24 bootloader entry | 12 | high across an MG24 reset enters the Gecko bootloader; **MTDI strap, see below** |
| RGB LED red / green / blue | 4 / 14 / 2 | LEDC PWM, active high; GPIO2 is a strap (released at reset) |
| User button | 34 | active low, input only, no internal pull-up (board pull-up) |
| Ethernet MDC / MDIO | 23 / 18 | IP101, PHY address 1 |
| Ethernet REF_CLK | 0 | 50 MHz from the board's oscillator, `CLK_EXT_IN`; GPIO0 is the download strap |
| Ethernet PHY power | 5 | driven high after boot, before the EMAC starts |
| RMII data (fixed) | 19, 21, 22, 25, 26, 27 | TXD0, TX_EN, TXD1, RXD0, RXD1, CRS_DV |
| Reserved | 6–11, 16; 1, 3 | SPI flash; GPIO16 = the in-package PSRAM's CS (ESP-IDF `esp_psram_impl_quad.c`); GPIO1/3 = UART0, the console (no override may take them) |

**GPIO12 (MTDI)** selects the flash/PSRAM supply voltage at every ESP32
reset, and this unit has no eFuse override (`VDD_SDIO_FORCE` = 0): it must
be low at reset. The firmware drives it low before anything else and high
only for the ~0.7 s of a Gecko bootloader entry (`mg24 bootloader`); an
ESP32 reset releases the pin. `info` reports the straps.

**GPIO0/GPIO5**: the 50 MHz oscillator is powered by GPIO5, which the
firmware drives only after boot, as SONOFF's ESPHome configuration does.
Whether a software restart with the oscillator running always boots from
flash is checked on hardware (HIL list below).

## Slots, installation and the way back

SONOFF's stock partition table is the product layout
(`firmware/donglem/partitions.csv` generates it byte for byte; CI checks
its SHA-256):

| Region | Offset | Size | Stock firmware | With the hub |
|---|---|---|---|---|
| bootloader (ESP-IDF v5.2.1) | 0x1000 | 27 KiB | | unchanged |
| partition table | 0x8000 | 4 KiB | | unchanged |
| `nvs` | 0x1C000 | 256 KiB | SONOFF's settings, Wi-Fi, credentials | shared: the hub adds its own namespace `zrh`, nothing else |
| `otadata` | 0x5C000 | 8 KiB | seq 1 → `ota_0` | selects `ota_1` (installation) or the slot a self-update wrote, `ota_0` again on `stock confirm` |
| `phy_init` | 0x5E000 | 4 KiB | | unchanged (blank) |
| `ota_0` | 0x60000 | 6 MiB | SONOFF's application 1.0.7 | kept until the hub's first self-update |
| `ota_1` | 0x660000 | 6 MiB | blank | the hub |
| `files` | 0xC60000 | 3 712 KiB | SONOFF's LittleFS: `config.json`, `device_info.json`, `indicator.json`, MG24 info and factory IEEE config, staging of MG24 updates | read only until the claim; then the hub's data region (next section) |

### Installation

**The web flasher** (<https://faronov.github.io/zigbee-rs/flasher/>, Chrome or
Edge) has steps of its own for this board: it reads a backup of the whole
flash, looks at what is on the dongle, writes only the parts it needs and never
erases the chip.

**SONOFF's web console**, Firmware → ESP32-D0WDR2-V3 → Upload &
Flash Firmware, with `zrh-donglem-<version>-app.bin` of a hub release
(`hub-v*`, since 0.3.0; or `zrh-donglem-app.bin` of the CI artifact
`donglem-firmware`).
SONOFF's application writes it into `ota_1` with ESP-IDF's OTA functions
and selects it. What the stock handler checks, from its strings: the
image magic, the image length against the partition, the chip revision
range, the appended SHA-256 (ESP-IDF `esp_ota_end`), and a checksum the
web page computes. Our image is a plain ESP32 app image: chip ESP32,
revision v3.0–v3.99 (the unit is v3.1), DIO 40 MHz, SHA-256 appended,
about 2.96 MB of the 6 MiB slot. Its project name is `libespidf`
(esp-idf-sys); SONOFF's guide says ESPHome images are accepted. **To verify
on hardware.**

**Lab: over USB with hwlab esprom** (below), `ota_1` and one `otadata`
sector. A release carries the same two parts for esptool:
`zrh-donglem-<version>-app.bin` at 0x660000 and
`zrh-donglem-<version>-otadata-ota1.bin` at 0x5D000 (written in that order,
two `write-flash` commands, never an erase; the web flasher shows them).
**SONOFF's web console and esptool assume the stock `otadata`**: sector 0 holds SONOFF's seq 1
(its application in `ota_0`) and sector 1 is blank, or holds the release's
`otadata-ota1` sector with a `zrh-donglem` image in `ota_1` after a USB
install of the hub. The web flasher's steps (the manifest's `precheck`) read
`otadata` and the start of `ota_1` over USB first
(`esptool --chip esp32 read-flash 0x5C000 0x2000 otadata.bin`,
`read-flash 0x660000 0x100 ota1.bin`) and go on only if a one-line check
prints `OK` (the lab unit's backup does). The app version in `ota_1`
(`esp_app_desc_t.version` at offset 0x30) matters because SONOFF's own
updater also writes seq 2 into sector 1: once its new application has
confirmed itself the entry is byte-identical to the release's. In any
other state the parts do the wrong thing: after SONOFF's own updater put
its application into `ota_1`, a USB write at 0x660000 overwrites the
running application and the web console writes `ota_0`; after `stock
confirm` or a hub self-update (seq 3 and up) the seq 2 sector is never
booted. Then flash nothing: the way forward is the hub's own update
(Settings › Firmware) or, from SONOFF's firmware, a return to the
stock slots first (SONOFF Dongle Flasher, or the backup's `otadata`).

The first boot claims SONOFF's `files` partition for the hub's data
(SONOFF's files are copied into it first; next section) and generates the
API token. The web UI is at `http://<address>/` once Ethernet or Wi-Fi has
an address (`http://zrh-dongle-m-xxxx.local/`; Wi-Fi from the UI, the
setup access point `zrh-dongle-m-XXXX`, a captive portal the phone opens
itself: [Setup without a network](setup.md#setup-without-a-network), or `wifi set <ssid>
<password>` on the console). Its token prompt gets the API token with the
dongle's button: click **Get the token with the hub's button** and hold the
button 3–10 s within a minute, until the LED blinks white fast; the page
takes the token by itself (from a browser on the hub's subnet; one on another VLAN gets `forbidden`). The console (CP2102N, 115 200 8N1) prints it too
(`token`; `net` prints the address). If the claim was refused,
the log, `files` and a banner in the web UI say why: the hub then keeps its
data in RAM only.

**API token**: 12 random bytes from the ESP32's RNG with an entropy source.
The classic ESP32's RNG is a true RNG only while the radio runs or the
SAR-ADC entropy is on, and a dongle on Ethernet never starts its radio: the
token (at the first boot, and `hub/token/rotate`) is read with
`bootloader_random_enable` around it unless the Wi-Fi station runs; the
Wi-Fi start waits for such a read (`firmware/gateway/src/entropy.rs`). The
firmware uses neither the ADC nor I2S. Network keys, PAN ID and EPID are
the host's random bytes XOR the MG24's TRNG (`docs/ezsp-backend.md`).

**No trial boot.** SONOFF's application was built without ESP-IDF's app
rollback: its `esp_ota_ops` carries the error strings that every build has
(e.g. "OTA image has invalid magic byte") but not the one only a rollback
build has ("Running app has not confirmed state"). The bootloader comes
from the same ESP-IDF v5.2.1 build, so it very likely has no rollback
either (its log is silent; **to verify**). An image that starts and then
fails is therefore not reverted, and recovery needs USB (SONOFF Dongle
Flasher, or esprom with the backup). An image the bootloader finds
**invalid** at boot (an interrupted write: bad checksum or hash) is a
different case: the bootloader skips it and boots the other slot. The hub's sdkconfig has no rollback
either, so the entries it writes (`stock confirm`, self-update) are
"undefined", which every bootloader boots and never reverts; it still
confirms itself once its core runs (`esp_ota_mark_app_valid_cancel_rollback`),
which only matters if a rollback bootloader ever put it on trial.

**A hub image that fails to boot while SONOFF's firmware is in `ota_0`
loses the hub's data** (found on the lab unit, 2026-11-26, main
d179c4c). After a USB or web-console install, `ota_0` still holds
SONOFF's application. If the image in `ota_1` does not boot (e.g. an
interrupted USB write), the bootloader starts SONOFF's firmware, which
cannot mount the claimed `files` partition and reformats it as its own
LittleFS, over the hub's data: the hub's devices, names, automations and
settings are gone. `stock_copy` (SONOFF's original files, copied by the
claim) stays, and so do the Zigbee network in the MG24 and the hub's
`nvs` (API token, Wi-Fi, MQTT). So:

- **before updating over USB, download a hub backup** (Settings ›
  Backup and restore), and write the app before the `otadata` sector as above;
- **make the first update a self-update** (Settings › Firmware, with
  *Replace SONOFF's firmware* ticked): it puts a hub image into `ota_0`, so from
  then on the fallback of an image that does not boot is the previous hub
  image, which keeps the region. The price: the way back to SONOFF's
  firmware is then USB only (SONOFF Dongle Flasher, or the esprom backup);
- after such a reformat the hub boots with its data in RAM only, says so
  (`storage/status` `reformatted`, banner) and refuses a plain claim
  (`sonoff_reformatted`): claim with `"recover": true`, then restore what
  the backup holds ("Recovery after SONOFF's firmware reformatted
  `files`" below). 0.4.0 refused the claim without saying why.

### Self-update

Settings › Firmware in the web UI, or a client with the API
(`firmware/*`, maintenance feature `firmware`):

| Request | Fields | Result |
|---|---|---|
| `firmware/status` | | `running`, `version`, `target` (the slot an update writes), `target_holds`, `replaces_stock`, `state` (`idle`, `uploading`, `ready`), `written`, `size`, `ready_version`, `chunk`, `trial` (`off`: no rollback), `board` (`sonoff-dongle-max`, `-devtools`), `busy` (an MG24 flash running) |
| `firmware/begin` | `size`, `sha256` (hex, optional), `replace_stock` | `target`, `chunk` (4096); `busy` while the MG24 is flashed or an image written waits for its reboot |
| `firmware/chunk` | `offset` (sequential), `data` (base64, at most 4 KiB; the first at least 176 B) | `written` |
| `firmware/end` | | `version`; the image is selected for the next boot |
| `firmware/abort` | | |

The service is the Thread BR board's too (`hub_app::selfupdate`,
device-support 14.12). The image goes into the other app slot with
ESP-IDF's OTA functions (sequential writes: each sector is erased when it
is reached). Its first chunk is checked before anything is written: an
ESP32 image (header chip id 0) whose `App version` starts with
`zrh-donglem` (a Thread BR board image is refused at once, SONOFF's
application in the slot untouched); `firmware/end` checks the upload's
SHA-256 when one was given and the image itself (`esp_ota_end`: header,
chip, segments, appended SHA-256), then selects it; `hub/reboot` (which
saves the registry first) starts it. The hub's update and the MG24's
flash (`ncp/update/start`) exclude each other. The hub runs from `ota_1` after
its installation, so **its first update writes over SONOFF's application
in `ota_0`**: `firmware/begin` refuses (`confirm_required`) unless
`"replace_stock": true`, and the web UI asks for a tick. From then on the
two slots alternate between hub images, and the way back to SONOFF's
firmware is USB only. The hub's data are not touched by an update.
Downgrading to 0.4.x after the journal has extended (`hub/system`
`store.journal_extended`) requires erasing the store.

### Back to SONOFF's firmware

`stock` on the console says what happens, `stock confirm` does it, while
`ota_0` holds SONOFF's application (project `Dongle-M`):

1. if the hub claimed `files` (or a claim or return was interrupted): the
   hub application stops (it saves the registry; refused while a
   maintenance job runs, `network/jobs`: a scan, a channel change, a
   network reset or restore writes the records from its own thread), the
   gate of every window of the region the hub holds closes (the journal,
   the OTA image store, the catalog: a write under way ends first, every
   later one fails), SONOFF's blocks are written back from the copy and the
   copy is erased (next section); the hub's data on the region are gone;
2. `ota_0` is selected in `otadata` (ESP-IDF verifies the image first), the
   first boot's claim is forgotten (`zrh/files_auto`: a later installation
   claims again) and the dongle restarts into SONOFF's firmware with its
   settings in `nvs` and `files`.

If writing back fails, `ota_0` is not selected (`stock confirm` again, or
`restart`: the hub then runs with its data in RAM). After a self-update has
replaced SONOFF's application, the way back is SONOFF Dongle Flasher (USB
or web serial) or the esprom backup; the console says so.

### 0.5.0 on SONOFF's EmberZNet NCP: boot loop (stack overflow in task main)

0.5.0 restarts at every boot when the MG24 runs SONOFF's EmberZNet NCP
(the EZSP backend): the log ends with `catalog: files at 0x2000 mapped …`
and `***ERROR*** A stack overflow in task main has been detected.` It
started the hub on the ESP-IDF main task (8 KiB of stack), and the EZSP
coordinator's start does not fit on top of the start-up's frames (about
9 KB). The zigbee-rs NCP (ZRHP) was not affected. From 0.6.0 the hub
starts on a thread of its own (12 KiB, freed after the start); the boot
log shows what the start used of it and of the main task's stack. The
fixed image is the app of the 0.6.0 release or a later one,
`zrh-donglem-<version>-app.bin` (the developer edition's
`zrh-donglem-<version>-devtools-app.bin`); below it is called
`zrh-donglem-app.bin`.

The boot loop changes nothing on the MG24 and nothing in the hub's data
beyond the first boot's claim (SONOFF's files are in the region's copy).
Recovery over USB (the CP2102N port; esptool 5 spells the commands
`read-flash`/`write-flash`, esptool 4 `read_flash`/`write_flash`):

```sh
# 1. Back up the whole flash first (it holds the device's credentials).
esptool --chip esp32 -p PORT -b 460800 read-flash 0 0x1000000 dongle-max-before.bin
# 2. The slot that boots: the boot log's "running ota_0 @0x060000" (or ota_1 @0x660000).
# 3. The fixed application into that same slot; otadata stays as it is.
esptool --chip esp32 -p PORT -b 460800 write-flash 0x60000 zrh-donglem-app.bin    # running ota_0
esptool --chip esp32 -p PORT -b 460800 write-flash 0x660000 zrh-donglem-app.bin   # running ota_1
```

The hub then boots with its claim, its data and its API token. A hub
written into `ota_0` by hand has replaced SONOFF's application: the way
back to SONOFF's firmware is then a whole-flash backup taken before
(`write-flash 0 <backup>.bin`), or SONOFF's application back into `ota_0`
(SONOFF Dongle Flasher, or the `ota_0` region of a backup) with the fixed
hub in `ota_1` selected (the release's `otadata-ota1` sector at 0x5D000,
only from the stock `otadata` state, "Installation"), then `stock confirm`,
which writes SONOFF's files back before SONOFF's firmware boots. Never boot
SONOFF's firmware on the claimed region without it: it reformats the
region.

## The hub's data region: SONOFF's `files` partition

With the table unchanged, `files` is the only space for the hub's data
(`hub_core::layout::dongle_files`; claim and return in `hub_store::files`,
host-tested):

| Area | Offset in `files` | Size | Content |
|---|---|---|---|
| `claim` | 0x0 | 8 KiB | claim records, two blocks written alternately (`ZRHF`), where LittleFS keeps its superblock pair |
| `hubdata` | 0x2000 | 1 920 KiB | the 8 MB `hubdata` map of `hub_core::layout`: host store journal (128 KiB, first), catalog state, manifest, banks, local definitions, web tools |
| `ota_store` | 0x1E2000 | 1 MiB | Zigbee device images (format of `docs/ota.md`): 92 % of real images are ≤ 512 KiB; larger ones are streamed. Its last 512 KiB may hold spill slots of the copy (below): the store ends at the lowest one |
| `radio` | 0x2E2000 | 640 KiB | one MG24 `.gbl` image, reserved for the Gecko updater (erased by the claim, not used yet) |
| `stock_copy` | 0x382000 | 120 KiB | SONOFF's blocks in use at the claim: an index block and up to 29 blocks; up to 128 more go into free blocks at the end of `ota_store` (spill slots) |

### The first boot claims it

**Decision (2026-11-25): the hub claims `files` by itself on its first
boot**, before the application starts, when the claim's preconditions hold
(below); SONOFF's files are copied first, as for every claim. The attempt
is kept in NVS (`zrh/files_auto`: `claimed`, or `refused: <why>`): a
refusal is not retried at every boot (but for a "too many blocks"
refusal of a firmware without spill slots, tried once more:
`hub_store::files::attempted`), an interrupted first claim is
resumed, a claim cut short after its commit is finished (any boot), a
return to stock cut short is left for `stock confirm`
(`hub_store::files::boot_action`, host-tested). Every boot that finds the
region the hub's writes `claimed` if NVS does not say so yet (a claim
finished at boot after a power cut, a power cut between a claim and its
record, an earlier refusal followed by a claim by hand:
`hub_store::files::boot_record`): the recovery below relies on it. A
completed `stock confirm` forgets the attempt, so a later installation is
a first boot again.

**If the claim is refused, the hub runs with its data in RAM only**, and
says so loudly: the boot log (`!!!`), `files`, `hub` and `info` on the
console, `hub/system` and `storage/status` (`ram_only`: why;
`first_boot_claim`), and a banner over every page of the web UI. Every
feature works, but the device registry (names, interviews), groups,
bindings the hub made, automations, reporting settings, the ownership tag
and the hub's other records are lost at every restart. What survives: the
Zigbee network itself (in the MG24's NVM: after a restart the hub takes the
NCP's network again and imports the devices the NCP knows), and what is in
NVS (`zrh`: Wi-Fi, API token, MQTT settings, LED). No catalog can be
installed (the built-in examples are there) and the Zigbee OTA image store
is off (streamed images work). Once the cause is gone (e.g. SONOFF's
settings reset in its web console), the claim can be made by hand.

### The claim

At the first boot, or by hand: console `files claim` (what it would do),
`files claim confirm`; API `storage/claim` with `"confirm": true` (without
it: `confirm_required`), Settings › Storage › Claim storage. A claim by
hand runs on its own thread and restarts the hub when it is done (the RAM
data of this boot are lost). `storage/status` reports `content`,
`claimed`, `state`, `copy`, `in_use`, `ram_only`, `first_boot_claim`,
`reformatted` (next sections), `busy`, `last`.

**Every refusal is reported** with a code and a message: as the
request's error, and in `storage/status` `last` (`{"code", "message"}`,
also for a claim that ended: `claimed`, `recovered`; `null` while one
runs and before the first). Before the claim starts: `confirm_required`,
`busy`, `already_claimed`, `sonoff_reformatted`, `not_reformatted`,
`changed_since_copy`, `copy_damaged`, `unknown_content`, `no_partition`,
`flash_error`, `thread`; after its scan (only in `last`):
`too_many_blocks`, `copy_area_in_use`, `unknown_content`,
`verify_failed`, `flash_error`. The first boot's claim fills `last` too.

1. **Scan.** SONOFF's blocks are those its LittleFS uses: from the
   superblock pair {0, 1} the metadata pairs are followed through their
   tails and through the directory entries, of each pair the newer block
   with a valid commit (CRC) replayed (a torn commit after the last valid
   one is ignored, as littlefs does), and the CTZ skip-lists of its files
   walked, as littlefs's own traversal does (`hub_store::littlefs`, read
   only; host tests compare it with upstream littlefs's `lfs_fs_traverse`
   on images made by littlefs v2.9 configured as esp_littlefs). Following
   the directory entries too covers a power cut while littlefs relocates a
   directory (the parent already points at the new pair, the tails still at
   the old one; littlefs reads the new pair, its traversal misses it): a
   test cuts littlefs off after every program and erase of such a
   relocation and checks that every file still reads the same with only
   the walked blocks kept. Blocks LittleFS freed are not counted (it
   does not erase them: an MG24 update staged and installed by SONOFF
   leaves ~70 written blocks behind; SONOFF's firmware 2.x keeps the
   update it staged, `/mg24_ota_file`, ~60 blocks in use). If the walk fails (a CRC that never
   matches, a pointer beyond the file system, a cycle, no superblock),
   every block that is not erased counts instead. Refused, writing
   nothing, when more blocks are in use outside `stock_copy` than the copy
   holds (29, and up to 128 spill slots: the free blocks of the last
   512 KiB of `ota_store`, taken from its end down), when
   SONOFF's file system uses a block of `stock_copy` (without the walk:
   any written block there), or when the region holds neither LittleFS
   nor erased flash.
2. **Copy.** Written blocks of `stock_copy` that SONOFF's file system freed
   are erased; the index (`ZRHS`: block numbers and CRC-32C of each block,
   and whether they came from the walk; its body first, its magic last)
   into the first block of `stock_copy`, the blocks into the slots after
   it and, beyond 29, into the spill slots (written blocks SONOFF's file
   system freed there are erased first; the index names them), each read
   back, then the index's `DONE` word. SONOFF's file system is still
   intact. While the region is claimed, the Zigbee OTA image store ends at
   the lowest spill slot (`files` and `storage/status` `copy.spill` say
   how many; ~244 KiB less with SONOFF's staged EmberZNet 9.1.0). Until
   the commit SONOFF's file system is live: when a claim is made again or
   undone, a spill slot is erased only while it still holds what the copy
   put there (its CRC-32C, or a write of its block cut short), never a
   block SONOFF's firmware wrote since. The claim records of a copy with
   spill slots are of version 2: a hub image without spill slots (before
   this change) reads no claim on such a region and keeps its data in RAM
   there (it neither uses the region, whose full `ota_store` would
   overwrite the spill slots, nor claims it again); go back to a newer
   image.
3. **Commit.** A claim record (`erasing`) over block 0, the LittleFS
   superblock: from here the region is the hub's. Block 1 and the hub's
   areas (`hubdata`, `ota_store`, `radio`; blocks already erased are only
   read; the spill slots stay) are erased, a second record (`ready`) goes
   to block 1.

**Power cuts**: the claim and the return are idempotent, every write and
erase is a safe stopping point (host tests cut each one, with torn writes
and half-erased blocks, then run the claim or the return to stock again
and compare the region byte for byte, or mount the littlefs image and read
its files back). Before the commit SONOFF's file system is untouched: the
stock firmware still works, a new claim starts over (an interrupted copy,
also a torn first write of the index, is recognised as the hub's and
erased), and `stock confirm` erases the copy. After the commit the next
boot finishes the erase on its own. A copy whose source blocks changed
since (SONOFF's firmware ran in between) is made again.

On the lab unit SONOFF's LittleFS uses blocks 0, 1 and 411 (inside
`hubdata`), so the copy is three blocks (littlefs allocates from 411 on a
fresh file system of this size, as the tests show).

### Return to stock after a claim

A record `restoring`; every block outside `stock_copy` is erased (if it is
not) and the copied blocks are written back to their block numbers and read
back, the claim blocks last (the one holding the newest record at the very
end); then the spill slots and `stock_copy` are erased, its index last. Blocks SONOFF's file
system had freed come back erased. A power cut anywhere:
`stock confirm` again finishes it (or `files claim confirm` claims the
region again: the copy stays until the return is complete); the hub boots
with its data in RAM meanwhile. A copy that does not verify is never
written back: the way back is then USB. **To verify on hardware:** SONOFF's
firmware mounts the restored blocks. A `files` region that is not a valid
LittleFS it formats (seen on the lab unit, 2026-11-26: next section), so
its factory settings come back then (web and AP passwords, device name;
the MG24 info and factory IEEE config files are gone).

### Recovery after SONOFF's firmware reformatted `files`

SONOFF's firmware, started by the bootloader's fallback (a hub image that
does not boot while SONOFF's application is in `ota_0`, above), formats
the claimed region and writes its default files over the hub's blocks;
`stock_copy` stays (on the lab unit; a format that erased the whole
partition would leave a plain claim instead, of SONOFF's new files: the
original ones would be gone). `hub_store::files` names that state: no claim record, a complete copy of
SONOFF's data that verifies, and SONOFF's blocks changed since, the claim
blocks too. The plain claim refuses it (it cannot tell which SONOFF data
are newer); `zrh/files_auto` = `claimed` in NVS (written by every boot
that found the region the hub's, cleared by `stock confirm`) tells the hub
that it had claimed the region, so the file system is the reformat's.

**Which SONOFF data are kept: the copy.** The copy is what the hub's claim
took from SONOFF's original file system (its settings, device info, MG24
info and factory IEEE config); the new file system holds only what
SONOFF's firmware wrote after its format (defaults, without the factory
files). The recovery keeps the copy and drops the new file system, so a
later `stock confirm` gives back SONOFF's data as they were before the
hub's installation. Whatever is left of the hub's data on the region is
erased as in every claim (SONOFF's blocks overwrote parts of it).

Refused, writing nothing (code in brackets): without the NVS record
(`changed_since_copy`: e.g. NVS erased; the way out is restoring `files`
from a USB backup), when the copy does not verify (`copy_damaged`), when
blocks 0 and 1 hold neither LittleFS, erased flash nor one torn record of
the recovery itself (`unknown_content`, which also covers a hub region
whose two claim records both fail to verify), in any state a plain claim
handles (`not_reformatted`) and on the hub's region (`already_claimed`).
A valid claim record is never touched. A power cut during the recovery:
run it again, or the next boot finishes it once its first record is
written (host-tested at every write and erase; and with real littlefs: a
claimed image formatted and written by littlefs, recovered, returned to
stock and SONOFF's original files read back).

**Procedure:**

1. Install a hub image again (USB: the app, then the `otadata` sector, as
   in "Installation"). It boots with its data in RAM only: the banner and
   `storage/status` say so (`reformatted: true`, `ram_only`: why,
   `first_boot_claim: "claimed"`); the console's `files` too.
2. If you have a full flash backup taken while the hub ran (after its
   claim), writing its `files` partition back over USB (0xC60000, 0x3A0000
   bytes) brings back the hub's data as they were then: no recovery
   needed (the region is the hub's again at the next boot).
3. Otherwise: `storage/claim` with `{"confirm": true, "recover": true}`
   (console `files recover`, then `files recover confirm`; Settings ›
   Storage › Claim storage sends `recover` itself). The hub restarts with
   an empty store on the claimed region (`storage/status` `in_use: true`).
4. The hub takes the MG24's network: an empty store is untagged, so the
   first session's network becomes the hub's (`network/info` ownership
   `owned`), and the devices the NCP knows are imported, without names.
5. Only if groups or devices are missing: restore the most recent hub
   backup (Settings › Backup and restore: the network, its devices and keys, the
   hub's groups) onto the same network, Settings › Backup and restore ›
   Restore from a file (`network/restore`; it asks for `force`, as the
   MG24 runs the network). A restore starts the frame counters from the
   NCP's own when they are higher than the backup's (EZSP since 0.4.1,
   note `floor_raised`: `docs/ezsp-backend.md`; a zigbee-rs NCP always
   starts above the counters it used), so an older backup does not roll
   them back (the coordinator sends thousands of frames a day, and devices
   drop frames whose counter went back). Names, areas, automations and the app's
   settings are not in the backup: set them again (or import the names
   from Zigbee2MQTT or ZHA files if the network came from there:
   `docs/migration.md`).

## The hub on the dongle

`firmware/gateway` (`zrh-gateway`, the board-generic firmware) with
`firmware/donglem` (`zrh-donglem`: profile, sdkconfig, the stock table) and
`firmware/espapp` (`zrh-espapp`: the ESP-IDF glue shared with the S3 hub:
PSRAM heap, panic recorders, HTTP server, WebSocket API, log ring, SNTP,
catalog flash, MQTT transport). Boot: NCP lines released (GPIO12 low),
heap, panic recorders, console, settings, boot report, NCP UART and an MG24
reset, the backend chosen (`ncp_backend`; `auto` asks the MG24), `files` (a
committed claim is finished), the hub, network, LED and button, console.

| Part | What |
|---|---|
| Coordinator | the boot's choice ("Which backend runs"): `Backend::ezsp` on UART1 (TX GPIO17, RX GPIO13, 115 200 Bd, no flow control), `EzspOptions` defaults (worker 12 KiB stack), or `Backend::zrhp` on the ZRHP host core (460 800 Bd, then 115 200, no flow control, the link paced by the line rate (ZRHP ACK-first and its RTO floor); the MG24's reset line as its `NcpControl`; the TX power stays the NCP's own until `network/set_tx_power`: +8 dBm on the 20 dBm PA in images after zigbee-rs NCP 0.1.3, +10 before). The backend owns the UART for the whole boot; the NCP updater borrows it (parked) |
| Store | the host store journal in `files` `hubdata` once claimed, RAM before; `NcpNvRecords` decide ownership (`docs/ezsp-backend.md`) |
| Catalog | the `hubdata` area mapped (`zrh_espapp::catalog::HubData::window`) once claimed |
| Zigbee OTA | the server with streams (4 at once) and, once claimed, the image store in `ota_store` |
| HTTP | esp_http_server on every interface from the first address: the page, the web tools, `/api` (7 sockets, LRU purge) |
| MQTT | `zrh_espapp::mqtt` (esp-mqtt), settings in NVS `zrh/mqtt` |
| Platform | `hub/system` with `board`, `ethernet`, `wifi`, `storage`, `firmware`; Wi-Fi set from the API at once; token rotation; reboot; logs; time; no boot modes |
| Requests | `storage/*` (feature `storage`), `firmware/*` (feature `firmware`), `ncp/*` (feature `ncp_update`) besides the hub's own |

**Button**: a short press (under 3 s) opens joining for 180 s (as the web
UI's Permit join; the LED blinks yellow while it is open). A press of 3 s
or more does nothing; held 10 s or more the LED turns white and still
nothing happens: no factory reset or other destructive action from the
button (the console and the web UI do that, with confirmations). Held
while the dongle powers up or resets, it ignores the stored board overrides
for that boot.

**LED** (brightness `led <0-100>`):

| Colour | Meaning |
|---|---|
| white flash | button pressed (white steady: held 10 s or more) |
| magenta, fast blink | MG24 probe or bootloader banner running (bring-up boot) |
| yellow, blinking | joining open |
| red, blinking | the MG24 does not answer (no EZSP session for 30 s), or the hub did not start |
| blue, blinking | no network (Ethernet and Wi-Fi without an address) |
| cyan | network up, no Zigbee network up (none formed yet: Settings › New network, or `network/form`; or the MG24 holds a network the hub does not own, kept off the air: Settings › Network, *Adopt network* or New network; docs/ezsp-backend.md "Stored networks") |
| green | network and Zigbee network up |

## Replacing the MG24 firmware (zigbee-rs ZRHP)

**Status: implemented, host-tested, and run on the lab unit in both
directions** (0.4.2, 2026-11-28: SONOFF's EmberZNet → the zigbee-rs NCP
0.1.3 with the network kept, XMODEM 3,612 blocks, none resent, about
52 s; the way back, NV clear then SONOFF's stock GBL, with the network
restored and a sleepy end device rejoining secured; then 0.1.3 again;
HIL items 11–14 below). The hub can replace the MG24's application through its
resident Gecko bootloader, from the ESP32, without USB: SONOFF's EmberZNet
NCP by the zigbee-rs ZRHP NCP, and back. The bootloader itself is never
written, so a failed or interrupted update can always be repeated. The
zigbee-rs NCP for the Dongle-M needs its 38.4 MHz radio (feature
`hfxo-38m4hz`, zigbee-rs PR #21; its tables match the stock image byte
for byte): `efr32mg24-ncp-sonoff-dongle-m.gbl` of zigbee-rs `ncp-v0.1.3`
and later; zigbee-rs releases before it return `Unsupported` for the
radio on the Dongle-M.

### Before: what the MG24 has

In a bring-up boot (`restart bringup`), `mg24 ezsp info` prints, besides
the version and the network state, the two manufacturing tokens that matter
for a replacement:

- **EUI-64 and the custom EUI-64 token** (`EZSP_MFG_CUSTOM_EUI_64`): unset
  means the EUI-64 in use is the chip's own (DEVINFO). The devices know the
  Trust Center by this IEEE (APS security, the TC address), so the network
  moves to the new firmware only under the same IEEE (below). The
  zigbee-rs NCP takes its IEEE as EmberZNet does: the custom EUI-64 token
  (user data page `0x0FE0_0002`) unless it is all `FF`, else DEVINFO; so the
  coordinator IEEE stays the same either way (checked on
  the lab unit). It has no IEEE override from the host
  (`IEEE_REWRITABLE`) yet.
- **`EZSP_MFG_CTUNE`**: the crystal tuning SONOFF measured (unset: DEVINFO
  or the firmware's default, 100 on this board). The token lives in the
  user data page (`0x0FE0_0100`), outside every GBL, so it survives the
  update. The zigbee-rs NCP uses DEVINFO `MODXOCAL`, then `MFG_CTUNE`
  (`0xFFFF` = unset), then 100, as EmberZNet, and logs the value at boot.

`mg24 bootloader` shows the bootloader (lab unit: Gecko Bootloader
v2.04.02; on entry it prints its banner and menu by itself, followed by a
NUL, and again after a newline).

### The image

A GBL file (GBL3) of the zigbee-rs NCP for the Dongle-M: zigbee-rs
`products/efr32mg24` with the `sonoff-dongle-m` and `ncp` features,
packaged by `tools/efr32-gbl app` (application base `0x0800_6000`, the ZRHP
metadata record with the build ID and the firmware version). The hub
uploads it into the `radio` area of the claimed `files` region (640 KiB;
the NCP image is ~441 KiB) and checks it while it arrives and again before
the flash (`hub_core::gecko::gbl`):

| Rule | Why |
|---|---|
| a GBL3 header first, the end tag last with the CRC-32 of the file, at most 127 bytes of `0xFF` after it | a complete, undamaged file |
| no bootloader (`0xF50909F5`) or Secure Engine (`0x5EA617EB`) upgrade | the bootloader is the way back: never replaced |
| no encryption (header type bit 0, `0xFB0505FB`/`0xFA0606FA`/`0xF90707F9`) | the bootloader has no key for it |
| no LZ4/LZMA program records | their size is unknown before decompression; the stock bootloader may lack the decompressor |
| program records only from `0x0800_6000` (the application base) to the end of the 1536 KiB flash | nothing below the application base: the bootloader stays |
| an application image with the ZRHP record only below `0x0815_8000` | the ZRHP NCP's NV journals above it survive its updates |
| an application tag, if any, of a Zigbee application | not a Thread, Bluetooth or bootloader image |
| no application (no application tag, or one of type 0): a **maintenance** image, anywhere above the application base | data only, e.g. zigbee-rs `efr32mg24-nv-clear.gbl` or Nerivec's NVM3 clears: the application on the MG24 stays and boots after it |
| signature tags accepted, reported (`signed`) | a bootloader without the signing key refuses the image: the stock one enforces no signature (its own and the community GBLs carry none) |
| any image but a ZRHP NCP application needs `foreign` | EmberZNet, another firmware, a maintenance image: the hub then runs on what the MG24 answers |

### Flashing

Settings › Zigbee radio firmware (MG24): choose the `.gbl`, Upload, then
Flash…; or the API (`ncp/update/*`), or the console (`ncp flash confirm`,
the image uploaded through the API). The card is there from the hub's
start, also while the MG24 gives the hub no session (a firmware no backend
speaks, the Gecko bootloader). What happens, on a thread of its own:

1. The stored image is read back and checked again (and its SHA-256).
2. **Any network the NCP holds is backed up with its keys and kept on
   the hub** (`network/backup` with `keep`: `bkp/replaced/<ext_pan_id>`,
   hub-scoped, readable whatever backend runs later), a network that is up
   and one that is formed but not up alike (EZSP: `networkInit` without
   NETWORK_UP, or failed otherwise than NOT_JOINED; ZRHP: formed, not
   started): a new NCP firmware starts without a network (the zigbee-rs NCP
   erases EmberZNet's NVM3 at its first boot), and this backup carries it
   over. A failed backup refuses the flash and changes nothing (EZSP
   exports only a network that is up); so does an NCP that does not answer
   (whether it holds a network is unknown) and the bring-up boot, unless a
   network kept by an earlier update waits to be restored, or `force`.
   Take a backup yourself too (Settings › Backup and restore).
3. The state `flashing` is stored (NVS `zrh/ncp_update`). The UART is
   taken from the running backend (parked: it sends and receives nothing,
   as with a silent NCP), the MG24 is reset into its bootloader (GPIO12
   high across a GPIO15 pulse), the menu it prints taken, `1`, the image
   up to its end tag (padding after it is not sent: the bootloader refuses
   a packet after the end tag's) over XMODEM-CRC (128-byte blocks, NAKs and lost answers retried, 10
   sends per block), and the bootloader's verdict (`Serial upload
   complete`, or `aborted` with its error code). Up to 3 attempts, each
   from a new bootloader entry.
4. `2` (run); the state `flashed` is stored and **the hub restarts at
   once** (the registry saved first). The boot's detection checks the new
   firmware with `auto`'s probes whatever `ncp_backend` says, the image's
   protocol asked first (`zrh/ncp_seen`): a ZRHP NCP
   must report the image's build ID and version (`SYS_NEGOTIATE`), an
   EmberZNet NCP answer EZSP; after a maintenance image no new firmware is
   expected, the application that was there must answer. The update is
   `done` (`verified`, `found`), or `failed` when the MG24 stays in its
   bootloader (the hub then runs with the UART parked: flash again). The
   updater asks nothing itself: its ZRHP probe was a second driver beside
   the backend's, two more threads whose stacks (36 KiB) the classic
   ESP32's internal RAM does not hold next to the updater's own (0.5.0
   HIL: the hub panicked in the probe before its restart, or the probe
   could not start and the new firmware was reported as answering
   nothing).
5. On the new backend, once its NCP session is up, the kept network goes
   onto the NCP (`network/restore` with `confirm`) when the NCP has no
   network and reports the backup's coordinator IEEE (or none):
   `hub_app::backend::select::after_switch`. The records (devices, names,
   groups, automations) stay in the hub's journal: they were the EZSP
   backend's (foreign to ZRHP) and become the restored network's. The
   network key, PAN ID, channel and frame counters (the backup's plus 10 000)
   are the backup's, so **the devices keep working without pairing again**.
   Otherwise the reason is shown (Settings, `ncp/update/status`
   `update.restore_message`) and `ncp/update/restore` (the "Restore
   network" button) tries again; any kept backup can also be restored by
   hand (`network/backup/replaced`, `network/restore`). **A maintenance
   image restores nothing**, automatically or with the button: the
   firmware that stays is often the one being replaced (on the way back the
   zigbee-rs NCP, whose NV overlaps EmberZNet's NVM3); the kept network
   waits (`restore: held`) for the next application image, whose flash
   restores it.

**Failures.** A bootloader whose menu never comes changes nothing: the
MG24 is reset into its application and the backend gets the UART back. A
failed upload leaves the MG24 in its bootloader (which survives every
upload) and the backend parked: flash again, or another image, or
`ncp/update/reset` (MG24 reset, hub restart). **A power cut or reset
during the flash** leaves `flashing` stored: the next boot calls it
`interrupted`, asks the bootloader first and, when the MG24 waits there,
starts the hub with the UART parked (it runs, shows the state, and never
sends anything to the bootloader's menu: no boot loop) and offers to flash
the stored image again; the kept network is restored afterwards. When an
application answers instead (the flash had completed and the hub restarted
before it ended), the kept network is restored onto it at that boot, as
after a completed flash; when that application is the stored ZRHP image
(its build ID and version), the update is `done`, not `interrupted`.

### Online install of SONOFF's EmberZNet

**On hardware** (2026-12-18, lab unit): SONOFF's 9.1.0 uploaded with
`online` (the pinned check) and flashed, the hub on EZSP 19 with the kept
network restored; the browser's download from SONOFF's server is not part
of that run (the host answers pages with `access-control-allow-origin: *`).

Settings › **Zigbee radio firmware** shows the firmware the MG24 runs
(`Running`) and, while it runs another EmberZNet or does not answer,
**Available online** with **Install**: the first pinned image, unless it
runs that version or a newer one. The images are pinned in the hub
(`hub_core::gecko::pinned`):

| Image | EmberZNet | EZSP | From | Size | SHA-256 |
|---|---|---|---|---|---|
| `donglem_mg24_zigbee_stable_9.1.0_115200.gbl` (SONOFF's current NCP, offered by its ESP32 firmware 2.x; offered first) | 9.1.0 | 19 | SONOFF's OTA server (`dongle-ota.sonoff.co`, `dongle-m-v2/firmwares/release_latest.json`) | 238 888 B | `d9fbd26be9790457e08bccc45e1b6d8d7ff1275059ba95be56e7f5ece440bc8c` |
| `donglem_mg24_zigbee_stable_1.0.0_115200_7.4.5.gbl` (SONOFF's stock NCP, the same bytes as `zigbee_ncp_uart_hw_donglem_v7.4.5.gbl`) | 7.4.5 | 13 | [iHost flasher add-on](https://github.com/iHost-Open-Source-Project/hassio-ihost-sonoff-dongle-flasher/tree/136ab2fe736a1e5e9c880c2334d2c95adf1e2f25/firmware-build) at commit `136ab2fe736a`, through `raw.githubusercontent.com` | 251 808 B | `44b81c1ecf81032b98d625388ae44c10d7c8a6abd1dcea10b2e2d934d7a311fa` |

Your browser downloads the file (the GitHub URL names a commit; SONOFF's
server serves whatever it has under the name, so only the SHA-256 pins it:
a file SONOFF replaced is refused, `verification_failed`; both hosts allow
the page to read it). The page uploads it into the `radio` area with
`online`: the hub takes the upload only if its length and SHA-256 are the
pinned ones, then flashes it as above (`foreign`, the network backed up and
kept first). The GBLs' application version says only `1`; the version
comes from the pin. SONOFF's 9.1.0 also comes at 460 800 and 921 600 Bd
(the same image, its UART rate changed): not pinned, the Dongle Max's UART
has no RTS/CTS; the hub names them by their SHA-256 when uploaded, and its
EZSP backend speaks EZSP 19 (`docs/ezsp-backend.md`). The offer is hidden while the zigbee-rs NCP runs:
going back from it needs the NV clear first
([the way back](#the-way-back-to-sonoffs-firmware)).

No other pinned image is offered. **The zigbee-rs ZRHP NCP** comes from
the zigbee-rs release mirror the page reads (`faronov.github.io/zigbee-rs/flasher/releases.json`,
CORS open; its release assets on `github.com` redirect without CORS): Settings ›
Firmware › **Check for update** finds the newest stable `zrhp-ncp` release
whose `gecko_images` hold the Dongle-M's NCP (`ncp/update/status`
`release_images`: `sonoff-dongle-m-mg24-ncp`, `efr32mg24-nv-clear`) with
a copy on the mirror, and offers **Install from GitHub**: while EmberZNet
runs, to switch to it; while the zigbee-rs NCP runs, when it is newer. The
browser downloads the GBL and uploads it with its signed release
statement (`verified`, refused otherwise), then the flash above runs (the
network backed up, kept and restored onto the new firmware). While the
zigbee-rs NCP runs, **Back to EmberZNet…** is step 1 of the way back: the
NV clear from the same release (a maintenance image; the network kept and
`held`); after its restart the pinned EmberZNet is offered again (step 2),
whose flash restores the network. The mirror lists the `gecko_images`
since faronov/zigbee-rs#123 (zigbee-rs NCP 0.1.11 and later).
The add-on has no newer EmberZNet for the Dongle Max's MG24 (its 7.5
and 8.0 images are for the Dongle Plus MG24, another board); SONOFF's OTA
server has 9.1.0.

### Which backend runs

`ncp_backend` (NVS, `ncp/backend/set`, console `ncp backend`): `auto`
(default), `ezsp` or `zrhp`, from the next boot (and `znp`, a TI Z-Stack
coordinator, in builds with the feature `znp`: in no Dongle-M image,
`docs/znp-backend.md`). A fixed setting starts
that backend without asking (but for `zrhp`'s one probe before any reset,
below), except at a boot that checks an NCP update (after a flash, or one
that did not finish): then it asks as `auto` does, so the new firmware or
the bootloader it left is found, and the setting chooses the backend
only (with its UART parked when the bootloader answered). `auto` asks the MG24 (`hub_app::backend::select`): the
backend whose NCP answered last first (one probe at a normal boot; EZSP
first without a history: the stock firmware), then the other, then the
bootloader's menu. Nothing answering starts the last backend (it keeps
trying). A probe of the wrong protocol changes nothing on the NCP: the EZSP
probe is an ASH reset and the version command at 115 200 Bd, which a ZRHP
NCP drops (no COBS delimiter, bad CRC; at its 460 800 Bd they are not even
characters); the ZRHP probe is a link handshake and `SYS_NEGOTIATE`/
`SYS_GET_INFO` at 460 800 then 115 200 Bd, which EmberZNet drops as ASH
frames with bad CRCs (and the EZSP probe's reset restarts its link); the
bootloader probe is a newline. `ncp/update/status` `backend` and `hub` on
the console show the setting, what answered, every probe and why this
backend.

**EmberZNet at another rate.** SONOFF's firmware 2.x installs its MG24
NCP at 115 200, 460 800 or 921 600 Bd. The EZSP probe starts at the rate
an EmberZNet NCP last answered at (NVS `zrh/ezsp_baud`, else 115 200) and,
when nothing answers there, sends one short reset at each other rate
(115 200, 230 400, 460 800, 921 600; ~5 s); the rate that answers is kept
and the EZSP backend runs at it (it tries the others too when its NCP
stops answering: `docs/ezsp-backend.md`, "Line rate"). Settings shows it
("NCP link"). There is no RTS/CTS on this board: SONOFF's 115 200 Bd build
is the one to use (the hub's online install pins it).

**Reset at boot.** As SONOFF's firmware, the hub resets the MG24 into its
application before the probes (which also leaves a bootloader entered
before a host restart), except for a zigbee-rs NCP that runs and answers:
when the setting (else the NCP seen last) is `zrhp` and no update was
interrupted, the ZRHP probe asks it first, without a reset, and only an NCP
that does not answer is reset and probed again. The zigbee-rs NCP keeps its
log until a host grants it LOG credit, its boot records included (the NV
it erased at its first boot after a flash, where its crystal tuning and
IEEE come from); the probe grants none, the backend's session does, so
they reach the hub's log (`ncp`) also after the hub restarts on a freshly
flashed NCP. A reset at the hub's start lost them. A boot without the hub
(bring-up, no PSRAM) resets the MG24 as before.

**A stuck MG24.** Once the hub runs, the NCP health watchdog of either
backend (device-support 14.6) resets an MG24 that stops answering through
GPIO15: a running NCP that answered the probe but whose stack is stuck is
recovered too. It leaves the MG24 alone while the NCP updater has its UART
(an update, the Gecko bootloader found at boot) and while the network kept
before an update goes onto the new firmware.

**Crash guard.** The ZRHP probe at boot (also the check of a freshly
flashed firmware) and the
ZRHP backend's start (until its session is up and 10 s later, at most a
minute) run armed (NVS `zrh/ncp_zguard`). A boot that finds the marker
after a panic or a watchdog reset counts a crash (a power cut counts
nothing); only a boot whose ZRHP path ran through ends the streak (a probe
that answered does not: the backend after it may still crash). After 2 in
a row the boot runs nothing ZRHP: EZSP starts with the UART parked (an
EmberZNet NCP that answers runs normally), `ncp/update/status`
`backend.why` and `zrhp_guard` say so, and the hub stays reachable to
flash another image. After 10 minutes without a crash the next boot tries
ZRHP once more (`zrhp_guard.retry_next_boot`). The count belongs to the
hub firmware (its ELF SHA-256): a hub update starts afresh.
`ncp/update/reset`, `ncp/backend/set` and a new NCP image end the streak
(so the boot after a flash checks the new firmware).
(HIL of 974b3241: the probe's ZRHP link driver ran on a 16 KiB stack and
its thread entry alone reserved 16 240 B, an inlined `Link::new` that only
another link profile needs; the overflow crashed the hub during the
post-flash check and at every boot after. The entry is 720 B now and the
probe runs the driver as the backend does, on its 32 KiB stack.)

### A remote radio instead of the MG24

Settings › Zigbee radio (`hub/radio/set`) can point the hub at a radio
behind a serial-over-TCP bridge on the LAN instead of the MG24
([remote-radio.md](remote-radio.md)): EZSP or ZRHP, from the next boot.
Then the MG24 is held in reset and not probed (no backend detection, no
crash guard, no restore of a network kept by an MG24 update), and
`ncp/update/*` (this section's flash, the restore and the reset) is
refused until the MG24 is used again; `ncp/update/status` says
`remote`. The backend setting `ncp/backend/set` stays the MG24's.

### The way back to SONOFF's firmware

The zigbee-rs NCP's NV journals (`0x0815_8000..0x0818_0000`) overlap
EmberZNet's NVM3 (`0x0817_6000..0x0817_E000`, 32 KiB), which does not
expect them there (the other way round, the zigbee-rs NCP recognises
EmberZNet's NVM3 headers and wipes its window at its first boot). Two
images, both flashed with `foreign`:

1. **The NV clear** (`ncp flash confirm foreign`): the network is backed
   up and kept, the zigbee-rs NCP's whole NV window is erased; its
   application stays, and nothing is restored onto it (a maintenance
   image: the kept network is held for step 2).
   zigbee-rs `efr32mg24-nv-clear.gbl` (the `efr32mg24-firmware` CI
   artifact of `products/efr32mg24`, ~164 KB: one erase-and-program of
   `0xFF` over `0x0815_8000..0x0818_0000`, no application tag). Whether
   Gecko Bootloader v2.04.02 takes a GBL without an application tag is
   checked on hardware (HIL 14); until then, or as an alternative,
   Nerivec's 40 KiB NVM3 clear for this chip (`0x0817_6000..0x0818_0000`,
   an application tag of type 0):
   `EFR32MG24A420F1536IM48_nvm3_clear_134217728_1572864_8192_134242304_40960.gbl`
   from [Nerivec/silabs-firmware-recovery](https://github.com/Nerivec/silabs-firmware-recovery)
   `gbl-builds` (commit `f74fc9b1b0aa`), 41 036 B, SHA-256
   `06b7e7e2f6718cd2e1ecfd2f1f7e9121462a49fac6b9261e986149834ea4f9c6`.
   Its 32 KiB sibling (`…_32768.gbl`, 32 844 B, SHA-256
   `59a8130a2be7e7d967b627747492dd5db3dcf57df2d91d2db1e928ba223a0e9a`,
   `0x0817_6000..0x0817_E000`) clears only EmberZNet's NVM3: the minimum
   for EmberZNet to start clean. The "app clear" images (1.5 MB) do not fit
   the image store.
2. **SONOFF's stock EmberZNet 7.4.5 NCP**
   (`zigbee_ncp_uart_hw_donglem_v7.4.5.gbl`, 251 808 B, SHA-256
   `44b81c1ecf81032b98d625388ae44c10d7c8a6abd1dcea10b2e2d934d7a311fa`,
   programs `0x0800_6000..0x0804_3754`), from
   [SONOFF's forum](https://forum.ewelink.cc/uploads/short-url/xpoAcAdJLxbujbp7uSVCT2TsiE4.gbl)
   or the [iHost flasher add-on](https://raw.githubusercontent.com/iHost-Open-Source-Project/hassio-ihost-sonoff-dongle-flasher/136ab2fe736a1e5e9c880c2334d2c95adf1e2f25/firmware-build/donglem_mg24_zigbee_stable_1.0.0_115200_7.4.5.gbl):
   the hub restarts on EZSP and restores the kept network onto EmberZNet
   (the same IEEE: custom token or DEVINFO, as before).

The hub names SONOFF's and Nerivec's images by their SHA-256
(`image.known`); none of the files is part of this repository. A network
kept by an update and not restored yet stays the one to restore through
the next update (here the stock image after the NV clear, after which the
zigbee-rs NCP runs no network to back up; also a retry after a failed
upload). Back to SONOFF's ESP32 firmware as well: `stock confirm`, after
the MG24 runs EmberZNet again.

### API (`ncp/*`, maintenance feature `ncp_update`)

| Request | Fields | Result |
|---|---|---|
| `ncp/update/status` | | `online` (the pinned images the web UI installs online: `id`, `label`, `version`, `url`, `size`), `release_images` (the zigbee-rs release's `gecko_images` ids it installs: the NCP, the NV clear), `backend` (`setting`, `running`, `found`, `why`, `bootloader`, `probes`, `seen`, `next_boot`, `uart_parked`), `zrhp_guard` (`crashes`, `armed`, `skipped`, `retry_next_boot`), `image` (the stored image: `size`, `sha256`, `crc32`, `kind` `zrhp`/`other`/`maintenance`, `fw`, `build_id`, `app_type`, `app_version`, `program`, `signed`, `known`), `store`, `upload`, `job` (`running`, `phase`, `attempt`, `sent`, `total`, `message`), `update` (the stored state: `phase` `flashing`/`failed`/`interrupted`/`done`, `message`, `in_bootloader`, `found`, `verified`, `from`, `backup_epid`, `restore` `wanted`/`pending`/`held`/`done`/`failed`/`none`, `restore_message`, `attempts`), `restoring`, `restore_offered`; also in `hub/system` `ncp_update` |
| `ncp/update/begin` | `size`, `sha256` (hex, optional), `online` (optional: a pinned image's `id`; the size must be its, and `end` refuses another SHA-256: `verification_failed`) | `chunk` (4096), `store`; refused while the hub's data are in RAM (the area is SONOFF's until the claim) |
| `ncp/update/chunk` | `offset`, `data` (base64, at most 4096 bytes) | `written`; an invalid image is refused (and the upload aborted) as soon as its bytes show it |
| `ncp/update/end` | | the image (as `image` above) and a `note` |
| `ncp/update/abort` | | |
| `ncp/update/start` | `confirm` (true), `foreign` (any image but a ZRHP NCP application), `force` (no backup required), `restore` (default true; a maintenance image never restores) | `state: started`; follow `ncp/update/status` |
| `ncp/update/restore` | `confirm` (true), `confirm_fewer_keys` (API 1.19: although the radio cannot keep every link key) | `state: restoring`: the kept network onto the NCP now (as after a switch); only when `restore_offered` (the restore failed, was not asked, or the flash did not finish; `invalid_state` while it is pending or held for an application image) |
| `ncp/update/reset` | `confirm` (true) | the MG24 reset into its application, the hub restarts |
| `ncp/backend/set` | `backend`: `auto`, `ezsp`, `zrhp` | from the next boot |

## Image and sdkconfig

Target `xtensa-esp32-espidf`, ESP-IDF v5.5.6, Xtensa Rust 1.97 (`esp`).

| Setting | Value | Why |
|---|---|---|
| Image header | DIO, 40 MHz, 16 MB, chip v3.0–v3.99 | as SONOFF's bootloader and application: the stock bootloader stays and boots it |
| PSRAM | quad, 40 MHz, `CONFIG_SPIRAM_USE_MALLOC`, C mallocs > 1 KiB and Wi-Fi/lwIP buffers to PSRAM, 32 KiB internal kept for DMA | 80 MHz PSRAM would need 80 MHz flash; heap policy of `firmware/hub` and `hub_core::resources` |
| `CONFIG_ESP32_REV_MIN_3` | v3.0 | no PSRAM cache workaround: smaller, faster code |
| Rust heap | prefers PSRAM (`zrh_espapp::alloc`, shared with the S3) | the application's data, WebSocket queues and the log ring live in PSRAM |
| Atomics | `-C target-feature=-s32c1i` + the same compile-time guard | S32C1I is not atomic between the cores on PSRAM; ESP-IDF's `__atomic_*` lock PSRAM addresses (`CONFIG_STDATOMIC_S32C1I_SPIRAM_WORKAROUND`, on for SPIRAM on the ESP32). CI checks the target features and disassembles the ELF: no S32C1I/SCOMPARE1 attributed to a Rust source (`tools/check-s32c1i.sh`); `atomics` measures it on hardware |
| Bluetooth | off | not in the feature set |
| Panic | recorders in RTC memory (`zrh_espapp::cpanic`: ESP-IDF panic through `--wrap=esp_panic_handler`, the Rust panic message, failed allocations); no core dump | the stock table has no `coredump` partition |
| App rollback | off | as SONOFF's build (above) |
| Web/MQTT | WebSocket support in esp_http_server; esp-mqtt plain TCP only; 3 SNTP servers; 4 KiB tcpip stack; 13 lwIP sockets (the HTTP server's 7 + 3, MQTT, SNTP, DNS) | as `firmware/hub` |
| Wi-Fi | 6 static RX buffers (internal, DMA), dynamic buffers in PSRAM, modem sleep off; WPA2 and WPA3 (SAE with H2E; no SAE-PK, no OWE) | internal RAM; the station runs only without Ethernet; SAE-PK and OWE as `firmware/hub` |
| Internal RAM | no IPv6, ROM printf (nano), silent asserts | as `firmware/hub` |
| Left out | Wi-Fi Enterprise, the TLS server, WPA3 on the soft-AP (the setup access point is open), directories, termios and `/dev/null` in the VFS, per-tag log levels, events posted from interrupts, esp_netif traffic events, GCM's non-AES fallback, the server's certificate after the handshake | as `firmware/hub`: nothing in the image uses them; the station keeps WPA2/WPA3 |
| NVS | SONOFF's partition, shared: own namespace `zrh`; no erase on init errors; Wi-Fi config in RAM; PHY data not stored | SONOFF's settings stay as they are |

Build (the first build downloads ESP-IDF into `.embuild`):

```sh
. ~/export-esp.sh && cd firmware/donglem && cargo build --release && cd ../..
CHIP=esp32 FLASH_SIZE=16MB FLASH_FREQ=40m MIN_REV_FULL=300 MAX_APP_BYTES=6291456 \
  tools/make-app-image.sh release target/zrh-donglem-app.bin zrh-donglem
python3 tools/make-otadata.py --seq 2 -o target/otadata-donglem-ota1.bin
```

(A local build whose ESP-IDF Python check fails on a constraint the
package index cannot meet yet builds with `IDF_PYTHON_CHECK_CONSTRAINTS=no`.)

Size: about **3.29 MB of the 6 MiB slot** (the bring-up image was 0.92
MB; CI prints the exact number and fails above the slot). Static RAM:
IRAM 101.5 KB of 128 KB, DRAM `.data` + `.bss` 33.2 KB (bring-up 30.9 KB).

## RAM budget (2 MB PSRAM)

**Internal (byte-accessible DRAM)**: an estimate from the bring-up
measurement and the image (thread stacks and internal allocations counted
from the code); `info`, `hub/system` `heap` and `cpu` measure it (HIL).

| Item | KiB |
|---|---:|
| Free at the bring-up console (measured: Ethernet driver, NCP UART, LED, console) | 247 |
| Static DRAM of the hub image (+2.3 KB) | −2 |
| Application thread 32, EZSP worker 12, HTTP server 8, LED +1 | −53 |
| Thread control blocks, esp_http_server and lwIP sessions, small C allocations (≤ 1 KiB stay internal) | −6 |
| **Free: Ethernet uplink, MQTT off** | **≈ 186** |
| MQTT on: bridge thread 16, esp-mqtt task 5, its buffers 2 | −23 |
| **Free: Ethernet uplink, MQTT on** | **≈ 163** |
| Wi-Fi station up (driver task, 6 static RX buffers, driver state, the network thread 6) | −40 |
| **Free: Wi-Fi uplink, MQTT on** | **≈ 123** |
| A maintenance job running (network map, scans: 12 KiB stack), a claim (8 KiB) | −12 |

Target: ≥ 40 KB minimum free in every case. The rest of the application
(device registry and models, WebSocket queues, catalog, EZSP host buffers,
the log ring) is Rust data in PSRAM. Levers if the measurement is lower:
no A-MPDU RX, Wi-Fi static RX buffers 6 → 4, the application thread's
stack from its measured high water, fewer HTTP sockets.

**PSRAM (2 MB)**: `hub_core::resources` gives a 2 MB board the same
limits as any PSRAM size (7 HTTP sockets with LRU purge, 128 KiB queued per
WebSocket client and 384 KiB in all, 64 KiB and 160 KiB of requests waiting
for the application, 8 KiB snapshot pieces, the built-in
catalog, MQTT queue 64 KiB and device model 256 KiB, 4 OTA streams); the
worst case fits with margin:

| Item | KB |
|---|---:|
| Application baseline: definitions, decoded example catalog (~90 KB), registry (S3 SuperMini 2 MB, measured) | ~160 |
| Devices: ~2–3.4 KB per device in the registry and models | 100 devices: ≤ 350 |
| WebSocket queues (≤ 128 KB per client, ≤ 384 KB total; requests ≤ 64 KB per client, ≤ 160 KB total) | ≤ 544 |
| MQTT queue (≤ 64 KB) and device model (≤ 256 KB) | ≤ 320 |
| Wi-Fi/lwIP dynamic buffers | 30–100 |
| HTTP/OTA/self-update chunks (4 KiB), OTA streams (fixed, ≤ 4), snapshot pieces (8 KB) | < 64 |
| **Worst case** | **≈ 1 440 of 2 048** |

## First flash of the lab unit (esprom, USB)

The lab unit gets its images over USB, not through the web console: only
two regions are written, both blank before the first flash (later flashes
rewrite `ota_1` only).

| Region | Offset | Size | Written |
|---|---|---|---|
| `ota_1` | 0x660000 | 6 MiB | `zrh-donglem-app.bin` |
| `otadata` sector 1 | 0x5D000 | 4 KiB | seq 2, VALID → `ota_1` (`tools/make-otadata.py`) |

Everything else stays (bootloader, table, `nvs`, `otadata` sector 0,
`phy_init`, SONOFF's application in `ota_0`, `files`). The bootloader picks
the valid `otadata` entry with the highest sequence number, so erasing
sector 1 again boots SONOFF's untouched application.

Verified backup first (already taken for the lab unit:
`~/.hwlab/artifacts/sonoff-dongle-max/esprom-flash-esp32-<mac>-16384K-<sha>.bin`,
16 MiB, read twice and checked against the chip's MD5; it holds the
device's credentials: **never commit or share it**).

```sh
D=cp210x-<CP2102N serial>
BK=~/.hwlab/artifacts/sonoff-dongle-max/esprom-flash-esp32-<mac>-16384K-<sha>.bin
hwlab target bsl identify --plugin esprom --device $D
# Plan only (reads, no gate; the chip stays in the loader):
hwlab target flash program --plugin esprom --device $D --path target/zrh-donglem-app.bin \
  --arg address=0x660000 --arg dry_run=true --yes
# 1. The application into ota_1 (an app partition: not protected).
hwlab target flash program --plugin esprom --device $D --path target/zrh-donglem-app.bin \
  --arg address=0x660000 --token program-flash --arg backup=$BK --config allow_flash=true --yes
# 2. otadata sector 1 (protected, raw data): boot ota_1.
hwlab target flash program --plugin esprom --device $D --path target/otadata-donglem-ota1.bin \
  --arg address=0x5D000 --arg raw=true --arg confirm_protected=modify-protected-region \
  --token program-flash --arg backup=$BK --config allow_flash=true --yes
# 3. Run, with 8 s of console.
hwlab target bsl reset --plugin esprom --device $D --config allow_reset=true --arg console_ms=8000 --yes
```

Write the application before `otadata`: a failed first step leaves the
stock application selected.

Back to SONOFF's firmware: `stock confirm` on the console, or from the
backup over USB:

```sh
# otadata sector 1 back to blank: SONOFF's application boots again.
hwlab target flash restore --plugin esprom --device $D --arg backup=$BK \
  --arg address=0x5D000 --arg length=0x1000 --arg confirm_protected=modify-protected-region \
  --token restore-flash --config allow_flash=true --yes
# Optional: ota_1 back to blank.
hwlab target flash restore --plugin esprom --device $D --arg backup=$BK --arg partition=ota_1 \
  --token restore-flash --config allow_flash=true --yes
```

(After `stock confirm`, `otadata` sector 0 holds the newer entry; restore
the whole `otadata` partition to return to the backup's state.) The `zrh`
NVS keys stay (SONOFF's firmware ignores them). A whole-flash restore also
puts back the NVS of the backup's date: it rolls back SONOFF's settings
changed since. **After a claim** of `files`, `stock confirm` (it writes
SONOFF's blocks back) or a restore of the `files` partition from the backup
comes first: SONOFF's firmware on a claimed region would format it.

## Console (UART0, 115 200 8N1, the CP2102N port)

| Command | What it does |
|---|---|
| `info` | firmware, chip, memory mode, partitions and layout verdict, running/boot slot, what `ota_0` holds, what `files` holds, straps, last panics, failed allocations, hub status |
| `ncp`, `ncp backend <auto\|ezsp\|zrhp>`, `ncp flash confirm [foreign] [force] [norestore]`, `ncp restore confirm`, `ncp reset confirm` | the NCP backend (setting, what answered), the stored MG24 image, the last update; the backend from the next boot; flash the stored image (also `mg24 flash …`; in a bring-up boot only with `force`: nothing backs the network up); restore the kept network; MG24 reset and hub restart ("Replacing the MG24 firmware") |
| `hub` | the NCP backend, its session, Zigbee network, permit join, devices, sessions, APS counters, where the data are; the EZSP link: sessions, failed starts, the last start phase by phase, ASH/EZSP/UART counters (retransmissions, NAKs, CRC errors, ACK timeouts, bad frames, callbacks with trailing bytes, overruns), the configuration values the NCP's memory did not hold |
| `permit [s]` | open joining (default 180 s, 0 closes; the result is logged) |
| `token` | the API token (generated at the first boot with the hub; `hub/token/rotate` changes it) |
| `files` | what `files` holds: claimed, interrupted, the copy; where the hub's data are; a running claim |
| `files claim` | what the claim would copy (reads the region: blocks used by the LittleFS walk or written), or why it is refused |
| `files claim confirm` | the claim by hand when the first boot's was refused (own thread), then a restart |
| `files recover` / `files recover confirm` | after SONOFF's firmware reformatted the claimed `files`: what the recovery would do, or why it is refused / the recovery claim (keeps the copy of SONOFF's original files), then a restart |
| `board`, `board set <k=v …>`, `board clear` | profile pins; NCP wiring overrides (e.g. `baud=460800`), next boot. Overrides that take flash/PSRAM or console pins are refused; **holding the button while the dongle powers up or resets ignores stored overrides for that boot** (then `board clear`) |
| `net`, `wifi set <ssid> [pw]`, `wifi clear` | Ethernet/Wi-Fi state; station credentials, used at once (the station runs when Ethernet has had no address for 10 s); `clear` from the next boot |
| `led <0-100>` | LED brightness |
| `mg24` | line levels, UART rate and errors |
| `mg24 reset`, `mg24 bootloader`, `mg24 ezsp info [init]`, `mg24 ezsp config [ID=v …]`, `mg24 baud <rate>` | the bring-up probes (MG24 reset; Gecko bootloader banner and menu, nothing uploaded; read-only EZSP probe with the EUI-64, the custom EUI-64 and CTUNE tokens, `init` resumes a stored network then resets the MG24; every configuration value of the NCP, after setting the given ones in its RAM only (IDs hex or decimal, e.g. `0x06=16`), then an MG24 reset; UART rate): only in a bring-up boot, the hub's backend owns the UART otherwise |
| `stock` | whether `ota_0` still holds SONOFF's application (project `Dongle-M`), what `stock confirm` does with `files`, or why it cannot |
| `stock confirm` | SONOFF's `files` data back (if claimed), `ota_0` selected in `otadata` (ESP-IDF verifies the image first), restart into SONOFF's firmware |
| `cpu [ms]`, `atomics` | CPU use per task; lost atomic updates between the cores (Rust atomics must lose none) |
| `restart` | ESP32 restart |
| `restart bringup` | one boot without the hub (the bring-up console with the MG24 probes); any later reset boots the hub |

After an ASH reset an EmberZNet NCP has no network up until the host calls
`networkInit`: `mg24 ezsp info` normally shows `NO_NETWORK` even with a
stored network (the hub's backend calls it at every session start).

## Not in this image, limits

- **Network backup/restore through EZSP**: an export and a restore onto
  the same network, and imports of the same and of another network,
  ran on the lab unit; another IEEE (the
  token interface, a one-time custom EUI-64) and a ZHA import are
  host-tested only (`docs/ezsp-backend.md`, `docs/migration.md`).
- **MG24 firmware updates** ("Replacing the MG24 firmware"): run on the
  lab unit in both directions (not yet: a power cut during an upload, item
  12); one image at a time (640 KiB), so the way back takes two
  flashes; uploaded images are checked by their structure and write
  ranges and named when known by their SHA-256; only the online install
  takes a pinned image (`hub_core::gecko::pinned`: SONOFF's 9.1.0 and 7.4.5), not a
  per-version allow-list manifest (`coordinator-profiles.md`); the zigbee-rs MG24 NCP
  needs its 38.4 MHz radio (zigbee-rs PR #21) and keeps the IEEE EmberZNet
  used (the custom token, else DEVINFO), with no IEEE override from the
  host.
- A SONOFF file system that the LittleFS walk cannot read is counted by
  its written blocks; more blocks in use than 29 plus the free spill slots
  at the end of `ota_store` (at most 157) is refused either way (RAM only,
  the reason in the banner).
- No app rollback (SONOFF's bootloader): a hub image that does not start
  needs USB.
- Sleepy devices on EZSP: a command queued for a sleeping device goes out
  at its next poll when the device polls at least every ~31 s (EmberZNet
  holds a frame for a child 30 s); a device that polls less often gets it
  after its next report (`docs/ezsp-backend.md`, "Sleepy devices").
- The ESP32-S3 SuperMini + MG24 bench profile of the `donglem` branch.

## HIL checklist (with the user's confirmation, after a fresh backup check)

Done on the lab unit: 1 (4 blocks claimed), 2 (session start 2.6 s), the
Wi-Fi part of 3, forming and a sleepy end device's join and interview of
5, `restart bringup` and the MG24 probes of 9. With 0.4.2 (2026-11-28):
13 (the switch to the zigbee-rs NCP 0.1.3, network kept) and 14 (the way
back and to 0.1.3 again). With 0.4.1 (2026-11-27):
the new `storage/status` fields and the claim refusals
`confirm_required` and `already_claimed` (not yet the recovery of 10),
and a restore over its own network (`docs/ezsp-backend.md`, "Not
verified").

1. Flash the hub image over USB as above (`ota_1`, `otadata` sector 1);
   boot log: PSRAM 2 MB, `memory mode psram`, stock table `Foreign`,
   running `ota_1`, `ota_0` = SONOFF Dongle-M, `files` = SONOFF's
   LittleFS; the first boot's claim (three blocks on the lab unit, walked
   by LittleFS), `files` claimed and in use; `info` heap figures for the
   RAM budget, at the console and after a minute.
2. EZSP session on the stock NCP: `hub` shows the session up, `network/info`
   (NO_NETWORK on a fresh NCP), the LED cyan with a network address.
3. Ethernet link and DHCP, the web UI and `/api` with the token; Wi-Fi
   fallback with Ethernet unplugged (`wifi set`, then the UI's Wi-Fi), the
   heap with Wi-Fi up.
4. `hub/system` `store` not volatile; restart: data kept. On a second
   unit if available: a power cut during the first boot's claim, and a
   refused claim (RAM-only banner).
5. Form a network (Settings › New network), join a device with the button
   (yellow LED), interview, control, restart: the device and its name stay.
6. MQTT with a broker and HA discovery; the catalog upload; a Zigbee OTA
   image into the store.
7. Self-update with the same image: `replace_stock` asked, SONOFF's
   application replaced, the hub boots from `ota_0` with its data (only on
   a unit whose way back is the USB backup).
8. On another run, before 7: `stock confirm` after the claim: SONOFF's
   firmware boots with its settings and its files (config, device info),
   stays selected across resets (no rollback); installation of
   `zrh-donglem-app.bin` through SONOFF's web console; the hub boots from
   `ota_1`.
9. `atomics`; `restart` with Ethernet up (GPIO0 clock at a software reset);
   `restart bringup` and the MG24 probes; `cpu` under API load.
10. Recovery (0.4.1): on a unit whose `files` SONOFF's firmware
    reformatted after the claim, `storage/status` `reformatted: true` and
    a plain claim refused `sonoff_reformatted`; `storage/claim` with
    `recover`: the hub restarts on the claimed region, takes the MG24's
    network and imports its devices; later `stock confirm` brings back
    SONOFF's original files.

11. `mg24 ezsp info` in a bring-up boot: the custom EUI-64 token (unset
    expected: the EUI-64 is the chip's) and `MFG_CTUNE`; `mg24 bootloader`
    shows the banner and the menu after the newline completely.
12. NCP update round trip with SONOFF's stock GBL (EZSP → EZSP, `foreign`):
    upload in the web UI, the backup kept, the flash (time, resent blocks),
    the hub back on EZSP with the network restored or kept; then a power cut
    in the middle of an upload: `interrupted`, the bootloader found at the
    next boot, the hub up with the UART parked, the flash repeated.
13. With the zigbee-rs MG24 NCP for the Dongle-M (38.4 MHz radio, zigbee-rs PR #21): EZSP → ZRHP
    with a joined device: the build ID verified, the hub on ZRHP
    (`ncp/update/status` `backend.running`), the network restored under the
    same IEEE, the device controlled without pairing again; boot time of
    `auto` with each NCP.
14. The way back: zigbee-rs `efr32mg24-nv-clear.gbl` (`restore: held`, no
    restore button; does
    Gecko Bootloader v2.04.02 take a GBL without an application tag? else
    Nerivec's 40 KiB NVM3 clear), the zigbee-rs NCP still answering after
    it; then SONOFF's stock GBL: EZSP with the network restored; `stock
    confirm` afterwards.
15. The hub's start on SONOFF's EmberZNet NCP (EZSP), on an existing claim
    and on a fresh one (`files` and `nvs` back to SONOFF's state from the
    backup): no `stack overflow in task main`; the boot log's
    `hub: started on its own thread, … B of its 12288 B stack used` and
    `main task: … B of its 8192 B stack used by the start-up`, the same on
    ZRHP (0.5.0 boot-looped on EZSP; its HIL ran on ZRHP only).
16. The admission figure (no host test reaches the firmware's wiring):
    with the hub up, `info`'s memory line has a `byte-accessible … KiB
    (largest block … KiB)` part (`logs::dram_heap()`, what the gateway's
    `Platform::heap` returns) that matches `hub/system` `heap.dram`
    (`free`, `largest_block`, read right after) and is well below
    `heap.free`; a maintenance job refused for memory (`busy`) gives the
    `heap.dram` figures, not `heap.free`'s. After a catalog download, a
    Zigbee OTA transfer, a web UI and Home Assistant connected and MQTT
    on: `heap.dram` `min_free` and `largest_block`, and
    `heap.psram_fallback` (expected 0).
