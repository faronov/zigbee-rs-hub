# Lite edition (4 MB classic ESP32 without PSRAM)

**Status: experimental, untested on its board.** Both images build in CI
with a size gate, the board profile and layout are host-tested, and their
memory was measured on a proxy (the SONOFF Dongle Max with its PSRAM
unused, [Memory](#memory)). No HMG-01 Plus has run them: installation and
the questions for the first unit are in [hmg01-plus.md](hmg01-plus.md).

The lite edition is the hub for gateways with a classic ESP32, **4 MB of
flash and no PSRAM**, and a radio on the ESP32's UART. First board: the
HamGeek HMG-01 Plus v1.5 (ESP32-WROOM-32, LAN8720 Ethernet, CH340C USB,
RF-BM-2652P4I = CC2652P7; the ZigStar UZG-01 design).

## Two images: ZRHP or ZNP

The two lite images differ only in the coordinator backend, i.e. in what
the radio runs:

| | **`zrh-lite`** (ZRHP, the default) | **`zrh-lite-znp`** (ZNP, the fallback) |
|---|---|---|
| Radio firmware | the zigbee-rs NCP: NCP 0.1.7 or later, `zrhp-ncp-cc2652p7-rf-bm-2652p4i-<version>.bin` (GitHub release `ncp-v<version>` of faronov/zigbee-rs) | TI Z-Stack 3.x.0 coordinator, Koenkk's build for CC2652P7 modules: `CC1352P7_coordinator_20240710` or `_20250321` (`Koenkk/Z-Stack-firmware`, `coordinator/Z-Stack_3.x.0`); older 3.x.0 builds run with a warning |
| Flashing the radio | needed once: XZG's "flash Zigbee from URL" or `cc2538-bsl.py` over USB ([hmg01-plus.md](hmg01-plus.md#2-the-radio)) | nothing to do when the gateway already runs Koenkk's Z-Stack (XZG ships it); check the build in XZG's Zigbee page |
| Firmware (`firmware/gateway` features) | `lite`, `zrhp` (`firmware/lite`) | `lite-znp` = `lite`, `znp` and its limits (`firmware/lite-znp`) |
| Hardware status | the zigbee-rs CC2652P7 NCP is untested on hardware | the ZNP backend ran on a CC2652P stick ([znp-backend.md](znp-backend.md)), not yet on an ESP32 |
| Existing Zigbee network | the new NCP starts empty: imported from a Z2M/ZHA backup (Settings › Migration) | stays on the radio (Z-Stack keeps it in its NV, `NcpNv`): the hub starts on it; a Z2M/ZHA import brings the devices' names and settings |
| NCP diagnostics | `ncp log` (the NCP's log over ZRHP), `ncp bsl` | `ncp bsl`; the Z-Stack watchdog resets a silent radio on the reset line (GPIO16) |
| App image | 2.65 MB | 2.61 MB, 42 KB smaller ([Size](#size)) |
| Free RAM, devices (Ethernet / Wi-Fi) | the ZRHP host core's threads and state: 12 / ~7 devices | ~35 KB more free: 20 / ~14 devices ([Device caps](#device-caps)) |

Pick **`zrh-lite`** when the radio runs (or may be flashed with) the
zigbee-rs NCP: it is the hub's own stack, the one that gets new radio
features first. Pick **`zrh-lite-znp`** to keep TI's Z-Stack on the
radio: no radio flashing, the way to run the hub while the zigbee-rs
CC2652P7 NCP has not run on hardware yet, and today the one with room
for more devices. Switching later is a USB flash of the other image's app
(settings stay; the Zigbee network lives in the radio's firmware and the
hub's records are tagged with the backend that made them, so moving a
network between the stacks goes through a backup and Settings ›
Migration).

Everything else (web UI, API, limits but the device cap, network,
layout, safeboot) is the same in both.

| | |
|---|---|
| Images | `zrh-lite-<version>` (`firmware/lite`, binary `zrh-lite`), `zrh-lite-znp-<version>` (`firmware/lite-znp`, binary `zrh-lite-znp`) |
| Firmware | `firmware/gateway` with the feature `lite` and one backend (the 16 MB gateways' firmware with fewer parts) |
| Board profile | `hub_core::profile::HMG01_PLUS` (untested) |
| Limits | `hub_core::resources::Resources::LITE`, `Resources::LITE_ZNP` (`zrh-lite-znp`: more devices) |
| Layout | `firmware/lite/partitions.csv`, `hub_core::layout::lite` (both images) |
| Release assets (hub 0.5.0 and later; the web flasher lists them, untested on hardware, without an install button) | per image: `<image>-<version>-full.bin` (written at 0x0) and `<image>-<version>-app.bin` (0xF0000); shared: `zrh-lite-<version>-bootloader.bin` (0x1000), `zrh-lite-<version>-partitions.bin` (0x8000). CI artifact `lite-firmware`: `zrh-lite-full.bin`, `zrh-lite-app.bin`, `zrh-lite-znp-full.bin`, `zrh-lite-znp-app.bin`, `bootloader-lite.bin`, `partitions-lite.bin` |

## What it has and what it leaves out

| Part | Lite | 16 MB gateways (Dongle Max, SLZB-06) |
|---|---|---|
| Coordinator backend | one: **ZRHP** (`zrh-lite`) or **ZNP** (`zrh-lite-znp`) | EZSP, ZRHP (detected at boot) |
| Web UI, WebSocket API, Home Assistant integration | yes (the gateway's page without the ZCL console) | yes |
| Devices, groups, bindings, automations, Green Power, scenes | yes | yes |
| Network backup, restore, Z2M/ZHA import, maps, energy scan | yes (jobs run on a thread of their own while they run) | yes |
| Device definitions | generic support + definitions fetched by a client into `hubdata` (64 KiB) | + converter banks (576 KiB) and the web tools |
| Zigbee device OTA | yes, images streamed from a client (one at a time) | + the image store in flash |
| MQTT bridge | **no** (Home Assistant over the WebSocket API) | yes |
| Device records of releases before 0.5.0 (JSON) | **not read**: compact records only (the gateway feature `json-migration` is off: the snapshots' serde readers, ~63 KB) | read and stored compact (`json-migration`, in the default features) |
| TLS (online update checks, downloads) | **no**: the safeboot image will fetch releases | the hub's own |
| Self-update (`firmware/*`) | **not yet**: USB; then safeboot ([Safeboot](#safeboot)) | A/B slots |
| NCP firmware update | not yet (`ncp bsl` identifies the radio's ROM bootloader, read only) | MG24 through its Gecko bootloader |
| Network | Ethernet **or** Wi-Fi, one at a time | Ethernet, Wi-Fi fallback, both kept |
| Remote radio, EZSP, developer console | no | features |

For Home Assistant nothing changes: the integration uses the WebSocket
API, and the features the hub lists (`hub/info` `maintenance`) leave out
what the image lacks (no MQTT sensor, no hub-firmware update entity).

## Flash

### Layout

| Partition | Interim, the install table (`partitions.csv`) | Safeboot layout (`partitions-safeboot.csv`, [safeboot.md](safeboot.md#the-classic-esp32-lite-edition)) |
|---|---|---|
| bootloader | 0x1000 | same |
| partition table | 0x8000 | same (rewritten) |
| `nvs` | 0x9000, 20 KiB | same |
| `otadata` | — | 0xE000, 8 KiB |
| updater (safeboot) | — (0x10000–0xF0000 left blank) | `factory`, 0x10000, 896 KiB |
| app | `factory`, **0xF0000, 2 880 KiB** | `ota_0`, 0xF0000, 2 880 KiB |
| `hubdata` | 0x3C0000, 256 KiB | same |

The safeboot layout is the one `docs/safeboot.md` gives for the classic
ESP32 (the updater `firmware/safeboot` built for `xtensa-esp32-espidf`,
874 704 B of its 896 KiB, build-only). The app sits where that layout
keeps it, so the move to safeboot writes the table, `otadata` and the
updater only; the hub's image, its settings (`nvs`) and its data
(`hubdata`) stay. `hub_core::layout` takes both tables as `Layout::Lite`
on 4 MB flash and refuses them on a larger one. **The interim table stays
the install table** until the lite app has its side of the handoff (the
`firmware/*` hook and the trial confirmation, [Safeboot](#safeboot)).

`hubdata` (`HubdataMap::for_size(256 KiB)`): host store journal 128 KiB,
catalog state 8 KiB, manifest 24 KiB, fetched definitions 64 KiB, scratch
32 KiB; no converter banks, no web tools, no room for the journal to
extend into. The 128 KiB journal holds ~36 device records of 2.1 KB in the JSON of
earlier releases (`docs/no-psram.md`, "Journal capacity") and far more
compact ones (~0.3 KB each, #143): more than the RAM allows. Any
other table keeps the hub's data in RAM (32 KiB, lost at every restart)
and says so.

### Size

The CI job `lite` builds both images and fails when either app image
exceeds **2 949 120 B** (the 2 880 KiB slot of the lean safeboot layout);
the safeboot analysis also gives 2 752 KiB (2 818 048 B) with a standard
safeboot. The job's summary has the ZRHP/ZNP table below for every run.

| Image | Bytes | Left in 2 880 KiB | Left in 2 752 KiB |
|---|---:|---:|---:|
| `zrh-slzb06` (the closest 16 MB image, main d8eacea) | 3 344 000 | −394 880 | −525 952 |
| **`zrh-lite`** (ZRHP) | **2 647 360** | **301 760** | **170 688** |
| **`zrh-lite-znp`** (ZNP) | **2 605 232** | **343 888** | **212 816** |

Local builds on main c93ce39 (#143, #144: compact device records and last
values; the lite images are built without the gateway's default
features, so without `json-migration`). On main 2618da5 they were
2 664 976 and 2 596 176 B;
since then the ZNP backend gained its auto detection and probe (#153) and
the app the passive network map and install codes (#151, #152). Static
RAM is the same in both:
`.dram0.data` 15 944 B, `.dram0.bss` 16 656 B, IRAM code 95 147 B
(`zrh-slzb06`: 16 680 / 17 376 / 95 307).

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
Enterprise, WPA3, GCMP, roaming, MBO or 802.11k/v (WPA2-Personal stays);
4 + 4 Ethernet DMA buffers; 10 lwIP sockets; esp_timer's stack 2.5 KiB.

## Network: Ethernet or Wi-Fi

In the lite edition one thread runs both, never at once (the SLZB-06's
no-PSRAM image keeps Ethernet only: its station, with WPA3, Enterprise
and roaming, takes 45–54 KiB; `Resources::wifi_fallback_min_free` is set
for the lite image only):

- Ethernet is preferred. The Ethernet driver starts at boot and stays
  installed (so a cable plugged in later is seen).
- The Wi-Fi station starts after 10 s without an Ethernet address
  (60 s within two minutes of a switch back, so a flapping link does not
  start and stop the driver every few seconds), and only with
  **68 KiB of internal heap free**: the station (24.6 KB connected,
  measured), a client connecting (20 KB) and the 24 KiB margin. Otherwise
  `wifi` says how much is free and how much it needs, and it tries again
  every 30 s. With more than about 7 devices (`zrh-lite`; 15 with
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

## Memory

### Limits (`Resources::LITE`, `Resources::LITE_ZNP`)

| Limit | No-PSRAM profile (SLZB-06) | Lite | Why |
|---|---|---|---|
| Devices (`max_devices`) | 16 | **12** (`zrh-lite`), **20** (`zrh-lite-znp`) | [Device caps](#device-caps) |
| Joining (`join_min_free`) | 56 KiB free | **48 KiB** free | the 24 KiB margin, a client connecting (20 KB) and one more device (4–4.5 KB); on Wi-Fi it stops joining at about 7 devices |
| WebSocket queue per client / all | 16 / 32 KiB | 12 / 24 KiB | one browser tab and Home Assistant |
| Snapshot pieces | 4 KiB | 3 KiB | |
| HTTP server stack | 8 KiB | 5 KiB | high water 2.3 KB |
| HTTP sockets | 3, no purge | 3, no purge | |
| Application thread | 32 KiB | 28 KiB | high water 23.7 KB (ZRHP, 1 device), 20.0 KB (ZNP) |
| ZRHP driver / lifecycle / pump threads (`zrh-lite`) | 12 / 12 / 8 KiB | 8 / 8 / 7 KiB | high water 4.7 / 3.5 / 3.7 KB |
| ZNP worker thread (`zrh-lite-znp`) | — | 20 KiB (the backend's default) | high water 3.5 KB without a session; with one not measured on an ESP32 yet, so not cut |
| Maintenance jobs | a long-lived 12 KiB thread | a 12 KiB thread per job, only while it runs (refused when its stack is not free) | a backup job took 29 KB at its peak |
| `ncp-uart-ev`, esp_timer | 3 / 3.5 KiB | 2 / 2.5 KiB | high water 0.9 / 0.8 KB |
| Diagnostics frames | 8 | 8 | |
| Built-in example catalog, kept network map, OTA streams | none, none, 1 | none, none, 1 | |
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

Where the ZNP image's ~40 KB come from:

- **Threads:** the ZRHP host core runs four (`zrhp-rx` 4 KiB, `zrhp-link`
  8 KiB, `zrhp-pump` 7 KiB, `hub-lifecycle` 8 KiB: 27 KiB of stacks), the
  ZNP backend one (`znp-worker`, 20 KiB).
- **Heap:** the ZRHP host core's state and buffers (driver, pump queues,
  session, the NCP log): Rust heap 39 against 14 KiB at the start. On the
  host (64-bit, `tests/no_psram_heap.rs`-style counting allocator, a
  formed network, no devices): the ZRHP host core 27.5 KB, with the app
  39.9 KB; the ZNP backend with the app and its session up 17.0 KB (the
  session, its twin-ZDO and address caches: a few KB). The proxy's ZNP
  figures lack that session (~3–5 KB on the ESP32, estimated) and the
  ZRHP image's one device (~4 KB): the like-for-like difference is about
  **33–35 KB**.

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

### Device caps

Per device on the ESP32: the engine 3.7–4.5 KB (generic to catalog
devices, 8 diagnostics frames; 32-bit probe, `docs/no-psram.md`) and the
store index ~0.15 KB: **4–4.5 KB**, the same on both backends (the ZNP
backend's own per-device caches are tens of bytes). Kept free at peak: a
client connecting (20 KB) and the 24 KiB margin (24.6 KB).

`zrh-lite` (ZRHP, measured with its session and one device):

| Mode | Idle, 1 device | Room at peak | Devices (4–4.5 KB) | With ~1.5 KB per device |
|---|---:|---:|---:|---:|
| **Ethernet** (station de-initialised; 99.5 KB measured − ~1.5 KB for the link) | ~98 KB | ~53 KB | **12–14** | ~35 |
| **Wi-Fi** (Ethernet driver installed) | 75.4 KB | 31 KB | **7–8** | ~20 |
| Wi-Fi only (`net eth off`, main c5ea071) | 87.9 KB | 43 KB | 10–11 | ~29 |

`zrh-lite-znp` (ZNP, measured without a session or devices; the session
estimated at ~4 KB):

| Mode | Idle, no device | Room at peak | Devices (4–4.5 KB) |
|---|---:|---:|---:|
| **Ethernet** (141.5 KB measured − ~1.5 KB for the link − ~4 KB session) | ~136 KB | ~91 KB | **20–22** |
| **Wi-Fi** (Ethernet driver installed) | ~113 KB | ~69 KB | **15–17** |

So `max_devices` is **12** for `zrh-lite` and **20** for `zrh-lite-znp`
(Ethernet, catalog devices); the joining guard (48 KiB free) stops at
about 7 (ZRHP) and 14 (ZNP) on Wi-Fi, and before the cap when devices
take more. The Wi-Fi fallback (68 KiB free) can start with up to about
7 devices on `zrh-lite` and 15 on `zrh-lite-znp`. **The target of 20 on
Ethernet is met by the ZNP image only** (an estimate until a Z-Stack
session runs on an ESP32); `zrh-lite` needs the per-device RAM down to
~2.5 KB or less (the compact device records read on demand, #143/#144;
"device knowledge on demand" in the engine) or a smaller ZRHP host core
(its threads and buffers are the ~35 KB difference above), which the
measured base supports at ~35 devices on Ethernet. Raising a cap then is
a change of `LITE_MAX_DEVICES` / `LITE_ZNP_MAX_DEVICES` with a new
measurement.

Not measured: Ethernet with a link (the proxy has no cable; estimated
from `wifi off`), the HMG-01 Plus itself (its LAN8720 with the clock out
on GPIO17), a ZNP session on an ESP32 (the proxy's radio is an MG24), more
than one device (per-device figures from the probe).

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

The button (GPIO35): a short press opens joining for 180 s; held while the
gateway starts, it ignores stored board overrides for that boot.

## Radio firmware

`zrh-lite` needs the zigbee-rs ZRHP NCP on the radio (`rf-bm-2652p4i`
variant, NCP 0.1.7 or later): flash it before replacing the gateway's own
firmware (XZG flashes the radio from a URL). `zrh-lite-znp` needs Koenkk's
Z-Stack 3.x.0 coordinator (`CC1352P7_coordinator_*`, 20240710 or later
without a warning), which XZG gateways usually run already. Either image
started on the other radio firmware finds no NCP it speaks and says so
(`hub`, `ncp`). Steps: [hmg01-plus.md](hmg01-plus.md#2-the-radio).

In the hub: `ncp bsl` on the console resets the radio with its backdoor
(GPIO32 → DIO15) held, syncs with the TI ROM bootloader over the NCP UART,
reads the chip ID, flash size, wafer ID and IEEE address, and resets the
radio back into its firmware (`hub/system` `ncp_bsl` keeps the result).
Read only. Flashing the NCP from the hub (streamed from a client in
pieces, the CCFG sector last, `hub_core::tibsl`) is the next step.

## Safeboot

The lite app has no TLS and no second app slot: the **updater**
(`firmware/safeboot`, the S3's safeboot image built for the classic ESP32,
#157; build-only, CI checks it fits 896 KiB) installs updates in the
safeboot layout ([safeboot.md](safeboot.md#the-classic-esp32-lite-edition)).
Until the lite app has its side of the handoff the lite images are
installed over USB with the interim table above.

What the lite app provides for it, and what it still needs:

| | |
|---|---|
| App slot | `ota_0` at 0xF0000, 2 880 KiB; two image families, `zrh-lite` and `zrh-lite-znp` (`CONFIG_APP_PROJECT_VER` `zrh-lite-<version>`, `zrh-lite-znp-<version>`). The updater's image rule is the prefix `zrh-lite-` (`firmware/safeboot/src/board/lite.rs`), so an upload may switch between the variants (the radio's firmware has to match); the release manifest has one entry per variant (`hmg01-plus`: `zrh-lite`; `hmg01-plus-znp`: `zrh-lite-znp`) |
| Updater slot | `factory` at 0x10000, 896 KiB (`zrh-safeboot` for the lite board: 874 704 B) |
| Kept by both | `nvs` (namespace `zrh`: `wifi_ssid`, `wifi_pass`, `api_token`, `eth`, `wifi`, `board`; the updater reads `zrh` and its own `sb`), `hubdata` (never written by the updater) |
| Board facts for the updater's network | `hub_core::profile::HMG01_PLUS` (LAN8720 address 0, MDC 23, MDIO 18, clock out on GPIO17, PHY power GPIO5; button GPIO35, LED GPIO14), as `firmware/safeboot/src/board/lite.rs` has them |
| The handoff (to do in the lite app) | a `firmware/*` hook (`firmware/gateway/src/hub.rs`, behind the `self-update` hook of the 16 MB images): store the request in NVS namespace `sb` (`hub_update::handoff`), `esp_ota_set_boot_partition(factory)`, restart; at the next boot clear the request, report the outcome and confirm the trial (`hub_update::handoff`, `zrh_espapp::ota`) |
| Recovery | the button held at reset (bootloader factory-reset GPIO35, no data erased), the crash streak, `esptool erase-region 0xE000 0x2000` |
| Not needed in the updater | MQTT, the hub API beyond `hub/info` and `firmware/*`, the NCP updater (the app keeps it) |
