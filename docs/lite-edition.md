**English** | [Русский](lite-edition.ru.md)

# Lite edition (4 MB classic ESP32 without PSRAM)

**Status: experimental.** Both images and their updater build in CI
with size gates, the board profile and layout are host-tested, and their
memory was measured on a proxy (the SONOFF Dongle Max with its PSRAM
unused, [Memory](#memory)). A first HMG-01 Plus ran `zrh-lite-znp` 0.5.0
(USB install, boot, the ZNP session on Koenkk's Z-Stack 20240710, the
network adopted, the web UI over Ethernet); `zrh-lite`, Wi-Fi, the setup
access point and the updater have not run on the board yet. Installation,
what that unit showed and the open questions are in
[hmg01-plus.md](hmg01-plus.md).

The lite edition is the hub for gateways with a classic ESP32, **4 MB of
flash and no PSRAM**, and a radio on the ESP32's UART. First board: the
HamGeek HMG-01 Plus v1.5 (ESP32-WROOM-32, LAN8720 Ethernet, CH340C USB,
RF-BM-2652P4I = CC2652P7; the ZigStar UZG-01 design).

**With PSRAM: `zrh-zbbp`.** The SONOFF Zigbee Bridge Pro (4 MB flash,
2 MB PSRAM, Wi-Fi only, CC2652P1F; field-reported: a tester's unit runs
0.7.x, its 0.6.0 PSRAM failure was fixed in #201, [zbbridge-pro.md](zbbridge-pro.md)) runs `zrh-lite-znp`'s features built
with PSRAM support:

- the same layout, with its own bootloader and a Wi-Fi-only updater;
- the PSRAM profile's limits instead of [Memory](#memory)'s: no device
  cap, every device's interview knowledge in RAM, the Wi-Fi station kept
  up.

It is not one image for both boards. The PSRAM's pins (this board's
GPIO18/GPIO5) are fixed when the image is built and are the HMG-01 Plus's
Ethernet pins. The no-PSRAM sizing below is also built in.
[zbbridge-pro.md](zbbridge-pro.md#why-an-image-of-its-own) has the
measured cost: no flash, about 5 KB of IRAM and 0.4 KB of static DRAM.

**With 16 MB: `zrh-gw90`.** The AVATTO GW90-TI (the HMG-01 Plus's
wiring on an ESP32-D0WDR2-V3 whose PSRAM is unusable, 16 MB flash, PoE;
field-reported on 0.7.x, [avatto-gw90.md](avatto-gw90.md)) runs `zrh-lite-znp`'s
features with this page's limits, on a 16 MB safeboot table of its own
(`hub_core::layout::safeboot16`: the updater, a 6 MiB app slot, 8 MiB of
`hubdata`) with its own bootloader and updater, and with what that
`hubdata` has room for: the full catalog's bank slots and web tools
(gateway feature `catalog-full`) and the Zigbee OTA image store
(`ota-store`). Its app image is 60 KB larger than `zrh-lite-znp`'s, its
static RAM the same.

**With EmberZNet: `zrh-gw03`.** The eWeLink ZB-GW03 (EACHEN ZbBridge Pro
Ethernet: 4 MB flash, no PSRAM, LAN8720, an EFR32MG21 with an EmberZNet
NCP; field-reported on 0.7.x, [zb-gw03.md](zb-gw03.md)) runs this page's layout with
the **EZSP backend alone** (gateway feature `lite-ezsp`: `lite` and
`ezsp-backend`, without the ZRHP host core, the ZNP backend, the Dongle
Max's MG24 tools or a `files` region) and its own limits
(`Resources::LITE_EZSP`, [Device caps](#device-caps)), with its own
bootloader build and updater. The radio must run EmberZNet 6.7 or newer
(EZSP 8 or newer; verified on hardware: EZSP 9, 13 and 19), and a network stored on
it that the hub does not own stays off the air until adopted
([zb-gw03.md](zb-gw03.md)). Its app image is 14 KB larger than `zrh-lite-znp`'s, its
static RAM 0.3 KB smaller. An image with both EZSP and ZRHP (the Dongle
Max's backend detection) would not fit the 2 880 KiB slot (3.12 MB
measured). To keep 128 KiB of its slot free it leaves out the `lumi`
template's vibration sensors and cubes (hub-app `no-lumi-motion`:
Aqara DJT11LM, DJT12LM, MFKZQ01LM, CTP-R01 run generic there;
[device-support.md 17.4](device-support.md#174-vendor-templates-c-tier)).

## Two images: ZRHP or ZNP

The two lite images differ only in the coordinator backend, i.e. in what
the radio runs:

| | **`zrh-lite`** (ZRHP, the default) | **`zrh-lite-znp`** (ZNP, the fallback) |
|---|---|---|
| Radio firmware | the zigbee-rs NCP: NCP 0.1.7 or later, `zrhp-ncp-cc2652p7-rf-bm-2652p4i-<version>.bin` (GitHub release `ncp-v<version>` of faronov/zigbee-rs) | TI Z-Stack 3.x.0 coordinator, Koenkk's build for CC2652P7 modules: `CC1352P7_coordinator_20240710` or `_20250321` (`Koenkk/Z-Stack-firmware`, `coordinator/Z-Stack_3.x.0`); older 3.x.0 builds run with a warning |
| Flashing the radio | needed once: XZG's "flash Zigbee from URL" or `cc2538-bsl.py` over USB ([hmg01-plus.md](hmg01-plus.md#2-the-radio)) | nothing to do when the gateway already runs Koenkk's Z-Stack (XZG ships it; the first unit had 20240710); check the build in XZG's Zigbee page |
| Firmware (`firmware/gateway` features) | `lite`, `zrhp` (`firmware/lite`) | `lite-znp` = `lite`, `znp` and its limits (`firmware/lite-znp`) |
| Hardware status ([per image](compatibility.md)) | simulated only: the zigbee-rs CC2652P7 NCP has not run on hardware, no unit has run `zrh-lite` | field-reported: HMG-01 Plus units ran `zrh-lite-znp` 0.5.0 (boot, the ZNP session, the network adopted, Ethernet and the web UI, a device paired; [hmg01-plus.md](hmg01-plus.md#what-the-first-unit-showed)); the ZNP backend also ran on a CC2652P stick ([znp-backend.md](znp-backend.md)) |
| Existing Zigbee network | the new NCP starts empty: imported from a Z2M/ZHA backup (Settings › Migrate from Zigbee2MQTT or ZHA) | stays on the radio (Z-Stack keeps it in its NV, `NcpNv`): the hub starts on it; a Z2M/ZHA import brings the devices' names and settings |
| NCP diagnostics | `ncp log` (the NCP's log over ZRHP), `ncp bsl` | `ncp bsl`; the Z-Stack watchdog resets a silent radio on the reset line (GPIO16) |
| App image | 2.71 MB | 2.67 MB, 39 KB smaller ([Size](#size)) |
| Free RAM, devices (Ethernet / Wi-Fi) | the ZRHP host core's threads and state: 25 / ~15 devices | ~30 KB more free: 33 / ~24 devices ([Device caps](#device-caps)) |

Pick **`zrh-lite`** when the radio runs (or may be flashed with) the
zigbee-rs NCP: it is the hub's own stack, the one that gets new radio
features first. Pick **`zrh-lite-znp`** to keep TI's Z-Stack on the
radio: no radio flashing, the way to run the hub while the zigbee-rs
CC2652P7 NCP has not run on hardware yet, and today the one with room
for more devices. Switching later is an update with the other image's app
file (its updater takes both; or a USB flash of it): the settings stay;
the Zigbee network lives in the radio's firmware and the hub's records are
tagged with the backend that made them, so moving a network between the
stacks goes through a backup and Settings › Backup and restore.

Everything else (web UI, API, limits but the device cap, network,
layout, safeboot) is the same in both.

| | |
|---|---|
| Images | `zrh-lite-<version>` (`firmware/lite`, binary `zrh-lite`), `zrh-lite-znp-<version>` (`firmware/lite-znp`, binary `zrh-lite-znp`) |
| Firmware | `firmware/gateway` with the feature `lite` and one backend (the 16 MB gateways' firmware with fewer parts) |
| Board profile | `hub_core::profile::HMG01_PLUS` |
| Limits | `hub_core::resources::Resources::LITE`, `Resources::LITE_ZNP` (`zrh-lite-znp`: more devices), `Resources::LITE_EZSP` (`zrh-gw03`) |
| Layout | the safeboot table `firmware/lite/partitions-safeboot.csv` (its updater in `factory`), `hub_core::layout::lite` (both images) |
| Updater | `firmware/safeboot` for the classic ESP32 (`zrh-safeboot`, LAN8720 with the board profile's pins and the Wi-Fi station; [Updates](#updates)) |
| Release assets (the web flasher installs the HMG-01 Plus's and the GW90-TI's full image at 0x0 with an erase, after the backup it asks for, then offers Improv Serial's Wi-Fi setup; it lists the Bridge Pro and the ZB-GW03 without an install button: esptool over a UART adapter) | per image: `<image>-<version>-full.bin` (the whole 4 MB, written at 0x0) and `<image>-<version>-app.bin` (`ota_0` at 0xF0000; also the update file); shared: `zrh-lite-<version>-bootloader.bin` (0x1000, app rollback), `zrh-lite-<version>-partitions.bin` (0x8000), `zrh-lite-<version>-otadata.bin` (0xE000: selects the hub), `zrh-safeboot-<version>-lite.bin` (the updater, 0x10000). CI artifact `lite-firmware`: the same files (`release-dryrun-lite/`), the ELFs and the size reports |

## What it has and what it leaves out

| Part | Lite | 16 MB gateways (Dongle Max, SLZB-06) |
|---|---|---|
| Coordinator backend | one: **ZRHP** (`zrh-lite`) or **ZNP** (`zrh-lite-znp`) | EZSP, ZRHP (detected at boot) |
| Web UI, WebSocket API, Home Assistant integration | yes (the gateway's page without the ZCL console and the Report a problem buttons) | yes |
| Devices, groups, bindings, automations, scenes | yes | yes |
| Green Power | `zrh-lite` (the zigbee-rs radio has it) and `zrh-gw90`; not `zrh-lite-znp`, `zrh-zbbp`, `zrh-gw03` | yes |
| Network backup, restore, Z2M/ZHA import, maps, energy scan | yes (jobs run on a thread of their own while they run) | yes |
| Device definitions | generic support + definitions fetched by a client into `hubdata` (64 KiB) | + converter banks (576 KiB) and the web tools |
| Zigbee device OTA | yes, images streamed from a client (one at a time) | + the image store in flash |
| MQTT bridge | **no** (Home Assistant over the WebSocket API) | yes |
| Device records of releases before 0.5.0 (JSON) | **not read**: compact records only (the gateway feature `json-migration` is off: the snapshots' serde readers, ~63 KB) | read and stored compact (`json-migration`, in the default features) |
| TLS (online update checks, downloads) | **no**: the web UI and Home Assistant check for releases, the updater downloads them | the hub's own |
| Firmware updates (`firmware/*`) | through its **updater** in `factory` ([Updates](#updates)): an upload or the signed release, on trial | A/B slots |
| NCP firmware update | the TI radio through its ROM bootloader, streamed from the web UI (an Intel HEX or whole-flash `.bin`, its CCFG checked against the board's bootloader pin first; [Radio firmware](#radio-firmware)) | MG24 through its Gecko bootloader |
| Network | Ethernet **or** Wi-Fi, one at a time | Ethernet, Wi-Fi fallback, both kept |
| Remote radio, developer console | no | features |
| EZSP | only `zrh-gw03` (the EZSP backend alone) | yes |

For Home Assistant nothing changes: the integration uses the WebSocket
API, and the features the hub lists (`hub/info` `maintenance`) leave out
what the image lacks (no MQTT sensor). The hub-firmware update entity
installs through the updater, as on the Thread BR board's S3.

## Flash

### Layout

The install table is the safeboot layout (`firmware/lite/partitions-safeboot.csv`,
[safeboot.md](safeboot.md#the-classic-esp32-lite-edition)):

| Partition | Offset, size | Contents |
|---|---|---|
| bootloader | 0x1000 | ESP-IDF's, with app rollback (`CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`) |
| partition table | 0x8000 | |
| `nvs` | 0x9000, 20 KiB | settings (`zrh`), the updater's handoff (`sb`) |
| `otadata` | 0xE000, 8 KiB | which slot boots, the trial state |
| `safeboot` (factory) | 0x10000, 896 KiB | the updater (`firmware/safeboot` for `xtensa-esp32-espidf`) |
| `app` (ota_0) | **0xF0000, 2 880 KiB** | the hub |
| `hubdata` | 0x3C0000, 256 KiB | the hub's data |

0.5.0 installed the lite images with an interim table (`partitions.csv`:
the app in `factory` at the same 0xF0000, 0x10000–0xF0000 blank, no
`otadata`); the images still run on it (no updater there, USB updates
only). Moving such a unit to the safeboot table writes, over USB without
an erase, the bootloader, the table, `otadata`, the updater **and the new
app** (in the same place, 0xF0000): its settings (`nvs`) and its data
(`hubdata`) stay. Without the new app the 0.5.0 app stays in `ota_0`, with
no `firmware/*`: it would never hand itself to the updater
([hmg01-plus.md](hmg01-plus.md#from-050s-interim-table)).
`hub_core::layout` takes both tables as `Layout::Lite` on 4 MB flash and
refuses them on a larger one.

`hubdata` (`HubdataMap::for_size(256 KiB)`): host store journal 128 KiB,
catalog state 8 KiB, manifest 24 KiB, fetched definitions 64 KiB, scratch
32 KiB; no converter banks, no web tools, no room for the journal to
extend into. The 128 KiB journal holds ~36 device records of 2.1 KB in the JSON of
earlier releases (`docs/no-psram.md`, "Journal capacity") and far more
compact ones (~0.3 KB each, #143): more than the RAM allows. Any
other table keeps the hub's data in RAM (32 KiB, lost at every restart)
and says so.

### Size

The CI job `lite` builds both images and their updater and fails when
either app image exceeds **2 949 120 B** (the 2 880 KiB slot of the lean
safeboot layout) or the updater **917 504 B** (its 896 KiB `factory`
slot); the safeboot analysis also gives 2 752 KiB (2 818 048 B) with a
standard safeboot. The job's summary has the ZRHP/ZNP table below and the
updater's size for every run.

| Image | Bytes | Left in its slot | Left in 2 752 KiB |
|---|---:|---:|---:|
| `zrh-slzb06` (the closest 16 MB image, main d8eacea) | 3 344 000 | −394 880 | −525 952 |
| **`zrh-lite`** (ZRHP; #168 on main 2e8a19e) | **2 709 104** | **240 016** | **108 944** |
| **`zrh-lite-znp`** (ZNP; #168 on main 2e8a19e) | **2 670 064** | **279 056** | **147 984** |
| `zrh-safeboot` (the updater for the classic ESP32) | 860 800 | 56 704 | |

CI builds with the network health and its extras
([network-health.md](network-health.md): about 32 KB per image; main 2e8a19e: 2 677 264 and 2 638 272 B) and the
updater's handoff (the app's side of [Updates](#updates): about 23–24 KB
per image; main c2dc445, hub 0.5.0: 2 647 952 and 2 606 416 B). The
devices' knowledge read from their records
([no-psram.md](no-psram.md#cold-device-data), feature `cold-data`) adds
17–18 KB per image to these. Earlier: local builds on main c93ce39 (#143, #144: compact device records and last
values; the lite images are built without the gateway's default
features, so without `json-migration`). On main 2618da5 they were
2 664 976 and 2 596 176 B;
since then the ZNP backend gained its auto detection and probe (#153) and
the app the passive network map and install codes (#151, #152). Static
RAM is the same in both:
`.dram0.data` 15 944 B, `.dram0.bss` 16 656 B, IRAM code 95 147 B
(`zrh-slzb06`: 16 680 / 17 376 / 95 307).

After 0.7.1 the lite images (`zrh-lite`, `zrh-lite-znp`, `zrh-zbbp`,
`zrh-gw03`, `zrh-gw90`) are built without Rust panic locations
(`-Zlocation-detail=none` in each crate's `.cargo/config.toml`, about
52 to 63 KB per image) and, except `zrh-gw90` (16 MB), without ESP-IDF's
error names (`CONFIG_ESP_ERR_TO_NAME_LOOKUP=n` in
`firmware/lite/sdkconfig.defaults`, about 7 KB). A crash report's panic
then names no file and line, and ESP-IDF errors show as hex codes
([crash-reports.md](crash-reports.md)). The CI job `size-summary` shows
every image's app bytes, its headroom and the owners that changed most
against the base, in the job summary and on the pull request.

ZRHP against ZNP (image bytes by owner, `tools/size-report.py`): the ZNP
image is **42 128 B smaller**.

| Owner | `zrh-lite` | `zrh-lite-znp` | Change |
|---|---:|---:|---:|
| `hub_ncp` + `zigbee_zrhp` (the ZRHP host core and protocol) | 137 542 | 0 | −137 542 |
| `hub_znp` (the ZNP backend: MT host, NV, backup/restore, detection) | 0 | 113 409 | +113 409 |
| Rust `std` + `core` + `alloc` (the ZRHP host's own threads, channels and generic code) | 349 984 | 324 888 | −25 096 |
| `hub_app` + `hub_coord` (the app instantiated for its backend; ZNP's watchdog) | 317 802 | 332 693 | +14 891 |
| `zrh_gateway` (`zrhp` glue: the NCP lines, `ncp log`) | 60 291 | 55 734 | −4 557 |
| C and the rest | | | −3 233 |

What the lite image leaves out, by owner (`tools/size-report.py`, image
bytes, `zrh-lite` against `zrh-slzb06`, both on main d8eacea):

| Owner | `zrh-slzb06` | `zrh-lite` | Change |
|---|---:|---:|---:|
| `hub_ezsp` (EZSP backend) | 129 557 | 0 | −129 557 |
| unattributed rodata (strings, tables, the web page, the certificate bundle) | 580 316 | 460 057 | −120 259 |
| Rust `core` + `alloc` + `std` (fewer generic instances) | 442 294 | 340 558 | −101 736 |
| `hub_mqtt` + esp-mqtt | 92 008 | 0 | −92 008 |
| mbedTLS (Wi-Fi Enterprise's TLS client, X.509, RSA, WPA3 big numbers) | 110 177 | 27 982 | −82 195 |
| `zrh_gateway` (MG24 updater, `files` claim, self-update) | 107 051 | 60 005 | −47 046 |
| `hub_store`, `hub_ota`, `hub_coord`, `hub_devices` (OTA store, advanced console) | 593 709 | 555 254 | −38 455 |
| `hub_app` (EZSP glue, OTA store) | 320 319 | 296 223 | −24 096 |
| wpa_supplicant (no WPA3, Enterprise, roaming) | 38 923 | 17 682 | −21 241 |

The largest parts left: `hub_devices` (the engine, 498 KB), `hub_app`
(296 KB), Rust core/alloc/std (341 KB), `hub_ncp` (the ZRHP host core,
122 KB), `zdef` (catalog decoding and signature checks, 115 KB), Wi-Fi
(net80211, pp, phy: 159 KB), `serde_json` 58 KB, lwIP 51 KB.

sdkconfig of the lite edition (`firmware/lite/sdkconfig.defaults`, after
the gateway's and the no-PSRAM profile's): 4 MB DIO flash; no TLS
(`CONFIG_MBEDTLS_TLS_DISABLED`), no certificate bundle, no Wi-Fi
Enterprise, WPA3, GCMP, roaming, MBO or 802.11k/v (WPA2-Personal stays),
no SHA-512 or GCM in mbedTLS (nothing uses them; about 7 KB);
3 + 3 Ethernet DMA buffers (the minimum; 4 + 4 until 0.7.1); 10 lwIP sockets; esp_timer's stack 2.5 KiB;
from the gateway's settings no directories, termios or `/dev/null` in the
VFS and no per-tag log levels (nothing uses them).

## Network: Ethernet or Wi-Fi

In the lite edition one thread runs both, never at once (the SLZB-06's
no-PSRAM image keeps Ethernet only: its station, with WPA3, takes
45–54 KiB, measured when it also had Wi-Fi Enterprise; `Resources::wifi_fallback_min_free` is set
for the lite image only):

- Ethernet is preferred. The Ethernet driver starts at boot and stays
  installed (so a cable plugged in later is seen).
- The Wi-Fi station starts after 10 s without an Ethernet address
  (60 s within two minutes of a switch back, so a flapping link does not
  start and stop the driver every few seconds), and only with
  **68 KiB of internal heap free**: the station (24.6 KB connected,
  measured), a client connecting (20 KB) and the 24 KiB margin. Otherwise
  `wifi` says how much is free and how much it needs, and it tries again
  every 30 s. With more than about 7 devices (`zrh-lite`; 25 with
  `zrh-lite-znp`) the fallback cannot start: such a hub needs its cable
  (or `net eth off` and Wi-Fi only).
- Once Ethernet has had an address for 5 s, the station is stopped and its
  driver de-initialised (`esp_wifi_deinit`): its RAM goes back to the hub.
- `wifi off` / `wifi on` (stored) keep the station off or let it run;
  `net eth off` leaves the Ethernet driver out from the next boot
  (Wi-Fi-only use, more RAM for devices).
- The interfaces have different addresses: clients (Home Assistant, the
  browser) reconnect to the other one after a switch. A DHCP reservation
  for each, or one interface in practice, avoids surprises.
- Random numbers come from the ESP32's hardware RNG with the radio as its
  entropy source while the station runs, and from the SAR ADC's noise
  (`bootloader_random_enable`) before it starts and after it is
  de-initialised: the teardown and the switch of the source happen under
  one lock (`firmware/gateway/src/entropy.rs`, the state in
  `hub_core::entropy`). That covers the API token in both images and, in
  `zrh-lite`, the network key, PAN ID and extended PAN ID of a new
  network (the ZRHP host core forms it). In `zrh-lite-znp` Z-Stack forms
  the network and the key comes from hub-znp's `random16`: std's
  `RandomState` (seeded from `esp_fill_random`) XOR the radio's
  `SYS_RANDOM` for every byte pair, so it is as strong as the CC2652's
  TRNG whatever the ESP32's source was at that moment.

`hub/system` `network_mode` is `exclusive` (images with PSRAM:
`fallback`).

**Setup access point.** With no address on any interface for 30 s after
boot (2 min with Wi-Fi credentials stored) the hub opens an open access
point `zrh-hmg01-plus-XXXX` (`zrh-avatto-gw90-XXXX`,
`zrh-zbbridge-pro-XXXX`) with a setup page at `http://192.168.71.1/`
(Wi-Fi network and password, **Ethernet only**; the change waits with
the page's request for a confirmation on the hub, which applies exactly
it: the button held 3–10 s, or `setup confirm` on the console; never the
API token: the access point is open, and what crosses
it, the Wi-Fi password included, can be read nearby). It is a **captive
portal**: the phone shows "sign in to network" and opens the page itself
(every DNS name is the access point's address while it runs, answered by
the network thread between its turns, no task of its own; the phones'
connectivity checks get a `302` to the page; no DHCP option 114, whose
API must be HTTPS). While a change waits the page says which button to
hold, what the LED does and how long is left. After a Wi-Fi change it
shows where the hub is then: `http://<address>/` (copy button) and
`http://zrh-<board>-xxxx.local/`, also after the access point is gone;
the access point stays two minutes after the station's address for it
(Android may switch back to mobile data or the home network meanwhile:
join the setup network again to read it), and the console prints the
address (`setup: the hub is on Wi-Fi "…" at http://…/`). It runs on the
Wi-Fi fallback's driver (`CONFIG_ESP_WIFI_SOFTAP_SUPPORT`, off in the
no-PSRAM profile, is on in the lite images), so it obeys the same rules:
only while Ethernet has no address, only with the 68 KiB free, gone with
the driver once Ethernet has had an address for 5 s; with credentials the
station joins it on the same driver and keeps trying every 30 s. It
closes a minute after an interface got an address (two after the page's
Wi-Fi change), and never opens again in that boot once one had: a hub
whose Wi-Fi drops later keeps trying the station, without an access
point, until a restart. `setup off` (Ethernet only) keeps it closed;
`setup` on the console says where it stands. Details:
[Setup without a network](setup.md#setup-without-a-network).

**The hub's name.** On the LAN the hub answers multicast DNS as
`zrh-<board>-xxxx.local` (the setup access point's SSID in lower case)
with its web UI as the `_http._tcp` service and its API as
`_zigbee-rs-hub._tcp` (Home Assistant finds it; not zrh-gw03:
[device-support 15](device-support.md#15-boundary-to-a-home-assistant-integration)),
and its DHCP clients send
the same host name (routers list it). One UDP socket, the group joined on
the interface with an address, answered by the network thread between
its turns: no task, no ESP-IDF mDNS component.

**API token without the console.** The web UI's token prompt on the LAN
has **Get the token with the hub's button** (`hub/link/start`, API 1.12):
hold the button 3–10 s within a minute (the LED blinks fast once held
long enough) and the page gets the token; `link confirm` on the console
does the same. Never through the setup access point, and only for a
client on the hub's own subnet, a browser there only from the hub's own
page ([Setup without a network](setup.md#setup-without-a-network)): from another
subnet or VLAN read the token on the console.

**The API on the console.** `api <json>` sends one request of the
WebSocket API ([device-support 14](device-support.md)) in a trusted
session and prints its result frame, a list piece by piece; a line holds
at most 255 characters. It covers what the web UI cannot do at the moment,
e.g. a stuck device: `api {"type":"devices/list"}` lists the IDs, then
`api {"type":"devices/remove","device":"zb:<ieee>","force":true}` removes
it at once. All the gateways' consoles and the S3 hub's have it (the
ESP32-S31's has its own, [esp32-s31.md](esp32-s31.md)).

**Improv Serial.** The console answers Improv Serial (115 200 Bd, the
CH340C's port): the web flasher's *Connect to Wi-Fi* right after a USB
install stores the credentials; the station then starts as above.

## Memory

### Limits (`Resources::LITE`, `Resources::LITE_ZNP`)

| Limit | No-PSRAM profile (SLZB-06) | Lite | Why |
|---|---|---|---|
| Devices (`max_devices`) | 24 | **25** (`zrh-lite`), **33** (`zrh-lite-znp`) | [Device caps](#device-caps) |
| Devices' interview knowledge in RAM (`cold_cache`) | 4 | **2** | the others' is read from the device's stored record when needed ([no-psram.md](no-psram.md#cold-device-data)) |
| Joining (`join_min_free`) | 56 KiB free | **48 KiB** free | the 24 KiB margin, a client connecting (20 KB) and one more device (~2.6 KB); checked when joining opens and at every device added while it is open (it then closes, event `join_closed`); on Wi-Fi it stops joining at about 16 devices (`zrh-lite`, estimated) |
| WebSocket queue per client / all | 16 / 32 KiB | 12 / 24 KiB | one browser tab and Home Assistant |
| Requests waiting per client / all | 20 / 36 KiB | 20 / 24 KiB | one 16 KiB frame and small requests |
| Snapshot pieces | 4 KiB | 3 KiB | |
| HTTP server stack | 8 KiB | 5 KiB | high water 2.3 KB; the deepest path 3.5 KB (a setup page's POST, its JSON refused unparsed beyond 2 levels), checked in CI |
| HTTP sockets | 3, no purge | 3, no purge | |
| Application thread | 28 KiB | 28 KiB (28 in 0.6.0, 32 until 0.7.4) | high water 23.7 KB (ZRHP, 1 device), 20.0 KB (ZNP), measured before the app's construction (~11 KB) left its stack; 0.6.0's 28 KiB overflowed into the heap on a GW90-TI (a definition decoded as a device was resolved again after a catalog commit, 33 KB deep). The deepest path, with the recursions' stated depths (`tools/stack-recursion.txt`), 22.5 KB on `zrh-gw90`, checked in CI with 4 KiB kept for calls through trait objects (`tools/check-gateway-stacks.sh`); that commit's path takes 20.4 KB now ([no-psram.md](no-psram.md#the-application-threads-28-kib)) |
| ZRHP driver / lifecycle threads (`zrh-lite`) | 7 / 7 KiB | 7 / 7 KiB (8 / 8 and a 7 KiB pump thread before, and a 4 KiB reader thread) | the deepest paths 5.3 / 3.8 KB, checked in CI with 1 / 3 KiB kept for the interrupt frame and the calls through trait objects (`tools/zrhp-stacks.sh`); high water 4.7 / 2.9 KB after the API load. The coordinator's pump runs on the lifecycle's thread (no `zrhp-pump`). No reader thread: the UART driver's event task (`ncp-uart-ev`) rings the driver, which reads the port itself (`PortRx::set_bell`) |
| ZNP worker thread (`zrh-lite-znp`) | — | 11 KiB (20, the backend's default, in 0.6.0; 12 until 0.7.4) | high water 3.5 KB without a session; deepest path 6.2 KB, checked in CI with 4 KiB kept for the UART and the reset line |
| Network thread | 6 KiB | 6 KiB | deepest path 4.9 KB (a captive DNS answer lwIP has no memory for, 1.6 KB of it the log line), checked in CI with 1 KiB kept for the interrupt frame |
| Maintenance jobs | a long-lived 12 KiB thread | a 12 KiB thread per job, only while it runs (refused when its stack is not free) | a backup job took 29 KB at its peak |
| `ncp-uart-ev`, esp_timer | 3 / 3.5 KiB | 2 / 2.5 KiB | high water 0.9 / 0.8 KB |
| Diagnostics frames | 8 per device, 3 KiB for all | 8 per device, 1 KiB for all (2 KiB until 0.7.1) | over the budget the device holding the most loses its oldest: every device's 8 up to about 5 devices, 2 each at 20 |
| Log ring (`hub/logs`, `log_ring_bytes`) | 2 KiB | 1 KiB (2 KiB until 0.7.1) | about a dozen recent lines; the crash report's lines before a reset are a separate 2 KiB ring in RTC memory |
| Link history (`health_hours`) | 6 h | 3 h (6 h until 0.7.1) | 0.10 KB a device instead of 0.15; the weak-link reasons (delivery failures, rejoins, route changes) are judged over these 3 hours ([network-health.md](network-health.md)) |
| Built-in example catalog, kept network map, OTA streams | none, none, 1 | none, none, 1 | the examples are not built into the images without PSRAM either (hub-app feature `examples`: ~5.7 KB of flash); `zrh-zbbp` has them, loaded with its PSRAM |
| NCP UART rings | 4 + 2 KiB | 2 + 1 KiB | 115 200 Bd |
| RAM-only store (no data region) | 32 KiB (was 128) | 32 KiB | no-PSRAM heaps have no 128 KiB block: the boot aborted |

### Measurements

On the proxy: the SONOFF Dongle Max (ESP32-D0WDR2-V3) running the lite
images built for its pins and without PSRAM support (`firmware/lite` and
`firmware/lite-znp` feature `proxy-dongle-m`, installed through the
Dongle Max's own `firmware/*` update, the unit taken back from a verified
flash backup afterwards), Home Assistant's integration connected, the
journal in flash as on the lite board. The unit has no Ethernet cable: the
Ethernet driver ran without a link, the network was Wi-Fi. Its MG24 runs
the zigbee-rs ZRHP NCP: `zrh-lite` had its session, its network and one
device (an ESP32-C6 sensor); `zrh-lite-znp` found no Z-Stack (its worker
retrying `SYS_PING`), so it ran without a session and without devices
(the stored records were the ZRHP image's: `NcpNv` left them unloaded).
main 2618da5 with this change. Byte-accessible internal heap (`mem`), of
299 384 B.

| Point | `zrh-lite` (ZRHP) | `zrh-lite-znp` (ZNP) | ZNP − ZRHP |
|---|---:|---:|---:|
| Before the hub | 245 KiB (Rust heap 4 KiB) | 245 KiB (4 KiB) | 0 |
| Hub started (app, backend, threads) | 141 KiB (Rust heap 39 KiB) | 178 KiB (14 KiB) | **+37 KiB** |
| HTTP server | 111 KiB | 148 KiB | +37 KiB |
| Ethernet driver (no link) | 101 KiB | 143 KiB | +42 KiB |
| **Wi-Fi mode**, idle (station up, Ethernet driver installed) | **75.4 KB** (Rust heap 47.4 KB) | **117.5 KB** (18.7 KB) | +42.1 KB |
| a browser connecting (page, session, snapshot, requests) | min 56.2 KB (−19.2 KB) | min 101.8 KB (−15.6 KB) | |
| Home Assistant-like session and a browser at once | min 54.9 KB (−20.0 KB) | min 101.8 KB (−15.1 KB) | |
| `wifi off` (station de-initialised) | **99.5 KB** (+24.1 KB) | **141.5 KB** (+24.0 KB) | +42.0 KB |
| `wifi on` again | 73.9 KB (no leak) | 116.1 KB (no leak) | |

Earlier (main c5ea071, `zrh-lite`): Wi-Fi idle 74.0 KB, a backup job
−29 KB at its peak, Wi-Fi only (`net eth off`) 87.9 KB (+13 KB: the
Ethernet driver).

Where the ZNP image's ~40 KB came from (the measurements above):

- **Threads:** the ZRHP host core runs four (`zrhp-rx` 4 KiB, `zrhp-link`
  8 KiB, `zrhp-pump` 7 KiB, `hub-lifecycle` 8 KiB: 27 KiB of stacks; now
  two of 7 KiB: 14 KiB, each checked against its deepest path; the
  driver reads the UART itself, rung by the UART's event task, and the
  coordinator's pump runs on the lifecycle's thread), the
  ZNP backend one (`znp-worker`, 20 KiB then, 11 KiB now).
- **Heap:** the ZRHP host core's state and buffers: Rust heap 39 against
  14 KiB at the start. The proxy's ZNP figures lack its session (~3–5 KB
  on the ESP32, estimated) and the ZRHP image's one device (~4 KB): the
  like-for-like difference was about **33–35 KB**.
- **Static RAM:** none. Both images have the same `.dram0.data` (17 348 B)
  and `.dram0.bss` (16 520 B).

#### Where the ZRHP host core's heap goes

`crates/hub-app/tests/backend_heap.rs` runs the app with the lite limits
on each backend's simulator, a session up, then 12 simulated plugs,
lights and sensors joined and interviewed, and attributes every live
allocation to the code that made it (the simulators' own left out, the
codecs they call included: the ZNP simulator's NV items had counted as
the ZNP backend's, ~3 KB, in the first figures of this table). On the
host (64-bit), each backend in a process of its own; the ESP32's bytes
from the same types' 32-bit layout:

| Component | ZRHP, 0.6.0 / main | ZRHP, this release (`zrh-lite`) | ZNP | ESP32, `zrh-lite`: before → now |
|---|---:|---:|---:|---:|
| The ZRHP link (`zigbee_zrhp::link::Link`: its transmit and receive slots, 652–672 B each) | 11 848 (8 + 8 slots) | 6 552 (4 + 4, feature `minimal-link`) | — | 11 832 → 6 536 |
| The driver's input channel (std's: a block of 31 inputs, sized by the largest) | 4 224 (a call inline, 128 B) | 1 248 (a call boxed: 32 B an input) | — | 2 984 → 624 |
| The reader thread's buffer | 1 024 | 1 024 | — | 1 024 |
| The driver's events channel (31 events) | 1 496 | 1 496 | — | ~870 |
| The rest of the host core (its threads' handles, the lifecycle's, driver's and pump's state, channels, the request table's 4 slots) | 6 933 | 6 933 | — | |
| **The backend's own heap at the start** (`hub_ncp` / `hub_znp`) | **25 525** | **17 253** | **395** | **−7 656** |
| The app with its backend at the start, all of it | 48 218 | 39 946 | 21 107 | |
| Per device: the backend's own (request lists a network's interviews grew) | 408 | 109 | 21 | |
| Per device: all of it (12 devices) | 4 893 | 4 632 | 4 555 | |

The rest (the app, the engine, the store, the API session) is the same
on both backends. What the ZRHP host core does **not** keep: Trust Center
and key tables, neighbour, route and address tables, APS fragments,
security frame counters beyond the checkpoint log: those stay on the NCP
(host-backed tables, `HOST_TABLES`, are not used); the host store's
ZRHP device registry is 32 B a device. The difference is the reliable
link (ZNP's MT frames have no retransmission window: one 293 B frame
assembler) and the four threads. The ZNP backend keeps no room a burst
grew: its request queue goes back to 64 slots once empty, its event
backlog is bounded at 16 (48 B each on the ESP32) and the indications
held before a session is up are freed when it is (21 B a device left,
its frame assembler's).

What this release changed in the host core:

- **The minimal host's link** (hub-ncp feature `minimal-link`, in
  `zrh-lite`): 4 transmit and 4 receive slots and a receive window of 4,
  the least the ZRHP spec allows any host (3.3) and the profile
  zigbee-zrhp's tests run against an indication storm, instead of the
  embedded host's 8 and 8: 5 296 B. At 115 200 Bd a 640 B frame takes
  56 ms on the line, so 4 frames in flight still keep it busy; the other
  images keep 8.
- **The link's payloads in byte arenas** (zigbee-rs #76, every ZRHP
  image): the frames kept for retransmission share 1 280 B (two full
  frames; 2 560 B on the images with 8 slots) instead of a 640-byte
  region per slot, frames from the NCP that arrive in order are lent
  straight from the COBS buffer, and 640 B (1 280 B) hold the ones that
  arrive ahead of a lost one. The link is 3 360 B on the ESP32 instead
  of 6 536 B (5 472 B instead of 11 832 B with 8 slots): measured on the
  host, `zrh-lite` 3 176 B less heap, the 8-slot images 6 360 B; on the
  SONOFF Dongle Max's lite proxy image 3 KiB more free at idle (82 / 79
  KiB, minimum 65 / 61 KiB) and the Rust heap 40 instead of 43 KiB. The
  image is 3 KB smaller (the link's template in flash; after 0.7.7 there
  is none: the driver's thread builds the link in its allocation).
- **The driver reads the UART itself** (the gateways): the UART driver's
  event task rings the link driver when bytes arrive, so no `zrhp-rx`
  thread (3 KiB of stack and its task block), no 1 KiB reader buffer and
  no channel blocks of reads. Measured on the SONOFF Dongle Max's lite
  proxy image against the same image with the reader thread: 85 / 79 KiB
  free at idle (minimum 69 / 63), 44 / 39 KiB after the API load, Rust
  heap 42 / 44 KiB; zrhp-link 408 B more stack used (it reads the port).
- **A call is boxed in the driver's input channel**: the channel's
  blocks hold 31 inputs each, sized by the largest variant; 2 360 B on
  the ESP32 (every ZRHP image).
- **Burst room given back**: the driver's request table (160 B a request
  on the ESP32) and the pump's lists of APS requests in flight (160 B)
  and held (72 B) keep room for 4 once empty instead of the most a burst
  (a network's interviews, a backup) ever held (every ZRHP image).

Thread stacks, least free after the loads (bytes free of the stack),
`zrh-lite`: hub-app 4 956 of 28 672, hub-lifecycle 4 720 of 8 192, httpd
2 772 of 6 144, zrhp-pump 3 484 of 7 168, zrhp-link 3 460 of 8 192, net
2 936 of 6 144, zrhp-rx 2 320 of 4 096, main (console) 1 684 of 8 192, led
1 828 of 3 072, esp_timer 1 800 of 2 560, ncp-uart-ev 1 188 of 2 048, the
Wi-Fi driver's task 376 of 3 072 (ESP-IDF's own size for a WPA2-only
build). `zrh-lite-znp`: hub-app 8 652, znp-worker 16 964 of 20 480,
httpd 2 792, main 2 532, the rest as `zrh-lite`.

The station's 24 KB is less than the no-PSRAM profile's 54 KiB: no WPA3
or Enterprise (the Wi-Fi task's stack is 3 KiB instead of 6), and no
thread of its own (the network thread runs it).

#### Peaks of the ZNP image with devices pairing

A field report (`zrh-lite-znp` 0.7.1 on an HMG-01 Plus, Koenkk's Z-Stack
on its CC2652P7, five devices paired, Home Assistant connected): 47 KiB
free, **minimum 3 KiB**. `crates/hub-app/tests/lite_znp_heap.rs` runs
that sequence on the simulated Z-Stack with a Koenkk build's tables (285
address manager entries, 200 TCLK and 200 APS key data slots) and the
`LITE_ZNP` limits, clients served in 3 KiB snapshot pieces within their
12 KiB budget; peaks above the heap before each step, on the host
(64-bit):

| Step | Before | Now |
|---|---:|---:|
| Home Assistant's backup after the joins (`backup_on_change`, 120 s after a `device_added`; a job: its 12 KiB stack besides) | 31–33 KB | 8–10 KB |
| The NCP device import at every ZNP session start | +4.3 KB with the Koenkk tables | the same with either |
| Five devices paired at once and interviewed (event fan-out to two clients, resolution, configure) | 88 KB (50 KB of it the devices) | 88 KB |
| A page load with Home Assistant subscribed | 18 KB | 18 KB |

The backup read the address manager, TCLK and APS key data tables whole
into RAM (about 20 KB on the ESP32 next to the job's stack, so a backup
admitted with the job reserve of 16 KiB free could take the hub close to
none); the import read the address manager whole at every session start.
Both read an entry at a time now and keep only the devices' entries.
Measured with the catalog's real shards (`catalog-2026.12.17`) uploaded
by a client for these five devices: installing the shards of the TS011F
model key (`tuya/ts011f_plug_1`, then `tuya/ts011f_with_threshold`) peaks
at 48–52 KB on the host while the definitions are decoded and the device
resolved again; the others at 4–33 KB.

### Device caps

Per device on the ESP32: the engine 1.84–2.26 KB without the diagnostics
frames (generic to catalog devices, the interview knowledge of all but 2
devices read from their records,
[no-psram.md](no-psram.md#cold-device-data); 32-bit probe, 30 devices),
the store index ~0.11 KB, the passive network map 0.04 KB and the network
health's link history 0.15 KB ([network-health.md](network-health.md)):
**2.14 KB for generic devices, 2.57 KB for catalog devices** (3.0–3.9 KB
before the engine memory work of this release without the link history,
4–4.5 KB in 0.5.0), the same on both backends (the ZNP backend's own
per-device caches are tens of bytes). Fixed whatever the number of
devices: the 2 devices' knowledge kept in RAM (~1.4 KB), the diagnostics
frames' budget (2 KiB) and the passive map's and link history's 8 slots
beyond the device limit (devices heard but not held: a refused one,
another network's; 1.5 KB): **~5.0 KB**. After 0.7.1 the lite profiles
keep less: the frames' budget 1 KiB, the log ring 1 KiB, 3 hours of link
history (0.10 KB a device, and the NCP counter samples and energy scans
of 3 hours) and 3 + 3 Ethernet DMA buffers: about 4.9 KB (`zrh-lite`, 33
tracked devices) to 5.3 KB (`zrh-lite-znp`, `zrh-gw03`, `zrh-gw90`, 41)
more internal heap once every tracked device has been heard and the
frames' budget is full, estimated from the sizes, not yet measured on a
unit; the caps below are unchanged. Kept free at peak: a client
connecting (20 KB) and the 24 KiB margin (24.6 KB). A device's entity
states keep their times inline however long their values stay the same.

Measured in 0.6.0, with the application thread's 28 KiB and the ZNP
worker's 20 KiB. 0.7's application thread had 32 KiB (0.6.0's
28 KiB overflowed into the heap, [avatto-gw90.md](avatto-gw90.md)) and
the ZNP worker 12 KiB: the room at peak is 4.1 KB less on `zrh-lite` and
4.1 KB more on `zrh-lite-znp`; `zrh-lite`'s host core takes 7.66 KB less
([above](#where-the-zrhp-host-cores-heap-goes): measured on the host, the
ESP32's bytes from the 32-bit layouts), so its room is 3.6 KB more than
0.6.0's (the columns "0.7"). After 0.7.4 the stacks are sized to their
checked paths again: the application thread 28 KiB, the ZNP worker 11
and the EZSP worker 12, so 4 KiB more on `zrh-lite` and 5 KiB more on
`zrh-lite-znp`, `zrh-gw90` and `zrh-gw03`
([below](#stacks-after-074)).

`zrh-lite` (ZRHP, measured with its session and one device):

| Mode | Idle, 1 device | Room at peak | Catalog devices (2.57 KB) | Generic devices (2.14 KB) | Before (3.0–3.9 KB, no link history) | 0.7: room, catalog / generic devices |
|---|---:|---:|---:|---:|---:|---:|
| **Ethernet** (station de-initialised; 99.5 KB measured − ~1.5 KB for the link) | ~98 KB | ~53 KB | 18 | 22 | 13–17 | ~56.6 KB, **20** / 24 |
| **Wi-Fi** (Ethernet driver installed) | 75.4 KB | 31 KB | 10 | 12 | 7–9 | ~34.6 KB, **11** / 13 |
| Wi-Fi only (`net eth off`, main c5ea071) | 87.9 KB | 43 KB | 14 | 17 | 10–13 | ~46.6 KB, 16 / 19 |

`zrh-lite-znp` (ZNP, measured without a session or devices; the session
estimated at ~4 KB):

| Mode | Idle, no device | Room at peak | Catalog devices (2.57 KB) | Generic devices (2.14 KB) | Before (3.0–3.9 KB, no link history) | 0.7: room, catalog / generic devices |
|---|---:|---:|---:|---:|---:|---:|
| **Ethernet** (141.5 KB measured − ~1.5 KB for the link − ~4 KB session) | ~136 KB | ~91 KB | 33 | 40 | 22–29 | ~95 KB, **35** / 42 |
| **Wi-Fi** (Ethernet driver installed) | ~113 KB | ~69 KB | 24 | 29 | 17–22 | ~73 KB, **26** / 31 |

(Room at peak − 5.0 KB fixed, divided by the per-device figure.) Since
measured on the SONOFF Dongle Max's lite proxy image ([above](#where-the-zrhp-host-cores-heap-goes)):
the driver reading the UART itself, 5 KiB more free after a load (6 KiB
at idle), and the link's payload arenas, 3.18 KB (3 176 B on the host,
3 KiB on the ESP32): `zrh-lite`'s room ~64.8 KB on Ethernet, 23
catalog / 27 generic devices; ~42.8 KB on Wi-Fi, 14 / 17. Then the
coordinator's pump on the lifecycle's thread (no `zrhp-pump` thread: its
7 KiB stack and task block), measured on the same proxy against the same
image with the thread, two runs each, the device restored from the store:
80 / 82 KiB free after the API load against 73 / 73 KiB, 98 / 100
against 90 KiB at idle; the least free during the load 26 / 31 against
30 / 35 KiB (the load's own peaks, which vary from run to run); the API's
latencies the same. Counted at 7.0 KB (the smaller difference after the
load; `info` rounds to KiB): `zrh-lite`'s room ~71.8 KB on Ethernet,
**25** catalog / 31 generic devices; ~49.8 KB on Wi-Fi, 17 / 20. So
`max_devices` is **25** for `zrh-lite` (23 before, 20 before that, 18 in
0.6.0, 17 before its host core's memory work) and **33** for
`zrh-lite-znp`: what holds for catalog devices on Ethernet with their
link history (13 and 22 before, 12 and 20 in 0.5.0); `zrh-lite-znp`'s 35
not raised until measured, nor `zrh-lite`'s 26 (its host core's threads
take 3 KiB less stack since #209: room for one more catalog device, not
measured on the ESP32 under load). Generic devices (plugs, lights, sensors) would
fit 31 and 42; the cap is the catalog figure. The target of 20 and 35
devices is so met for `zrh-lite`'s catalog devices and `zrh-lite-znp`'s
generic ones, an estimate until measured on
the HMG-01 Plus. The joining guard (48 KiB free) is a different measure
from the cap: the heap free now, not the room at the peak (17 catalog /
20 generic devices on Wi-Fi above). Measured in 0.6.0 it stopped at
about 9 (ZRHP) and 24 (ZNP) devices on Wi-Fi; with the 15.3 KB the ZRHP
host core gave back since (the link's arenas 3.18 KB, the reader thread
5 KiB, the pump thread 7.0 KB, all measured), about 15 on `zrh-lite`
(estimated from those figures, not measured on Wi-Fi), and before the cap when devices take more: it is
checked when joining opens and at every device added while joining is
open (it then closes, event `join_closed`). Devices restored at boot and
imported ones are bounded by the cap only. The Wi-Fi fallback (68 KiB
free) can start with up to about 10 devices on `zrh-lite` and 25 on
`zrh-lite-znp` by 0.6.0's measurement; about 16 on `zrh-lite` with the
same 15.3 KB (estimated). What is left per device: the device
shell (~0.3 KB), the entities (48 B each: 0.3 KB for a plug or sensor,
0.7 KB for a TRV with 15), the attribute keys and values (0.14–0.25 KB),
the diagnostics (configure statuses and counters, 0.1–0.2 KB) and the
shared entity definitions (one copy per model, ~0.2 KB per entity of a
catalog model) (no-psram.md, "What is missing"). Raising a cap then is a
change of `LITE_MAX_DEVICES` / `LITE_ZNP_MAX_DEVICES` with a new
measurement.

`zrh-gw03` (EZSP, `Resources::LITE_EZSP`; [zb-gw03.md](zb-gw03.md)) by the
same method, from `zrh-lite-znp`'s room. `tests/backend_heap.rs` with
`HUB_HEAP_BACKENDS=ezsp` (the EZSP backend on its simulated EmberZNet 7.4
NCP, a network up, 12 devices) measured on the host:

| | EZSP | ZNP |
|---|---:|---:|
| The app with its backend at the start | 21 762 B | 21 107 B |
| The backend's own heap at the start | 991 B | 395 B |
| Per device, all of it | 4 544 B | 4 555 B |

So EZSP takes 0.7 KB more at the start and the same per device. Its
worker thread takes 1 KiB more stack: 12 KiB (`hub::EZSP_WORKER_STACK`,
deepest path 7.8 KB, checked in CI) against the ZNP worker's 11 KiB. The
room at peak is then ~98 KB on Ethernet: **36** catalog / 43 generic
devices. On Wi-Fi it is ~76 KB, 27 / 33; the joining guard stops at about
25. `max_devices` is held at `zrh-lite-znp`'s **33** until a ZB-GW03 is
measured (`LITE_EZSP_MAX_DEVICES`).

Not measured: Ethernet with a link (the proxy has no cable; estimated
from `wifi off`), the HMG-01 Plus itself (its LAN8720 with the clock out
on GPIO17), a ZNP session on an ESP32 (the proxy's radio is an MG24), more
than one device (per-device figures from the probe), this release's ZRHP
host core on an ESP32 (its 7.66 KB from the host's measurement and the
32-bit layouts).

#### Stacks after 0.7.4

By the same method, the figures above with the stacks' 4.1 KB
(`zrh-lite`) and 5.1 KB (`zrh-lite-znp`, `zrh-gw90`) more (their sizes'
difference, not measured on a unit):

| | Room at peak, Ethernet | Catalog / generic devices | Room at peak, Wi-Fi | Catalog / generic devices | Joining guard on Wi-Fi |
|---|---:|---:|---:|---:|---:|
| `zrh-lite` | ~75.9 KB | 27 / 33 | ~53.9 KB | 19 / 22 | ~16 |
| `zrh-lite-znp`, `zrh-gw90` | ~100 KB | 37 / 44 | ~78 KB | 28 / 34 | ~26 |

`max_devices` stays 25 and 33 until measured.

### Retained RAM per device

`crates/hub-app/tests/lite_retained.rs` measures what the app keeps per
device on a 32-bit target (`wasm32-wasip1-threads` under wasmtime: the
classic ESP32's pointer and `usize` sizes and `u64` alignment), gated in
CI (job `lite-retained`). A fixed mix of 30 devices, five of each — a
temperature/humidity sensor with a battery (SONOFF SNZB-02), a metering
plug (Innr SP 120), a colour light (Gledopto GL-C-008), a LUMI switch
(Aqara WXKG11LM), a Tuya EF00 radiator valve (AVATTO ME167) and an IAS
contact zone (SONOFF SNZB-04, enrolled with its zone ID) — joins the
app on each backend's simulator (ZNP: `zrh-lite-znp`, `zrh-gw90`; EZSP:
`zrh-gw03`; ZRHP: `zrh-lite`) with the image's `Resources::LITE*` limits.
Their definitions are the current catalog's
(`tests/lite_retained/*.yaml`, from faronov/zigbee-rs-definitions),
fetched on demand as the web UI does (signed manifest, the missing
devices' shards). The devices are interviewed, configured and report; the
registry and last values are written (as within a hub's first hours).
Only the hub's allocations count (not the simulators' nor the test's),
by the bytes asked for: the ESP32's heap adds a block header to each
(the test prints the number of blocks), and thread stacks are not heap
here.

Then the app is taken apart on its own thread
(`App::retained_breakdown`, hub-app feature `mem-bench`, tests only), one
kind of memory at a time, each cut's freed bytes counted:

| Kind, bytes (32-bit) | ZNP | EZSP | ZRHP | Per device | |
|---|---:|---:|---:|---:|---|
| App started (no device) | 16 876 | 17 898 | 25 078 | | fixed |
| **30 devices, all of it** | 83 323 | 83 878 | 81 350 | **2 711–2 795** | gated |
| Interview knowledge cache (2 devices) | 1 186 | 1 186 | 1 236 | | budget |
| Diagnostics frames (1 KiB budget) | 1 005 | 1 005 | 1 005 | | budget |
| Configure results | 1 920 | 1 920 | 1 920 | 64 | |
| Diagnostics counters | 4 660 | 4 900 | 4 660 | 155–163 | |
| Attribute cache | 6 720 | 6 720 | 6 720 | 224 | |
| Entity states | 4 640 | 4 640 | 4 640 | 154 | text values out of line |
| Entities | 11 600 | 11 600 | 11 600 | 386 | 40 B each, the value packed in 8 |
| Identity, endpoints | 280 | 280 | 280 | 9 | names interned |
| Other device fields | 240 | 240 | 240 | 8 | |
| Link history (3 h) | 3 328 | 3 328 | 3 328 | 110 | |
| Passive routes | 1 280 | 1 280 | 1 280 | 42 | |
| Host store index (`dev/`, `st/`) | 2 325 | 2 325 | 2 257 | 75–77 | the keys as IEEEs |
| Device shell (`Device`, id, maps, notes) | 14 978 | 14 978 | 14 978 | 499 | |
| Shared resolutions, dispatch tables | 2 056 | 2 056 | 2 056 | | per model |
| Shared entity definitions | 17 322 | 17 322 | 17 322 | | per model |
| Backend, not reached by the cuts | 9 783 | 10 098 | 7 828 | 260–336 | |

So per device: **~2.0–2.1 KB** without the budgets and the definitions,
33–34 heap blocks; the six models' definitions take **~3.2 KB each**
(19.4 KB), 0.65 KB per device of this mix. A definition fetched on
demand is decoded again for every device it resolves; its entity
definitions are still kept once per model: expressions made separately
compare equal when they are the same code of the same definition
(`Expression::same`, by its content hash), and an expression keeps its
definition's constant pool, not the whole decoded definition (its
matches, white labels). Before that the entity definitions with an
expression (the LUMI switch's `action`, `battery`, `power_outage_count`,
the valve's `battery_low`) were kept once per device (5 copies each) and
each kept its decoded definition: 102.7 KB for the six models, 5.61–5.69
KB per device. A zone's IAS zone ID is a `u16` in the device shell, in
bytes its padding had free (the shell is as large as without it): a
zone keeps no cold part for it (kept there, it cost 296 B per zone,
1 480 B for the five). The figures and the gate: `BASELINE` in the test (1 % and
24 B per device over it fail, 1 % and 512 B at the start).

What it means for the caps (an estimate: the ESP32's heap adds about 8 B
per block, ~0.26 KB per device here): this mix takes ~2.9 KB per device
on the ESP32 without the budgets (5.7 KB before the savings above), so
the room at peak of [Device caps](#device-caps) (less the 5.0 KB fixed)
holds about 23 such devices on `zrh-lite` (Ethernet; 15 on Wi-Fi), 31 on
`zrh-lite-znp` / `zrh-gw90` (23) and 30 on `zrh-gw03` (22) — fewer than
the caps (25, 33, 33) for a network of LUMI and Tuya devices like this
one, more for generic devices (~2.3 KB each). The caps stay until a unit
is measured with such a network.

Run it (wasmtime 36, the last release with WASI threads; one backend a
process, the string interner being the process's):

```text
CARGO_TARGET_WASM32_WASIP1_THREADS_RUNNER="wasmtime run -W threads=y -S threads=y --" \
  cargo test -p hub-app --no-default-features --features zrhp,znp,ezsp,ota,health-extras,cold-data,mem-bench \
  --test lite_retained --target wasm32-wasip1-threads -- --exact znp --nocapture
```

On the host the same test prints the 64-bit figures (not gated);
`HUB_RETAINED_TRACE=1` there lists what the cuts left by the code that
allocated it.

## LED and button

The HMG-01 Plus's LED on GPIO14 (the profile drives one LED; GPIO12, the
MTDI strap, is left alone):

| Pattern | Meaning |
|---|---|
| on | network and Zigbee network up |
| on, a short gap every 2 s | network up, no Zigbee network yet |
| a short flash every 2 s | no network (no Ethernet address, no Wi-Fi) |
| blinking (1 Hz) | joining open |
| blinking fast (4 Hz) | the NCP does not answer, or the hub did not start |
| on while pressed | the button |
| blinking fast while held | held 3–10 s while the setup page or a request for the API token waits: release to confirm (then on for a second) |

The button (GPIO35, pulled up on the board: the pad has no internal
pull-up): a short press (under 3 s) always opens joining for 180 s; held
3–10 s it confirms the setup access point's page's change, or gives the
API token to the LAN client that asked for it with the link button (only
then, never instead of permit join; with both waiting, neither); held
while the gateway starts, it ignores stored board overrides for that
boot.

The LED says what the hub sees, not whether it has power: a short flash
every 2 s after it had a network means the network is gone (Ethernet
unplugged, the Wi-Fi station disconnected: it tries again every 10 s);
blinking fast (4 Hz) without a press means the radio stopped answering
(30 s without a session) or the hub did not start. A restart shows in
the console's first line (`reset: …`) and, after a crash, in the web UI's
crash report (`hub/crash`).

The Zigbee Bridge Pro shows the same patterns on its blue LED (GPIO2, on
when low; the green one on GPIO21 stays off), its button S1 (GPIO27) does
the same, and its buzzer (GPIO4) is held silent. The AVATTO GW90-TI has
the HMG-01 Plus's: the blue LED on GPIO14, the button on GPIO35, its red
LED on GPIO12 (the MTDI strap) never driven.

## Radio firmware

`zrh-lite` needs the zigbee-rs ZRHP NCP on the radio (`rf-bm-2652p4i`
variant, NCP 0.1.7 or later): flash it before replacing the gateway's own
firmware (XZG flashes the radio from a URL). `zrh-lite-znp` needs Koenkk's
Z-Stack 3.x.0 coordinator (`CC1352P7_coordinator_*`, 20240710 or later
without a warning), which XZG gateways usually run already. Either image
started on the other radio firmware finds no NCP it speaks and says so
(`hub`, `ncp`). Steps: [hmg01-plus.md](hmg01-plus.md#2-the-radio).

`zrh-gw03` (the ZB-GW03's EFR32MG21) needs EmberZNet 6.7 or newer, and
its bootloader takes only images signed for the board revision (V1.2:
Tasmota's 6.7.8; V1.4: CoolKit's 7.4.5). The hub
writes such an image through the radio's Gecko bootloader: it checks the
whole file first, then writes it while the file uploads again
(`firmware/gateway/src/geckoflash.rs`, `hub_core::gecko::stream`;
untested on hardware; [zb-gw03.md](zb-gw03.md#the-radios-firmware-from-the-hub)).
The web UI also offers the image for the radio's bootloader online
(CoolKit's EmberZNet 7.4.5.0 for a V1.4, Tasmota's 6.7.8 as a V1.2's
repair image): the browser downloads it and the hub takes it only with
the SHA-256 pinned in its image
([zb-gw03.md](zb-gw03.md#online-install-the-pinned-image)).
The rest of this section is the TI radio's.

In the hub: `ncp bsl` on the console resets the radio with its backdoor
(GPIO32 → DIO15) held, syncs with the TI ROM bootloader over the NCP UART,
reads the chip ID, flash size, wafer ID and IEEE address, and resets the
radio back into its firmware (`hub/system` `ncp_bsl` keeps the result).
Read only.

### Flashing the radio from the hub

Settings › **Zigbee radio firmware** writes a new radio firmware through
the same ROM bootloader (`ncp/update/*` in stream mode,
`firmware/gateway/src/tiflash.rs`, `hub_core::tibsl`; untested on
hardware). The card is there from the hub's start, also while the radio
gives the hub no session (a vendor's firmware the backend refuses, a
radio left in its bootloader). Choose the file and **Upload**:

- **The file**: an Intel HEX file (`.hex`, as Koenkk's Z-Stack builds come)
  or a whole-flash `.bin`. It must cover the radio's whole flash up to its
  CCFG, the last 88 bytes: 704 KiB on the HMG-01 Plus's CC2652P7, 352 KiB
  on the Bridge Pro's CC2652P1F. The page fills the gaps between a HEX
  file's records with 0xFF and checks its checksums and end record.
- **Refused before anything happens**: a CCFG that disables the ROM
  bootloader or its backdoor, or names another pin or level than the
  board's (DIO_15 low on the HMG-01 Plus, DIO_8 low on the Bridge Pro). The
  hub could not enter the bootloader again after such an image. Also
  refused: an invalid image flag, protected sectors, a vector table that
  is not one, and an image larger or smaller than the radio's flash (read
  from the chip after the bootloader entry, before the erase).
- **The network**: backed up and kept first, as for the Dongle Max's MG24.
  After the restart on the new firmware (whose NV is empty), it goes back
  onto the radio. A radio that does not answer, such as a vendor's
  firmware the hub refuses, cannot be backed up. The page then asks
  before it writes anyway (`force`).
- **Order**: every sector is erased, the CCFG's first (see below). The image is
  written as it uploads, in 4 KiB pieces (runs of 0xFF skipped). Nothing
  is staged: the ESP32 holds a piece and the last sector, never the
  image. The chip's CRC32 of everything but the last sector is compared
  with the image's. The last sector (the CCFG) is written last and its
  CRC32 compared. Then the radio is reset into the new firmware and the
  hub restarts.
- **Time**: about a minute for 352 KiB and two for 704 KiB at 115 200 Bd.
  Keep the page open.
- **When it fails** after the erase (a NACK, a CRC that differs, the page
  closed for 60 s, a power cut), the radio stays in its ROM bootloader.
  Erasing the CCFG's sector makes the ROM write TI's default CCFG: the
  bootloader enabled, the image flag invalid (SWCU185G §10.2.3.4,
  SWRA466 Table 2-5). The ROM then starts the bootloader at every reset,
  pin held or not, so the radio has a way in. Upload the image (or
  another one) again. After a restart mid-flash, `ncp update` and the
  card say `interrupted`.
- **The one exposure** is a power cut inside the erase command of that
  top sector, before the ROM has written the defaults back. That can
  leave a CCFG with the bootloader disabled and no valid image, and the
  radio then needs a JTAG probe. The command takes milliseconds, and it
  is the first erase of the job.

The hub's releases carry no TI firmware (TI's binary license, and no
license on Tasmota's files): take the file from its source. The image
must match the hub image: Z-Stack for `zrh-lite-znp` and `zrh-zbbp`, the
zigbee-rs NCP for `zrh-lite`.

## Updates

The lite app has no TLS and one app slot: its **updater**
(`firmware/safeboot`, the S3's updater built for the classic ESP32, in
`factory`) installs the hub, as on the Thread BR board's S3
([safeboot.md](safeboot.md); the handoff is the S3's, shared in
`zrh_espapp::safeboot`, with the gateway's glue in
`firmware/gateway/src/safeboot.rs`, feature `safeboot` in `lite`):

- **The request.** `firmware/safeboot {"for": "upload" | "online", "tag"?}`
  (the web UI's Settings › Firmware, Home Assistant's update entity;
  console `safeboot`) arms the restart (its thread first: without it
  nothing changes and the request fails), stores it in NVS (`sb/req`),
  selects `factory` and restarts. `firmware/status` says `method: safeboot`, the board id
  (`hmg01-plus` for `zrh-lite`, `hmg01-plus-znp` for `zrh-lite-znp`: the
  release manifest's entry the updater installs online), the updater's
  version, the trial state, the last good release and the last update's
  outcome. The release check is the client's (the web UI reads the
  Pages mirror's `releases.json`, Home Assistant GitHub's releases): the
  hub itself fetches nothing.
- **The updater** reads the hub's NVS (`zrh`: `wifi_ssid`, `wifi_pass`,
  `api_token`; `sb`) and never writes it nor `hubdata`. Its network:
  the LAN8720 with the pins of `hub_core::profile::HMG01_PLUS` (the clock
  out on GPIO17) **and** the Wi-Fi station at once (it has the RAM the hub
  is not using), an open access point `zrh-safeboot-XXXX` without
  either after 45 s. Normally the hub's address (the same MACs, DHCP), so
  clients find it where the hub was; its page and API on port 80 (`GET /status`,
  `POST /upload`, `POST /install`, `POST /boot`). It takes both lite
  images (the rule is the image name's prefix `zrh-lite-`, an ESP32 image
  for 4 MB flash), so an upload may switch between them (the radio's
  firmware has to match). Its console is UART0 (the CH340C); no upload
  over USB there (`tools/safeboot-upload.py` is the S3's).
- **The trial.** The new image boots on trial (the release's bootloader
  has app rollback) and confirms itself after a minute **healthy**: an
  interface with an address (Ethernet or the Wi-Fi station, whichever
  runs: one at a time) and the app thread answering `hub/time` through a
  local session; then it records itself as the last good release
  (`sb/good`). Not healthy within 10 minutes, or a reset before: the
  bootloader starts the updater, which puts the last good release back.
  A trial counts as a failed run until it confirms (`sb/fails`); the
  updater waits longer before booting an image whose runs keep failing.
  An image installed over USB is confirmed at once and recorded as good.
- **Recovery.** Six quick resets in a row (each within 10 s of the start)
  and a fourth crash in a row (the hub restarts itself after three; 10
  minutes without a crash end the streak) boot the updater. Over USB:
  `esptool erase-region 0xE000 0x2000` (otadata) starts the updater; the
  full image with an erase installs everything again.

| | |
|---|---|
| App slot | `ota_0` at 0xF0000, 2 880 KiB; two image families, `zrh-lite` and `zrh-lite-znp` (`CONFIG_APP_PROJECT_VER` `zrh-lite-<version>`, `zrh-lite-znp-<version>`); the release manifest has one entry per variant (`hmg01-plus`, `hmg01-plus-znp`) |
| Updater slot | `factory` at 0x10000, 896 KiB (`zrh-safeboot` for the lite board: [Size](#size); CI fails above the slot) |
| Kept by both | `nvs` (namespace `zrh`: `wifi_ssid`, `wifi_pass`, `api_token`, `eth`, `wifi`, `board`; the hub's `sb`), `hubdata` (never written by the updater) |
| Not in the updater | MQTT, the hub API, the NCP (the radio keeps running its firmware; the hub takes it back after the update) |
| On 0.5.0's interim table | no updater: no `firmware/*`, USB updates only (or the move to the safeboot table, [hmg01-plus.md](hmg01-plus.md#from-050s-interim-table)); `hub/system` `firmware` {`method`: `usb`, `layout`: `lite-interim`, `reserved_kib`: 896, API 1.14 `note`}, and the web UI's Settings › Firmware shows that note: one USB install of a release with the updater moves the board to the safeboot table, after which updates come from the web UI or Home Assistant without USB; the 896 KiB blank before the app (0x10000–0xF0000) is where that updater goes. No OTA call is made there (no `otadata`: ESP-IDF would log `not found otadata`) |
