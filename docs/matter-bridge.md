**English** | [Русский](matter-bridge.ru.md)

# Matter bridge (experimental)

The hub's Zigbee devices in Matter controllers (Home Assistant's Matter
integration, Apple Home, Google Home, …) as **bridged devices**: the hub
is a Matter node over its Wi-Fi with an Aggregator (endpoint 1) and one
bridged endpoint (Bridged Node + Bridged Device Basic Information) per
Zigbee device. No Thread: the board's only 802.15.4 radio, the H2, is the
Zigbee NCP.

**Status: experimental, opt-in.** Released as its own image,
**`zrh-pr2-matter`** (the SONOFF ZBBridge-PR2 only; [installing and
switching](#installing-zrh-pr2-matter)), next to `zrh-pr2`, which has no
Matter. It runs with the **test attestation** of rs-matter (vendor
0xFFF1, product 0x8001, the Matter SDK's development DAC): **not
certified, and no certification is planned**. Controllers say so: Home
Assistant needs its Matter Server's test-net DCL option, Apple Home warns
about an uncertified accessory, Google Home needs the test vendor and
product in a Google Home Developer Console project
([controllers](#controllers)). A certified product would need its own
vendor ID, a DAC chain from a PAA, a certification declaration and CSA
certification.

**On Linux** the bridge is in the daemon `zigbee-rs-hub` (static binaries,
container image, Home Assistant add-on), **on by default**, with every
backend (ZRHP, EZSP, ZNP): [On Linux](#on-linux) and
[linux.md](linux.md#matter-bridge).

| | |
|---|---|
| Board | SONOFF ZBBridge-PR2 (ESP32-S3, 16 MB flash, 8 MB octal PSRAM); the Linux daemon (x86_64, aarch64, armv6, armv7, mips, mipsel) |
| Image | `zrh-pr2-matter` (app version `zrh-pr2-matter-<version>`, release board id `sonoff-zbbridge-pr2-matter`): `tools/build-hub-firmware.sh --layout pr2-matter` → `target-pr2-matter/` (feature `matter-bridge`, `firmware/hub/sdkconfig.matter`) |
| Stack | [rs-matter](https://github.com/project-chip/rs-matter) 0.5.1 (its stack, rs-matter-stack 0.5.1, as `rs_matter::stack`) + rs-matter-espidf 0.2.0 (the NVS store) (Rust, Apache-2.0), Matter 1.6 data model revisions |
| Crate | `crates/hub-matter` (host-testable), firmware glue `firmware/hub/src/matter.rs`, Linux glue `firmware/linux/src/matter.rs` (feature `matter`) |
| Commissioning | on the network (mDNS `_matterc._udp`), setup code + QR; BLE not in the prototype (below) |
| API | `matter/status`, `matter/pairing`, `matter/commissioning/open`, `matter/reset`, `matter/config/set` ([device-support.md 14.13](device-support.md#1413-matter-bridge-development)) |
| Console | `matter` (state, manual code, QR payload), `matter open` |
| Web UI | Settings › Matter: state, controllers, pairing code, QR code, "Open pairing", "Turn off"/"Turn on" (the hub restarts), "Reset Matter" |

## Installing zrh-pr2-matter

Each hub release (`hub-v*`) carries, next to zrh-pr2's files,
`zrh-pr2-matter-<version>-app.bin` and `zrh-pr2-matter-<version>-full.bin`
(the same bootloader, partition table, otadata and updater as zrh-pr2's:
only the app differs) and their manifest entry
`sonoff-zbbridge-pr2-matter`, marked experimental (`"edition": "matter"`).

- **New install:** the web flasher's entry "SONOFF Zigbee Bridge Pro Gen2
  … with the Matter bridge (experimental: Matter, test certificates; HA
  needs test-net DCL)", as zrh-pr2's ([sonoff-zbbridge-pr2.md](sonoff-zbbridge-pr2.md):
  the backups first, then the full image with an erase).
- **From zrh-pr2:** upload `zrh-pr2-matter-<version>-app.bin` in the hub's
  web UI (Settings › Firmware: "Upload firmware file", Update; the updater installs it).
  Wi-Fi, the API token, the Zigbee network and the devices stay. Then
  Settings › Matter shows the setup code.
- **Back to zrh-pr2:** remove the hub from every Matter controller (or
  Settings › Matter › Reset Matter), then upload `zrh-pr2-<version>-app.bin`
  the same way. The bridge's NVS data (`matter/*`, `matter_stack`) stays
  unused; a later zrh-pr2-matter finds its setup code again.

**Either way, wait until the new image is the last good release**
before uploading anything else: Settings › Firmware shows it under "Last
good" (its version and board id, e.g. `0.6.0
(sonoff-zbbridge-pr2-matter)`; `firmware/status` `last_good`,
`last_good_board`) once it has confirmed itself, about a minute after it
started healthy (the "Rollback" row's trial gone). Until then the
updater's recovery (a failed trial, quick resets, crashes) puts the
previous channel's last good release back.

**Its own update channel.** The hub's update check (Settings ›
Firmware, `firmware/status`) and Home Assistant's update entity look up
the running image's board id (`firmware/status` `board`) in the release
manifest, and the updater installs the release of the board id it was
asked for or last ran (`sb/good`). zrh-pr2-matter reports
`sonoff-zbbridge-pr2-matter`, zrh-pr2 `sonoff-zbbridge-pr2`: a zrh-pr2 hub
is never offered zrh-pr2-matter, and zrh-pr2-matter is offered only newer
zrh-pr2-matter releases, never zrh-pr2. Switching is always the explicit
upload above (or a USB install); the PR2's updater takes either image
(`zrh-pr2-` images). Only the zrh-pr2-matter image carries the Matter
bridge: `tools/release-images.py` refuses a release whose other ELFs
contain it, or whose zrh-pr2-matter ELF lacks it.

## On Linux

The same bridge (`crates/hub-matter`) in the Linux daemon
([linux.md](linux.md#matter-bridge)), feature `matter` (in every release
binary, the MIPS ones too), started unless the configuration says
`matter = false`; `matter/config/set` and the web UI's "Turn off"/"Turn
on" switch it at the next start (the web UI restarts the daemon).

- **Network:** rs-matter's std support (`os`): the stack as a
  "pre-existing Ethernet" node on the host's interfaces (rs-matter's
  `UnixNetifs`, without loopback, Docker's bridges, veths, VPN tunnels
  and WAN-named interfaces, the default route's first, OpenWrt's
  `br-lan` there; or only `matter_interface`), UDP sockets on async-io
  whose multicast leaves through that interface (`IP_MULTICAST_IF`,
  `IPV6_MULTICAST_IF`):
  `[::]:matter_port` (5540) dual-stack for IPv6 and IPv4, and rs-matter's
  built-in mDNS responder on `[::]:5353` with `SO_REUSEADDR` (and
  `SO_REUSEPORT` on macOS), beside the host's Avahi, systemd-resolved or
  Home Assistant's zeroconf. The built-in responder, not Avahi over D-Bus:
  it needs nothing of the host (a static musl binary, a container with the
  host's network, OpenWrt without Avahi), and its records name the bridge
  (a host name made of the interface's MAC address), so they never
  conflict with the host's.
- **Containers:** the host's network (`docker run --network host`, the
  add-on's `host_network`): mDNS is multicast and does not cross Docker's
  bridge network.
- **State:** `<data dir>/matter/`: `code`, `epmap`, `enabled`, `serial`
  (the bridge's Basic Information serial number, random) and `kv/k_<key>`
  (the stack's blobs, as rs-matter's `DirKvBlobStore` lays them out),
  every file replaced atomically.
- **Logs:** rs-matter's progress (sessions, its arena) at `debug`; its
  warnings and errors always.
- **macOS** (a development build): mDNS over IPv6 only (no IPv4
  multicast from an IPv6 socket there), and the application firewall
  blocks unsigned binaries' incoming UDP: commissioning needs it allowed.

## Controllers

The bridge is commissioned on the network with the setup code (manual
code or QR code: Settings › Matter, console `matter`); the hub opens its
commissioning window at start while no controller has it, and for 15 min
after "Open pairing". Because of the test attestation:

- **Home Assistant** (Matter integration with the Matter Server app,
  called an add-on before Home Assistant 2026.2): first turn on its
  test-net DCL option: Settings › Apps › Matter Server › Configuration,
  option `enable_test_net_dcl` on, Save, then restart the app (not Home
  Assistant). Without it commissioning fails with "This device uses a
  test/development certificate". Then Settings › Devices & services › Add
  integration › Matter › "No, it's new" and the setup code (or the
  companion app's QR scan). A Matter Server run outside the app needs
  its own test-net DCL setting. This is the controller the bridge was
  tested with ([On the board](#on-the-board)).
- **Apple Home:** the QR code or setup code in the Home app; iOS warns
  "Uncertified Accessory" and continues with "Add Anyway". Not tried in
  this lab.
- **Google Home:** a project in the Google Home Developer Console
  (console.home.google.com) with a Matter integration for vendor 0xFFF1
  and product 0x8001, in the Google account the phone's Google Home app
  uses; without it Google Home refuses the test device. Not tried in this
  lab.

Several controllers can share the bridge (Matter multi-admin): "Open
pairing" in Settings › Matter, then commission from the next controller.

## Why rs-matter

Three ways were weighed:

| | rs-matter (Rust) | esp-matter / connectedhomeip (C++) | Matterbridge-style host (Node.js) |
|---|---|---|---|
| Fits the firmware | same language, same esp-idf-svc 0.54.2 / ESP-IDF 5.5.6 / Xtensa Rust 1.97 (rs-matter 0.5.1: MSRV 1.92) | a second build system inside esp-idf-sys's CMake: connectedhomeip's GN/ninja and its Python (pigweed) environment, a multi-GB checkout; esp-matter 1.5/1.6 want ESP-IDF 5.5.5+, 1.6.1+ ESP-IDF 6.0 | not on the board at all (needs a host) |
| Bridge support | Aggregator, Bridged Node, BDBI generated from the IDL; the node's metadata is a trait (`Metadata::access`): endpoints can come and go at run time | mature: `endpoint::create`/`enable` dynamic endpoints, `examples/bridge_apps/zigbee_bridge` | mature |
| Size | measured below: **+783 KiB** app (every device kind), **+5 KB** static internal RAM, the stack's state on the PSRAM heap | esp-matter's light example alone: 1.48 MB flash, 195 KB static D/IRAM (ESP32-C3, their docs); SONOFF's stock PR2 image runs it | — |
| Certification | none yet (rs-matter's README: tested with Google, Apple, Alexa, Home Assistant, SmartThings, IKEA Dirigera; "work towards certification") | the reference SDK; products certify on it | none |
| Licence | Apache-2.0 (ours: MIT OR Apache-2.0: compatible) | Apache-2.0 | Apache-2.0 |
| API integration | Rust traits on the hub's in-process API session, as the MQTT bridge | C++ ⇄ Rust FFI, CHIP's own task and stack lock | the hub's WebSocket API over the LAN |

The bridge runs rs-matter's newest release, 0.5.1 (Matter 1.6, the crate
split; Rust 1.92+, esp-idf-svc 0.54), since the hub's Xtensa Rust 1.97 and
esp-idf-svc 0.54.2; the prototype began on 0.4.1. Of rs-matter-espidf
0.2 (the ESP-IDF glue) the bridge uses the NVS store (and so
esp-idf-svc's embassy-time driver, which it asks for): the hub owns its
Wi-Fi, so the node runs as a "pre-existing Ethernet" one (`run_eth` with
`PreexistingEthernet`), and `firmware/hub/src/matter.rs` gives it the
station's netif and its own UDP sockets (`SO_REUSEADDR` beside the hub's
mDNS responder on 5353; rs-matter-espidf's do not set it).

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
| `cover` | Window Covering 0x0202 | Window Covering: Lift (+ PositionAwareLift with `current_position`), Tilt (+ PositionAwareTilt) as the entity can; 0 % = open in 0.01 % (HA's 100 = open) |
| `climate` | Thermostat 0x0301 | Thermostat: Heating, Cooling or both from `hvac_modes` (no Auto); LocalTemperature, the setpoints, SystemMode, ThermostatRunningState from `hvac_action` |
| `lock` | Door Lock 0x000A | Door Lock (no PIN, users or schedules; Lock/Unlock are timed commands) |
| `fan` | Fan 0x002B | Fan Control: Off/Low/Medium/High, PercentSetting (33/66/100) |
| `valve` | Water Valve 0x0042 | Valve Configuration and Control (+ Level with a position) |
| `sensor` `power`, `voltage`, `current`; `energy` (`total_increasing`) | Electrical Sensor 0x0510 | Electrical Power Measurement (AC), Electrical Energy Measurement (Imported, Cumulative), Power Topology (Node); on the endpoint of the control of their own Zigbee endpoint (a plug's meter with the plug) |
| `sensor` CO2, CO, NO2, O3, PM1, PM2.5, PM10, TVOC, formaldehyde, radon | Air Quality Sensor 0x002C | the gas's Concentration Measurement (Numeric Measurement, the hub's unit), Air Quality (from PM2.5, else CO2) |
| `binary_sensor` `smoke`, `carbon_monoxide` | Smoke CO Alarm 0x0076 | Smoke CO Alarm (Smoke Alarm, CO Alarm: one endpoint for both) |
| `event` `button`/`doorbell` (a remote's commands) | Generic Switch 0x000F, one per event type (8 at most), each on an endpoint of its own | Switch (Momentary, MomentarySwitchRelease): each hub event an InitialPress and a ShortRelease; each button named by its event type: a Descriptor TagList (Switches namespace: On, Off, Toggle, Up, Down, Next, Previous, else Custom, with the name as label) and a FixedLabel `ha_entitylabel`. Home Assistant appends that label to the names of the endpoint's entities ("Button (On)") when the bridged device's VendorID/ProductID are the test ones, which the bridge reports (a Zigbee device has no Matter vendor); hence a button never shares its endpoint (nor the battery) |

Commands: On, Off, Toggle (and OffWithEffect, OnWithRecallGlobalScene,
OnWithTimedOff as On/Off), MoveToLevel[WithOnOff] (`turn_on` with
`brightness` = the level, `transition` = the transition time; without
OnOff a light that is off ignores it, as Matter says), Step and Move as a
MoveToLevel, MoveToColorTemperature / Step / Move (clamped to the
physical range), MoveToColor (xy), StepColor. Stop does nothing (the
device runs its own transition). Covers: UpOrOpen, DownOrClose,
StopMotion, GoToLift/TiltPercentage (`open_cover`, `close_cover`,
`stop_cover`, `set_cover_position`, `set_cover_tilt_position`);
thermostats: SystemMode and setpoint writes, SetpointRaiseLower
(`set_hvac_mode`, `set_temperature`); locks: LockDoor, UnlockDoor; fans:
FanMode, PercentSetting writes (`turn_off`, `set_percentage`); valves:
Open, Close (`open_valve`, `close_valve`, `set_valve_position`). The value a command sets is shown at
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
| `matter_stack/<hex key>` | the stack's blobs (rs-matter-espidf's store): fabrics, ACLs, basic information, event counter. The rs-matter 0.4 bridge's (`matter_kv`, another format) are erased once: a bridge updated from it is commissioned again |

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

The hub's own mDNS responder (`<host>.local`, `_http._tcp`,
`_zigbee-rs-hub._tcp`) and
rs-matter's share UDP 5353: both sockets have `SO_REUSEADDR` and lwIP
(`LWIP_SO_REUSE_RXTOALL`) hands every multicast to both.

BLE commissioning is not in the prototype. The hub is on its Wi-Fi
already, so BLE would only carry PASE before the controller reaches it on
the network; it costs the BT controller and NimBLE (some 200 KB of flash
and 40–60 KB of internal RAM while it runs) and rs-matter's stack ties
BLE to Wi-Fi provisioning (its `wireless` stack). Every controller tested
commissions such devices on the network (bridges on Ethernet do the
same). Follow-up if a controller insists on BLE: rs-matter's BTP with
NimBLE (rs-matter-espidf's GATT peripheral) and a Wi-Fi network
commissioning cluster that reports the hub's network as connected.

## Resources (measured)

`--layout pr2` vs `--layout pr2-matter` from this branch (main with
Xtensa Rust 1.97, esp-idf-svc 0.54.2, ESP-IDF 5.5.6; `tools/make-app-image.sh`,
`xtensa-esp32s3-elf-size -A`); the bridge with every device kind of the
table above, on rs-matter 0.5.1:

| | zrh-pr2 | with matter-bridge | Δ |
|---|---|---|---|
| App image | 3 192 352 B | 3 945 664 B | +753 312 B (+736 KiB) |
| of the 6 MiB app slot | 50.7 % | 62.7 % | 2.35 MB left |
| `.flash.text` | 2 672 904 | 3 335 264 | +662 360 |
| `.flash.rodata` | 438 584 | 526 408 | +87 824 |
| `.iram0.text` | 57 843 | 58 275 | +432 |
| `.dram0.data` + `.dram0.bss` | 55 596 | 60 364 | +4 768 |

On rs-matter 0.4.1 the same bridge took 783 KiB; the first prototype
(lights, plugs, the sensors, batteries) 721 KiB, the rarer kinds' clusters
about 70 KB more.

Run time (heap): the stack (`MatterStack`: transport buffers, sessions,
fabrics, subscriptions, its 20 KiB bump arena) and the node's future are
allocated on the heap, which is PSRAM on this board
(`zrh_espapp::alloc`); the bridge's model is a few hundred bytes per
device. Internal RAM at run time: the Matter thread's stack (24 KiB, see
below), the async-io-mini reactor thread (3 KiB), lwIP's PCBs and
buffers for two more UDP sockets.

Stacks (`tools/check-hub-stacks.sh` with the Matter thread added, the
CI's gate): every recursion on the Matter thread has a stated depth
(`tools/stack-recursion.txt`: the hub API's JSON it parses, refused
unparsed past `MAX_FRAME_DEPTH`; rs-matter's event eviction; the
bridge's short lists use an insertion sort, not core's recursive sorts).
Its worst path, recursions included, is 21 024 B of the 24 KiB stack's
23 552 B budget; commissioning from Home Assistant used 17.4 KB on the
board. No compare-and-set instruction in Rust code
(`tools/check-s32c1i.sh`).

Host tests: `cargo test -p hub-matter` (mapping, conversions, endpoint
map, the bridge and the node against the real device engine), and
`tools/matter-e2e/run.sh`: the data model behind rs-matter's own
Interaction Model engine (rs-matter's end-to-end harness, fetched at the
pinned tag, v0.5.1): values, PartsLists, every attribute of every bridged
cluster read without an error, commands and writes reaching the hub as
`entities/command`, the buttons' TagList and FixedLabel.

Crypto is RustCrypto (pure Rust: P-256 on the CPU, no hardware ECC);
mbedTLS (rs-matter-espidf's default, hardware AES/SHA/MPI) is a
follow-up.

### On the board

The lab PR2 (hub mode, Zigbee network up, NCP 0.1.8 at 2 Mbaud with
RTS/CTS), the image installed with the PR2's updater (network, devices
and token kept); rs-matter 0.5.1; the Zigbee test device zigbee-rs's
device zoo on an xG24 Explorer Kit (below):

| | zrh-pr2 (no devices) | matter-bridge, commissionable | commissioned (HA), the zoo's sensors | commissioned, the zoo's five actuators |
|---|---|---|---|---|
| Internal RAM free | 116 100–120 100 B (min 71 200–79 400) | 82 600 B (min 61 300, on ESP-IDF 5.5.1) | 82 900 B (min 42 000) | 79 000–82 000 B (min 42 000) |
| PSRAM used | 67 KB | 141 KB | 179 KB | 191 KB |
| CPU (`hub cpu 5000`, % of one core) | — | Matter thread 0.4–0.9 % | Matter thread 0.4–0.9 % | Matter thread 0.4–0.9 % (the hub's app thread 5.9 %) |
| NCP echo (`hub echo 100`) | — | mean 12.9–13.8 ms, worst 23–26 ms | mean 13.1–13.3 ms, worst 24 ms | mean 13.2–13.4 ms, worst 23 ms |
| H2 UART RX FIFO overflows | 0 | 0 | 0 | 0 |

The bridge takes about 37 KB of internal RAM while it runs (its thread's
stack, the reactor's, lwIP's sockets); the minimum since boot is reached
in the first seconds after start-up, with or without it. ESP-IDF 5.5.6's
images have about 25 KB less at that minimum than 5.5.1's (zrh-pr2 min
103 800 B on 5.5.1).

Commissioning from Home Assistant took 13.6 s (the Matter thread at 26 %
of a core over those seconds, NCP echo worst 26 ms, internal RAM
unchanged).

Idle CPU: rs-matter 0.4 polled its whole future tree with 50 ms and
100 ms timers even when nothing happened, about 2 ms a poll here (code
from flash, state in PSRAM): the first build took 26–35 % of a core idle,
10–11 % once the firmware rounded its timers up to a 100 ms grid and
asked async-io-mini's reactor only when a socket would block. 0.5 waits
for packets: the grid is gone (esp-idf-svc's embassy-time driver), the
socket change stays, and the Matter thread idles at 0.4–0.9 % of a core,
the rest following the LAN's mDNS traffic (rs-matter's responder reads
every query on 5353).

Sessions: on rs-matter 0.4 a report the controller did not acknowledge
made the hub expire its CASE session, then refuse the controller's
messages on it (`SessionNotFound`); Home Assistant never recovered
(re-commissioned to go on). 0.5 keeps such a session "defunct" and
revives it on the controller's next message, which the soak saw happen
(`Peer did not acknowledge; marking the session as defunct`, `Heard from
the peer again; reviving the session` a second later): over 2 h
commissioned (53 min, then 75 min on a newer image; updates in between,
a device leaving and joining, the zoo's commands and reports), Home
Assistant had the node available at every minute's check.

With Home Assistant (2026.12, Matter Server 9.3 with its "test-net DCL"
option on for the test attestation), commissioned on the network with
the setup code:

- the bridge, and each Zigbee device as a bridged device under it;
- commands from HA: the device's state back in HA 0.3–0.8 s after the
  call (a covering's travel, the device's own, 3–11 s);
- the device's reports in HA within a second of the hub's;
- a device removed from the hub: its bridged node gone from HA at once;
  joined again: new endpoints (IDs are not reused) in HA within seconds;
- an update through the updater while commissioned: the fabric kept; HA
  resubscribed about a minute after the hub was back (on 0.4, after its
  subscription timed out, 1–2 min);
- a reboot: the same setup code and discriminator; `matter/reset`
  removes the fabrics and opens the window again (`commissionable`).

### The rarer kinds, with a device zoo

zigbee-rs's device zoo (`examples/efr32mg24-device-zoo`, `apps/device-zoo`:
simulated devices on one router's endpoints, standard ZCL clusters, a
console to drive them) on the xG24 Explorer Kit, one set at a time, joined
to the lab PR2 and seen through the bridge by Home Assistant
(commissioned on the network in 13.6–13.8 s), first on rs-matter 0.4.1,
again on 0.5.1 (the results below where they differ). The hub resolved
every device with its generic tier (no definition):

| Device (zoo endpoint) | Zigbee clusters | Hub entity | Matter device type | Home Assistant |
|---|---|---|---|---|
| Window covering (lift and tilt blind) | 0x0102 | `cover` (position, tilt) | Window Covering (Lift, Tilt, position aware) | `cover` blind: go to 50 %, close, open, stop mid-travel (held at 64 %), tilt 30 %: each position in HA as the motor moved (4–7 s for the travel) |
| Thermostat (heat and cool) | 0x0201 | `climate` (`off`/`heat`/`cool`, target, `hvac_action`) | Thermostat (Heating, Cooling) | `climate`: setpoint and mode changes back in 0.3 s; local temperature followed; `heating`/`idle` once the zoo reports ThermostatRunningState (zigbee-rs #69) |
| Door lock | 0x0101 | `lock` | Door Lock | lock/unlock 0.7–0.8 s (on 0.4 the first after commissioning took 7 s; on 0.5 0.8 s); a lock or unlock on the device in HA within 2 s |
| Fan | 0x0202 | `fan` (33/66/100 %) | Fan | `fan`: 33/66/100 % and off, 0.3 s; a mode set on the device in HA within 2 s |
| Metering plug | 0x0006, 0x0B04 (V/10, A/1000, W/10), 0x0702 | `switch` outlet, power, voltage, current, energy | On/Off Plug-in Unit + Electrical Sensor | on/off 0.3 s; 101 W, 230.2 V, 0.438 A, 0.016 kWh as the hub |
| Smoke alarm, CO alarm (two IAS zones) | 0x0500 (0x0028, 0x002B) | `binary_sensor` smoke, carbon_monoxide | Smoke CO Alarm (both on one endpoint) | `binary_sensor` smoke and CO: on and off within about 1 s of the zone's notification; both zones enrolled (ZoneState 1) at join and rejoin with zigbee-rs #69's fix |
| Air quality | 0x040D, 0x042A, 0x042D, 0x042E, 0x042B | sensors CO2, PM2.5, PM10, VOC, formaldehyde | Air Quality Sensor | CO2, PM2.5, PM10, VOC (ppb), an air quality level; formaldehyde has no HA entity |
| Remote | On/Off, Level Control (client) | `event` `action` (9 event types) | 8 Generic Switch endpoints, each its own | each press (toggle, on, off, step up/down) an `event` on its button within about 1 s; the buttons named "Button (On)", "Button (Off)", "Button (Step up)", … |

Also seen:

- with the zoo's five actuators commissioned, idle: the Matter thread at
  5.4–6.3 % of a core on 0.4, 0.4–0.9 % on 0.5 (the table above);
- a device removed from the hub: its bridged node gone from HA at once;
  `matter/reset {confirm: true}` while commissioned (a fabric HA had
  dropped earlier): fabrics 1 → 0, the window open, the Zigbee side
  untouched; removing the node from HA removed the hub's fabric (fabrics
  0, `commissionable`);
- a hub reboot and an update while commissioned: HA resubscribed 1–2 min
  later.

Found and fixed on the way: a meter went to the first bridged endpoint
instead of its plug's (now with the control of its own Zigbee endpoint);
the generic tier showed TVOC and formaldehyde as 0 ppm (now ppb); an IAS
zone without a definition lost its entities at every hub restart (device
records now keep its ZoneType); the zoo's thermostat lacked
ThermostatRunningState (zigbee-rs #69); every lock command failed after
30 s although the lock obeyed (the hub waited for a Default Response; a
lock answers with Lock/Unlock Door Response: those now end the command,
0.3 s); the zoo's IAS zones did not enrol (zigbee-rs #69: a router's
parent of unknown IEEE address).

## Limitations, open questions

- Test attestation only, no certification planned; DCL test VID/PID
  (0xFFF1/0x8001). Home Assistant's Matter Server refuses test
  certificates unless its "test-net DCL" option is on ("This device uses
  a test/development certificate"); see [Controllers](#controllers).
- The H2 UART lost a few bytes (RX FIFO overflows) around Matter's
  start-up and CASE at 460 800 baud without flow control; none with the
  PR2's RTS/CTS at 2 Mbaud.
- Multi-device-type endpoints (temperature + humidity on one endpoint):
  Home Assistant shows them; whether Apple and Google show both is to be
  checked on hardware, else one child endpoint per sensor kind.
- No Actions cluster (rooms), no Identify, no Groups/Scenes on bridged
  endpoints.
- The hub's climate has one target, the heating setpoint (the cooling
  one for a cooling-only thermostat): in cool mode a Matter cooling
  setpoint write sets the device's heating setpoint. A mode-aware target
  (the cooling setpoint in cool mode) is a generic-tier change (HA
  integration, MQTT, web UI) to make first. No Auto mode (rs-matter's
  Thermostat has the feature; the hub's single setpoint has no deadband).
- Door locks without PIN codes, users, schedules or lock events (Matter's
  DoorLockAlarm/LockOperation); fans without Auto or MultiSpeed; Generic
  Switch endpoints at most 8 per device (a remote's ninth event type,
  `brightness_move_to_level` here, is dropped). Home Assistant names
  them only because the bridged devices report the test vendor and
  product (a certified bridge's own IDs would need an entry in its
  labelling list, or Home Assistant naming Generic Switches by their
  TagList).
- Formaldehyde has a cluster but no Home Assistant entity (HA's Matter
  integration does not show it).
- A window covering is never "opening"/"closing" in Matter: ZCL has no
  motion state; positions are reported as the device moves.
- A layout that changes while the bridge is down (an update that changes
  the mapping, a device whose entities changed shape across a restart)
  gives the affected endpoints new IDs; Home Assistant's matter.js server
  then kept the vanished endpoint as a stale copy (re-interview did not
  drop it; commands to it answer UNSUPPORTED_ENDPOINT) until the device's
  endpoints changed again while connected.
- Commands answer SUCCESS once the hub took them; the device's ZCL status
  is not waited for.
- The bridge bridges every device; a selection (per device "in Matter")
  is a follow-up.
- `matter/config/set` applies at the next start (the web UI restarts the
  hub).

## HIL plan

See the description of the prototype's pull request, #204 (steps,
expected logs, the Home Assistant on-network commissioning call).
