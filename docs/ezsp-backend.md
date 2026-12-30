**English** | [Русский](ezsp-backend.ru.md)

# EZSP coordinator backend

`hub_ezsp::coord` (feature `coord`, on by default) is the hub's coordinator
backend for Silicon Labs EmberZNet NCPs: `hub-coord`'s `Coordinator` and
`NetworkAdmin` over the ASH + EZSP host of `hub-ezsp`. Design:
`docs/coordinator-boundary.md` §2, §3, §5.

**Status: host-tested** against the simulated NCP of `hub_ezsp::sim`, and
**running on our SONOFF Dongle Max** (EmberZNet 7.4.5 and 9.1.0) and on users'
ZB-GW03 and Egony S3-MG21 gateways ("On the
Dongle Max" below). The hub app runs on it (hub-app feature `ezsp`,
`Backend::ezsp`, PR H1; "In the hub app" below), on the desktop with
`hubctl --backend ezsp --sim`, and in the SONOFF Dongle Max image
`zrh-donglem` (PR H2, `docs/dongle-max.md`). Backup and restore ("Backup
and restore"): a backup export and a restore onto the same network ran on
the lab Dongle Max, and so did the restore of a zigbee-rs radio's backup and
imports of its own and of another network. EZSP 8–12
(EmberZNet 6.7–7.3) are supported from the SDK sources and the simulator;
EZSP 9 is verified on hardware as well: a Home Assistant ZBT-1 on
EmberZNet 7.1.1, on macOS and on the ESP32-S31's USB host, ran the stored
network's hold, backup and restore, scans, a sleepy end device's join and
its polls ("Stored networks", "Sleepy devices", "Versions"); so is EZSP 19:
SONOFF's EmberZNet 9.1.0 on the Dongle Max ("Versions"). The ZB-GW03 image
(`zrh-gw03`) runs this backend alone.

Contents: [Target](#target) · [Versions](#versions) ·
[Threading](#threading) · [Session start](#session-start) ·
[Configuration values](#configuration-values) · [Policies](#policies) ·
[Security when forming](#security-when-forming) · [Requests](#requests) ·
[Flow control](#flow-control) · [Capabilities](#capabilities) ·
[Identity and ownership](#identity-and-ownership) ·
[In the hub app](#in-the-hub-app) · [Backup and restore](#backup-and-restore) ·
[Diagnostics](#diagnostics) · [Sleepy devices](#sleepy-devices) ·
[Not verified, known gaps](#not-verified-known-gaps) ·
[Follow-ups](#follow-ups) · [Sources](#sources)

## Target

SONOFF Dongle Max: a classic ESP32 host and an EFR32MG24 running SONOFF's
stock NCP firmware "1.0.0". The stock ESP32 firmware embeds the EZSP host of
Gecko SDK 4.4.5, i.e. EmberZNet 7.4.x and **EZSP protocol 13**, so 13 is the
version that must work first. The UART runs at 115 200 Bd without RTS/CTS;
the NCP image contains XON/XOFF strings, so software flow control is
assumed possible (see "Flow control").

### Verified on hardware

The probe image on a Dongle Max (stock NCP, the `hub-ezsp` host core, not
yet this backend) confirmed:

- ASH version 2; the RSTACK answering RST carries reset code 0x0B
  (software).
- EZSP 13 after two version exchanges (the host asks for 18, the NCP
  answers 13, the host confirms 13).
- Stack version 7.4.5.0 (`VERSION_INFO`: EmberZNet 7.4.5, build 0, type
  170 = 0xAA, GA).
- `getEui64` (the dongle's EUI-64), manufacturing tokens `STRING` "SONOFF" and
  `BOARD_NAME` "Dongle-M".
- `networkInit` on the fresh NCP answers `NOT_JOINED`.
- 115 200 Bd without flow control: no retransmission, NAK or CRC error over
  the probe's exchanges.
- Gecko Bootloader v2.04.02 (for the firmware update follow-up).

### On the Dongle Max (the backend in `zrh-donglem`)

- **Session start: 2.6 s** from the hub's start to `Session::Up` with the
  network up (reset 2.2 s, version 10 ms, configuration 0.2 s, policies and
  endpoints 30 ms, `networkInit` 20 ms, the rest 80 ms; `hub` on the
  console). It took ~52 s first: the gateway's UART read asked ESP-IDF's
  `uart_read_bytes` for 256 bytes, which returns only when they have come
  or the line has been quiet for the whole timeout, so every short frame
  (ACK, response) waited up to 1 s (`firmware/gateway/src/uart.rs` now
  returns what is buffered once the first byte is in).
- **RST and RSTACK**: an idle NCP answers RST after 1.14 s (it reboots). An
  RST in the first ~0.2 s after the MG24's nRESET is lost; the NCP then
  announces its own boot (RSTACK with a hardware reset code) and the host
  sends RST again at once instead of after the 3.2 s RSTACK timeout
  (`Ash::reset`; 4.3 s → 2.2 s).
- **Configuration values of SONOFF's image** (`mg24 ezsp config` in a
  bring-up boot): neighbors 26, APS unicasts 32, bindings 32, address
  table 8, multicast table 8, routes 16, discovery 8, children 32, source
  routes 200, key table 12, trust center address cache 0, broadcasts 15,
  GP proxy 5 / sink 0, indirect transmission 3000 ms, stack profile 0. The
  NCP's memory takes no more: multicast 16 and address table 16 are refused
  with `ERROR_OUT_OF_MEMORY` (address table 12 fits), the trust center
  address cache stays 0. The hub's groups are limited to the 8 multicast
  entries ("Capabilities").
- **`incomingMessageHandler` with a trailing byte**: for a device that
  joined in the NCP's current session the NCP appends one byte (0x02 every
  time; not documented, the SDK host reads the fields and ignores it). The
  backend refused such frames as malformed, so every frame of a freshly
  joined device was lost and its interview ended `partial` with nothing
  learned, while ZDO requests went out and were acknowledged. Bytes after
  the known fields of a callback are now ignored and counted
  (`callbacks_trailing`; `Callback::decode_with_trailing`); a regression
  test feeds the captured frames.
- 115 200 Bd without flow control: no retransmission, NAK, CRC error or
  UART overrun over a session start, joins and interviews.

## Versions

| SDK | EmberZNet | EZSP | Hub | Verified on hardware |
|---|---|---|---|---|
| EmberZNet 6.7–6.10 | 6.7.x–6.10.x | 8 | supported | no: Tasmota's `ncp-uart-sw_6.7.8` on the ZB-GW03 V1.2 and SONOFF's ZBBridge |
| Gecko SDK 4.0.x | 7.0.x | 8 | supported | no |
| Gecko SDK 4.1.x, 4.2.0 | 7.1.x, 7.2.0 | 9 | supported | **yes**: a ZBT-1 on 7.1.1 (2026-12-11/12, macOS and the ESP32-S31's USB host: the held network, form/reset, a sleepy end device's join, interview and `pollHandler`, scans, backup with keys and restore, unplug/replug) |
| Gecko SDK 4.2.1 | 7.2.1 | 10 | supported | no |
| Gecko SDK 4.2.2–4.2.4 | 7.2.2–7.2.4 | 11 | supported | no |
| Gecko SDK 4.3.x | 7.3.x | 12 | supported | no |
| Gecko SDK 4.4.0–4.4.6, 4.5.0 | 7.4.0–7.5.1 | **13** | supported | **yes**: Dongle Max (7.4.5); the ZB-GW03 V1.4 with CoolKit's `ncp-uart-sw-7.4.5.0` (docs/zb-gw03.md) not reported |
| Simplicity SDK 2024.6.0–.2 | 8.0.0–8.0.2 | 14 | supported | no |
| Simplicity SDK 2024.6.3, 2024.12.x | 8.0.3, 8.1.x | 16 | supported | no |
| Simplicity SDK 2025.6.0–.1 | 8.2.0–8.2.1 | 17 | supported | no |
| Simplicity SDK 2025.6.2–.3, 2025.12.x | 8.2.2–8.2.3, 9.0.x | 18 | supported | a user's ZB-GW03 on 9.0.2 |
| Simplicity SDK 2026.6.x | 9.1.x | 19 | supported | **yes**: Dongle Max with SONOFF's 9.1.0 (`donglem_mg24_zigbee_stable_9.1.0_*.gbl`, 2026-12-18: installed through the hub's updater from the zigbee-rs NCP with the network carried over, session start 1.4 s, a sleepy end device reporting; the 921 600 Bd build too); a user's ZB-GW03 V1.4 on 9.1.2 |

"Supported": the frames were compared in the SDK sources of that version
(EZSP 8: Gecko SDK 4.0.2; 9: 4.1.0 and 4.1.3; 10: 4.2.1; 11: 4.2.4; 12:
4.3.1) and the simulator runs every version through the session, the
requests, backup and restore. A session on a version not verified on
hardware logs `EZSP n is supported from the SDK sources and the
simulator, not yet verified on hardware` (`HARDWARE_VERIFIED_VERSIONS`);
`hub/system` reports the version as `ncp.protocol` (`"8.0"`) next to the
firmware (`ncp.fw`, `EmberZNet 6.7.8.0 build …`). EmberZNet 6.7–6.10 speak
EZSP 8 as Gecko SDK 4.0 does, but no 6.x source was compared.

EZSP 4–7 (EmberZNet ≤ 6.6) are refused (`TooOld`: `NCP speaks EZSP 7, at
least 8 (EmberZNet 6.7) is required: older NCPs use the legacy frame
format`). 15 (no public SDK tag) and versions above 19 are refused unless
`VersionPolicy::accept_unverified` (the hub's images set it; they then use
the 14+ layout). The host asks for 19 in the first, legacy-format `version`
command (EZSP 4–7 framing: sequence, one frame control byte, frame ID 0);
the NCP answers with its own version, which a second, extended-format
`version` confirms. bellows asks for 4 first; any number gets the NCP's
own back.

Layouts that change between 8 and 13, from `command-functions.h`,
`ezsp-frame-utilities.{c,h}` and `ezsp-enum.h` of the Gecko SDK tags above
(every other frame the hub uses is the same in 8–13):

| Frame | EZSP 8 | 9 | 10–11 | 12 | 13 |
|---|---|---|---|---|---|
| keys | `getKey`, `getKeyTableEntry`, `setKeyTableEntry`, `addTransientLinkKey` | ″ (from Gecko SDK 4.2.0, EmberZNet 7.2.0, `EmberKeyStruct` carries a PSA key ID instead of the key when `EMBER_KEY_HAS_PSA_ID` 0x0080 is set; checked in every version, the bit is unused before) | ″ | ″ and the security manager frames (used from 13, as bellows does) | `exportKey`, `getNetworkKeyInfo`, `exportLinkKeyByIndex`, `importLinkKey`, `importTransientKey` |
| `getTokenData`, `setTokenData` | none | yes | yes | yes | yes |
| `startScan` status | `EmberStatus` (u8) | `sl_status_t` | ″ | ″ | ″ |
| `EmberChildData` (`getChildData`, `setChildData`) | 14 bytes | 14 | 18 (`remainingTimeout` u32) | 18 | 18 |
| `PACKET_BUFFER_COUNT` | set at run time | ″ | ″ | fixed by the image | ″ |

In EZSP 8–12 the backend reads the network key, its sequence and frame
counter with `getKey(CURRENT_NETWORK_KEY)`, the trust center link key (the
root key with hashed link keys) with `getKey(TRUST_CENTER_LINK_KEY)`, the
key table with `getKeyTableEntry`; a restore writes the key table with
`setKeyTableEntry` and install codes go in with `addTransientLinkKey`
(`EzspVersion::legacy_keys`). A key in secure storage (a PSA key ID, from
EmberZNet 7.2.0: EZSP 9 on 7.2.0, 10–12) is not exportable: the identity is then EPID-only and a backup has no
keys, as with a security manager that refuses the export. Up to EZSP 11 the
session sets `PACKET_BUFFER_COUNT` to 0xFF after the tables: the NCP gives
the rest of its configuration RAM to packet buffers (`ezsp-enum.h`). A
frame outside its version does not go out (`EncodeError::NotInVersion`,
`id::available`).

EZSP 8 has no token interface, so a restore onto an EZSP 8 NCP cannot
rewrite the coordinator IEEE (only the one-time custom EUI-64 token, with
`confirm_ieee_write_once`, or `allow_ieee_change: false`), cannot write the
NWK update ID (note `UPDATE_ID_NOT_RESTORED`; `formNetwork` sets 0) and
leaves the child table flags as `setChildData` wrote them. The frame
counters go in as for 13: `setValue(NWK_FRAME_COUNTER, APS_FRAME_COUNTER)`
without a network, then `setInitialSecurityState` with
`NO_FRAME_COUNTER_RESET`, with the same margins and the same two NCP
resets.

EZSP 19 (Simplicity SDK 2026.6, EmberZNet 9.1) and 18 as built by
Simplicity SDK 2025.12 (EmberZNet 9.0) are not on GitHub; they were
compared against the EZSP 19 support of bellows (`bellows/ezsp/v19`) and
zigbee-herdsman (`ember` adapter, EZSP 19): 19 adds one frame to 18
(`clearBindingTableOnLeave`, 0x006D), 2025.12 widened `getTokenInfo`'s
size to u32 and removed `radioSetSchedulerPriorities`; the hub uses none
of them. The manufacturing tokens `STRING`, `BOOTLOAD_AES_KEY` and
`STORAGE` are gone on Series 3 parts only (an empty `STRING` reads as
none). Every frame below is the same in 19 as in 18.

Layouts that change between 13 and 14+ (all others are identical in 13–19),
from `command-functions.h` / `ezsp-frame-utilities.{c,h}` of Gecko SDK 4.4.6
and Simplicity SDK 2024.6.0 / 2025.6.3:

| Frame | EZSP 13 | EZSP 14–19 |
|---|---|---|
| statuses | `EzspStatus` / `EmberStatus` (u8) | `sl_status_t` (u32) |
| `startScan`, `exportKey`, `importTransientKey`, `getNetworkKeyInfo` | `sl_status_t` already | `sl_status_t` |
| message tag | u8 | u16 |
| `sendBroadcast`, `sendMulticast` | no alias fields | alias + NWK sequence (+ `broadcastAddr`) |
| `messageSentHandler` | status after the tag | status first |
| `incomingMessageHandler` | LQI, RSSI, sender, indexes | `sl_zigbee_rx_packet_info_t` (adds the sender EUI64) |
| `leaveNetwork` | no parameter | options byte |
| `exportKey` response | key, status | status, key, context |
| `importTransientKey` | EUI64, key, flags | EUI64, key |
| `lookupNodeIdByEui64` response | node ID | status, node ID |
| `readCounters` | 41 values | 41 (14, 16), 42 (18: `CSL_RX_SCHEDULE_FAILED`) |
| `exportLinkKeyByIndex` response | EUI64, key, metadata, status | status, context (holds the EUI64), key, metadata |
| `getCurrentSecurityState`, `setMfgToken`, `get`/`setTokenData`, `setChildData`, `clearKeyTable` | `EmberStatus` (u8) | `sl_status_t` |
| `importLinkKey` | `sl_status_t` already | `sl_status_t` |

## Threading

One `ezsp-worker` thread owns the host and the UART; `submit` only checks
and queues (design §3). Events go to the application's `EventQueue` with
`try_push` (added to hub-coord for this backend): when the application is
behind, the worker keeps servicing ASH (ACKs, retransmissions) but stops
reading callbacks, so the host's event queue fills and ASH not-ready (nRdy,
UG101 §5) makes the NCP hold its callbacks. Blocking on the full queue, as
the ZRHP pump does, would stop the ACKs and let the NCP declare the link
failed. The worker waits on the UART in slices of `EzspOptions::poll`
(10 ms), which bounds how late a submitted request is noticed.

## Session start

Every session begins with an NCP reset, because EmberZNet keeps the EZSP
state (configuration, endpoints, policies, multicast table) in RAM:

1. ASH reset (Cancel + RST, RSTACK; RST again at once when the NCP
   announces its own boot after it) and the version exchange.
2. `getValue(VERSION_INFO)` for the firmware string (build, major, minor,
   patch, special, type: `ezspGetVersionStruct`, Gecko SDK 4.4.6 `ezsp.c`).
3. Configuration values (below), read back for the capabilities.
4. Policies (below).
5. `addEndpoint` for each hub endpoint (`BackendConfig`); only possible
   before `networkInit`.
6. The stored-network guard (`EzspOptions::network_gate`, set by every
   hub image: "Stored networks" below): `getEui64` and
   `getValue(TOKEN_STACK_NODE_DATA)` (the network the NCP stores, read
   without bringing it up), then the hub's records decide; a held network
   gets its child count read (token interface, EZSP 13+) and `networkInit`
   is skipped.
7. `networkInit`: the NCP resumes the network from its NVM, or answers
   `NOT_JOINED`; NETWORK_UP is awaited (`network_up_timeout`, 10 s).
8. EUI64 and the manufacturing tokens `BOARD_NAME` / `STRING`.
9. The multicast table, written again.
10. With the network up: network parameters, network key info and key ID,
   `maximumPayloadLength`, the extended security bitmask, the concentrator
   (`setConcentrator`, then `setSourceRouteDiscoveryMode(RESCHEDULE)`: the
   first many-to-one route request goes out at once, not `min_time` later,
   so routers have source routes right after a hub or NCP restart; a
   failure is only logged), the operator's TX power.
11. `Ownership`, `Session::Up` (new epoch), `NetworkState(Up)`; then the
    callbacks that came meanwhile.

The first session starts at once, and so does the next one after a session
is lost; a failed start is retried after 1, 2, 4 … 30 s. An NCP with an
unsupported EZSP version is reported `Session::Incompatible` (queued
requests end `Unknown(LinkDown)`, new APS requests are refused) and tried
every 30 s.

A stuck NCP whose ASH layer still acknowledges frames (commands without a
response, `networkState` keepalives unanswered, the network `formed_down`
or no session for minutes) is reset by the NCP health watchdog
(device-support 14.6, from the worker's loop, never inside a job): through
`EzspOptions::line` (the Dongle Max's GPIO15), then a new session, whose
ASH reset restarts the NCP also without a line.

## Configuration values

Set before `networkInit`, in this order (`DEFAULT_CONFIG`). The tables come
last, by priority, and are **capacities**: the hub asks for at least so
many and never lowers a larger value of the NCP's own; a value the NCP's
memory does not hold (`ERROR_OUT_OF_MEMORY`) is fitted: the largest of at
most 8 values between the NCP's own and the asked one it accepts, tried
from the top (a refusal costs nothing, only the accepted value takes
memory), else the NCP's own. The outcome is logged once at info and kept:
after an NCP reset the next session sets it with one command. The other
values are set as they are (a refusal is logged). The values are read back
for the capabilities; `hub` and `network/diagnostics` list what did not
fit.

| Value | Set to | Why | Dongle Max (SONOFF's image → taken) |
|---|---|---|---|
| `SUPPORTED_NETWORKS` | 1 | RAM for the tables | 1 |
| `STACK_PROFILE` | 2 | ZigBee PRO (explicit) | 0 → 2 |
| `SECURITY_LEVEL` | 5 | NWK encryption + MIC (default, explicit) | 5 |
| `APPLICATION_ZDO_FLAGS` | 0x01 | supported ZDO requests (device announcements) reach the host; the NCP still answers them | 0 → 0x01 |
| `INDIRECT_TRANSMISSION_TIMEOUT` | 30000 ms, fitted down when refused | the longest a frame for a sleepy child waits for its poll (EmberZNet's maximum): "Sleepy devices" below | 3000 → 30000 (not run on it yet) |
| `END_DEVICE_POLL_TIMEOUT` | 8 (2⁸ min) | end devices that negotiate no timeout | 8 |
| `MAX_HOPS` | 30 | default | 30 |
| `TRANSIENT_KEY_TIMEOUT_S` | 300 s | longer than the longest permit-join window (254 s) | 300 |
| `MULTICAST_TABLE_SIZE` | ≥ 16 | hub group memberships (`network/info` `capacity.hub_groups`) | 8 (16 does not fit) |
| `ADDRESS_TABLE_SIZE` | ≥ 16 | EUI64 ↔ short address entries | 8 → 12 |
| `TRUST_CENTER_ADDRESS_CACHE_SIZE` | ≥ 4 | near-simultaneous joins (UG100 default 2) | 0 (nothing fits) |
| `MAX_END_DEVICE_CHILDREN` | ≥ 32 | direct children of the coordinator | 32 |
| `APS_UNICAST_MESSAGE_COUNT` | ≥ 32 | acknowledged unicasts in flight (UG100 default 10) | 32 |
| `NEIGHBOR_TABLE_SIZE` | ≥ 16 | default | 26 (kept) |
| `BROADCAST_TABLE_SIZE` | ≥ 15 | spec value | 15 |
| `SOURCE_ROUTE_TABLE_SIZE` | ≥ 200 | the NCP keeps the source routes (high-RAM concentrator); the host keeps none; last: the largest table takes what is left | 200 |

`PACKET_BUFFER_COUNT` is not set: EmberZNet 7.4 sizes packet buffers at
build time ("The NCP no longer supports configuration of packet buffer count
at runtime", Gecko SDK 4.4.6 `ezsp-enum.h`).

## Policies

| Policy | Decision | Why |
|---|---|---|
| `TRUST_CENTER_POLICY` | `ALLOW_UNSECURED_REJOINS` (0x02); `ALLOW_JOINS \| ALLOW_UNSECURED_REJOINS` (0x03) while joining is permitted | new joins only while the network is open; devices that missed a key update may rejoin through the trust center |
| `TC_KEY_REQUEST_POLICY` | `ALLOW_TC_KEY_REQUESTS_AND_SEND_CURRENT_KEY` (0x51) | Zigbee 3.0 devices request a TC link key after joining; with hashed link keys the "current key" is unique per device |
| `APP_KEY_REQUEST_POLICY` | `DENY_APP_KEY_REQUESTS` (0x60) | the hub brokers no application link keys |
| `MESSAGE_CONTENTS_IN_CALLBACK_POLICY` | `MESSAGE_TAG_ONLY_IN_CALLBACK` (0x40) | less UART traffic; outcomes go by tag |
| `POLL_HANDLER_POLICY` (0x03) | `POLL_HANDLER_CALLBACK` (0x31) | a child's poll reaches the host (`pollHandler`): what waits for a sleepy device goes out when it polls ("Sleepy devices"); the default is `POLL_HANDLER_IGNORE`. A refusal is logged once and the session goes on |

The trust center choices follow Silabs' `network-creator-security` plugin
(Gecko SDK 4.4.6). Both lists are `EzspOptions` fields.

## Security when forming

`NetworkAdmin::form` sets the initial security state of a Zigbee 3.0
centralized network the way `network-creator-security` does:
`TRUST_CENTER_GLOBAL_LINK_KEY | HAVE_PRECONFIGURED_KEY | HAVE_NETWORK_KEY |
NO_FRAME_COUNTER_RESET | REQUIRE_ENCRYPTED_KEY |
TRUST_CENTER_USES_HASHED_LINK_KEY` (0x1B84), a random root key (each
device's TC link key is the root key hashed with its EUI64), the network key
from `FormParams` or random, and the extended security bitmask
`JOINER_GLOBAL_LINK_KEY | NWK_LEAVE_REQUEST_NOT_ALLOWED`. The trust center
ignoring NWK leave requests is not kept across NCP resets, so it is set
again on every NETWORK_UP. Random keys, PAN ID and EPID are the host's
random bytes (SipHash keyed by the OS) XOR the NCP's `getRandomNumber`. The
channel is the quietest of the mask (energy scan) unless the mask has one
channel.

Permit join: `importTransientKey(FF…FF, "ZigBeeAlliance09")` (joining
devices use the well-known key), the open trust center policy,
`permitJoining(n)` and a ZDO Mgmt_Permit_Joining_req broadcast to 0xFFFC
(or the request to one router only). At 0 or when the window ends: the
closed policy and `clearTransientLinkKeys`. A request that fails half way
is undone the same way (and `permitJoining(0)`), so nothing stays open that
the hub does not report; a new request replaces the window of the previous
one. 255 ("for ever", not allowed from R21) is clamped to 254 s.

Install codes ([install-codes.md](install-codes.md)): each waiting code's
derived key goes in as `importTransientKey(eui64, key)` when a window
opens, before the wildcard well-known key (the table is cleared first then
and whenever a code is removed or expires during a window), and at once
when a code is added during one. Opened to install codes only: no wildcard
key and the policy `ALLOW_JOINS | ALLOW_UNSECURED_REJOINS |
JOINS_USE_INSTALL_CODE_KEY` (0x13). A `trustCenterJoinHandler` join of the
device uses its code up.

## Requests

See the `hub_ezsp::coord` module docs. In short: tag ↔ `RequestId`;
`Accepted` on the send response; `messageSentHandler` decides `Delivered`
(acknowledged unicast) / `Sent` / `NotDelivered(NoAck)`; buffer and slot
exhaustion is `Refused(Busy)`; no `messageSentHandler` within the deadline
(60 s default, 150 s for a sleepy device's: "Sleepy devices"; checked
only after the callbacks received before it) is
`Unknown(Timeout)`; an NCP reset ends the requests on the
NCP with `Unknown(DeliveryUnknown)` after `Session::Down` and keeps the
queued ones for the next session (with `EzspOptions::traffic`, as the
hub app sets it: ends them `Refused(LinkDown)` instead, see "In the hub
app"). Without a session, control requests are refused `LinkDown`; APS
requests, and with `EzspOptions::traffic_hold` control requests too, are
queued. Control requests are barriers.
`RemoveDevice` (reachable or `force`) forgets the address; a router in
the neighbor table gets `removeDevice(its short address, its EUI64, its
EUI64)` (an APS Remove-Device encrypted with its link key, asking it to
leave), any other device's key table entry (an imported or install-code
key) is erased (`findKeyTableEntry` + `eraseKeyTableEntry`; with hashed
link keys there is usually none). The router keeps its entry: the
Remove-Device is encrypted with it. The engine's ZDO Mgmt_Leave_req stays
the primary path for reachable devices. A child entry stays until the
child leaves or ages out: EZSP 8–13 have no `removeChild` (EZSP ≥ 14), and
dropping a sleepy child before it polled would lose the Mgmt_Leave_req
queued for it (it would rejoin); the app does not import a removed device
again (`hub_app::removed`). Statuses of these frames are logged, not
errors. Same layouts in EZSP 8–18 (Gecko SDK 4.0.2–4.4.6, zigbee-herdsman's
`ezsp.ts`); not run on a Dongle Max yet.

`incomingRouteRecordHandler` (the coordinator runs as a high-RAM
concentrator; each device's routers send a Route Record before its next
frame after a many-to-one route request) becomes `RouteRecord` for the
passive network map ([network-map.md](network-map.md)); the NCP keeps the
source route itself. `incomingMessageHandler` names the sender and the
last hop's LQI and RSSI, not the last hop: its `ApsIndication::last_hop`
is `None`.

## Flow control

- RTS/CTS: none on the Dongle Max. ASH nRdy covers callbacks only.
- XON/XOFF (UG101 §4): a raw 0x11/0x13 from the NCP is never frame data.
  XOFF holds the host's transmitter (ACK, NAK, DATA, RST) until XON, or for
  at most `AshConfig::xoff_timeout_ms` (1 s; UG101 gives no value) so that
  a lost XON cannot stall the link; the ACK timer does not run meanwhile.
  XON/XOFF between an Escape Byte and the byte it escapes leave the escape
  pending. The host never sends XON/XOFF (the NCP ignores them) and escapes
  0x11/0x13 in its own frames. A frame already written to the UART is not
  recalled: the pause applies between frames. If the ESP32 UART driver
  handles software flow control itself, the ASH layer only sees what passes
  through.

## Line rate

EmberZNet NCP images are built for one UART rate (SONOFF's Dongle Max
9.1.0 comes at 115 200, 460 800 and 921 600 Bd; Nerivec's builds at
115 200 and 460 800). When the NCP gives no RSTACK at the rate the session
starts at, the backend tries the others once each before its next retry
(`EzspOptions::rates`, `hub_ezsp::coord::candidate_rates`: the rate kept
last, the board's, then 115 200, 230 400, 460 800, 921 600), each with one
RST and a 1.6 s wait for RSTACK (`RATE_PROBE_RSTACK_MS`: EmberZNet answers
after its reboot, ~1.1 s), about 5 s in all; a rate that answers stays and
is kept (`LineRate::found`), else the port goes back to its rate. Nothing
changes while the NCP answers: a board with a fixed rate pays nothing.
`network/info` `ncp.baud` (Settings, "NCP link") shows the rate in use.
On the gateways (`firmware/gateway`) the rate is kept in NVS (`zrh`
`ezsp_baud`) and the boot's backend detection probes EZSP the same way
(the kept rate first, then one short reset at each other); the Linux
daemon keeps its configured `baud`.

## Capabilities

`backend: Ezsp`, `ownership: NcpNv`, `max_in_flight` =
`APS_UNICAST_MESSAGE_COUNT`, `max_asdu` = `maximumPayloadLength`, table
sizes from the configuration values the NCP took, group membership,
energy/active scan, channel change and TX power, diagnostics, backup (with
keys) and restore, the coordinator's manufacturer code (`setManufacturerCode`,
frame 0x0015, for LUMI joins: [coordinator-boundary.md §2.8](coordinator-boundary.md#28-coordinator-manufacturer-code-while-lumi-devices-join);
the hub's normal code on EZSP is `0x1049`). Green Power runs in
the hub's own sink ([device-support.md §13.1](device-support.md#131-division-of-work-with-the-ncp)):
`gpepIncomingMessageHandler` (0x00C5) and `dGpSend` (0x00C6)
and tunnelled frames, on every version. No fragmentation or
coexistence yet. The
backend reports no firmware update method (`fw_update: None`): the EFR32's
firmware is written outside it, by the gateway firmware through the Gecko
bootloader's XMODEM menu (`hub_core::gecko`, `firmware/gateway/src/ncp.rs`;
the Dongle Max and the ZB-GW03, [dongle-max.md](dongle-max.md),
[zb-gw03.md](zb-gw03.md)).

The application shows the capacities in `network/info` (`capacity`:
`in_flight`, `asdu`, `hub_groups`, `address_table`, `children`,
`neighbors`, `routes`, `source_routes`, `bindings`, `link_keys`) and limits
the hub endpoint's groups to the multicast table: `groups/create` or
`groups/update` with the hub as a member is refused `no_space` once it is
a member of that many groups (groups without the hub are not limited).
The groups devices' configure joins (an IKEA remote's bind group 901 and
0x0000, a definition's `group` op; device-support 5.3) count too.

## Identity and ownership

The NCP owns its network (`NcpNv`, design §2.5): the backend reports the
NCP's identity and never decides ownership. It reports
`Ownership(Observed(identity))`, never `Owned`: the EPID, PAN ID, channel,
key sequence, coordinator IEEE and the key ID (SHA-256 of the network key,
§2.5) when the security manager exports the key, `None` otherwise (Secure
Vault), in which case the EPID alone decides (§8.5). It reports `NoNetwork`
when `networkInit` answers `NOT_JOINED`, and `Unknown` before a session.

hub-app decides: it compares the observed identity with the `hub/owner`
tag (§2.7) and turns it into owned or foreign ("In the hub app").

### Stored networks

`networkInit` brings the network in the NCP's NVM up on air as its
coordinator. A radio may come from another host: a USB stick moved from
ZHA, Zigbee2MQTT or another hub, a radio that ran other firmware. Without
a guard, a fresh hub (no ownership tag) brought such a stick's network up
and took it as its own ("network records owned", its devices imported),
while the other coordinator might still run it. So every hub image (the
Linux and macOS `zigbee-rs-hub`, the Dongle Max, the ZB-GW03, the
ESP32-S31's USB host radio, `hubctl`) starts the backend with the guard:
`hub_app::Backend::ezsp` sets `EzspOptions::network_gate` to its records
(`NcpNvRecords::may_bring_up`), asked in every session before
`networkInit` with the NCP's EUI-64 and the network it stores
(`coord::StoredNetwork`).

The stored network is read without bringing it up:
`getValue(TOKEN_STACK_NODE_DATA)` (value ID 0x00) answers the stack's
node data token, `tokTypeStackNodeData`: PAN ID u16, TX power i8,
channel u8, stack profile u8, node type u8, node ID u16, extended PAN ID
(8 bytes), 16 bytes little endian. The value ID and the struct are the
same in the Gecko SDK 4.x headers (EZSP 12, 13) and the Simplicity SDK's
(EZSP 16, 18) (`ezsp-enum.h`, `token-stack.h`); the getValue response
(status, length, bytes) is version-independent apart from the status
encoding the host already handles; read on hardware on EmberZNet 7.1.1
(EZSP 9). Node type `UNKNOWN_DEVICE` (0, the token's default `{0xFFFF,
-1, 0, 0, 0, 0}`) is no network: the SDK uses it so itself
(`zll-commissioning-common.c`: "We use the node type token to indicate if
we have joined a network"). A refused value or another length is
"unknown". For a held network the child count is read from the NCP's
child table token (`getTokenData`, the NVM3 key or the creator code, as
the restore's flag fix; EZSP 13+ with the token interface; an entry is
used when its EUI-64 is neither all zeros nor all ones; at most 64), else
"unknown". Nothing is written; no network comes up.

The records' decision (`NcpNvRecords::may_bring_up`):

| Records (tag) | The NCP stores | Read | Session |
|---|---|---|---|
| any | no network | yes | `networkInit` (`NOT_JOINED`: `no_network`, `network/form` as before) |
| none (a fresh hub), `epid: null`, unknown origin, another backend's, unreadable | a network, or unknown | | held |
| EZSP tag, coordinator = this NCP | the tag's EPID (PAN ID and channel may have moved) | yes | `networkInit` |
| EZSP tag, coordinator = this NCP | another EPID | yes | held |
| EZSP tag, coordinator = this NCP | unknown | no | `networkInit` (the stick is the hub's: as before the read) |
| EZSP tag, coordinator unknown (0: a form interrupted before its network was seen) or another NCP | the tag's EPID, PAN ID and channel (the EPID alone for a network being formed: channel 0) | yes | `networkInit`; the first match writes this NCP into the tag |
| EZSP tag, coordinator unknown or another NCP | another network | yes | held |
| EZSP tag, coordinator unknown or another NCP | unknown | no | held (`network/adopt` brings it up) |

Held, the session skips `networkInit`: the stored network stays down and
untouched, `network/info` shows `state` `none`, `ownership` `unknown`
and `held` {`reason`, `stored` (`network`, `unknown`), `channel`,
`pan_id`, `children` (null: unknown)}; `hub/system`
`ncp.network_held` (the reason) and `ncp.held_network` (the same
object). No key is read. The log names the reason, the channel and the
child count only. Device traffic is refused, `network/form` too. The
operator decides (each with its confirmation, the web UI's Settings ›
Network card explains them):

- `network/adopt` (`confirm` `"ADOPT"`): the legitimate migration (a
  stick moved from another coordinator, which must not run the network
  any more). `networkInit` in the same session
  (`NetworkAdmin::bring_up_stored`); once NETWORK_UP came and the network
  is read, and before it is reported, the gate saves its ownership
  (`NetworkGate::adopted`: the tag rewritten with the stick as coordinator
  and the adopted EPID; records of unknown origin or another backend's
  become the hub's), then the records take the network as a form's
  (`replacing`/`replaced`), the NCP's devices are imported as for any
  network the hub owns. Nothing in the worker remembers the adoption:
  later sessions (an NCP reset, a hub restart) ask the records as always,
  and the tag brings the adopted network up; another network stored on
  the stick later (another EPID) is held as any other. An adopt that
  fails answers an error and leaves the network held: a refused
  `networkInit` changes nothing; no answer, no NETWORK_UP, the network
  not readable or its tag not saved end the session (the NCP's reset
  takes down whatever came up), and the next session, asking the records,
  holds it again (no `networkInit`); the operator may adopt again. A tag
  that `replaced` cannot write fails the operator's request too
  (`network/adopt`, `reset`, `form`, `restore`), instead of a success the
  next start would not honour.
- `network/reset` (`confirm` `"RESET"`): leaves (`leaveNetwork` of a
  network that is not up clears nothing) and forms a new network over it.
  The held network is not backed up (it is not the hub's; reading its keys
  would need it up).
- `network/restore`: as over any stored network; the held network stays
  down through the restore's IEEE-rewrite reset (the worker keeps it held
  until a form overwrites it) and only the restored network comes up.

**Upgrades.** The tag's format did not change (`v` 1, `OwnerTag`), and
every EZSP tag written since the backend's first release names the
coordinator, from `getEui64` at the first match: existing installs (the
Dongle Max, the ZB-GW03, the Linux hub) whose stick is unchanged come up
as before, with no migration. Tags whose coordinator is unknown (a form
interrupted before its network was seen) or another NCP (the hub's
network moved onto this stick by another tool, without rewriting the
IEEE) are matched against the stored network (EPID, PAN ID and channel)
and up, the stick written into the tag at the first match. Only when the
stored network cannot be read (the NCP refuses the value, which no
EmberZNet 6.7–8.x image is known to do) and the tag does not name this
stick is the network held: running it unseen could put another
coordinator's network on air, the very case the guard exists for, and
one confirmed `network/adopt` (no data lost, nothing rewritten on the
NCP) brings it up and writes the stick into the tag. Host tests:
`hub-ezsp` `the_gate_learns_the_stored_network_in_every_ezsp_version`
(EZSP 8, 9, 12, 13, 14, 16, 18), `the_node_data_token_says_which_network_is_stored`,
`the_operator_brings_a_held_network_up`,
`an_adopted_stick_that_stores_another_network_is_held_again`,
`a_failed_adoption_stays_held_and_may_be_retried`,
`a_held_stored_network_is_never_brought_up_and_waits_for_the_operator`,
`a_restore_onto_a_held_stick_never_brings_its_stored_network_up`;
`hub-app` `only_the_hubs_own_stored_network_is_brought_up`,
`a_tag_without_the_stick_matches_the_stored_network`,
`a_stick_with_a_foreign_network_stays_down_until_the_operator_decides`,
`network_adopt_takes_a_held_sticks_network`,
`an_adopted_stick_that_stores_another_network_stays_held`,
`an_adopt_without_network_up_fails_and_may_be_retried`,
`an_adopt_whose_record_is_not_saved_fails_and_stays_held`,
`a_restore_onto_a_held_stick_replaces_its_network`,
`an_older_tag_brings_its_own_network_up_and_learns_the_stick`.

## In the hub app

Two gateway images carry this backend on the board's NCP UART. The 16 MB
gateways' (`zrh-donglem`, `zrh-slzb06`: gateway feature `ezsp`) ask the
NCP which backend it runs and keep the MG24's tools. The lite edition's
EZSP image `zrh-gw03` (gateway feature `lite-ezsp`, the EZSP backend
alone, docs/zb-gw03.md) starts it without asking, after a reset into the
radio's firmware. The worker has 12 KiB of stack in every gateway image
(`hub::EZSP_WORKER_STACK`; its deepest path, 7.9 KB, is checked in CI).

`hub_app::Backend::ezsp(transport, clock, opts, store)` starts this
backend when the app starts (`App::start_backend`): the coordinator and
`EzspAdmin` on the app's event queue, with the hub endpoint, and the hub's
records in `store` (`hub_app::NcpNvRecords`: the hub's own `hubdata`
journal, not the NCP's), which are also its stored-network guard
("Stored networks"). `hubctl --backend ezsp --sim [--sim-devices]
[--store FILE] serve` runs the whole app on the simulated NCP (EZSP 13,
EmberZNet 7.4.5, a network formed; the devices in its neighbor table).

**Ownership flow** (design §2.5, §2.7; `NcpNvRecords`; before it, each
session's stored-network guard: a network the records do not own is not
brought up at all, "Stored networks"):

1. Start: this backend's tag of a formed network makes the records
   `unverified` (loaded, read-only); its tag naming no formed network
   (`epid: null`, or a network being formed: channel 0) makes them
   `owned`; another backend's tag makes them `foreign` (hidden). An
   untagged store is never taken silently: a ZRHP image's stored network
   gets the tag ZRHP's migration would write (`{"backend":"zrhp",…}`, so
   `foreign`); network-scoped records without a stored network stay
   `unverified` and hidden (closed, no device traffic) until the operator
   adopts or clears them (or forms or restores a network over them); an
   empty store is `untagged` until the first network, and the first
   network-scoped record written meanwhile (a rule, a group) tags it
   `{"backend":"ezsp","epid":null}`, so a restart knows the records are
   the hub's.
2. The session's `Ownership(Observed(identity))` (before `Session::Up`):
   matching the tag (EPID; the key ID too when both are known, else the
   EPID alone, design §8.5), or no tag yet → `owned`, the tag written or
   its informative fields (PAN ID, channel, key sequence, coordinator)
   rewritten; a key ID already in the tag stays when the NCP does not
   export its key now. Another network → `foreign`, nothing written.
   Only reports of the current session count: each with its session's
   epoch, and only while the backend's status still shows it (not after
   an NCP restart in between).
3. Device traffic (APS, groups, permit join, removal, the device
   inventory) is refused until step 2 matched in the current session; a
   session loss, `NoNetwork` or `Unknown` stop it again until the next
   match. The flag is shared with this backend (`EzspOptions::traffic`)
   and names the session: `(epoch << 1) | open`. The worker stores
   `epoch << 1` when a session starts (before its ownership report) and 0
   when it ends, and ends queued requests `Refused(LinkDown)` while it is
   not open for its session; the records open it with a compare-and-swap
   for the epoch whose report matched. So nothing queued before a reset,
   and no late report of an earlier session, reaches a network not
   decided yet. The hub
   endpoint's group replay, the import of the NCP's devices and the state
   refresh wait for it.
   Right after the app starts or a session ends, while the next session's
   ownership report may still verify the records (untagged, owned, or
   this backend's tag; not foreign, of unknown origin, or being
   replaced), the engine's requests wait instead of being refused, for at
   most `TRAFFIC_HOLD` (3 s): Home Assistant reconnecting to a restarted
   hub sends `network/permit_join` at once, as it may on ZRHP, whose pump
   queues requests until its session is up. The worker keeps requests
   queued meanwhile, control requests included
   (`EzspOptions::traffic_hold`, set by `Backend::ezsp`), and sends them
   only once the records open the flag for that session; those queued
   when a session ends still end at once. When the report decides against
   them (another network, `NoNetwork`) or none comes within the hold,
   `CoordTransport` cancels them and they end `Refused(LinkDown)` (the
   API's `busy`) within about a second; new ones are refused at once
   again.
4. `NoNetwork`: `network/info.ownership` `no_network`; `network/form`
   forms a network (only then, and only over the hub's records of no
   formed network: no tag, or its tag with `epid: null` or of a network
   being formed; no `confirm`), or `network/reset` ("RESET"), which also
   replaces a network the NCP lost. While the operator
   replaces the network (`network/form`, `network/reset`,
   `network/restore`), reports decide nothing; just before `formNetwork`
   the records are tagged with the extended PAN ID it forms (picked by the
   hub unless the request names one, the backup's for a restore; key ID
   unknown), so an interrupted job (a timeout, a reboot) still leaves them
   the new network's; afterwards the tag gets the full identity.
   `network/restore` needs `force` over a network the NCP stores and
   `confirm` over records of another network than the backup's
   (`Records::may_restore`: another tag, records of unknown origin; they
   are re-tagged); the backend's `restore_check` runs before anything
   changes, then the running network is backed up and the backup kept
   before the network is left (`bkp/replaced/<ext_pan_id>`, the last 3
   networks, hub-scoped, so also over closed records;
   `network/backup/replaced` with an API token, and in the error frame of
   a restore or reset that fails after the leave), the stored network
   left, the records tagged and the backup restored. A backup without the
   network key is refused (`backup_incomplete`) unless `skip_backup`; only
   the NCP running the backup's own network (extended PAN ID and key)
   already kept as the last backup (a retry after a restore that failed
   late) is not kept again as a replaced network. Every session's `Up` sets the
   engine's coordinator IEEE (binds, the IAS CIE address, `hub/info`): a
   restore may change it.
5. `foreign`: `network/info.ownership` `mismatch` and
   `network/info.registry` `{"state":"foreign","backend","why"}`;
   `network/registry/adopt` (the records become the NCP network's) or
   `network/registry/clear` (deleted, the NCP's devices imported again),
   both with `"confirm": true`.

The operator's TX power is kept as `ezsp/tx_power` (backend-scoped) and
applied in every session (`EzspOptions::tx_power`). A device leave
(`DeviceLeft`) keeps the device, as the trust center does not say whether
it rejoins: unavailable with `unavailable_reason: "left"` until its next
frame or rejoin; removal is `devices/remove`. (Other backends know, and the
hub removes such a device: [device-support.md, 4.6](device-support.md#46-availability).)

## Backup and restore

`NetworkAdmin::backup_export`, `restore_encoder`, `restore_check` and
`backup_restore`; hub-app writes and reads the Open Coordinator Backup
(OCB, `crates/hub-app/src/ocb.rs`) in the form bellows (zigpy/ZHA) and
zigbee-herdsman's ember adapter (Z2M) use, so a network moves between Z2M,
ZHA and the hub (with the devices' records too: `network/import`,
[`docs/migration.md`](migration.md), restores through the same path).
Frames and structs: Gecko SDK 4.4.6 (EZSP 13) and
Simplicity SDK 2024.6.0, 2024.12.0, 2025.6.0, 2025.6.3 (EZSP 14–18,
identical there); EZSP 8–12 with their own key frames and without the
token interface in 8, table "Versions" above.

**Export** (admin job, the network up):

| OCB | EZSP |
|---|---|
| `coordinator_ieee` | `getEui64` |
| `pan_id`, `extended_pan_id`, `channel`, `channel_mask`, `nwk_update_id`, `nwk_manager`, `tx_power` | `getNetworkParameters` (the TX power the operator set, else the NCP's) |
| `security_level` | `getConfigurationValue(SECURITY_LEVEL)` |
| `network_key` {`key`, `sequence_number`, `frame_counter`} | `exportKey` (network key context) and `getNetworkKeyInfo`; EZSP 8–12: `getKey(CURRENT_NETWORK_KEY)` |
| `stack_specific.ezsp.hashed_tclk` | `exportKey` (TC link key context; EZSP 8–12: `getKey(TRUST_CENTER_LINK_KEY)`): the root key the trust center hashes per device, when `getCurrentSecurityState` reports `TRUST_CENTER_USES_HASHED_LINK_KEY` |
| `metadata.internal.network.tc_link_key` {`key`, `frame_counter`}, `tc_address` | `ZigBeeAlliance09` (hashed link keys, as bellows writes it; else the exported key), `getValue(APS_FRAME_COUNTER)`, the coordinator. Without a readable APS counter the section is left out: a restore then adds 2²⁰ |
| `metadata.internal.ezspVersion` | the negotiated EZSP version (Z2M's ember adapter loads no EmberZNet backup without it and `stack_specific.ezsp`) |
| `devices[]` with `is_child` | the child table (`getChildData` up to `MAX_END_DEVICE_CHILDREN`). The hub's registry adds what the NCP lacks: its devices, a short address the NCP had none for, and, when the coordinator is the only parent they can have (no router or device of unknown type in the registry or the export), its sleepy end devices (node descriptor RxOnWhenIdle clear) as children: an EmberZNet NCP's child table can lack a sleepy device that still polls it (issue #376). An end device whose receiver stays on, or not known to sleep, is not made a child: a restored child is rx-off |
| `devices[].link_key` {`key`, `tx_counter`, `rx_counter`} | the key table (`exportLinkKeyByIndex` up to `KEY_TABLE_SIZE`; usually empty with hashed link keys); a device's short address from the joins seen or `lookupNodeIdByEui64` |

Without `keys`, or when the security manager does not export the network
key, the backup has no keys and no key table and is marked incomplete (it
cannot be restored).

**Restore** (bellows' order; `NetworkAdmin::restore_check` runs the
checks of step 0 alone, without changing anything):

0. Checks: the backup's coordinator, network (security level 5, channel
   11–26) and network key; both frame counters plus their margins below
   2³²; the coordinator IEEE (below). A refusal leaves the NCP as it is.
   The counters start from the NCP's own NWK and APS frame counters
   (`getNetworkKeyInfo` or, EZSP 8–12, `getKey`; `getValue`) where they are higher than the
   backup's, whatever network they belong to (a higher counter is always
   safe; an older backup of the running network would otherwise go back
   below what its devices have seen): of the network the NCP stores, up
   or not, or of the one it left just before (hub-app leaves first; the
   backend reads them before every leave), note `floor_raised`. After a
   hub restart since that leave the backend no longer holds them: those
   the NCP still reports without a network (EmberZNet keeps them in its
   tokens across `leaveNetwork`) are floors where not 0, and one it does
   not report is no floor (no extra margin). A stored
   network whose counter the NCP does not report (or reports as 0 while
   it is not up: UNVERIFIED whether EmberZNet has it before
   `networkInit`) gets a margin of at least 2²⁰ over the backup's (note
   `counters_unknown`; the margin used for a backup without an APS
   counter, ~150 days of a busy coordinator's frames).
1. hub-app tags the records with the backup's extended PAN ID (after
   leaving the network the NCP stores, as for `network/reset`), then the
   backend leaves any network left and clears the key table
   (`clearKeyTable`).
2. The coordinator IEEE, when it differs and `allow_ieee_change`: the
   rewritable restored-EUI64 stack token (`setTokenData`
   `CREATOR_STACK_RESTORED_EUI64` 0xE12A, then the NVM3 key 0x1E12A, as
   bellows tries them) if the NCP has the token interface; else the custom
   EUI-64 manufacturing token (`setMfgToken(MFG_CUSTOM_EUI_64)`, 0x0C).
   That token "is set only if currently unset" (UG100 successor §5): it
   can be written **once, never again**, so it is written only with
   `RestoreOptions::ieee_write_once` (API `confirm_ieee_write_once`;
   bellows' `i_understand_i_can_update_eui64_only_once_and_i_still_want_to_do_it`),
   and a restore is refused when it already holds another IEEE (keep the
   NCP's IEEE with `allow_ieee_change: false`: note `ieee_kept`). The NCP
   is reset (a new session) and must report the backup's IEEE.
3. `setValue(NWK_FRAME_COUNTER)` and `setValue(APS_FRAME_COUNTER)` (0x23,
   0x24, u32; without a network) to the counters of step 0 plus the margins
   (hub-app: 10 000 each, zigpy's default `counter_increment`; APS 2²⁰
   without a TCLK counter), rounded up to a multiple of 4096. EmberZNet
   keeps the counter in its NVM truncated to 0x1000: `setValue` stores it
   truncated, `formNetwork` does not advance it, and each initialization
   (`networkInit`) resumes from the stored value and stores it plus 0x1000
   for the next one (Silicon Labs, host-NCP to RCP migration notes; lab
   unit, 7.4.5: a NWK counter set 1 850 above a 0x1000 boundary came back
   at that boundary after the restore's reset). On the
   boundary the stored value is the start itself (the APS counter is
   assumed to behave alike: 7.4.5 does not report it). Refused → the
   restore fails (forming with counters from 0 would make the devices drop
   the coordinator's frames).
4. `setInitialSecurityState`: as forming (0x1B84: global TC link key,
   preconfigured and network key, `NO_FRAME_COUNTER_RESET`, encrypted key
   required, hashed link keys) with the backup's network key and sequence
   and the hashed TCLK root (a random one for another stack's backup: note
   `tclk_root_generated`; the devices' own link keys go to the key table);
   the extended security bitmask as forming.
5. `importLinkKey` (EZSP 8–12: `setKeyTableEntry`) for the devices' link
   keys, except those equal to the one the NCP makes from the hashed TCLK
   root, up to `KEY_TABLE_SIZE`: provisioned keys first, then negotiated
   ones, last the well-known key
   (12 on the Dongle Max's stock NCP, `network/info` `capacity.link_keys`;
   the rest: note `ignored`). Their frame counters cannot be set.
6. `formNetwork` with the backup's PAN ID, EPID, channel, mask, NWK
   manager and update ID (TX power: the operator's, the backup's, else
   8 dBm; a backup's power the NCP refuses, `PHY_INVALID_POWER` /
   `SL_STATUS_TRANSMIT_INVALID_POWER`, forms again at 8 dBm, as bellows);
   NETWORK_UP awaited.
7. The NWK update ID: bellows found that `formNetwork` ignores it; it is
   written into the network management stack token
   (`CREATOR_STACK_NETWORK_MANAGEMENT` 0xE125 / 0x1E125, `updateId` at
   offset 6 of `tokTypeStackNetworkManagement`) when the NCP has the token
   interface, else note `update_id_not_restored` when the NCP formed with
   another.
8. `setChildData` for the backup's children with a short address, up to
   `MAX_END_DEVICE_CHILDREN` (sleepy unless the capability says receiver
   on; the rest: note `child_demoted`). bellows found that it leaves the
   NVM child table entry's flags 0x00 where a working coordinator has
   0x80: with the token interface the entry (`NVM3KEY_STACK_CHILD_TABLE`
   0x10580, then `CREATOR_STACK_CHILD_TABLE` 0xFF0D, at the child's index;
   11 bytes, `tokTypeStackChildTable`: EUI64, node ID, flags) is read back
   and, when it is exactly this child, written with 0x80.
9. An NCP reset (a new session, `networkInit`): the restored network must
   come back with the backup's EPID, PAN ID and key ID. This first
   initialization resumes at the start of step 3 again, below the counters
   the network used since `formNetwork` (its concentrator's MTORR, link
   status, ZDO answers, steps 7 and 8), which devices may have heard.
10. Another NCP reset: the second initialization resumes 0x1000 above
    the start, past every counter used before; the network must come back
    again. The counters it resumed from are read back: the report's
    `nwk_fc_start` and `aps_fc_start` (those of step 3 where the NCP does
    not report them; a warning if the NWK counter is not above the one
    read just before step 9).

The NCP resets of steps 2, 9 and 10 end the session and start a new one from
the worker's loop (`Session::Down`, `Up` with a new epoch); the restore
waits and goes on there, so the session start does not run on top of the
job's stack (the worker has 12 KiB). hub-app's records decide nothing while
the network is replaced (`Records::replacing`) and take the restored
network afterwards (the tag rewritten with its identity, traffic opened
for the new session).

Keys never reach a log or an error text: responses that carry one
(`exportKey`, `exportLinkKeyByIndex`) are not formatted
(`HostError::UnexpectedResponse` shows their frame ID only), the restore
data's `Debug` leaves the keys out, and a test checks the log lines of an
export and restore for the keys it used.

## Diagnostics

The EmberZNet counters (`readCounters`, or `readAndClearCounters` with
reset) by name, the NWK frame counter, and host counters: ASH frames,
retransmissions, ACKs, NAKs, CRC and other bad frames, discarded and stale
RSTACKs, XOFF; EZSP commands, command timeouts, callbacks, callbacks with
trailing bytes, bad frames and unexpected responses; NCP overflows, sessions, failed starts,
devices left, route records, GP frames ignored; the UART driver's overruns
and line errors (`Transport::line_errors`); and the last session start,
phase by phase (`start_ms`, `start_reset_ms`, `start_version_ms`,
`start_config_ms`, `start_setup_ms`, `start_network_ms`, `start_rest_ms`).
The same, with the configuration values that did not fit, is in
`EzspOptions::link` (`LinkReport`, refreshed about once a second) for a
firmware console: `hub` on the Dongle Max.

## Sleepy devices

The engine queues a command for a sleepy end device that is not awake
(nothing heard from it in the last 5 s) and sends it when the device is
heard from: any frame, or the coordinator's report of its poll,
`CoordEvent::ChildPoll` (issue #259: until then the EZSP backend never
reported polls, so a sleepy device that sends no reports never got its
queued commands). With `POLL_HANDLER_CALLBACK` (above) the NCP sends
`pollHandler` (0x0044) for every data poll of one of its children:

| EZSP | `pollHandler` parameters |
|---|---|
| 8–10 (Gecko SDK 4.0.2 – 4.2.1) | `childId` (u16) |
| 11–18 (Gecko SDK 4.2.2 – Simplicity SDK 2025.6.3) | `childId` (u16), `transmitExpected` (bool) |

It becomes `ChildPoll { nwk: childId, ieee, frame_pending:
transmitExpected }`, a hint as ZRHP's `EVT_CHILD_POLL`: `ieee` when the
backend's address cache knows the child (from its join or a frame; else
the engine finds the device by its short address), `frame_pending` false
on EZSP 8–10. With `frame_pending` the NCP is delivering a frame already:
reported at once, and the engine sends nothing. A poll without a frame
for the child is reported **2 s after it came**, and polls meanwhile and
in the second after a report are coalesced: a child in fast poll polls
four times a second. It is reported **only for a child whose polls come
within the hold**: its previous poll came at most the hold plus the 2 s
less a second before (31 s with a 30 s hold; polls under 100 ms apart, a
retried Data Request or the polls that fetch pending frames, count as one).
A child's first poll only measures. As many children are tracked as the
stick's child table holds (`MAX_END_DEVICE_CHILDREN` as read back, 32 if
it does not say), up to 64 (12 B each, 768 B at most, grown as children
poll; no allocation per poll): only the stick's own children send
`pollHandler`, so every one keeps its interval. Were more to poll, the one
that polled least recently would be forgotten and measured again.

`pollHandler` comes after the NCP answered the poll, so what the engine
sends then waits in the NCP for the child's next poll, at most
`INDIRECT_TRANSMISSION_TIMEOUT` from the send. The hub asks for 30 000 ms, EmberZNet's
maximum (`EMBER_MAX_INDIRECT_TRANSMISSION_TIMEOUT`, "larger values will
cause rollover confusion"; the ZigBee PRO default 7680 ms is shorter than
a typical long poll; an NCP that refuses 30 000 keeps the longest of the
fitted values it takes, listed with the fitted capacities). For its own
sleepy children EmberZNet also extends the interval between APS retries
of an acknowledged unicast by that hold (`emberSetExtendedTimeout`,
`message.h`), so each try waits for a poll again. The backend's deadline
for a request the engine marks for a sleepy device (`extended_timeout`)
is therefore `confirm_timeout` plus three holds (60 + 90 s): the
`messageSentHandler` of the last try decides `Delivered` or
`NotDelivered`, not a deadline while the NCP still holds the frame (which
would end `Unknown` and could send it twice). The engine's own response
timeout does not run while the request is in flight.

Why the 2 s: on hardware (EmberZNet 7.1.1, EZSP 9, and a zigbee-rs sleepy
end device whose long poll came every 30.00–30.01 s), an Identify released
right at a poll was not pending at the next poll (the hold had ended just
before it) and went one poll later, 60 s after the release, from
EmberZNet's APS retry (the hub sent it once; the NCP counted one MAC
failure and one APS success). Released 2 s after the poll, the hold
covers a next poll up to about 32 s later: with the delay, the same device
got an Identify queued while it slept at the poll after the releasing one
(sniffer: Frame Pending set, the Identify ahead of the APS ACKs of reports
the device sent just before that poll, so it was held already).

What this means for a device: one that long-polls at most every ~31 s
gets a command queued while it sleeps at the poll after the one that
released it. One that polls less often (a keep-alive every few minutes)
is not reported: the engine releases its queue at a reported poll and
counts a frame the stick drops after the hold as one of the request's
tries, so such a device's commands would fail after a few polls (2–3
tries). Its commands wait for a frame from it instead (its report or
announcement), as before #259, and go out at the poll after that. A release by a frame from the device (a report) is not
delayed: right after its report the device polls, so its next poll may
come just after the hold, and the command goes a poll later from the APS
retry. A frame not delivered goes back to the device's queue for its
next wake-up, up to the engine's tries.

## Not verified, known gaps

- Beyond what ran on the Dongle Max (the session start, capacities,
  permit join, joins and interviews, a backup and a same-network restore:
  above and Follow-ups 6), everything behavioural is checked against the
  simulator only: callback
  ordering and timing, error statuses of a real NCP (table index past the
  end, key not exportable, no network), whether NETWORK_OPENED/CLOSED
  follow `permitJoining`, CHANNEL_CHANGED after a channel change of the
  coordinator itself.
- `sendMulticast.broadcastAddr` (EZSP ≥ 14) is 0xFFFD; undocumented.
- The XOFF timeout (1 s) and the 10 ms UART slice are choices.
- Leaves: `trustCenterJoinHandler` DEVICE_LEFT becomes
  `CoordEvent::DeviceLeft` with `rejoin: None` (the trust center's update
  does not say, and a router reports a child it lost the same way); the
  engine keeps the device, unavailable with the reason `left` until it is
  heard again. The ZRHP adapter emits it from `EVT_DEVICE_LEFT` with
  `rejoin` when the NCP heard the device's own Leave (reason 1) and
  `aged_out` for reason 4 (a child timeout). A DENY_JOIN decision
  becomes `CoordEvent::JoinDenied` (the network log's refused joins).
- `TxOptions::extended_timeout` only lengthens the backend's deadline
  ("Sleepy devices"); `setExtendedTimeout` is not sent (EmberZNet extends
  the retries for its own sleepy children by itself, not for another
  router's).
- `pollHandler` and the 30 s hold ran on one EmberZNet 7.1.1 (EZSP 9)
  stick only ("Sleepy devices"); EZSP 11+ (`transmitExpected`) and the
  spacing of APS retries to a sleepy child beyond the one observed are
  from the SDK sources.
- Beacons of an active scan carry no sender address (0xFFFF).
- Child table entries have no time since the last poll (0).
- Backup and restore (an export and a same-network restore ran on the
  lab unit, not checked frame by frame; with 0.4.1 a same-network restore
  wrote a start on a 0x1000 boundary and the NCP resumed 0x2001 above it
  after the second reset, one 0x1000 step above the model, the safe side; its counter was
  at or above the start 1 and 5 min later, a sleepy end device reported
  and answered reads after it, a normal reboot resumed ahead; the rest
  from the simulator):
  whether the stock "1.0.0" image has
  the token interface (`getTokenData`) and which key it takes (creator or
  NVM3 key); `getValue(APS_FRAME_COUNTER)` does not answer on the lab
  unit's 7.4.5 (backups have no TCLK section, restores add 2²⁰); the statuses for a key table index without an
  entry and for `setMfgToken` over a written token; whether
  `setValue(NWK_FRAME_COUNTER)` is refused with a network up; the
  precedence of the restored-EUI64 token over the custom EUI-64; that
  `formNetwork` ignores `nwkUpdateId` and that `setChildData` leaves the
  child table flags 0x00 (bellows' findings, modelled); the child table
  entry's layout (bellows'); the status of a TX power `formNetwork`
  refuses; and that `setChildData` children are kept across the reset.
- Z2M interop: whatever byte order zigbee-herdsman's ember adapter writes
  `extended_pan_id` and `coordinator_ieee` in, the hub reads Z2M files
  exactly as zigpy (and so ZHA's backup upload) does: big-endian, no
  detection or swap (zigpy's Z2M handling is `internal.date`, unpadded
  NWK addresses, the optional `is_child` and the default TCLK; its own
  test reads a zigbee-herdsman file so). A Z2M file moves to the hub as it
  moves to ZHA. Not checked with a real Z2M ember file.

## Follow-ups

1. Done here: network backup and restore (OCB), "Backup and restore"
   above; its hardware checks are part of 6.
2. Done: Green Power, in the hub's own sink; the NCP's sink and proxy
   tables are not used. Run on the Dongle Max (EmberZNet 9.1.0).
3. NCP firmware update: done outside the backend. The gateway firmware
   parks the backend, resets the EFR32 into its Gecko bootloader through
   the board's lines and sends the GBL over XMODEM-CRC (`hub_core::gecko`;
   `launchStandaloneBootloader` is not used). Still open: reporting it as
   the backend's capability (`FwUpdateMethod::GeckoXmodem`).
4. Force removal: done for routers of the neighbor table
   (`removeDevice` to the router itself) and key table entries; an APS
   Remove-Device to the parent of another router's sleepy child (the
   parent from `trustCenterJoinHandler`) and `removeChild` on EZSP ≥ 14
   for an unreachable child of the coordinator are still open.
5. Done in H2: the Dongle-M firmware on this backend (`firmware/gateway`:
   the UART transport on the ESP32, the hub app, its records in the
   claimed `files` region; `docs/dongle-max.md`). Done in H1: the hub-app
   `ezsp` feature, the `NcpNv` ownership decision, the TX power kept
   across restarts.
6. HIL on the Dongle Max, still open: XON/XOFF on the 115 200 Bd line, key
   export, channel change, callback bursts, more devices; backup and
   restore (the open points of "Not verified", a Z2M ↔ hub move with real
   devices, the one-time IEEE token on a spare dongle) (done: session
   start, capacities, permit join, join and interview of a sleepy end
   device).

## Sources

- UG101 (ASH) §2–§7 and the UG100 successor "Simplicity SDK EZSP Reference
  Guide" §2–§10 on docs.silabs.com (9.1.2); the AN706 successor for flow
  control and reset.
- Gecko SDK 4.4.6 (EZSP 13): `ezsp-enum.h`, `command-functions.h`,
  `ezsp-frame-utilities.{c,h}`, `ember-types.h`, `error-def.h`,
  `sl_status.h`, `ezsp.c`, `zigbee-security-manager-types.h`,
  `zigbee-device-stack.h` (`emberChannelChangeRequest`), the
  `network-creator-security` and `concentrator` plugins.
- Simplicity SDK 2024.6.0, 2024.12.0, 2025.6.0, 2025.6.3 (EZSP 14–18): the
  same generated files and `sl_zigbee_types.h`.
- Gecko SDK 4.0.2 (EZSP 8), 4.1.0 and 4.1.3 (9), 4.2.1 (10), 4.2.4 (11),
  4.3.1 (12): `ezsp-protocol.h`, `ezsp-enum.h`, `command-functions.h`,
  `ezsp-frame-utilities.{c,h}`, `ember-types.h`; 4.1.1, 4.2.0, 4.2.2 and
  4.2.3 `command-functions.h` for `pollHandler`; 4.4.2
  `ember-configuration-defaults.h` and `message.h` for the indirect hold
  and the extended retry timeout.
- EmberZNet 7.4.5 API reference, `token-stack.h` (docs.silabs.com): the
  creator codes and NVM3 keys of `STACK_RESTORED_EUI64` and
  `STACK_NETWORK_MANAGEMENT`, `tokTypeStackNetworkManagement`.
- Behaviour, not code: bellows (`zigbee/application.py`
  `write_network_info`, `ezsp/__init__.py` `write_custom_eui64`,
  `ezsp/v4`–`v13`: which key frames each version uses), zigpy (`backups.py`: `counter_increment` 10 000, the OCB
  conversion), zigbee-herdsman (`adapter/ember/adapter/emberAdapter.ts`,
  `utils/backup.ts`); GitHub `dev`/`master`, November 2026.

Numeric facts only (IDs, values, field order); no code was taken from the
SDK or from GPL hosts.
