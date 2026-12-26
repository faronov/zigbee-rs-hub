**English** | [Русский](coordinator-profiles.ru.md)

# Firmware profiles, coordinator backends and feature matrix

**Status: support matrix and the plan it started from, not a release
announcement.** The plan was written when ZRHP (zigbee-rs on the Thread
BR's ESP32-H2) was the only coordinator backend. All three exist now:
ZRHP, EZSP (since 0.3.0, [ezsp-backend.md](ezsp-backend.md)) and ZNP
(since 0.5.0, [znp-backend.md](znp-backend.md)). Where a section keeps
the plan's wording, a note says what became of it. What has run on which
released image is in [compatibility.md](compatibility.md).

Contents: [1. Goals and boundaries](#1-goals-and-boundaries) ·
[2. Target hardware](#2-target-hardware-and-readiness) ·
[3. Features](#3-features-and-first-stage-acceptance) ·
[4. Architecture, builds and budgets](#4-architecture-builds-and-budgets) ·
[5. Delivery and qualification](#5-delivery-and-qualification) ·
[6. Quick answers](#6-quick-answers)

## 1. Goals and boundaries

Keep the hub application independent of the radio's vendor and firmware:

```text
device/entity engine, definitions, automations, WebSocket/HA, MQTT
                 |
       coordinator capabilities + events
          /             |              \
        ZRHP          EZSP/ASH         ZNP/MT
          |             |              |
      zigbee-rs      EmberZNet       TI Z-Stack
```

Four choices are independent:

| Choice | Examples | Owns |
|---|---|---|
| Host board | Thread BR, S3 with an external NCP, Dongle-M | ESP target, wiring, reset/boot lines, network interfaces |
| Host memory | 4/8/16 MB flash; Quad or Octal PSRAM of 2–16 MB, or none in an image built for it (the experimental no-PSRAM profile, `docs/no-psram.md`) | partitions, application options, buffer limits |
| Coordinator backend | ZRHP, EZSP, ZNP | framing, commands, callbacks, network lifecycle |
| Radio update method | ZRHP `FW_*`, Gecko/XMODEM, TI ROM bootloader | target checks, safe programming and recovery |

A radio chip does not uniquely select a backend. An MG24 with EmberZNet
speaks EZSP; an MG24 with a future zigbee-rs NCP speaks ZRHP. Its update
method can remain Gecko in both cases. The onboard H2 cannot run TI's or
Silicon Labs' NCP firmware.

Every image compiles only the backends it needs, and most compile
**one**. The exceptions choose at boot or by a setting: the 16 MB
gateways (`zrh-donglem`, `zrh-slzb06`) carry ZRHP and EZSP and ask the
NCP which one it runs (`auto`: the backend seen last first, then the
other, then the Gecko bootloader's menu; `docs/dongle-max.md`), and the
Linux daemon (`backend = auto`) asks EmberZNet, zigbee-rs and Z-Stack in
turn (`hub_app::backend::select`; [linux.md](linux.md),
[znp-backend.md](znp-backend.md)). A remote
radio over TCP (`docs/remote-radio.md`) is another transport, not another
backend: the S3 images run ZRHP radios behind a serial-over-TCP bridge
too, the Dongle-M image ZRHP and EZSP ones. The S3's EZSP backend (feature
`ezsp`) is in no image: the 8 MB image with it measured 3,196,064 B, more
than the 3 MiB slot it had then. The remote radio costs the 8 MB image about
44 KB and the Dongle-M image about 47 KB (CI). Do not fork
the device engine or scatter vendor checks through the UI.

## 2. Target hardware and readiness

Identifiers in this table are descriptive planning names, not Cargo
features. All three backends exist (ZRHP; EZSP since 0.3.0; ZNP since
0.5.0). What has run on which released image, with which radio firmware,
is in [compatibility.md](compatibility.md) (evidence level per board and
backend, updater trust, recovery); this table is the planning view.

| Target | Host | Radio firmware / backend | Built-in radio update | Current state / release blocker |
|---|---|---|---|---|
| Thread BR + H2, product | ESP32-S3, 8 MB flash (retail boards), PSRAM per module | zigbee-rs / ZRHP | H2 `FW_*`, trial boot and A/B rollback (signed update files); the H2's ROM serial loader driven by the S3 (`ncp/update/*`, the release's app file) | Released (8 MB images); since 0.5.0 the safeboot layout: the updater in `factory` and one app slot (`docs/safeboot.md`); not yet run on an 8 MB board |
| Thread BR + H2, early sample | ESP32-S3, 4 MB flash: the safeboot layout since 0.5.0 (the updater, one 2 944 KiB app slot); the development layout before (one app slot, no hub OTA) | zigbee-rs / ZRHP | as above (`ncp/update/*` too) | Released as `…-4mb` (0.5.0, safeboot layout), as `…-4mb-dev` before (0.3.0: MQTT, no console). Octal image: Zigbee on the N4R8 lab board; 0.5.0's hardware checks passed on it (the 4 MB safeboot layout, ZRHP with the H2 NCP). Quad image (main 002658d, 2,797,888 B): ran on a bare S3 devkit with 4 MB flash and 2 MB Quad PSRAM, no radio (in-place upgrade from 0.1.3 with `hubdata`, Wi-Fi and token kept; PSRAM detected; web page and WebSocket API under 4 parallel clients; internal heap min 121,351 B; clean restart, no crash). Zigbee on a 4 MB board still ran only on the N4R8 lab board |
| S3 + MG24 | ESP32-S3; actual board/memory to be identified | EmberZNet NCP / EZSP-ASH | Gecko bootloader / XMODEM | The EZSP backend exists (`hub-ezsp`, the Dongle Max image); no S3 + MG24 board profile: UART and reset/boot wiring unspecified |
| S3 + CC2652P7 | ESP32-S3; actual board/memory to be identified | TI Z-Stack ZNP / ZNP-MT | TI ROM serial bootloader | The ZNP backend exists (`hub-znp`, the lite edition); no S3 + CC2652P7 board profile: updater blocked until reset and bootloader-backdoor lines are specified |
| Dongle-M + MG24, stock NCP | Classic ESP32-D0WDR2-V3, 16 MB flash / 2 MB PSRAM | EmberZNet NCP / EZSP-ASH | Gecko bootloader / XMODEM (from the ESP32, run on the lab unit) | Hub image `zrh-donglem` (experimental asset of the hub releases since 0.3.0): the app on `Backend::ezsp`, data on SONOFF's `files` after a claim, self-update; SONOFF's stock partition table kept (install through SONOFF's web console). Ran on one lab unit up to 0.4.x (network formed, a sleepy device joined, interviewed and reporting; network backup export and same-network restore). **0.5.0 boot-loops on SONOFF's EmberZNet NCP** (stack overflow in task main, field-reported); fixed in 0.6.0 (the hub on a thread of its own, hub PR #193); recovery in `docs/dongle-max.md` |
| Dongle-M + MG24, zigbee-rs NCP | Same Dongle-M host | zigbee-rs / ZRHP | Gecko bootloader / XMODEM, not H2 `FW_*` | Hub side in `zrh-donglem`: the ZRHP backend chosen at boot (`auto` asks the MG24), the GBL flashed from the ESP32 with a kept backup and the network restored after the switch (`docs/dongle-max.md`, "Replacing the MG24 firmware"). The NCP for the Dongle-M (38.4 MHz radio) is zigbee-rs `ncp-v0.1.3`'s `efr32mg24-ncp-sonoff-dongle-m.gbl`; run on the lab unit (0.4.2: the switch with the network kept, and back); 0.5.0's hardware checks passed on it |
| SLZB-06 family (06M MG21, 06Mg24) | Classic ESP32, 16 MB flash, no PSRAM, LAN8720 Ethernet | EmberZNet NCP / EZSP-ASH (TI models: ZNP, in progress) | Gecko bootloader through GPIO32/33 (unverified) | `zrh-slzb06` (`firmware/slzb06`): the gateway firmware in the experimental no-PSRAM profile, A/B slots on its own 16 MB table. **Untested board profile** (XZG's pins); built in CI, no release asset (`docs/no-psram.md`). On EZSP it had the Dongle Max's 0.5.0 start defect by analysis (not run; fixed in 0.6.0 by hub PR #193) |
| SONOFF Zigbee Bridge Pro (ZBBridge-P) + CC2652P1F (SM-031) | Classic ESP32-D0WD-V3 (rev 3), **4 MB flash, 2 MB PSRAM** (ESP-PSRAM16H on GPIO18/GPIO5), Wi-Fi only, UART0 on header J3 (no USB bridge) | TI Z-Stack 3.x.0 / ZNP (Tasmota's `SonoffZBPro_coord_*`: Koenkk's launchpad build with the bootloader on DIO_8; SONOFF's own radio firmware reports no build revision and is refused) | TI ROM serial bootloader through GPIO22 (DIO_8)/GPIO15 (`ncp bsl` identifies it; flashing: Tasmota before the install) | `zrh-zbbp` (`firmware/zbbp`): the lite edition's ZNP image built with PSRAM support (the PSRAM profile), on the lite safeboot table with its own Wi-Fi-only updater. **Field-tested board profile** (Tasmota's template and flasher; a tester's unit runs 0.7.x, no full checklist); built in CI, release asset listed with manual steps (`docs/zbbridge-pro.md`) |
| HamGeek HMG-01 Plus (ZigStar UZG-01 design) + CC2652P7 | Classic ESP32-WROOM-32, **4 MB flash, no PSRAM**, LAN8720 Ethernet (clock out on GPIO17) | zigbee-rs / ZRHP (`rf-bm-2652p4i` NCP, 0.1.7), or TI Z-Stack 3.x.0 / ZNP (Koenkk's `CC1352P7_coordinator`) | TI ROM serial bootloader through GPIO32/GPIO16 (`ncp bsl` identifies it; flashing: XZG or USB before the install) | `zrh-lite` (`firmware/lite`, ZRHP) or `zrh-lite-znp` (`firmware/lite-znp`, ZNP): the **lite edition** (`docs/lite-edition.md`), one backend, no MQTT/TLS, the safeboot layout (the updater in `factory`, `docs/safeboot.md`). **Experimental board profile** (XZG's pins, confirmed on a first unit); built in CI with a size gate; release assets from 0.5.0; `zrh-lite-znp` 0.5.0 ran on testers' units (boot, the ZNP session, Ethernet, the web UI, a device paired), `zrh-lite` and the updater have not run (`docs/hmg01-plus.md`) |
| SONOFF ZBBridge-PR2 (Zigbee Bridge Pro Gen2) + ESP32-H2 | ESP32-S3, **16 MB flash, 8 MB octal PSRAM**, Wi-Fi only; the H2 v1.2 with 2 MB flash; S3 ↔ H2 UART swapped against the Thread BR board, RTS/CTS on two spare lines (S3 GPIO15/16 ↔ H2 GPIO12/11) | zigbee-rs / ZRHP (the NCP's PR2 build, `zbbridge-pr2`: 921 600 with RTS/CTS, then 2 000 000 by `SYS_SET_UART`; older builds 460 800 without flow control; zigbee-rs #68 for the H2 v1.2) over SONOFF's RCP | the H2's ROM serial loader driven by the S3 (EN GPIO7, BOOT GPIO8, as the Thread BR board) | `zrh-pr2` (`tbr-hub` with `board-pr2`), the 16 MB safeboot table; experimental, release assets from 0.7.0, run on one lab unit ([sonoff-zbbridge-pr2.md](sonoff-zbbridge-pr2.md)); `zrh-pr2-matter`, the same image with the Matter bridge (test certificates), its own update channel ([matter-bridge.md](matter-bridge.md)) |
| eWeLink ZB-GW03 (EACHEN ZbBridge Pro Ethernet) + EFR32MG21 (CoolKit SM-011) | Classic ESP32-D0WDQ6-V3, **4 MB flash, no PSRAM**, LAN8720 Ethernet (address 1, clock out on GPIO17, power GPIO16), UART0 on debug pads (no USB bridge) | EmberZNet NCP 6.7+ / EZSP-ASH with XON/XOFF at 115 200 (V1.2: Tasmota's `ncp-uart-sw_6.7.8`, EZSP 8, not yet verified on hardware; V1.4: CoolKit's signed `ncp-uart-sw-7.4.5.0`) | Gecko bootloader (1.3.x on V1.2, 1.9.x on V1.4) through GPIO12 (PA00, low)/GPIO13 (nRST): signed and encrypted images only; flashed through Tasmota (`ncp bootloader` prints its menu) | `zrh-gw03` (`firmware/gw03`): the lite edition's EZSP image (gateway feature `lite-ezsp`) on the lite safeboot table with its own updater. **Field-tested board profile** (Tasmota's template and a unit's Tasmota settings; a tester's unit runs 0.7.x, no full checklist); built in CI, release asset from 0.7.0 listed with manual steps (`docs/zb-gw03.md`) |
| Egony S3-MG21 (V5LAN carrier with an ESP32-S3FH4R2 Super Mini) + EFR32MG21 (Ebyte E104) | ESP32-S3, **4 MB flash, 2 MB quad PSRAM**, Wi-Fi only; UART0 (GPIO43/44) on the carrier's CH340C | EmberZNet NCP / EZSP-ASH (EZSP 8–18) with RTS/CTS at 115 200 on UART1 (TX GPIO1, RX GPIO2, RTS GPIO4, CTS GPIO5) | Gecko bootloader through GPIO7 (PA00, low)/GPIO6 (nRST): plain EFR32MG21 images, written only to an open bootloader (2.0 or newer); no pinned image | `zrh-s3-mg21` (`firmware/s3mg21`): the gateway firmware with the EZSP backend alone, MQTT and Zigbee OTA, on the S3's 4 MB safeboot table with its own updater. **Untested board profile** (Egony's V5LAN schematic, a planned harness); built in CI (`docs/egony-s3-mg21.md`) |
| Egony S3-MG21 on a V5LAN rev1.1S (no CH340C) + EFR32MG21 (Ebyte E104) | ESP32-S3, **4 MB flash, 2 MB quad PSRAM**, Wi-Fi only; the console on the S3's USB-Serial-JTAG (the Super Mini's USB-C), nothing on UART0 | as the S3-MG21 | as the S3-MG21 | `zrh-s3-mg21-usj` (`firmware/s3mg21-usj`): `zrh-s3-mg21` with ESP-IDF's console on USB-Serial-JTAG, its own updater (`board-s3mg21-usj`). **Field-reported** (`hub_core::profile::S3_MG21_USJ`): a tester's rev1.1S ran an equivalent build; built in CI (`docs/egony-s3-mg21.md`) |
| SONOFF Dongle Max CC2674P10 (Dongle-MP10) + CC2674P10 | ESP32-S3R8, **16 MB flash, 8 MB octal PSRAM**, CH390 SPI Ethernet (SCLK GPIO42, MOSI GPIO41, MISO GPIO39, CS GPIO2, INT GPIO38) + Wi-Fi; the S3's USB-Serial-JTAG console | Z-Stack 3.x.0 ZNP (SONOFF's build 20250321) at 115 200 on UART1 (TX GPIO17, RX GPIO18), no flow control | the CC2674P10's ROM bootloader through GPIO16 (DIO_15, low)/GPIO21 (nRESET): Intel HEX images with the CCFG at 0x50000000 (`tibsl::Family::Cc26x4`), streamed; no pinned image | `zrh-mp10` (`firmware/mp10`): the gateway firmware with the ZNP backend, the CH390 (`firmware/ch390`), MQTT, the advanced console, the full catalog and the Zigbee OTA image store, on the S3's 16 MB safeboot table with its own updater. **Untested board profile** (SONOFF's ESPHome guide and stock images); built in CI (`docs/sonoff-dongle-mp10.md`) |
| AVATTO GW90-TI + CC2652P | Classic ESP32-D0WDR2-V3, **16 MB flash**, its in-package 2 MB PSRAM unusable (chip select GPIO16 = the radio's reset), LAN8720 Ethernet with PoE (clock out on GPIO17, PHY reset GPIO5), USB bridge on UART0 | TI Z-Stack 3.x.0 / ZNP (the 20240710 build it ships) | TI ROM serial bootloader through GPIO32 (DIO_15)/GPIO16 (`ncp bsl`; flashing from the hub's web UI) | `zrh-gw90` (`firmware/gw90`): the lite edition's ZNP image on its own 16 MB safeboot table (6 MiB app slot, 8 MiB `hubdata` with the full catalog's bank slots and the Zigbee OTA image store) and its own updater. **Field-tested board profile** (the vendor's open firmware: the HMG-01 Plus's pins; a tester's unit runs 0.7.x, no full checklist); built in CI, release asset from 0.7.0 installed by the web flasher with an erase (`docs/avatto-gw90.md`) |
| ESP32-S31 Function CoreBoard-1 (development) | ESP32-S31 (two RISC-V cores), 16 MB flash, 16 MB in-package PSRAM, gigabit Ethernet (RGMII) | zigbee-rs / ZRHP in process on the S31's own 802.15.4 radio; or a dongle on its USB host port (ZRHP or EZSP; CDC-ACM, CP210x) | none for the in-process NCP; a dongle's own | `zrh-s31hub` (`firmware/s31hub`, ESP-IDF 6.1.1, a workspace of its own): bring-up, no board file in `boards/`, no release asset; the in-process NCP and the USB host radio run on one development board ([esp32-s31.md](esp32-s31.md)) |

PSRAM: Thread BR modules seen so far are N4R8 (lab, 8 MB Octal), N4R2
(2 MB Quad) and, at retail, N8R2/N8R8. Quad/Octal is the interface; the
image must match it, the size does not matter. Every image detects PSRAM
at boot (section 4).

The Dongle-M pins are `hub_core::profile::DONGLE_M` (SONOFF's published
pinout; `docs/dongle-max.md`). The `donglem` branch also contains an S3
SuperMini + RF-BM-MG24B1 board profile, not ported: prior work to
reconcile, not permission to assume that wiring for every external S3/MG24
assembly.

Before creating flashable external-NCP images, record:

- exact ESP board/module, flash and PSRAM interface;
- exact radio module and crystal/firmware variant;
- UART TX/RX, RTS/CTS or an explicitly qualified no-flow-control mode;
- reset and boot-entry GPIOs, polarities and electrical ownership;
- installed bootloader, its configuration, protected nonvolatile regions
  and recovery path.

The first supported EZSP and ZNP firmware versions must be pinned and
reported in this table before a support claim. A protocol name alone is
not a compatibility range.

## 3. Features and first-stage acceptance

The plan listed, per feature, what a new backend needed in its first
stage. The columns now give the state on `main`: **existing** is
implemented (with the test level where it matters; hardware runs are in
the backend documents and [compatibility.md](compatibility.md));
**outside the backend** is done by the gateway firmware, not through the
coordinator boundary; **later** is not implemented.

| Feature | ZRHP | EZSP | ZNP |
|---|---|---|---|
| Identify NCP, query network and report capabilities | Existing | Existing | Existing |
| Create a network on an explicit request | Existing | Existing | Existing |
| Resume/adopt a compatible existing network without erasing it (below) | Existing | Existing (a network the hub's records do not own is held until the operator decides: [ezsp-backend.md](ezsp-backend.md#stored-networks)) | Existing |
| Permit join, interview, endpoint registration | Existing | Existing | Existing |
| ZCL reads/writes, normal commands, reports and Tuya definitions | Existing | Existing | Existing |
| Request outcome: accepted / delivered or unknown / ZCL response | Existing (`Delivered` when the confirm says the APS ACK came) | Existing | Existing |
| Groups, bindings and normal scene commands | Existing | Existing (hub groups limited by the multicast table) | Existing |
| NCP restart, request cancellation and unknown delivery outcomes | Existing | Existing | Existing |
| Read-only network backup export (Open Coordinator Backup) | Existing | Existing | Existing |
| Built-in NCP firmware updater | Existing H2 path (`FW_*` and the H2's ROM loader) | Outside the backend: Gecko bootloader, XMODEM (Dongle Max, ZB-GW03) | Outside the backend: TI ROM bootloader (the lite edition's boards) |
| Backup restore within the same backend | Existing | Existing | Existing |
| Migration of an existing network between different stacks | No general claim | Separate project | Separate project |
| Import of a Zigbee2MQTT or ZHA network with its device records (`network/import`, [migration.md](migration.md)) | Existing (host-tested; IEEE override by the NCP) | Existing (host-tested; IEEE through the token rules of the restore) | Existing (host-tested; a Zigbee2MQTT Z-Stack backup with its TCLK seed) |
| Install-code joining and the install-codes-only policy ([install-codes.md](install-codes.md)) | Existing for a zigbee-rs NCP with capability bit 27 (`SEC_SET_INSTALL_KEY`, `NWK_PERMIT_JOIN` flags bit 1; simulator-tested, lab-tested with an nRF52840 NCP image and a zigbee-rs router; not yet with a commercial device's printed code) | Existing (simulator-tested; `importTransientKey`, `JOINS_USE_INSTALL_CODE_KEY`) | Existing (simulator-tested; `APP_CNF_BDB_ADD_INSTALLCODE`, `BDB_SET_JOINUSESINSTALLCODEKEY`) |
| Green Power sink/proxy operations | Existing ZRHP capabilities | Later / capability-gated | Later / capability-gated |
| Vendor-specific tables, diagnostics and tuning | Existing where exposed | Existing: counters, capacities, NCP health watchdog | Existing: counters, NCP health watchdog |

**Capacity** is part of each backend's capabilities and is shown before a
user picks an image: child table, address table, source routes, multicast
(group) table, APS in-flight requests. Values come from the pinned
firmware's configuration (e.g. `EZSP_CONFIG_*`, Z-Stack NV items), not
from the protocol.

**Compatible existing network**: the NCP reports a formed network whose
identity (extended PAN ID, plus the network-key hash when both sides know
it) is known to the hub's store, or the operator explicitly adopts it. PAN
ID, channel and key sequence are informative: PAN ID conflict resolution,
channel changes and key rotation rewrite them. Adopting a network
without its previous controller's device database is supported only with
rediscovery: NCP child/address tables, Device Announce and traffic. Sleepy
devices may take hours to reappear; the UI says so.

Host-side features stay common: device definitions, the entity model,
local automations, WebSocket/HA and MQTT. They must not imply that every
backend supports every radio operation. Unsupported operations return an
explicit error and are not advertised by the API/UI.

### Host image options

| Option | Standard 4 MB BR | Standard 8 MB BR | Dongle Max 16 MB (`docs/dongle-max.md`) |
|---|---|---|---|
| ESP-IDF esp-mqtt | Included; runtime opt-in | Included; runtime opt-in | Included, with HA discovery |
| Manual ZCL/Tuya console and live frame tap | Off; `advanced` opt-in | On | On |
| Normal ZCL/Tuya/GP device support | Kept | Kept | Shared engine; radio capabilities still apply |
| Local automations, groups/scenes/bindings | Kept | Kept | Kept (shared engine) |
| Signed catalog and user definitions | Compact catalog/storage areas: on demand only, no bank code after 0.5.x (`catalog-full` off). A board left on the 0.4.x table with an installed bank: `catalog/mode/set` `on_demand` before updating, or its devices are generic until their shards are fetched (`docs/safeboot.md`, migration) | Larger areas | The 8 MB areas, in SONOFF's `files` region once claimed |
| Hub application A/B slots | No: one app slot and the updater in `factory` (safeboot, since 0.5.0; `docs/safeboot.md`) | No: as 4 MB, with a 4 MiB app slot | Yes: `ota_0`/`ota_1` of SONOFF's table (6 MiB each); the first self-update replaces SONOFF's application |
| Zigbee device OTA server (`ota`) | Included after 0.5.0: streamed images only (`ota`, about 77 KB; the web UI's Updates tab or Home Assistant holds the file), no image store. Up to 0.5.0 not included | Included: streamed images and the image store, a 1 MiB area of `hubdata` (`ota-store`) | Yes: 1 MiB store in the claimed `files` region, larger images streamed; separate OTA qualification |
| Reader of 0.4.x's JSON device records (`json-migration`) | Up to 0.5.0 only (about 60 KB; its room went to the OTA server): the erase install from 0.4.x brings no such record; **to keep a 0.4.x board's devices with `tools/flow/s3_relayout.py`, start 0.5.0's app first**; a JSON record left is kept unread and listed in `hub/system` | Included | Included |
| Wi-Fi | Open and WPA2/WPA3-Personal (WPA3: SAE with H2E; no SAE-PK check of the access point, no OWE / Enhanced Open) | same | same, as the fallback of Ethernet; no Bluetooth |

The `advanced` flag does not control normal Tuya datapoint decoding or
entity commands. Host application OTA, Zigbee device OTA and NCP firmware
updates are three different operations.

### Network ownership and the hub's store

Two ownership models exist and the backend boundary names them:

- **ZRHP**: the hub's store holds the owned network (key, counters
  checkpoint) and restores it onto a blank or replaced NCP
  (`hub_ncp::lifecycle::Ownership`).
- **EZSP/ZNP**: the NCP's NVM3/NV is authoritative for the network; the
  hub keeps device metadata and application settings, plus the read-only
  backup export.

`hubdata` survives reflashing the ESP. Its store is tagged with the backend
and the network identity (extended PAN ID and a network-key hash). An image
of another backend, or an NCP with another network, does not use a foreign
registry without an explicit operator action.

### NCP firmware updater safety

The built-in updater is a release gate for the first EZSP/ZNP stage. The
H2 path is safe because it writes the NCP's inactive A/B slot. The Gecko
standalone bootloader and the TI ROM bootloader write the single
application in place, and the 4 MB layout has no room to stage an image on
the ESP, so the update streams and an interrupted one leaves the NCP in its
bootloader. Requirements:

- **export first**: a read-only network backup (keys, identity, counters,
  link keys) is written and offered for download before any write;
- **allow-list manifest**: each update names the source firmware
  (version/hash) and target image it applies to, the protected NV/NVM3
  regions and the allowed write ranges; anything else is refused;
- **protocol bounds**: only targets whose EZSP/MT version the backend's
  codec speaks; no downgrade without an explicit operator action;
- **refuse** encrypted GBLs, GBLs carrying bootloader or Secure Engine
  upgrades, and images touching NV pages or the CCFG/backdoor settings
  beyond the manifest;
- **persisted state**: the update phase is stored on the ESP; at boot the
  hub checks for an NCP waiting in its bootloader before it declares the
  NCP dead or forms a network, and resumes or reports the update;
- bounded attempts, verification of the written image and of the running
  NCP's identity/version, and qualification of power loss in every phase.

As implemented (outside the coordinator backends, in the gateway
firmware): EFR32 radios (the Dongle Max's MG24, the ZB-GW03's MG21) are
reset into the Gecko bootloader through the board's lines, not with
`launchStandaloneBootloader`, and get the GBL over XMODEM-CRC
(`hub_core::gecko`): the network is backed up and kept first, the update
state is persisted in NVS, a bootloader found at boot is reported and the
image can be flashed again; a pinned allow-list names the images the web
UI installs online (`hub_core::gecko::pinned`). TI radios of the lite
edition's boards are written through the ROM bootloader with the board's
reset and backdoor lines (`hub_core::tibsl`): the image's CCFG is checked
against the board's backdoor pin and level before anything is written,
and the image streams onto the radio. Uploads with a release statement
are checked against the release keys ([release-signing.md](release-signing.md)).
Recovery after a partial write still depends on the installed Gecko
bootloader's configuration. Radio-firmware conversion that cannot
preserve the current network is a separate, explicit operator action, not
an ordinary update.

## 4. Architecture, builds and budgets

The plan found the `ZigbeeTransport` abstraction useful but
insufficient: `hub-app` administration, registry, last values and catalog
settings also depended on `hub_ncp::Hub` and its `with_store` operations,
and `hub-app` depended on `hub-ncp`/`zigbee-zrhp` unconditionally (about
109 KB an EZSP/ZNP image must not carry). The extraction below is done
([coordinator-boundary.md](coordinator-boundary.md)): `hub-app` links
`hub-ncp` only with its feature `zrhp`.

The extraction separates:

1. **Hub-owned storage**: registry, definitions, automations, user settings
   and last values, independent of the wire protocol, tagged as above.
2. **Coordinator operations/events**: normalized network identity, endpoint
   registration, APS requests/confirmations/indications, joins/departures,
   explicit capabilities (in-flight capacity, maximum ASDU, groups,
   coexistence, capacity limits).
3. **Protocol-specific lifecycle and storage**: ZRHP resume/table epochs,
   EZSP policies/security and ZNP configuration/NV remain in their adapters,
   each behind a Cargo feature.
4. **Update mechanism**: selected by board and radio firmware capabilities,
   not by assuming that every ZRHP NCP is an H2.

Operations on the app's owning thread never wait for a serial response or
a worker: every request is a ticket with a deadline, completed by an event.
Errors are normalized (`unsupported`, `busy`, `link_down`, `no_ack`,
`timeout`, `delivery_unknown`, backend code) instead of ZRHP status bytes.

### Commands available now

The Thread BR images (ZRHP) and their updaters:

```sh
RUSTUP_TOOLCHAIN=esp tools/build-hub-firmware.sh --layout 4mb --locked
RUSTUP_TOOLCHAIN=esp tools/build-hub-firmware.sh --layout 4mb --psram octal --locked
RUSTUP_TOOLCHAIN=esp tools/build-hub-firmware.sh --layout 8mb --locked
RUSTUP_TOOLCHAIN=esp tools/build-hub-firmware.sh --layout safeboot --locked
```

`--layout pr2` builds the ZBBridge-PR2's image, `--layout safeboot-lite`,
`safeboot-zbbp`, `safeboot-gw90` and `safeboot-gw03` the classic ESP32
boards' updaters (the script's header lists them all). The gateway images
(EZSP, ZNP and ZRHP on a classic ESP32) are built in their crates, as the
release workflow does:

```sh
(cd firmware/donglem && cargo build --release --locked)   # EZSP + ZRHP, Dongle Max
(cd firmware/gw03 && cargo build --release --locked)      # EZSP, lite edition
(cd firmware/lite-znp && cargo build --release --locked)  # ZNP, lite edition
(cd firmware/lite && cargo build --release --locked)      # ZRHP, lite edition
```

`firmware/gw90`, `firmware/zbbp` and `firmware/slzb06` build the same way
(the release workflow gives each its own `CARGO_TARGET_DIR`). Since RFC
0001 the board registry (`boards/`, `tools/boardc`) lists every image and
its build plan ([rfc/0001-declarative-board-definitions.md](rfc/0001-declarative-board-definitions.md)).

Before 0.5.0 the 4 MB variant used `partitions-4mb-dev.csv`: application
limit **3,014,656 bytes**, 1 MiB `hubdata`. With esp-mqtt and without the
advanced console it measured 2,754,560 B (Quad) / 2,755,728 B (Octal),
about 259 KB of headroom (the hand-written API request parser saved
93,760 B against the derived one). Since 0.5.0 the 4 MB safeboot table
gives the app 2 944 KiB (`docs/safeboot.md`). An EZSP or ZNP image
replaces `hub-ncp` and `zigbee-zrhp` (about 109 KB), so size is not on the
backends' critical path. These are build results, not hardware results.

Release 0.4.2 (CI dry run, quad / octal): 4 MB 2,966,656 / 2,967,824 B
(98.4 % of the 2,944 KiB slot, ~46 KiB left); 8 MB 3,117,344 /
3,118,512 B and its developer edition 3,118,032 / 3,119,216 B (99.2 % of
the 3 MiB slot, ~26 KiB left); `zrh-donglem` about 3.5 MB (55 % of its
6 MiB slot). Release 0.4.1: 4 MB 2,934,864 B (~78 KiB left), 8 MB
developer edition 3,087,456 B (~57 KiB left), so 0.4.2 added about
32 KB to every S3 image. The 8 MB headroom is the tightest; the size pass
below restored it.

Size pass (after 0.4.2; CI app images, quad / octal). Before, on main
with the `tuya` vendor template (#114, e03f1c1): 8 MB 3,136,480 /
3,137,648 B (9.0 KiB left) and its developer edition 3,136,240 /
3,137,424 B; 4 MB 2,984,368 / 2,985,536 B (29.6 KiB left);
`zrh-donglem` 3,499,792 B. After: 8 MB 2,919,456 / 2,920,624 B
(221.0 KiB left), developer edition 2,919,216 / 2,920,384 B; 4 MB
2,781,408 / 2,782,576 B (227.8 KiB left); `zrh-donglem` 3,290,176 B.
With the `lumi` template (#115, +16 KB) the 8 MB image keeps about
206 KiB. Release 0.4.3 (#114, #115, #117 and #118; CI dry run of #118's
final head 8c583e4; #120 adds about 80 B): 8 MB 2,940,688 / 2,941,856 B
(~199 KiB left, 93.5 % of the slot), developer edition 2,940,512 /
2,941,680 B; 4 MB 2,803,968 / 2,805,136 B (~205 KiB left);
`zrh-donglem` 3,312,544 B (53 % of its 6 MiB slot). Release 0.4.4
(#121, #122 and #123, about 18 KB more in every image; CI dry run of
#123's head 73514cf2, the same tree at version 0.4.3): 8 MB 2,958,592 /
2,959,760 B (~182 KiB left, 94.1 % of the slot), developer edition
2,958,512 / 2,959,696 B; 4 MB 2,822,368 / 2,823,536 B (~188 KiB left);
`zrh-donglem` 3,331,072 B (53 % of its 6 MiB slot). No feature was
removed. One change after another (8 MB quad
image, local builds on main 227471a):

| Change | Bytes |
|---|---|
| Rust `log` debug and trace lines compiled out (`release_max_level_info`; the logger passes Info at most, so none was ever written) | −12,448 |
| cargo `trim-paths`: no build-machine path prefixes in panic locations | −1,840 |
| `hub-vecmap`: ~50 B-tree maps and sets as vectors sorted by key, with the `BTreeMap`/`BTreeSet` API and results (O(n) inserts, for maps of up to a few hundred entries) | −175,136 |
| Insertion sorts (`hub_vecmap::sort`) for six short slices instead of core's driftsort/ipnsort | −20,720 |
| mbedTLS as a TLS client only, no Wi-Fi Enterprise | −7,360 |

Measured and left out then: `-Zlocation-detail=none` (−73,472 B: panic
messages, also the crash record's, would lose their file and line),
`CONFIG_ESP_ERR_TO_NAME_LOOKUP=n` (−7,744 B: ESP-IDF errors would lose
their names), std's `optimize_for_size` (stack, see
`firmware/hub/.cargo/config.toml`) and `panic_immediate_abort` (no panic
message). Left for later: the `sha2` crate next to mbedTLS's hardware SHA
(~5 KB). After 0.7.4 the last small B-trees of the firmware are
`hub-vecmap`'s too (`Hub::tickets`, the resolver's merge map, the catalog's
and the EZSP worker's: about 31 KB in `zrh-gw03`). Since then (CI app images
against main 2b8f08e): one JSON reader (serde_json `from_slice`
everywhere, no second deserializer for `from_str` callers; kept by
`tools/firmware-clippy`) and the web UI compressed with Zopfli instead of
miniz_oxide level 10 (S3 4 MB page and modules 52,864 → 50,962 B of gzip)
saved 7,792 B on the 4 MB images, 5,504 B on the 8 MB (5,232 B on its
developer edition), 5,280 B on `zrh-donglem` and 5,296 B on
`zrh-slzb06`. tbr-hub's feature `log-warn` (Rust Info lines compiled out
as well, for the 4 MB safeboot image) took another 27,840 B off the 4 MB
image; 21,264 B since the lines a support log needs (network, channel,
NCP and Wi-Fi changes, reboots) are warnings (CI against main b7eed5f).
After 0.5.0 the OTA server's results are written as text (#172: 7.2 KB
less in the 8 MB images, 7.3 KB in `zrh-donglem`, 7.0 KB in `zrh-slzb06`,
4.8 / 5.3 KB in `zrh-lite` / `zrh-lite-znp`) and the 4 MB images trade
the 0.4.x JSON reader (`json-migration`) for the Zigbee OTA server
(`ota`, streamed images): 16,896 B more than with the reader; with the
setup access point 2,994,448 B quad (CI; 20,208 B left; octal about 1.2 KB
less).
The few texts read as numbers (a thermostat schedule's temperatures, a
stored reportable change, an automation's or an MQTT command's number
given as text) go through serde_json's float reader, which every image
has for JSON, instead of core's `f64::from_str`
(`hub_devices::num::parse_f64`): local builds, 17,184 B less in
`zrh-gw03`, 17,264 B in `zrh-lite`, 17,248 B in `zrh-lite-znp` and
`zrh-zbbp`, 17,680 B in `zrh-donglem`.
Floats are written the same way round (`{}`, `{:.N}` and `{:?}`: API
times, a device's values in texts and logs, configuration steps' keys)
by `zdef::num::F64` from zmij's shortest digits, which serde_json has for
JSON, instead of core's float formatter (`flt2dec`): local build, 12.7 KB
less in `zrh-gw03`. The text is core's, except where two shortest forms
are equally near: zmij takes the even last digit, core may take the other
(both read back the same; possible at any magnitude, e.g. `1 + 2^-17`,
common only among large values with few fraction bits, e.g. from about
1e9); `{:.N}` is core's for `|v| < 1e12` and `N <= 3` (the hub writes
`{:.1}`; a debug assertion beyond).

After 0.7.1 the constrained images take the two cuts left out above.
`zrh-lite`, `zrh-lite-znp`, `zrh-zbbp`, `zrh-gw90`, `zrh-gw03`,
`zrh-s3-mg21`, `zrh-mp10` and every `tbr-hub` image (4 MB, 8 MB, `zrh-pr2`; they share
`firmware/hub/.cargo/config.toml`) are built without panic locations
(`-Zlocation-detail=none`, about 52 to 63 KB per image). The 4 MB images
are also built without ESP-IDF's error names
(`CONFIG_ESP_ERR_TO_NAME_LOOKUP=n`, about 7 KB; `zrh_espapp::errname`
shows a code without a name as hex). A crash report's panic then names no
file and line; its message, backtrace and the release's ELF still locate
it ([crash-reports.md](crash-reports.md)). On every pull request the CI
job `size-summary` (`tools/size-report.py --compare` of the jobs' size
records) shows each image's app bytes, slot headroom and the owners that
changed most against the base, in the job summary and in one pull request
comment.

Every image detects PSRAM at boot. An image built for PSRAM that finds
none does not start the application (hardware run on the N4R8 lab board
with a Quad image: ~35 KB of internal heap left, crash once clients
connected); the hub core keeps the Zigbee network and the web page,
`/api` (503 `psram_missing`) and the console name the image to flash. An
image built without PSRAM support runs it from internal RAM in the
experimental no-PSRAM profile (`docs/no-psram.md`; SMLIGHT SLZB-06,
`firmware/slzb06`, untested board profile). A subscription snapshot and
the device, entity and state lists are sent as fragments of one
WebSocket message, each made after the earlier ones are sent. Thread stacks and driver allocations always use internal
RAM.

For every candidate, record final app-image size, slot headroom, loaded
ELF sections, static IRAM/DRAM, task-stack reservations and runtime
heap/stack high-water separately. Keep identical paths, toolchains and
unrelated features when comparing sizes. Do not count debug ELF data or
NOLOAD flash address reservations as image bytes. The S3 images build
mbedTLS as a TLS client only, without Wi-Fi Enterprise (7 KB); the 4 MB
ones, which have no TLS, without the crypto only TLS uses
(`firmware/hub/sdkconfig.4mb`: P-384, SHA-384/512, AES-GCM, ARIA; about
9 KB). An image with TLS cannot leave that out: github.com's chain ends in
a P-384 root and is signed with SHA-384 (`crates/hub-update/certs`).

## 5. Delivery and qualification

1. Qualify the 4 MB variant on hardware (done on the N4R8 lab board with
   PSRAM: fragmented snapshots, five concurrent clients, heap stable;
   without PSRAM: the wrong-image mode; the Quad image on a 2 MB Quad-PSRAM
   S3 devkit without radio: upgrade in place, web and API under four
   parallel clients, heap stable). MQTT under load and Zigbee on a Quad
   board remain.
2. Extract the coordinator/storage boundary while keeping the existing
   ZRHP wire behavior, persistence and recovery unchanged; ZRHP adapter
   conformance tests. Design and PR sequence: `coordinator-boundary.md`.
3. Implement and host-test ASH/EZSP: core stage, read-only backup export,
   then the updater against explicitly supported firmware versions.
   Done: `crates/hub-ezsp`, in `zrh-donglem` since 0.3.0 (run on a lab
   Dongle Max) and in `zrh-gw03`; the Gecko updater in the gateway
   firmware.
4. ZNP/MT core may follow in parallel; its updater waits for the wiring.
   Done: `crates/hub-znp` (run on a CC2652P stick and, in `zrh-lite-znp`,
   on testers' HMG-01 Plus units); the TI ROM updater in the lite
   edition's firmware.
5. Supply the external-board wiring and integrate actual ESP image targets,
   one backend per image. Done for the boards of §2; the wiring of each is
   a board file of the registry (`boards/`, RFC 0001).
6. Qualify join/interview/reporting/commands, groups, reboot/resume,
   existing-network preservation, reconnect storms and update recovery
   (power loss in every phase) on each physical combination.
7. Publish only qualified combinations; untested board profiles ship as
   experimental assets, marked so in the release manifest
   (`hardware_tested: false`) and in the web flasher. MG24/ZRHP on the
   Dongle-M ran on the lab unit with zigbee-rs `ncp-v0.1.3`'s image (§2).

Feature reports and release manifests distinguish **planned**,
**host-tested**, **build-tested**, **hardware-tested**, and **released**.
A passed image-size check is not a hardware or Zigbee conformance claim.

## 6. Quick answers

- *Which image fits an unmodified Thread BR?* A retail board (8 MB flash):
  the 8 MB image for its PSRAM interface. An early sample with 4 MB flash:
  the `…-4mb` image (the safeboot layout since 0.5.0; `…-4mb-dev` before).
  `esptool chip-id` shows flash size and embedded PSRAM.
- *Does MG24 mean EZSP?* No: stock EmberZNet speaks EZSP, a future
  zigbee-rs NCP speaks ZRHP; the Gecko bootloader updates both.
- *Can a 4 MB image include MQTT and omit the console?* Yes: the standard
  4 MB image has MQTT (`mqtt-lite`) and no ZCL console.
- *What happens to an existing network at startup or update?* It is kept;
  an unknown network is reported, never cleared automatically, and an
  update first exports a backup.
- *What happens to an installed catalog bank when a 4 MB board updates?*
  Only a board left on the 0.4.x table has one; the 4 MB images after
  0.5.x ignore it. Switch to on demand (`catalog/mode/set` `on_demand`)
  before the update to keep the devices' definitions, or fetch their
  shards after it (`docs/safeboot.md`, migration).
- *What blocks the external TI/SL images?* Nothing in the backends: the
  gateway images exist (§2). Most of their boards are untested profiles;
  what blocks a support claim is hardware evidence
  ([compatibility.md](compatibility.md)).
- *What blocks Dongle-M with ZRHP?* Nothing on the hub side: `zrh-donglem`
  runs ZRHP on zigbee-rs's MG24 NCP image (§2, `docs/dongle-max.md`).
