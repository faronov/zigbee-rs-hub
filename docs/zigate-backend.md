**English** | [Русский](zigate-backend.ru.md)

# ZiGate coordinator backend

`hub_zigate::coord` (crate `hub-zigate`, feature `coord`) is the hub's
coordinator backend for a ZiGate: an NXP JN5169 running the **Hub NCP ABI
image** (`HUB_NCP=1`) of
[faronov/zigate-jn5169-firmware](https://github.com/faronov/zigate-jn5169-firmware).
It is `hub-coord`'s `Coordinator` and `NetworkAdmin` over the ZiGate serial
protocol, and it follows the ZNP backend (`docs/znp-backend.md`): the radio
keeps the network in its own persistent memory (`NcpNv`), and the hub
compares what the radio reports with its ownership tag. The radio's side
is described in the firmware's `docs/HUB_NCP_ABI.md` (the commands) and
`docs/HUB_COORDINATOR_AUDIT.md` (what the hub needs and what the firmware
provides).

**Status: partly hardware-tested.** The backend passes the
coordinator contract suite (`hub_coord::testkit`, all eleven scenarios)
against the simulated Hub NCP image of `hub_zigate::sim`, its own tests
(session, stock firmware refusal, addressing, events, control requests,
forming, network reset, energy scan, tables, ZDO, backup export, noise on
the line), a remote radio over a loopback TCP bridge, and the Linux
daemon end to end over TCP. One JN5169 has run it: the
[hardware run](#hardware-run) lists what ran, what it found and what is
still open. **Linux only** (`firmware/linux`, cargo feature `zigate`,
on by default there); no ESP image carries it.

Contents: [Targets](#targets) · [Firmware](#firmware) ·
[Configuration](#configuration) · [Session](#session) ·
[Requests](#requests) · [Administration](#administration) ·
[Capabilities](#capabilities) · [Limitations](#limitations) ·
[Hardware run](#hardware-run) · [HIL checklist](#hil-checklist)

## Targets

Any JN5169 board that runs the Hub NCP ABI image: a ZiGate v1 (USB-TTL),
a PiZiGate on a Raspberry Pi's UART, or a ZiGate behind a serial-over-TCP
bridge (ZiGate Ethernet, `ser2net`). The image has RF module variants
(the firmware's `docs/RF_MODULE_VARIANTS.md`): `LEGACY` (stock behaviour)
or the module's own variant (NXP JN5169-001 modules, Ebyte E75, Aqara
ZHWG11LM), which caps the TX power per module and channel. A module without
PA/LNA in the EU fits `JN5169_M00_ETSI` (+8 dBm). The variant is reported
in `network/info` `ncp.board` (`JN5169 (<variant>)`). The JN5169 gateways
on OpenLumi (Xiaomi DGNWG05LM, Aqara ZHWG11LM): the
[test kit](zigate-gateways.md) (with a backup first), or
[flashed without a backup](zigate-gateways-flash.md) on an expendable network.

## Firmware

The backend needs the **Hub NCP ABI image**; the stock ZiGate firmware is
refused (below). Build it in the firmware repository with **your board's
RF module named**; there is no safe default:

```sh
HUB_NCP=1 RF_MODULE=<your module> sh scripts/build.sh all
```

`RF_MODULE` caps the TX power per module and channel (the firmware's
`docs/RF_MODULE_VARIANTS.md`): `JN5169_M00_ETSI` for a module without
PA/LNA in the EU, the module maker's variant for others (a board with a
SKY66112 front end, such as the ZHWG11LM, needs `ZHWG11LM_SKY66112`).
Without it the build is `LEGACY`: the PHY's maximum on every channel
with no limit set, which is out of the limits of modules with a power
amplifier. `HUB_NCP=1` also turns on the trusted-serial key export the
hub's backups need. The gateways' images are board-specific and come with
their own guides ([test kit](zigate-gateways.md),
[no-backup flash](zigate-gateways-flash.md)).

Flash the BIN with a JN5169 ROM-bootloader flasher (for example
zigpy-zigate's flasher or NXP's JN51xx Production Flash Programmer), with
the board in its flash mode (the ZiGate's switch or button, the
PiZiGate's GPIO):

1. read and keep the whole flash **and the EEPROM** first: it is the only
   way back to the previous firmware and its network. Some modules'
   JN5169 is read-protected (CRP): the read is refused, and only a
   whole-flash erase lets the new image in. Without a checked backup, use
   the module only for an expendable network;
2. **erase the EEPROM (the persistent data) unless it holds a network of
   this same Hub NCP image**: another firmware's stack records must not be
   booted by this image (the firmware's `docs/HUB_NCP_ABI.md`, persisted
   state); the image itself only refuses its own application record when
   it is another firmware's. After the erase the radio is factory new;
3. write the Hub NCP image, then reset the board into its run mode;
4. check it: `zigbee-rs-hub --radio /dev/ttyUSB0 --backend zigate --probe
   --probe-rf-module <your module>` prints the firmware version, `hub_abi`
   `1.0`, the RF module and the IEEE address, and exits 0 only for the
   Hub NCP image of that variant; a stock image (it refuses `HUB_INFO`)
   is reported as such, an unanswered `HUB_INFO` as unknown.

A network this image formed (or restored) stays in the JN5169's
persistent memory, and the hub reports it as the radio's network. A hub
whose records carry no network yet (a new data directory) takes it as its
own; a hub whose records are another network's keeps them closed until
the operator adopts the radio's network or resets it (`docs/linux.md`,
Radios). A whole-flash erase also erases the flash TCLK keys: devices that
joined with their own link keys may have to be paired again.

## Configuration

The ZiGate is never asked by `auto`: its stock firmware erases its network
on `0x0012` without a confirmation, so the hub sends it nothing but
ZiGate frames, and only when told to.

```toml
radio = "/dev/serial/by-id/usb-…-if00-port0"   # or tcp://HOST:PORT
backend = "zigate"
baud = 115200
flow = "none"
```

- `baud`: the image's (115200 unless it was built with another `BAUD`).
- `flow`: `none`; RTS/CTS of the ZiGate v1 is not verified.
- `reset`: `none` only: the backend resets the radio with `0x0011`; DTR and
  RTS stay as they are.
- Over TCP the bridge's rate applies; after each new connection the backend
  checks the radio's boot nonce and IEEE address (a restart while the
  link was down is a new session).
- `--radio sim --backend zigate` runs the simulated image with a network.

## Session

1. `HUB_INFO` (`0x0D30`): ABI 1.x with ZCL/ZDO passthrough, APS send,
   broadcast classes and table pages. A radio that does not answer is
   reset (`0x0011`) once until a session comes up; after that, resets are
   the NCP health watchdog's, within its budget. A stock image answers `UNHANDLED`: its version
   (`0x0010`) is logged and the session is **incompatible**
   (`hub/system` `radio.zigate.incompatible` says why). The `features`
   value in the NCP's firmware text (`--probe`: `feature set`) is
   `DIAG_FW_BUILD_ID`: it names the image's feature set, not its build;
   two builds of one feature set report the same value (the module's image
   before the reviewed one and the reviewed `bef68eae…` both report
   `013CC53E`). Neither the hub nor a tester
   can tell the images apart by it: the image file's SHA-256 does.
2. `HUB_SET_MODE` (`0x0D31`): ZCL and ZDO passthrough on. The firmware then
   answers no ZCL itself (no Default Responses, no OTA server, no
   deduplication of raw frames) and passes ZDO frames to the hub. Every
   reset clears the modes; every session sets them again. When the hub
   stops (SIGTERM included) or lets the radio go, it turns them off
   (`HUB_SET_MODE` 0, waiting at most 0.5 s), so that another ZiGate host
   started next (zigpy-zigate, ZHA's, does not reset the radio) gets the
   stock interface; an image with capability bit 13 also turns them off
   at a stock host's first command (`mode::STOCK_HOST_ONLY`, which the hub
   never sends).
3. `HUB_NET_STATE` (`0x0D33`): the stored network (waited for while it
   starts), its PAN ID, extended PAN ID, channel, key sequence and live
   NWK frame counter. An image with capability bit 12 reports a network it
   resumed at boot as up; one it reports stored but not up is waited for
   and stays down. On an older image such a network is confirmed with
   `0x0024`: a running coordinator answers `0x8024` status 4 (already on
   a network) and changes nothing. The stored network is the hub's to
   observe only for a coordinator at address 0 with the radio's own IEEE
   and a valid PAN ID, extended PAN ID and channel; anything else, and
   node state 3 (bit 11: another firmware's or a corrupt persisted
   state), is a `mismatch` without a network: not formed over, not backed
   up, until `network/reset` erases it.
4. With a network: the key export (`0x0D20`–`0x0D22`, the 30-second
   unlock) reads the network key once, for the ownership's key ID.
5. `Ownership`, `Up`, the network up; then the events that came meanwhile.

A restart (`0x8006`/`0x8007`, or `0x8D3F` with a new boot nonce) or a
serial failure ends the session: `Down`, every request on the radio ends
`Unknown`, and a new session starts. A restart whose frames were lost (a
USB adapter unplugged and plugged in again power-cycles the radio) leaves
passthrough off. The session checks the radio's boot nonce, IEEE and modes
after the serial port or the TCP link opens again, and sends nothing, nor
runs an admin job, until they match: no answer in three tries a second
apart, or another answer, starts a new session. It checks at once when a
stock data
indication (`0x8002`) comes, and in the keepalive: the NCP health watchdog
(`hub_coord::watchdog`) sends `HUB_NET_STATE` and resets a radio that stops
answering with `0x0011`.

## Requests

| Request | ZiGate |
|---|---|
| APS unicast (NWK or IEEE), group, broadcast (`0xFFFF`, `0xFFFD`, `0xFFFC`), ZDO (source endpoint 0) | `HUB_APS_SEND` (`0x0D32`), NWK security; an IEEE destination the hub knows the address of is sent to the address |
| group membership | `0x0D12` (the local APS group table) |
| permit join | `0x0049` (`0xFFFC` or one router); the hub counts the time |
| device removal | `HUB_LINK_KEY` remove (`0x0D36`); the engine sends Mgmt_Leave_req |
| device inventory | `HUB_TABLE_PAGE` address map and MAC table, the neighbour pages (`0x0D14`) |
| manufacturer code | `0x0D16` |
| Green Power | refused: the firmware's own GP proxy stays |

The APS counter of `0x8D32` correlates the outcome: an acknowledged unicast
ends on `0x8011` (status 0 `Delivered`) or `0x8702`; anything else on
`0x8012` (`Sent`) or `0x8702`; after 60 s (or the request's deadline)
`Unknown(Timeout)`. A `0x8702` with `0xD4` (the frame buffered for a route
discovery: a device that left or moved) is not an outcome; the outcome
follows. At most three requests wait for their outcome (ZPS: three
acknowledged APSDE requests at once); more wait in order. A request ZPS
refuses for want of a resource (`0x9999` extended status `0x80`-`0x8B`,
then `0xA3` or `0xC2`) or `NO_BUFFER` is sent again after 100 ms, doubling
up to 1 s, before any other, until its timeout; then it ends
`Refused(Busy)`. Requests still queued for a device that comes back with a
new short address go to the new one. Other broadcast addresses are
refused. ZLL frames go out with the Home
Automation profile of the firmware's endpoint 1.

Events: `0x8D35` (passthrough) → APS indications (LQI from the frame's
trailer, RSSI unknown); `0x004D` → a device joined (association, or a
rejoin by its flag); Device_annce reaches the engine as a ZDO indication;
`0x8048` → a device left.

## Administration

- **Form**: `0x0021` channel mask, `0x0020` extended PAN ID, `0x0024`, then
  `0x8024`. The ZiGate picks the PAN ID and the network key: a request that
  names either is refused; `network/reset` refuses a `pan_id` before it
  erases anything, and the web UI hides the field (`network/info`
  `form_pan_id` false).
- **Network reset**: `0x0012` erases the radio's persistent data; it
  restarts without a network (no NWK leave is announced).
- **Energy scan**: `0x004A` (Mgmt_NWK_Update_req to the coordinator itself,
  duration 0–5) and its Mgmt_NWK_Update_notify.
- **Tables**: the neighbour (`0x0D14`) and route (`0x0D15`) pages; children
  are the end devices among the neighbours.
- **ZDO requests** (network map, interview): `HUB_APS_SEND` from endpoint 0
  and the response through ZDO passthrough.
- **Diagnostics**: `HUB_NET_STATE` (state, permit join, the live NWK
  counter, table use, APDU use) and the host link's counters.
- **Backup export**: the network, the network key with the live NWK frame
  counter, the TC link key with its APS counter, devices from the address
  map, the MAC table and the neighbours (children marked), and the unique
  link keys of the flash TCLK area (`0x0D34` table 2, `0x0D23`). A keyed
  export fails when a listed slot's key is not exported (still locked,
  missing on an image with bit 12) or is another device's or slot's: a
  backup without a device's key is no basis for a reset. Images before bit
  12 list slots a flash erase emptied; those are skipped with a warning.

## Capabilities

`backend` `zigate`, `ownership` `NcpNv`, `max_in_flight` 3, `max_asdu` from
`HUB_INFO` (the stack's unfragmented payload, at most the APDU),
`fragmentation` off, `group_membership`, table sizes from `HUB_INFO`,
`gp.proxy`, `radio.energy_scan`, `backup.export` and `export_keys`,
`diagnostics`, `manufacturer_code`.

## Limitations

- **Partly hardware-tested**: one JN5169 module, one host, three routers
  ([hardware run](#hardware-run)); the rest ran against the simulator.
- **Stock firmware** (3.1e, 3.21 and the default image of this firmware) is
  refused, not run in a degraded mode: it answers ZCL itself (Default
  Responses, the OTA server), deduplicates raw frames by sequence number and
  source (losing frames) and correlates no APS outcome to a request.
- **Not in `auto`**, and `--probe` asks a ZiGate only with `--backend
  zigate`.
- **No restore** (the image's restore is experimental and unqualified), no
  install codes, no channel change, no TX power setting, no NCP firmware
  update, no active scan, no Wi-Fi coexistence.
- **No RSSI, no last hop, no Route Records, no child poll events**: v2395's
  indication has none; the passive map shows a device's LQI only.
- **Fixed endpoints**: 1 (Home Automation) for the hub, 242 for the
  firmware's GP proxy; other hub endpoints are refused by the radio.
- **APS fragmentation** is not used; payloads above `max_asdu` are refused
  when submitted.
- **Flash TCLK keys** are exported without frame counters (v2395 has none
  for them).
- `network/info` `ncp.backend` is absent (API 1 names `zrhp`, `ezsp`,
  `znp`); `hub/system` `radio.backend` is `zigate`.
- **Linux builds with default features** only: not in the MIPS builds
  (`--no-default-features`) nor in any ESP image.

## Hardware run

The first run: a JN5169 module without PA/LNA (from a Xiaomi plug) on a
CH340 USB-UART at 115200 Bd, the daemon (a debug build) on macOS, the Hub
NCP image `LEGACY` of the firmware's `hub-ncp-abi` branch, and three
Zigbee 3.0 mains routers.

| Step | Result |
|---|---|
| Flashing | The module's JN5169 is read-protected: no flash backup, a whole-flash erase, then the image. Before, the module ran its owner's custom ZiGate build (version 3.23, but not the stock image: it answered `0x0D0F` with status 1, not 2 "unhandled"); the EEPROM kept that build's network. |
| Session | Up in under a second (after the fixes below): `HUB_INFO`, passthrough on, the network, the network key. |
| Ownership | A new data directory took the radio's network as its own. |
| Backup with keys | Completes: the network key with the live NWK counter, the TC link key. |
| Permit join, joins | Device_annce (`0x004D`), leave (`0x8048`) and rejoin events; three routers joined. |
| Interview | Complete in about 2 s through ZDO passthrough and ZCL (node and simple descriptors, Basic). |
| Requests | ZDO and ZCL through `HUB_APS_SEND` acknowledged; to a switched-off device `NotDelivered` (APS no ack); a device's OTA query answered by the hub. |
| RESET button | The restart frames seen, a new session in about a second, passthrough on again. |
| USB adapter unplugged and plugged in | The port opened again in 1.8 s, but the radio had restarted unseen: passthrough stayed off until the keepalive found it five minutes later, and joins meanwhile were left with partial interviews. Fixed (below); with the fix, two more unplugs: a new session 0.15–0.35 s after the port opened again. |

Found and fixed (the firmware's fixes in
[zigate-jn5169-firmware PR 2](https://github.com/faronov/zigate-jn5169-firmware/pull/2);
the hub keeps its workarounds for the earlier image):

- The image reported a network it resumes at boot as stored, not up: BDB
  reports `BDB_EVENT_INIT_SUCCESS` and ZPS no `ZPS_EVENT_NWK_STARTED`. The
  session waited 30 s for it; now `0x0024` confirms it at once (Session).
- The key export's 30-second unlock window read the JN5169 tick timer,
  which the image runs with a 1 ms period: about half of the unlocks and
  unlocked reads were refused as locked. The hub tries up to 32 times.
- After the whole-flash erase the image listed five flash TCLK slots of a
  stale IEEE without keys. On such an image the backup notes each and
  completes; on an image that lists only readable slots, a slot without
  its key fails the keyed backup.
- The unseen restart: the session now checks the radio after the serial
  port opens again and when a stock data indication comes (Session); the
  stock indication itself is delivered (the interviews of three devices
  stalled on Node_Desc_rsp and Active_EP_rsp that came as `0x8002`).
- Around re-pairings: a unicast to the old address came back `0x8702`
  `0xD4` (buffered for a route discovery), taken as its failure while the
  radio still held it; with several requests out the radio refused more
  (`0x9999` `0x83`/`0x85`, no free APS ACK handle or MCPS request), and an
  interview needed two rounds. `0xD4` is no outcome now, such refusals are
  sent again (Requests), and queued requests follow the new address.

Two sleepy remotes, re-paired, were interviewed in the 30 s after their
join; requests queued for them went out at their next frame, and their
button events (on, off, brightness) came through. Hub-side toggles of
the plug: 4 of 4, 62–83 ms. An `M00_ETSI` build with the firmware's three
fixes then ran on the module (a second blind whole-flash program, the
EEPROM kept): the session was up 0.12 s after the start with the network
up, the key export unlocked on the first try, no stale slot was listed,
and the backup was complete with no link keys (the flash TCLK sector was
erased with the flash). The plug and both remotes went on working without
being paired again: devices that use the network key alone survive a
whole-flash erase that keeps the EEPROM. The gateways guide still erases
the EEPROM and promises nothing. A night soak on that build: 674 of 674
toggles answered. Then the reviewed `M00_ETSI` image (`bef68eae…`, the
persisted-state check and bit 12) was flashed on the module, the EEPROM
kept: capabilities `0x1BFF`, the session ready with the network up and
owned, the three devices kept, the NWK frame counter going on from
1,488,456 to 1,494,025, the key export complete, no `0x0024` probe and
no warning, plug toggles in 63–83 ms, the remotes' buttons, arrows and
holds arriving. Its soak, 9.5 h with the three devices (a fourth one
paired after 6.7 h): one session throughout, the network up, 569 of 569
toggles answered (median 83 ms, 95 % under 90 ms, the slowest 1.7 s).
Still open: group commands and broadcasts with a sniffer, the energy
scan, the network map, a TCP bridge, the stock firmware's refusal (the
module never ran a stock image), and the network reset, formation and
restore on the radio (the simulator only).

## HIL checklist

On a ZiGate v1 (or a PiZiGate) with the Hub NCP image, a sniffer on the
channel, and a Zigbee 3.0 router and end device:

1. `--probe --backend zigate`: version, `hub_abi` 1.0, RF module, IEEE; the
   stock image is named stock.
2. Start on a factory-new radio: session up, ownership `no_network`; form
   from the web UI: the channel asked, the extended PAN ID kept.
3. Pair a router and a sleepy end device: joins, the interview (node,
   simple descriptors), reports; the sniffer shows no Default Response or
   attribute answer from the coordinator that the hub did not send.
4. Commands: an acknowledged toggle `Delivered`; to a powered-off device
   `NotDelivered` or `Unknown(Timeout)`; a group command and a `0xFFFC`
   broadcast `Sent` (the sniffer shows the broadcast address).
5. Permit join through a router; Device_annce of a device behind it.
6. Unplug and plug the ZiGate: `Down`, the serial port opened again, a new
   session, the network up, passthrough on again.
7. Energy scan, network map, diagnostics (APDU use back to 0 at rest).
8. Backup with keys: the export completes; restore is not offered.
9. A night of traffic: no `0x8000` BUSY storms, no session restarts, the
   watchdog's counters at 0.
10. Over TCP (a ZiGate Ethernet or `ser2net`): a bridge outage without a
    restart keeps the session; with a restart starts a new one.
11. The stock firmware: refused with its version in `hub/system`.
