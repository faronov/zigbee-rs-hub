# Lite edition (4 MB classic ESP32 without PSRAM)

**Status: experimental, untested on its board.** The image builds in CI
with a size gate, its board profile and layout are host-tested, and its
memory was measured on a proxy (the SONOFF Dongle Max with its PSRAM
unused, [Memory](#memory)). No HMG-01 Plus has run it: installation and
the questions for the first unit are in [hmg01-plus.md](hmg01-plus.md).

The lite edition is the hub for gateways with a classic ESP32, **4 MB of
flash and no PSRAM**, whose own radio runs the zigbee-rs ZRHP NCP. First
board: the HamGeek HMG-01 Plus v1.5 (ESP32-WROOM-32, LAN8720 Ethernet,
CH340C USB, RF-BM-2652P4I = CC2652P7; the ZigStar UZG-01 design).

| | |
|---|---|
| Image | `zrh-lite-<version>` (`firmware/lite`, binary `zrh-lite`) |
| Firmware | `firmware/gateway` with the feature `lite` (the 16 MB gateways' firmware with fewer parts) |
| Board profile | `hub_core::profile::HMG01_PLUS` (untested) |
| Limits | `hub_core::resources::Resources::LITE` |
| Layout | `firmware/lite/partitions.csv`, `hub_core::layout::lite` |
| Radio | zigbee-rs ZRHP NCP 0.1.7 or later, `zrhp-ncp-cc2652p7-rf-bm-2652p4i-<version>.bin` |

## What it has and what it leaves out

| Part | Lite | 16 MB gateways (Dongle Max, SLZB-06) |
|---|---|---|
| Coordinator backend | **ZRHP** (zigbee-rs NCP) only | EZSP, ZRHP (detected at boot) |
| Web UI, WebSocket API, Home Assistant integration | yes (the gateway's page without the ZCL console) | yes |
| Devices, groups, bindings, automations, Green Power, scenes | yes | yes |
| Network backup, restore, Z2M/ZHA import, maps, energy scan | yes (jobs run on a thread of their own while they run) | yes |
| Device definitions | generic support + definitions fetched by a client into `hubdata` (64 KiB) | + converter banks (576 KiB) and the web tools |
| Zigbee device OTA | yes, images streamed from a client (one at a time) | + the image store in flash |
| MQTT bridge | **no** | yes |
| TLS (online update checks, downloads) | **no**: the safeboot image will fetch releases | the hub's own |
| Self-update (`firmware/*`) | **not yet**: USB; then safeboot ([Safeboot](#safeboot)) | A/B slots |
| NCP firmware update | not yet (`ncp bsl` identifies the radio's ROM bootloader) | MG24 through its Gecko bootloader |
| Network | Ethernet **or** Wi-Fi, one at a time | Ethernet, Wi-Fi fallback, both kept |
| Remote radio, ZNP, EZSP, developer console | no | features |

For Home Assistant nothing changes: the integration uses the WebSocket
API, and the features the hub lists (`hub/info` `maintenance`) leave out
what the image lacks (no MQTT sensor, no hub-firmware update entity).

## Flash

### Layout

| Partition | Now (`partitions.csv`) | Safeboot layout (`partitions-safeboot.csv`, later) |
|---|---|---|
| bootloader | 0x1000 | same |
| partition table | 0x8000 | same (rewritten) |
| `nvs` | 0x9000, 20 KiB | same |
| `otadata` | — | 0xE000, 8 KiB |
| safeboot | — (0x10000–0xF0000 left blank) | `factory`, 0x10000, 896 KiB |
| app | `factory`, **0xF0000, 2 880 KiB** | `ota_0`, 0xF0000, 2 880 KiB |
| `hubdata` | 0x3C0000, 256 KiB | same |

The app sits where the safeboot layout keeps it, so the move to safeboot
writes the table, `otadata` and the safeboot image only; the hub's image,
its settings (`nvs`) and its data (`hubdata`) stay. `hub_core::layout`
takes both tables as `Layout::Lite` on 4 MB flash and refuses them on a
larger one.

`hubdata` (`HubdataMap::for_size(256 KiB)`): host store journal 128 KiB,
catalog state 8 KiB, manifest 24 KiB, fetched definitions 64 KiB, scratch
32 KiB; no converter banks, no web tools, no room for the journal to
extend into. The 128 KiB journal holds ~36 device records of 2.1 KB
(`docs/no-psram.md`, "Journal capacity"): more than the RAM allows. Any
other table keeps the hub's data in RAM (32 KiB, lost at every restart)
and says so.

### Size

The CI job `lite` fails when the app image exceeds **2 949 120 B** (the
2 880 KiB slot of the lean safeboot layout); the safeboot analysis also
gives 2 752 KiB (2 818 048 B) with a standard safeboot.

| Image | Bytes | Left in 2 880 KiB | Left in 2 752 KiB |
|---|---:|---:|---:|
| `zrh-slzb06` (the closest 16 MB image, same tree) | 3 344 000 | −394 880 | −525 952 |
| **`zrh-lite`** | **2 662 400** | **286 720** | **155 648** |

Static RAM of `zrh-lite`: `.dram0.data` 15 928 B, `.dram0.bss` 16 648 B,
IRAM code 95 147 B (`zrh-slzb06`: 16 680 / 17 376 / 95 307).

What the lite image leaves out, by owner (`tools/size-report.py`, image
bytes, against `zrh-slzb06` of the same tree):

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
  every 30 s. With more than about 7 devices the fallback cannot start:
  such a hub needs its cable (or `net eth off` and Wi-Fi only).
- Once Ethernet has had an address for 5 s, the station is stopped and its
  driver de-initialised (`esp_wifi_deinit`): its RAM goes back to the hub.
- `wifi off` / `wifi on` (stored) keep the station off or let it run;
  `net eth off` leaves the Ethernet driver out from the next boot
  (Wi-Fi-only use, more RAM for devices).
- The interfaces have different addresses: clients (Home Assistant, the
  browser) reconnect to the other one after a switch. A DHCP reservation
  for each, or one interface in practice, avoids surprises.
- Random numbers (the network key, PAN ID and extended PAN ID of a new
  network, the API token) come from the hardware RNG with the radio as its
  entropy source while the station runs, and from the SAR ADC's noise
  (`bootloader_random_enable`) before it starts and after it is
  de-initialised: the teardown and the switch of the source happen under
  one lock (`firmware/gateway/src/entropy.rs`, the state in
  `hub_core::entropy`).

`hub/system` `network_mode` is `exclusive` (images with PSRAM:
`fallback`).

## Memory

### Limits (`Resources::LITE`)

| Limit | No-PSRAM profile (SLZB-06) | Lite | Why |
|---|---|---|---|
| Devices (`max_devices`) | 16 | **12** | [Device caps](#device-caps) |
| Joining (`join_min_free`) | 56 KiB free | **48 KiB** free | the 24 KiB margin, a client connecting (20 KB) and one more device (4–4.5 KB); on Wi-Fi it stops joining at about 7 devices |
| WebSocket queue per client / all | 16 / 32 KiB | 12 / 24 KiB | one browser tab and Home Assistant |
| Snapshot pieces | 4 KiB | 3 KiB | |
| HTTP server stack | 8 KiB | 5 KiB | high water 2.3 KB |
| HTTP sockets | 3, no purge | 3, no purge | |
| Application thread | 32 KiB | 28 KiB | high water 20.5 KB |
| ZRHP driver / lifecycle / pump threads | 12 / 12 / 8 KiB | 8 / 8 / 7 KiB | high water 4.7 / 3.3 / 3.6 KB |
| Maintenance jobs | a long-lived 12 KiB thread | a 12 KiB thread per job, only while it runs (refused when its stack is not free) | a backup job took 29 KB at its peak |
| `ncp-uart-ev`, esp_timer | 3 / 3.5 KiB | 2 / 2.5 KiB | high water 0.9 / 0.8 KB |
| Diagnostics frames | 8 | 8 | |
| Built-in example catalog, kept network map, OTA streams | none, none, 1 | none, none, 1 | |
| NCP UART rings | 4 + 2 KiB | 2 + 1 KiB | 115 200 Bd |
| RAM-only store (no data region) | 32 KiB (was 128) | 32 KiB | no-PSRAM heaps have no 128 KiB block: the boot aborted |

### Measurements

On the proxy: the SONOFF Dongle Max (ESP32-D0WDR2-V3) running the lite
image built for its pins and without PSRAM support (`firmware/lite`
feature `proxy-dongle-m`, installed through the Dongle Max's own
`firmware/*` update and taken back from a verified flash backup), the
zigbee-rs ZRHP NCP on its MG24, one device (an ESP32-C6 sensor), Home
Assistant's integration connected, the journal in flash as on the lite
board. The unit has no Ethernet cable: the Ethernet driver ran without a
link, the network was Wi-Fi. main c5ea071 (#137, the store index) with
this change. Byte-accessible internal heap (`mem`), of 299 392 B.

| Point | Free | Rust heap |
|---|---:|---:|
| Before the hub | 245 KiB | 4 KiB |
| Hub started (app, ZRHP host core, threads) | 140 KiB | 41 KiB |
| HTTP server | 109 KiB | 41 KiB |
| Ethernet driver (no link) | 100 KiB | 45 KiB |
| **Wi-Fi mode**, idle (station up, Ethernet driver installed) | **74.0 KB** | 47 KB |
| a browser connecting (page 41 KB, session, snapshot, requests) | min 54.9 KB (−19.2 KB) | peak 57 KB |
| Home Assistant-like session and a browser at once | min 53.6 KB (−20 KB) | |
| a network backup job | min 45.2 KB (−29 KB) | peak 73 KB |
| `wifi off` (station de-initialised) | **98.2 KB** (+24.6 KB) | 47 KB |
| `wifi on` again, twice | 73.6 KB (no leak) | |
| Wi-Fi only (`net eth off`), idle | 87.9 KB (+13 KB: the Ethernet driver) | 46 KB |

Thread stacks, least free after the loads (bytes free of the stack):
hub-app 8 128 of 28 672, hub-lifecycle 4 856 of 8 192, httpd 3 804 of
6 144, zrhp-pump 3 576 of 7 168, zrhp-link 3 460 of 8 192, net 2 928 of
6 144, zrhp-rx 2 380 of 4 096, main (console) 1 964 of 8 192, led 1 900 of
3 072, esp_timer 1 792 of 2 560, ncp-uart-ev 1 188 of 2 048, the Wi-Fi
driver's task 496 of 3 072 (ESP-IDF's own size for a WPA2-only build).

The station's 24.6 KB is less than the no-PSRAM profile's 54 KiB: no WPA3
or Enterprise (the Wi-Fi task's stack is 3 KiB instead of 6), and no
thread of its own (the network thread runs it).

### Device caps

Per device on the ESP32: the engine 3.7–4.5 KB (generic to catalog
devices, 8 diagnostics frames; 32-bit probe, `docs/no-psram.md`) and the
store index ~0.15 KB: **4–4.5 KB**. Kept free at peak: a client
connecting (20 KB) and the 24 KiB margin (24.6 KB).

| Mode | Idle, 1 device | Room at peak | Devices (4–4.5 KB) | With ~1.5 KB per device |
|---|---:|---:|---:|---:|
| **Ethernet** (station de-initialised; 98.2 KB measured − ~1.5 KB for the link) | ~97 KB | ~52 KB | **12–14** | ~35 |
| **Wi-Fi** (Ethernet driver installed) | 74.0 KB | 29 KB | **7–8** | ~20 |
| Wi-Fi only (`net eth off`) | 87.9 KB | 43 KB | 10–11 | ~29 |

So `max_devices` is **12** (Ethernet, catalog devices), and the joining
guard (48 KiB free) stops at about 7 on Wi-Fi. **The target of 20 on
Ethernet is not reached with today's engine**: it needs the per-device
RAM down to ~2.5 KB or less (the compact device records read on demand,
in progress; "device knowledge on demand" in the engine), which the
measured base supports at ~35 devices on Ethernet. Raising the cap then
is a change of `LITE_MAX_DEVICES` with a new measurement.

Not measured: Ethernet with a link (the proxy has no cable; estimated
from `wifi off`), the HMG-01 Plus itself (its LAN8720 with the clock out
on GPIO17), more than one device (per-device figures from the probe).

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

The radio needs the zigbee-rs ZRHP NCP (`rf-bm-2652p4i` variant, NCP
0.1.7 or later); the hub's lite edition has no Z-Stack (ZNP) backend in its
image. Flash it before replacing the gateway's own firmware (XZG flashes
the radio from a URL): [hmg01-plus.md](hmg01-plus.md#2-the-radio-the-zigbee-rs-zrhp-ncp).

In the hub: `ncp bsl` on the console resets the radio with its backdoor
(GPIO32 → DIO15) held, syncs with the TI ROM bootloader over the NCP UART,
reads the chip ID, flash size, wafer ID and IEEE address, and resets the
radio back into its firmware (`hub/system` `ncp_bsl` keeps the result).
Read only. Flashing the NCP from the hub (streamed from a client in
pieces, the CCFG sector last, `hub_core::tibsl`) is the next step.

## Safeboot

The lite app has no TLS and no second app slot: the **safeboot** image
(a separate factory app, being built for the S3 8 MB first) will install
updates. Until it exists the lite image is installed over USB with the
table above.

What the lite app provides for it, and what it needs from it:

| | |
|---|---|
| App slot | `ota_0` at 0xF0000, 2 880 KiB, the image family `zrh-lite` (`CONFIG_APP_PROJECT_VER` `zrh-lite-<version>`) |
| Safeboot slot | `factory` at 0x10000, 896 KiB (a lean Ethernet + Wi-Fi + HTTPS safeboot measured 843 440 B) |
| Kept by both | `nvs` (namespace `zrh`: `wifi_ssid`, `wifi_pass`, `api_token`, `eth`, `wifi`, `board`), `hubdata` (never written by safeboot) |
| Board facts for safeboot's network | `hub_core::profile::HMG01_PLUS` (LAN8720 address 0, MDC 23, MDIO 18, clock out on GPIO17, PHY power GPIO5; button GPIO35, LED GPIO14) |
| The handover (to do) | a `firmware/*` hook in the lite app (`firmware/gateway/src/hub.rs`, where the A/B hook is added for the 16 MB images): store the request in NVS namespace `sb`, `esp_ota_set_boot_partition(factory)`, restart |
| Recovery | the button held at reset (bootloader factory-reset GPIO35, no data erased), the crash streak, `esptool erase-region 0xE000 0x2000` |
| Not needed in safeboot | MQTT, the hub API beyond `hub/info` and `firmware/*`, the NCP updater (the app keeps it) |
