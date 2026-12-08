# Matter bridge (development prototype)

The hub's Zigbee devices in Matter controllers (Home Assistant's Matter
integration, Apple Home, Google Home, …) as **bridged devices**: the hub
is a Matter node over its Wi-Fi with an Aggregator (endpoint 1) and one
bridged endpoint (Bridged Node + Bridged Device Basic Information) per
Zigbee device. No Thread: the board's only 802.15.4 radio, the H2, is the
Zigbee NCP.

**Status: prototype, development only.** It is in no release image. It
runs with the **test attestation** of rs-matter (vendor 0xFFF1, product
0x8001, the Matter SDK's development DAC): controllers say the device is
uncertified (Apple Home: "Add Anyway"; Home Assistant accepts it; Google
Home needs the test VID/PID in a Google Home Developer Console project).
A product needs its own vendor ID, a DAC chain from a PAA, a certification
declaration and CSA certification.

| | |
|---|---|
| Board | SONOFF ZBBridge-PR2 (ESP32-S3, 16 MB flash, 8 MB octal PSRAM) |
| Image | `tools/build-hub-firmware.sh --layout pr2-matter` → `target-pr2-matter/` (feature `matter-bridge`, `firmware/hub/sdkconfig.matter`) |
| Stack | [rs-matter](https://github.com/project-chip/rs-matter) 0.4.1 + rs-matter-stack 0.3.1 (Rust, Apache-2.0), Matter 1.6 data model revisions |
| Crate | `crates/hub-matter` (host-testable), firmware glue `firmware/hub/src/matter.rs` |
| Commissioning | on the network (mDNS `_matterc._udp`), setup code + QR; BLE not in the prototype (below) |
| API | `matter/status`, `matter/pairing`, `matter/commissioning/open`, `matter/reset`, `matter/config/set` ([device-support.md 14.13](device-support.md#1413-matter-bridge-development)) |
| Console | `matter` (state, manual code, QR payload), `matter open` |
| Web UI | Settings › Matter: state, controllers, pairing code, QR code, "Open pairing", "Reset Matter" |

## Why rs-matter

Three ways were weighed:

| | rs-matter (Rust) | esp-matter / connectedhomeip (C++) | Matterbridge-style host (Node.js) |
|---|---|---|---|
| Fits the firmware | same language, same esp-idf-svc 0.53 / ESP-IDF 5.5.1 / Xtensa Rust 1.90 (rs-matter 0.4.1: MSRV 1.87) | a second build system inside esp-idf-sys's CMake: connectedhomeip's GN/ninja and its Python (pigweed) environment, a multi-GB checkout; esp-matter 1.5/1.6 want ESP-IDF 5.5.5 (we pin 5.5.1), 1.6.1+ ESP-IDF 6.0 | not on the board at all (needs a host) |
| Bridge support | Aggregator, Bridged Node, BDBI generated from the IDL; the node's metadata is a trait (`Metadata::access`): endpoints can come and go at run time | mature: `endpoint::create`/`enable` dynamic endpoints, `examples/bridge_apps/zigbee_bridge` | mature |
| Size | measured below: **+730 KB** app, **+5 KB** static internal RAM, the stack's state on the PSRAM heap | esp-matter's light example alone: 1.48 MB flash, 195 KB static D/IRAM (ESP32-C3, their docs); SONOFF's stock PR2 image runs it | — |
| Certification | none yet (rs-matter's README: tested with Google, Apple, Alexa, Home Assistant, SmartThings, IKEA Dirigera; "work towards certification") | the reference SDK; products certify on it | none |
| Licence | Apache-2.0 (ours: MIT OR Apache-2.0: compatible) | Apache-2.0 | Apache-2.0 |
| API integration | Rust traits on the hub's in-process API session, as the MQTT bridge | C++ ⇄ Rust FFI, CHIP's own task and stack lock | the hub's WebSocket API over the LAN |

rs-matter's newest release, 0.5.1 (Matter 1.6, the crate split), needs
Rust 1.92 and its ESP-IDF glue (`rs-matter-espidf` 0.2) esp-idf-svc 0.54;
the hub's Xtensa toolchain is 1.90 and esp-idf-svc is pinned to 0.53.0.
The prototype therefore uses 0.4.1 (September 2026), the last line for
both; moving to 0.5 is a toolchain and esp-idf-svc upgrade of the whole
firmware (planned separately). esp-idf-matter 0.1.0 (rs-matter's ESP-IDF
glue for 0.4.1) is not used: the hub owns its Wi-Fi, so the bridge needs
only sockets, the netif's addresses and NVS, which `firmware/hub/src/matter.rs`
provides in ~350 lines.

## How it works

```text
 app thread (hub-app)            Matter thread (rs-matter, block_on)
 ──────────────────────          ─────────────────────────────────────────
 trusted API session ──frames──▶ Link (inbox) ──▶ Pump: Bridge::on_api
 (snapshot, device_*,            │                 ├─ endpoints (hub_matter::map)
  entity_*, entity_state)        │                 ├─ attribute changes → subscriptions
                                 │                 └─ endpoints come/go → node rebuilt
 entities/command ◀── requests ──┤ cluster handlers (OnOff, Level, Color, …)
 matter/* (RequestHook) ─────────┘ stack: UDP 5540, mDNS 5353 (IPv6 + IPv4)
```

- Like the MQTT bridge, the bridge is a client of the hub's own API
  (`App::connect_trusted`): it sees what the web UI and Home Assistant
  see; Matter commands become `entities/command` requests and go through
  the same checks. A full inbox (256 frames) drops the session and a new
  one's snapshot replaces the model.
- Each cluster has one handler serving every endpoint with that cluster;
  values come from the bridge's copy of the entities' states. One data
  version per cluster (it changes when any endpoint's value changes:
  still a valid data version).
- The node's metadata is rebuilt when devices come, go or change shape
  (a device's interview adds entities: the layout waits 2 s for them to
  settle). PartsList of endpoints 0 and 1 is reported, new endpoints are
  reported whole.

### Devices → endpoints

A device's functions share one bridged endpoint while their clusters
differ; a function whose clusters are taken already (a second relay, a
second temperature) goes on a child endpoint listed in the first
endpoint's PartsList (a composed bridged device: Home Assistant shows one
device). Only entities without a category are bridged (settings and
diagnostics stay in the hub), except the battery.

| Hub entity (`platform`, `device_class`) | Matter device type | Clusters |
|---|---|---|
| `light`, colour modes `onoff` | On/Off Light 0x0100 | On/Off (Lighting) |
| `light`, `brightness` | Dimmable Light 0x0101 | + Level Control (OnOff, Lighting) |
| `light`, `color_temp` | Color Temperature Light 0x010C | + Color Control (CT; physical range from `min/max_color_temp_kelvin`) |
| `light`, `xy`/`hs` | Extended Color Light 0x010D | + Color Control (XY, CT) |
| `switch` (none, `outlet`, `switch`) | On/Off Plug-in Unit 0x010A | On/Off |
| `sensor` `temperature` | Temperature Sensor 0x0302 | Temperature Measurement (°C/°F/K → 0.01 °C) |
| `sensor` `humidity` | Humidity Sensor 0x0307 | Relative Humidity Measurement (0.01 %) |
| `sensor` `illuminance` | Light Sensor 0x0106 | Illuminance Measurement (10000·log10(lx)+1) |
| `sensor` `pressure`, `atmospheric_pressure` | Pressure Sensor 0x0305 | Pressure Measurement (0.1 kPa) |
| `binary_sensor` `occupancy`, `motion`, `presence` | Occupancy Sensor 0x0107 | Occupancy Sensing (PIR) |
| `binary_sensor` `door`, `window`, `opening`, `garage_door` | Contact Sensor 0x0015 | Boolean State (`true` = closed) |
| `binary_sensor` `moisture` | Water Leak Detector 0x0043 | Boolean State (`true` = leak) |
| `sensor` `battery` (%) | — (on the device's first endpoint) | Power Source (Battery: BatPercentRemaining, BatChargeLevel) |
| not yet: `cover`, `climate`, `lock`, `fan`, power/energy sensors, `event` (buttons) | Window Covering, Thermostat, Door Lock, Fan, Electrical Sensor (Electrical Power/Energy Measurement), Generic Switch | |

Commands: On, Off, Toggle (and OffWithEffect, OnWithRecallGlobalScene,
OnWithTimedOff as On/Off), MoveToLevel[WithOnOff] (`turn_on` with
`brightness` = the level, `transition` = the transition time; without
OnOff a light that is off ignores it, as Matter says), Step and Move as a
MoveToLevel, MoveToColorTemperature / Step / Move (clamped to the
physical range), MoveToColor (xy), StepColor. Stop does nothing (the
device runs its own transition). The value a command sets is shown at
once and put back if the hub refuses the command; the device's report
corrects it. A device that is unavailable answers FAILURE.

Bridged Device Basic Information: `NodeLabel` the hub's name (read only:
names are the hub's), `VendorName`, `ProductName`, `SoftwareVersionString`,
`SerialNumber` (IEEE), `UniqueID` (the hub's device ID), `Reachable`
(the device's availability; the event `ReachableChanged` when it
changes).

### Endpoint IDs

A controller knows a bridged device by its endpoint, so the IDs are kept
in NVS (`matter/epmap`: `<device>#<index> <shape> <endpoint>` per line):
a device keeps its endpoints while their shape holds; a new shape (a
light that gained colour temperature) is a new endpoint; a removed
device's endpoints are never given to another (IDs only grow; after
0xFFFE they wrap to the first free one).

### State and reset

| NVS | Contents |
|---|---|
| `matter/code` | the setup passcode and discriminator (made once, random, kept across resets: the hub's "label") |
| `matter/epmap` | the endpoint map |
| `matter/enabled` | `0` when off (`matter/config/set`) |
| `matter_kv/k…` | the stack's blobs: fabrics, ACLs, basic information, event counter |

`matter/reset {confirm: true}` (web UI "Reset Matter…") resets the
Matter side only: the stack's factory reset (fabrics, ACLs: every
controller loses the hub), a new endpoint map, the commissioning window
open again. Zigbee, devices, names and the hub's settings stay.

### Commissioning

On the network: the hub advertises `_matterc._udp` (discriminator, vendor
and product) while its commissioning window is open: at start while no
controller has it, 15 min after `matter/commissioning/open` (console
`matter open`, web UI "Open pairing"; also how a second controller is
added without the first one's help). The QR payload's discovery bit is
"on IP network". Matter needs IPv6: the image enables lwIP's IPv6
(`firmware/hub/sdkconfig.matter`) and makes the station's link-local
address once it is up; SLAAC adds a routable one where the router
advertises a prefix.

The hub's own mDNS responder (`<host>.local`, `_http._tcp`) and
rs-matter's share UDP 5353: both sockets have `SO_REUSEADDR` and lwIP
(`LWIP_SO_REUSE_RXTOALL`) hands every multicast to both.

BLE commissioning is not in the prototype. The hub is on its Wi-Fi
already, so BLE would only carry PASE before the controller reaches it on
the network; it costs the BT controller and NimBLE (some 200 KB of flash
and 40–60 KB of internal RAM while it runs) and rs-matter-stack 0.3 ties
BLE to Wi-Fi provisioning (its `wireless` stack). Every controller tested
commissions such devices on the network (bridges on Ethernet do the
same). Follow-up if a controller insists on BLE: rs-matter's BTP with
NimBLE (esp-idf-matter's GATT peripheral) and a Wi-Fi network
commissioning cluster that reports the hub's network as connected.

## Resources (measured)

Built from the same commit, `--layout pr2` vs `--layout pr2-matter`
(`tools/make-app-image.sh`, `xtensa-esp32s3-elf-size -A`):

| | zrh-pr2 | with matter-bridge | Δ |
|---|---|---|---|
| App image | 3 268 720 B | 4 006 688 B | +737 968 B (+721 KiB) |
| of the 6 MiB app slot | 52.0 % | 63.7 % | 2.28 MB left |
| `.flash.text` | 2 707 916 | 3 349 636 | +641 720 |
| `.flash.rodata` | 480 056 | 573 800 | +93 744 |
| `.iram0.text` | 57 743 | 58 587 | +844 |
| `.dram0.data` + `.dram0.bss` | 55 300 | 60 124 | +4 824 |

Run time (heap): the stack (`MatterStack`: transport buffers, sessions,
fabrics, subscriptions, its 20 KiB bump arena) and the node's future are
allocated on the heap, which is PSRAM on this board
(`zrh_espapp::alloc`); the bridge's model is a few hundred bytes per
device. Internal RAM at run time: the Matter thread's stack (24 KiB, see
below), the async-io-mini reactor thread (3 KiB), lwIP's PCBs and
buffers for two more UDP sockets.

Stacks (`tools/stack-check.py`, the CI's gate): the Matter thread's worst
static path is 16 496 B (AddNOC: certificate chain check, RustCrypto ECDSA
verify 4.5 KB frame); commissioning from Home Assistant used 17.3 KB on
the board (calls through trait objects the checker cannot follow), so its
stack is 24 KiB; the main task stays at 6 480 B of 8 KiB. No compare-and-set instruction in Rust code (`tools/check-s32c1i.sh`).

Host tests: `cargo test -p hub-matter` (mapping, conversions, endpoint
map, the bridge and the node against the real device engine), and
`tools/matter-e2e/run.sh`: the data model behind rs-matter's own
Interaction Model engine (rs-matter's end-to-end harness, fetched at the
pinned tag): values, PartsLists, every attribute of every bridged cluster
read without an error, On/Off and MoveToLevelWithOnOff reaching the hub
as `entities/command`.

Crypto is RustCrypto (pure Rust: P-256 on the CPU, no hardware ECC);
mbedTLS from ESP-IDF (hardware AES/SHA/MPI) is a follow-up through
rs-matter's `Crypto` trait.

### On the board

The lab PR2 (hub mode, Zigbee network up, NCP 0.1.8), the image installed
with the PR2's updater (network, devices and token kept), against
`zrh-pr2` from the same base; the Zigbee test device a zigbee-rs router
on an xG24 Explorer Kit with a dimmable light and a synthetic
temperature/humidity sensor on one endpoint:

| | zrh-pr2 | matter-bridge, commissionable | commissioned (HA), 1 device |
|---|---|---|---|
| Internal RAM free | 120 251 B (min 104 395) | 84 400–88 900 B (min 67 600–79 800) | 83 900–88 100 B (min 60 900–68 700) |
| PSRAM used | 67.8 KB | 134 KB | 155–160 KB |
| CPU (`hub cpu 5000`, % of one core) | IDLE0 94 %, IDLE1 98 % | Matter thread 6–7 %, reactor 3–4 % | Matter thread 3–6 %, reactor 0–3 % |
| NCP echo (`hub echo 100`) | mean 19.4 ms, worst 29.6 ms | mean 19.8–19.9 ms, worst 28.8–32.1 ms | mean 19.3–20.6 ms, worst 28.9–44.8 ms |
| H2 UART RX FIFO overflows | 0 | 0–2 at boot | 4–7 per boot (at start-up and CASE), none while idle |

During PASE and attestation (3 s): the Matter thread at 54 % of a core
(SPAKE2+, ECDSA in software), NCP echo worst 40.5 ms (mean 20.4 ms),
internal RAM unchanged; the whole commissioning (CSR, AddNOC, CASE,
subscription) 14 s, the thread's stack at 17.3 KB used.

Idle CPU, found on the board: rs-matter 0.4 polls its whole future tree
on every wake, with 50 ms and 100 ms timers even when nothing happens
(0.5 waits for packets instead; it needs Rust 1.92), and one poll costs
about 2 ms here (code from flash, state in PSRAM). On async-io-mini each
poll also asked the reactor about every socket, a round trip to its
thread of 1.2 ms. The first build thus took 26–35 % of a core idle (Matter
thread 12–16 %, reactor 14–19 %). The firmware now (`firmware/hub/src/
matter.rs`) asks the reactor only when a socket would block (`Udp`), and
rounds the Matter thread's timer deadlines up to a 100 ms grid (its own
embassy-time driver; Matter's timers are 200 ms and longer): 45–50
polls/s → about 20, 10–11 % of one core idle. The rest follows the LAN's
mDNS traffic (rs-matter's responder reads every query on 5353).

Reboot: same setup code and discriminator, `_matterc._udp` advertised
again. `matter/reset` (twice in a row, with the window open): fabrics
removed, the window open again, `commissionable`.

With Home Assistant (2026.12, Matter Server 9.3, its "test-net DCL"
option on for the test attestation), commissioned on the network with the
setup code:

- the bridge, and the Zigbee device as a bridged device under it: light
  (on/off, brightness), temperature and humidity;
- On/Off and MoveToLevelWithOnOff from HA: the device's state back in HA
  0.25–0.8 s after the call, 2.6–3.3 s with a 1–2 s transition (the device
  steps the level);
- sensor changes (every 30 s) in HA within a second of the hub's;
- the device removed from the hub: its endpoint gone from HA at once;
  joined again: a new endpoint (3; IDs are not reused) in HA 11 s after it
  joined;
- the hub rebooted, and a new image installed through the updater:
  the fabric kept; HA noticed when its subscription timed out (1 min 45 s)
  and resubscribed over a new session, 1–2 min after the hub was back.

One defect of rs-matter 0.4 showed once, 5 min after the first
commissioning, and not again in the following hour: a report the
controller did not acknowledge made the hub expire its CASE session, then
refuse the controller's messages on it (`SessionNotFound`) and open a
second session itself; Home Assistant's controller kept the first one and
never recovered (re-commissioned to go on). rs-matter 0.5 keeps such a
session "defunct" and revives it on the controller's next message.


## Limitations, open questions

- Test attestation only; DCL test VID/PID (0xFFF1/0x8001). Home
  Assistant's Matter Server refuses test certificates unless its
  "test-net DCL" option is on ("This device uses a test/development
  certificate").
- rs-matter 0.4: its idle timers and the expired-session lock-out
  (above); 0.5 fixes both but needs Rust 1.92 (the Xtensa toolchain here
  is 1.90) and esp-idf-svc 0.54.
- The H2 UART loses a few bytes (RX FIFO overflows) around Matter's
  start-up and CASE (NVS writes are the suspect); ZRHP's retransmission
  covers them.
- Multi-device-type endpoints (temperature + humidity on one endpoint):
  Home Assistant shows them; whether Apple and Google show both is to be
  checked on hardware, else one child endpoint per sensor kind.
- No Actions cluster (rooms), no Identify, no Groups/Scenes on bridged
  endpoints, no Electrical Power/Energy yet.
- Commands answer SUCCESS once the hub took them; the device's ZCL status
  is not waited for.
- The bridge bridges every device; a selection (per device "in Matter")
  is a follow-up.
- `matter/config/set` applies at the next start.

## HIL plan

See the PR description (steps, expected logs, the Home Assistant
on-network commissioning call).
