**English** | [Русский](znp-backend.ru.md)

# ZNP coordinator backend

`hub_znp::coord` (feature `coord`, on by default) is the hub's coordinator
backend for TI Z-Stack 3.x.0 coordinator firmware ("ZNP"): `hub-coord`'s
`Coordinator` and `NetworkAdmin` over the TI Monitor and Test (MT) host of
`hub-znp`. Design: `docs/coordinator-boundary.md` §2, §3, §5; it follows
the EZSP backend (`docs/ezsp-backend.md`) wherever the two stacks allow.

**Status: host-tested** against the simulated Z-Stack NCP of
`hub_znp::sim` (the backend's own tests and the hub-app scenario suite on
every backend), and **run on one CC2652P USB stick** (SONOFF ZBDongle-P,
Koenkk's Z-Stack 3.x.0 coordinator 20250321) from `hubctl` on a Mac: the
session, forming, resuming, permit join, groups, TX power, energy scan,
channel change, tables, backup, and a restore onto the stick ("On a
CC2652P stick" below). Since then devices have joined such a stick, and
Green Power switches were paired through a router. In a firmware
image, `zrh-lite-znp` 0.5.0 ran on testers' HamGeek HMG-01 Plus units
(CC2652P7, Z-Stack 20240710): boot, the ZNP session, Ethernet, the web UI
and a paired device (`docs/coordinator-profiles.md` §2,
`docs/hmg01-plus.md`). The Linux daemon runs it on a serial port or over
TCP (a remote radio, `docs/remote-radio.md`), and its `auto` finds a
Z-Stack radio ("Auto detection and `--probe`"). Firmware images with it:
`zrh-lite-znp` (the lite edition for the HMG-01 Plus's CC2652P7,
`docs/lite-edition.md`), `zrh-zbbp` (SONOFF Zigbee Bridge Pro),
`zrh-gw90` (AVATTO GW90-TI) and `zrh-mp10` (SONOFF Dongle-MP10): each runs on
at least one user's gateway. The SLZB-06's TI models still need
an image ("In the firmware").

Contents: [Targets](#targets) · [Versions](#versions) ·
[Transport](#transport-and-finding-the-ncp) ·
[Auto detection](#auto-detection-and---probe) · [Over TCP](#over-tcp) ·
[Session start](#session-start) · [Watchdog](#ncp-health-watchdog) ·
[Forming](#forming-and-leaving) · [Requests](#requests) ·
[Indications](#indications) · [Network operations](#network-operations) ·
[Capabilities](#capabilities) · [Backup and restore](#backup-and-restore) ·
[In the hub app](#in-the-hub-app) · [In the firmware](#in-the-firmware) ·
[On a CC2652P stick](#on-a-cc2652p-stick) ·
[Known gaps](#not-verified-known-gaps) · [Sources](#sources)

## Targets

The popular LAN coordinators with a TI radio run Koenkk's Z-Stack
coordinator builds (`Z-Stack_3.x.0` of `Koenkk/Z-Stack-firmware`):
CC2652P/P7/R/RB, CC1352P/P7 and CC2674P10 boards such as the SMLIGHT
SLZB-06 family, the SONOFF Dongle-MP10 and the UZG-01 / HMG-01 Plus
(their radio over TCP: `hub-link`'s ZNP transport, "Over TCP" below). The
UART runs at 115 200 Bd without flow control (the builds' default).

## Versions

| Firmware | `SYS_VERSION` product | Backend |
|---|---|---|
| Z-Stack 3.x.0 (CC26x2/CC13x2/CC2674, 32-bit ARM, aligned NV structures) | 1 | supported; builds before 20240710 run with a warning (`ZnpOptions::accept_old_builds`, default on; off refuses them) |
| Z-Stack 3.0.x (CC2530/CC2531 3.0 builds) | 2 | refused (`SessionEvent::Incompatible`) |
| Z-Stack Home 1.2 (CC2530/CC2531) | 0 | refused |
| a 3.x.0 build with packed structures (`UTIL_ASSOC_FIND_DEVICE` entry of 28 bytes) | 1 | refused: the NV layouts here are the aligned (36-byte) ones |
| any firmware without a build revision (none in `SYS_VERSION`, or 0: a vendor's own, such as SONOFF's on the Zigbee Bridge Pro, MT 2.7.11; TI's unmodified sample) | any | refused, whatever `accept_old_builds`; the message names a coordinator build to flash |

The build date is `SYS_VERSION`'s code revision (Koenkk's builds:
`YYYYMMDD`). Version-dependent behaviour: the coordinator is sent its own
permit join on builds before 20210708 (they do not apply a broadcast to
themselves); child aging (`NWK_CHILD_AGE_ENABLE`) is on from 20230507,
off before (it removed Xiaomi end devices).

## Transport and finding the NCP

MT frames: `SOF 0xFE, LEN (≤ 250), CMD0, CMD1, DATA, FCS` (XOR of
`LEN..DATA`); `CMD0 = type << 5 | subsystem` (SREQ 1, AREQ 2, SRSP 3).
One SREQ is outstanding at a time and its SRSP is matched by subsystem
and command; AREQs (indications) that arrive meanwhile are queued in
order. Timeouts (`HostConfig`): 6 s per SREQ, 40 s for the slow ones (BDB
commissioning, NV item creation), 1 s per `SYS_PING`, 10 s for a reset.
An `RPC_ERROR` SRSP means the NCP does not know the command.

Finding the NCP (`ZnpHost::connect`): stale input discarded, then
`SYS_PING`; unanswered, a hardware reset through the transport's reset
line (a board's RST GPIO; on a USB stick wired for TI's ROM bootloader,
RTS → RESET and DTR → the backdoor pin: DTR released, RTS pulsed, 150 ms
steps, as zigpy-znp and zigbee-herdsman do) and pings for up to 6 s;
still unanswered, the CC253x bootloader skip byte `0xEF` 256 times (as
zigpy-znp: Z-Stack's MT receiver takes LEN + 3 bytes after an SOF as one
frame before it looks for the next SOF, so another host's bytes can leave
it waiting for up to 258 more) and pings for 3 s. Then `SYS_VERSION`.

After an SREQ timed out its SRSP may still come (a TCP bridge's buffers,
a stalled connection, a stack that answered late) and would answer the
next SREQ of the same command: until a `SYS_PING` is answered, each SREQ
is preceded by one (`ZnpHost::call_with`). Z-Stack answers in order, so a
late SRSP arrives before the ping's and is dropped as stray; without an
answer to the ping the request is not sent (a timeout). The ping's answer
does not count as an SREQ answered for the NCP health watchdog.

## Auto detection and `--probe`

`hub_app::backend::select::probe_znp`, on hosts whose radio may be a TI
one (`Prober::znp`: the Linux daemon's `auto` and `--probe`, `hubctl
probe`, a remote radio's `auto` in images with the ZNP backend; never the
Dongle-M's MG24): `SYS_PING` for a second (6 s after a reset line, while
Z-Stack boots), else 256 bootloader skip bytes (they also end a frame the
ZRHP probe's bytes may have left Z-Stack's MT receiver in) and pings for a
second more,
then `SYS_VERSION` and `SYS_GET_EXTADDR`. Nothing is written, and neither
`SYS_RESET_REQ` nor the DTR/RTS lines are used (DTR asserted at a reset
holds a CC2652 in its ROM bootloader). `auto` asks Z-Stack after EmberZNet
and zigbee-rs, first when it answered last time; the bytes of each probe
are noise to the other firmwares (the module's notes in `select.rs`). Any
Z-Stack is reported, with `SYS_VERSION`'s fields (`product`,
`product_name`, `transport`, `major`, `minor`, `maint`, `revision`) in the
detection's `identity` and `--probe`'s JSON; the backend then refuses what
it does not run. The session names its firmware the same way in `hub/info`
`ncp_fw` and `network/info` `ncp.fw`: `Z-Stack 3.x.0 20250321 (MT 2.7.1,
transport 2)`.

## Over TCP

`ZnpOptions::remote` (`hub-link`'s `TcpLink`, `hub_link::znp::attach` for
the link's warnings): the radio behind a serial-over-TCP bridge (an
SLZB-06/-06P7, UZG-01 or XZG with Z-Stack firmware, ESPHome's
`stream_server`, `socat`). MT has no link layer: a dropped connection is a
silent NCP (requests time out with the usual 6 s and 40 s, which a bridge's
buffering needs), the NCP health watchdog holds while the link is down,
and there is no reset line, so its reset is `SYS_RESET_REQ`. After each
new connection the worker checks that the NCP kept the session
(`SYS_GET_EXTADDR`: the same IEEE; `UTIL_GET_DEVICE_INFO`: still
`DEV_ZB_COORD` with the network up; the NIB and the active key in NV: the
session's extended PAN ID, PAN ID, channel, key sequence and key ID, or
still no network; then `AF_REGISTER` of the hub endpoint answered
`APS_DUPLICATE_ENTRY`): a Z-Stack that restarted while the bridge was away
lost its endpoints and ZDO callbacks with its `SYS_RESET_IND`, and gets a
new session; so does one on which another host (Zigbee2MQTT, ZHA, which
register endpoint 1 too) formed or restored another network meanwhile, and
another radio. The new session's ownership report keeps another network's
records closed (read-only), as at a start. The ownership checks are the
serial ones (`NcpNv`: a radio with another network keeps the records
closed). Tests: `crates/hub-link/tests/loopback.rs` (the simulated stick
behind a loopback bridge), `firmware/linux/tests/tcp_radio.rs`,
`tools/hubctl/tests/remote_znp_e2e.rs`.

## Threading

As the EZSP backend: one worker thread (`znp-worker`) owns the host and
the UART; `submit` queues and returns; events go to the application's
bounded queue, and while it is full the worker stops taking indications
(MT has no flow control: the host's queue holds them, the oldest are
dropped and counted when it is full). Administration (`ZnpAdmin`) runs on
the application's job threads and hands its work to the worker.

## Session start

1. Find the NCP, check the version and the structure alignment.
2. The stack settings in NV, written only when they differ (zigpy-znp's
   `_write_stack_settings`):

   | NV item | Value | Why |
   |---|---|---|
   | `LOGICAL_TYPE` (0x0087) | 0 | coordinator |
   | `CONCENTRATOR_ENABLE` (0x0032) | 1 | many-to-one routing |
   | `CONCENTRATOR_DISCOVERY` (0x0033) | 120 s | route request interval |
   | `CONCENTRATOR_RC` (0x0036) | 1 | route cache |
   | `SRC_RTG_EXPIRY_TIME` (0x0038) | 255 | source routes do not expire |
   | `NWK_CHILD_AGE_ENABLE` (0x0098) | build ≥ 20230507 | see "Versions" |
   | `BCAST_DELIVERY_TIME` (0x0030) | 30 (3 s) | |
   | `ZDO_DIRECT_CB` (0x008F) | 1 | ZDO frames to the host |

3. A soft reset (`SYS_RESET_REQ`, `SYS_RESET_IND`).
4. A network stored in NV (the NIB has a channel and the network key,
   `BDBNODEISONANETWORK` = 1) is resumed: `ZDO_STARTUP_FROM_APP`, then
   `ZDO_STATE_CHANGE_IND` 9 (started as coordinator), then the NIB read
   until it shows the network. Without one nothing is started
   (`ZDO_STARTUP_FROM_APP` would form a network from whatever NV holds):
   `NetworkOwnership::NoNetwork`.
5. With a network: `AF_REGISTER` of every hub endpoint (a duplicate is
   success) and `ZDO_MSG_CB_REGISTER(0xFFFF)`: every ZDO frame reaches the
   host raw (`ZDO_MSG_CB_INCOMING`), as zigpy-znp does. Without a network
   both wait until forming brought it up: on the CC2652P stick a
   formation with an endpoint registered reported the coordinator started
   57 to 93 s after the commissioning request, 3.5 to 11 s without one
   (four runs on a quiet channel). The simulator reproduces the delay
   (`sim::FORMATION_WITH_ENDPOINTS_MS`), so a regression fails the tests.
6. `SYS_GET_EXT_ADDR`; with the network up, the NIB, the active network
   key (`NWK_ACTIVE_KEY_INFO`: its key ID for the ownership tag) and the
   NWK frame counter (`NWK_SEC_MATERIAL_TABLE`) are read and the
   operator's TX power applied.

Then `CoordEvent::Ownership`, `SessionEvent::Up` with a new epoch and,
with a network up, `NetChange::Up`. An unprompted `SYS_RESET_IND` or a
UART failure ends the session: `SessionEvent::Down`, every request on the
NCP ends `Unknown(DeliveryUnknown)`, and a new session starts at once,
then with a growing delay (1 s to 30 s).

## NCP health watchdog

As the other backends (`hub_coord::watchdog`, device-support 14.6),
`ZnpOptions::watchdog`, on by default. Once a second the worker's loop
(never inside a job) feeds it the SREQs the NCP answered (`sreq_answers`,
an `RPC_ERROR` too) and those without an SRSP (`sreq_timeouts`; counted
only with the session up: the pings of a session start meet a Z-Stack
that boots for about 4 s after a reset), the session and the network
(`NotReady` while the session is down or not ready, or a stored network
is not up), and its holds: a formation, a network reset or a restore
(also across the NCP reset in the middle of the job), an energy scan, a
channel change, a backup, the board's line busy (`NcpLine::busy`: an NCP
updater has the UART). Its keepalive is `UTIL_GET_DEVICE_INFO` (the
stack's state; `SYS_PING` is answered by MT alone). A reset goes through
`ZnpOptions::line` (the board's reset line), else the transport's
(`Transport::reset_radio`: a stick's RTS, the board's NCP reset GPIO),
else `SYS_RESET_REQ`; the new session then waits 5 s
(`SYS_RESET_IND` came 3.6 to 4.4 s after a CC2652P's reset line), so its
first ping does not find Z-Stack booting and reset it a second time. Its
memory (the backoff) is kept across hub restarts through
`ZnpOptions::watchdog_store` (the app's records, `znp/watchdog`); its
report is `NetworkAdmin::watchdog` and `network/diagnostics` `watchdog`.

## Forming and leaving

`form`: refused over a stored network. The NV is cleared
(`HAS_CONFIGURED_ZSTACK1/3`, zigpy-znp's migration item and
`BDBNODEISONANETWORK` deleted, `STARTUP_OPTION` = clear state and
configuration) and the NCP reset (a new session, which must report no
network). Then the commissioning items (zigbee-herdsman's
`updateCommissioningNvItems`): `CHANLIST`, `PANID`, `EXTENDED_PAN_ID`,
`APS_USE_EXT_PANID`, `PRECFGKEYS_ENABLE` = 0, `PRECFGKEY`, `LOGICAL_TYPE`;
`APP_CNF_BDB_SET_CHANNEL` (primary: the mask, secondary: none),
`APP_CNF_BDB_START_COMMISSIONING` (network formation), the wait for
`ZDO_STATE_CHANGE_IND` 9 (`ZnpOptions::formation_timeout`, 120 s;
zigbee-herdsman waits 100 s), the NIB settled, the endpoints registered
and `HAS_CONFIGURED_ZSTACK3` written. Z-Stack picks the channel of the
mask by an energy scan when it has several.

A formation that reports the coordinator started only after the request
gave up (an `Err(Timeout)` that says it may still start) is taken up when
it does: the endpoints are registered and the network reported.

`leave_reset`: the network's NWK frame counter is kept as a floor for a
later restore, the NV cleared as above and the NCP reset; the new
session must report no network. Z-Stack announces no NWK leave here:
`announce` has no effect.

## Requests

| Request | MT | Outcome |
|---|---|---|
| APS unicast | `AF_DATA_REQUEST_EXT` (NWK address mode; an IEEE destination resolved from joins, announcements or `UTIL_ADDRMGR_EXT_ADDR_LOOKUP`, else the IEEE mode), radius 30, `SUPPRESS_ROUTE_DISC_NETWORK`, `ACK_REQUEST` with the APS ack | SRSP: `Accepted` or `Refused` (`MEM_ERROR`, `BUFFER_FULL`, `MAC_NO_RESOURCES`: `Busy`); `AF_DATA_CONFIRM` (endpoint, transaction ID): success → `Delivered` with the ack, else `Sent`; `APS_NO_ACK`, `MAC_NO_ACK`, `NWK_NO_ROUTE`, `NWK_NO_ACK`, `MAC_TRANSACTION_EXPIRED` → `NotDelivered(NoAck)`, other failures `NotDelivered` with the status, and a route discovery (`ZDO_EXT_ROUTE_DISC`) after a no-route or MAC failure |
| APS broadcast (0xFFFC/D/F) | `AF_DATA_REQUEST_EXT`, broadcast mode | `Sent` (no confirm) |
| APS group | `AF_DATA_REQUEST_EXT`, group mode | `Sent` at once; the late confirm is swallowed |
| ZDO (source endpoint 0) | `AF_DATA_REQUEST_EXT` to endpoint 0 with the engine's own sequence number (zigpy-znp's raw ZDO path) | `Sent`: Z-Stack gives ZDO no confirm |
| group membership | `ZDO_EXT_ADD_GROUP` (a duplicate is success; `APS_TABLE_FULL` refused), `ZDO_EXT_REMOVE_GROUP` (not a member: success) | in NV: kept across resets |
| permit join | `ZDO_MGMT_PERMIT_JOIN_REQ` to 0xFFFC (mode 0x0F), the coordinator too before 20210708; to one router: that router's `ZDO_MGMT_PERMIT_JOIN_RSP` | `permit_join_s` from the request (no `ZDO_PERMIT_JOIN_IND` came on the stick) |
| install codes ([install-codes.md](install-codes.md)) | `APP_CNF_BDB_ADD_INSTALLCODE` format 2 (the derived key) when a code is added, `ZDO_REMOVE_LINK_KEY` when it is removed or expires (not once its device joined); install codes only: `APP_CNF_BDB_SET_JOINUSESINSTALLCODEKEY` while the window lasts | `install_codes`, `install_code_only` |
| device removal | the address is forgotten; `ZDO_EXT_SEC_APS_REMOVE_REQ` through the parent when a router parented it, `ZDO_REMOVE_LINK_KEY`; the engine sends Mgmt_Leave_req itself | |
| device inventory | the address manager (extended NV `ADDRMGR`, one read per entry: 285 entries on Koenkk's builds) | |
| Green Power | the hub's own sink ([device-support.md §13.1](device-support.md#131-division-of-work-with-the-ncp)) through endpoint 242 (`AF_REGISTER`, `ZDO_EXT_ADD_GROUP`) | tunnelled frames only: build 20250321 reports no GPDF the coordinator hears itself (0 of all kinds tried, against 30 of 30 inter-PAN controls) |
| coordinator manufacturer code ([coordinator-boundary.md §2.8](coordinator-boundary.md#28-coordinator-manufacturer-code-while-lumi-devices-join)) | refused (`CoordError::Unsupported`): Z-Stack's node descriptor is compiled in (`ZDConfig.c`), no MT command or NV item sets it. Koenkk's coordinator firmware answers LUMI devices `0x115F` by itself | `manufacturer_code` false |

In flight: at most 16 unicasts wait for their `AF_DATA_CONFIRM`
(`ZnpOptions::max_in_flight`, zigpy-znp's value for the aligned builds),
the rest in the worker's FIFO; the hub's pump also holds one request per
destination. A confirm is matched by its endpoint and transaction ID
(`AF_DATA_CONFIRM` names nothing else); an inflight entry is registered
before the queued indications are dispatched, because the confirm may
arrive queued behind the SRSP. The largest payload is 82 bytes
(`max_asdu`; no APS fragmentation): larger ones are refused at `submit`.
A confirm that never comes ends the request `Unknown` after
`confirm_timeout` (60 s).

## Indications

- `AF_INCOMING_MSG` / `AF_INCOMING_MSG_EXT` → `ApsIndication` (profile of
  the registered endpoint, LQI; Z-Stack reports no RSSI:
  `ApsIndication::RSSI_UNKNOWN`; `MacSrcAddr` as `last_hop` of a unicast,
  for the passive network map, [network-map.md](network-map.md));
  loopbacks from 0x0000 are dropped (counted).
- `ZDO_MSG_CB_INCOMING` → a ZDO indication (sequence number + payload,
  the LQI of the source's last AF frame); the coordinator's own dropped.
- `ZDO_TC_DEV_IND` (short address, IEEE, parent) → `DeviceJoined` and
  its parent. Z-Stack sends it for every device its trust center admits:
  an association, and also a secured rejoin (through a router: the
  router's Update-Device with `APSME_UD_STANDARD_SECURED_REJOIN` →
  `ZDSecMgrDeviceJoin`; a child of the coordinator: `NWK_ASSOC_REJOIN_SECURE`
  → `ZDSecMgrNewDeviceEvent`; both end in the `ZDO_TC_DEVICE_CBID`
  callback, `zd_sec_mgr.c`) and a trust center rejoin. Neither it nor the
  Device_annce (capabilities only) says which. An association needs
  joining open where the device attaches, so the backend reports
  `Association` only within a joining window it knows of, and up to 10 s
  after it closed (the admission is reported after the key transport):
  for a child of the coordinator (parent 0x0000) the coordinator's own
  window (`permit_join` to all or to the coordinator, or
  `ZDO_PERMIT_JOIN_IND`; an NCP reset ends it), for a router's child a
  router window the backend opened (to all, or to one router: for the
  requested time, at most 254 s), for an unknown parent either. Otherwise
  it is a rejoin, reported `SecuredRejoin` (the usual kind; a trust
  center rejoin looks the same): the network log records it as a rejoin
  and counts it, and the app takes a removed device's rejoin for a
  pairing only while joining is open (else it is asked to leave again).
  Z-Stack reports no refused join.
- `ZDO_END_DEVICE_ANNCE_IND` and the raw Device_annce (`MSG_CB` 0x0013)
  are one announcement (deduplicated within 3 s).
- `ZDO_LEAVE_IND` → `DeviceLeft` with its rejoin flag; the coordinator's
  own and leave requests ignored. Z-Stack sends it for a NWK Leave it heard
  (`ZDO_LeaveInd`), not for a router's Update-Device "device left", so a
  device that leaves without rejoin is removed from the hub
  ([device-support.md, 4.6](device-support.md#46-availability)).
- `ZDO_STATE_CHANGE_IND`: 9 → network up (read again), 0/1 → down.
- `ZDO_SRC_RTG_IND` (the coordinator, a concentrator, stored a device's
  Route Record) → `RouteRecord` (the passive network map), counted.
- `APP_CNF_BDB_COMMISSIONING_NOTIFICATION`, `ZDO_CONCENTRATOR_IND`:
  logged and counted. A Green Power AREQ is ignored and counted; none was
  ever seen.

## Network operations

| Operation | MT |
|---|---|
| energy scan | `ZDO_MGMT_NWK_UPDATE_REQ` to the coordinator (scan duration ≤ 5), answered by `ZDO_MGMT_NWK_UPDATE_NOTIFY` or the raw Mgmt_NWK_Update_notify; network up only. Energy → dBm is an estimate (`energy_to_rssi`) |
| channel change | two raw Mgmt_NWK_Update_req broadcasts (0xFFFF, update ID + 1), then `ZDO_MGMT_NWK_UPDATE_REQ` to the coordinator; the NIB is read until it shows the channel; the TX power is applied again |
| TX power | `SYS_SET_TX_POWER`; the operator's value is applied in every session |
| neighbor and route tables | Mgmt_Lqi_req / Mgmt_Rtg_req to the coordinator (MT ZDO requests), page by page (3 neighbors, 10 routes a page); each page is taken only from the answer with its start index; inactive routes left out |
| active scan | unsupported (Z-Stack scans for beacons only while it is on no network) |
| diagnostics | the host's counters (frames, SREQs, answered SREQs, timeouts, callbacks, resets, loopbacks, session start times), the NWK frame counter and the watchdog |

Z-Stack reports every ZDO response twice: `ZDP_IncomingData`
(`zd_profile.c`) posts the raw frame to the MT task
(`ZDO_SendMsgCBs`, `ZDO_MSG_CB_INCOMING`), then `MT_ZdoDirectCB` sends the
response's own AREQ (`ZDO_MGMT_*_RSP`, `ZDO_MGMT_NWK_UPDATE_NOTIFY`) at
once, so the raw copy follows about 7 ms later. A request to the
coordinator itself (a table page, an energy scan) or a router's permit
join takes the first copy; the other one, which arrives while the next
request already waits, is dropped once (within 1 s) instead of answering
it, and a table page also has to carry the start index it asked for.
The simulator sends the raw copy 8 ms after the AREQ
(`sim::MSG_CB_LAG_MS`), so the tests meet the twin as the stick does.

## Capabilities

| Capability | ZNP |
|---|---|
| `max_in_flight`, `max_asdu` | 16, 82 |
| fragmentation | no |
| group membership | yes; table size unknown (`APS_MAX_GROUPS` is not reported): `tables.multicast` none |
| Green Power | the hub's sink (`gp.host_sink`); not `gp.direct`: a router with a proxy is required |
| manufacturer code | no (`manufacturer_code` false) |
| coexistence (PTA) | no |
| radio | energy scan, channel change, TX power (range unknown); no active scan |
| backup | export (keys included), restore |
| firmware update | not through the backend (`fw_update: None`): the gateway firmware writes the TI radio through its ROM serial bootloader (`hub_core::tibsl`, `firmware/gateway/src/tiflash.rs`, the lite edition's boards) |
| diagnostics | yes |
| ownership | `NcpNv` (the NCP keeps the network; the hub's tag decides) |

## Identity and ownership

As EZSP: `OwnershipModel::NcpNv`. The identity is the NIB's extended PAN
ID, PAN ID and channel, the coordinator IEEE and the active network key's
key ID; the hub's records carry the tag (`hub/owner`, backend `znp`) and
`NcpNvRecords` decides as for EZSP (`docs/coordinator-boundary.md` §2.5,
§2.7).

## Backup and restore

**Export** (zigpy-znp's `load_network_info` semantics): the coordinator
IEEE (rewritable: Z-Stack takes `EXTADDR` from NV), the network (NIB:
PAN ID, extended PAN ID, channel, channel list, update ID, security
level, manager), the active network key and its frame counter (the
`NWK_SEC_MATERIAL_TABLE` entry of the extended PAN ID, else the global
one), the Trust Center link key (ZigBeeAlliance09) and the TCLK seed
(`TCLK_SEED`, `BackupItem::ZstackTclkSeed`; OCB
`stack_specific.zstack.tclk_seed`), and the devices of the address
manager with their link keys: hashed ones (`TCLK_TABLE` entries: key =
the seed rotated by the entry's shift, XOR the IEEE) and unhashed ones
(`APS_LINK_KEY_TABLE` + `APS_KEY_DATA_TABLE`) with their counters; a
child's flag from `UTIL_ASSOC_GET_WITH_ADDRESS`. The OCB export writes
`metadata.internal.znpVersion` 1 (zigbee-herdsman's value for 3.x.0).
The tables are read an entry at a time and only the devices' entries are
kept (`ZnpHost::nv_scan_table`), as for the device inventory: a Koenkk
build has 285 address manager entries and hundreds of slots in its key
tables, which read whole took ~20 KB of heap on a hub without PSRAM
(23 KB on the host; `crates/hub-app/tests/lite_znp_heap.rs`).

**Restore** (zigpy-znp's `write_network_info`): checked first (the
network frame counter starts above the backup's and every counter the
stick's NV holds, plus `nwk_margin`, below 2³²); then the session ends,
the NV is cleared and the NCP reset, a temporary network formed on the
backup's channel (PAN 0xFFFF, random extended PAN ID and key: Z-Stack
creates the network's NV items when it forms one; zigpy-znp forms on
15/20/25, where a noisy channel took minutes on the stick), the NCP
reset again, then written: the NIB (the backup's network, coordinator
0x0000), `EXTENDED_PAN_ID`, `APS_USE_EXT_PANID`, `PRECFGKEY`, `CHANLIST`,
`LOGICAL_TYPE`, the active and alternate key, `TCLK_SEED` (the seed that
fits most hashed keys, else the backup's, else a new one), `EXTADDR`
(the backup's IEEE with `allow_ieee_change`: note `ieee_rewritten`, else
`ieee_kept`), the security material table, the devices (address manager,
hashed TCLK entries with `tx + aps_margin`, unhashed keys in the link key
tables), zigpy-znp's migration item and `HAS_CONFIGURED_ZSTACK3`. A new
session resumes the restored network and it is verified (extended PAN
ID, PAN ID, key); the report gives the NWK frame counter read back.

## In the hub app

- **hub-app feature `znp`** (`dep:hub-znp`): `Backend::znp(transport,
  clock, ZnpOptions, store)` builds the backend with `NcpNvRecords`
  (records in the hub's own store, the TX power the operator set, the
  shared traffic flag, the watchdog's memory `znp/watchdog`), as
  `Backend::ezsp`. With only `znp` the app links
  no hub-ncp, zigbee-zrhp or hub-ezsp (CI checks the tree).
- **`tests_backends` and the migration tests run on every backend**
  (`cargo test -p hub-app --features ezsp,znp`): join, interview, partial
  interviews, reports and commands, remotes bound to group 901, groups
  and permit join, forming where there is no network, removals, imports
  (a Zigbee2MQTT Z-Stack backup with its TCLK seed restored onto the
  simulated stick), and ZNP's own: a backup restored onto a new stick
  (IEEE rewritten, keys and the seed written, the device's link key the
  backup's), a stick reset (the session resumes, traffic flows; after
  a reset into another network nothing queued goes out), and the join
  kinds: with joining closed an admission is a rejoin (logged and counted
  as one; a removed device is asked to leave again), with joining open a
  join, also through a router the backend opened joining on while the
  hub's own window is closed.
- **hubctl**: `--backend znp --sim [--sim-devices] serve` (the simulated
  stick with a network and three devices in its address manager),
  `--backend znp --serial PATH [--baud N] [--no-reset] [--znp-trace]
  serve` (a real stick; `--znp-trace` logs every MT byte), `--backend znp
  --tcp HOST[:PORT] serve` (a remote one) and `(--serial PATH | --tcp
  HOST[:PORT]) probe`.
- **CI**: job "hub-app on the ZNP backend"; hub-znp fmt, clippy (with and
  without features), its tests without the backend (`std` only) and its
  dependency tree (no hub-ncp, zigbee-zrhp, hub-ezsp).
- **Linux daemon** (`zigbee-rs-hub`): `backend = znp` (or `auto`)
  builds `Backend::znp` over the serial port or TCP; `--probe`.

## In the firmware

`zrh-gateway` and `zrh-donglem` have a feature `znp`: it compiles the
backend in; next to `zrhp` the setting `ncp backend znp` (console) then
starts the hub on it, and without `zrhp` (`zrh-lite-znp`, the lite
edition's ZNP image: `firmware/lite-znp`) it is the only backend. Either
way the hub runs it over the board's NCP UART without asking the NCP,
the board's NCP reset line as the hardware reset and the NCP health
watchdog's (`znp::BoardLine`; held while an NCP updater has the UART:
`ncp::watchdog_hold`, in the lite edition while `ncp bsl` has the radio
in its ROM bootloader). With the remote radio (`zrh-donglem`'s default)
it also runs a Z-Stack radio over TCP (Settings › Zigbee radio,
`backend` `znp` or `auto`, "Over TCP"). The lite edition's other ZNP
images build on `zrh-lite-znp`'s features (gateway feature `lite-znp`):
`zrh-zbbp` (SONOFF Zigbee Bridge Pro, with PSRAM, `firmware/zbbp`) and
`zrh-gw90` (AVATTO GW90-TI, its 16 MB table, `firmware/gw90`). The
SLZB-06 family's profiles exist, one
per radio (`hub_core::profile::SLZB_06M`, `SLZB_06MG24`, `SLZB_06P7`,
`SLZB_06_CC2652P`; untested; its image `zrh-slzb06` runs EZSP on the
SLZB-06M's), an image for its TI models (SLZB-06, -06p7) is a
follow-up; the Dongle-MP10 has its own, `zrh-mp10`; the Dongle-M has an MG24 and keeps
EZSP/ZRHP. `tbr-hub` (Thread BR board) does not link hub-znp.

Size on the classic ESP32 (`zrh-donglem`, release, ESP-IDF 5.5.1):

| Image | `.flash.text` | `.flash.rodata` | IRAM, DRAM | App image |
|---|---|---|---|---|
| without `znp` | 2 751 704 | 462 356 | 100 487, 33 828 | 3 332 352 |
| with `znp` | 2 859 208 (+107 504) | 472 436 (+10 080) | unchanged | 3 449 936 (+117 584, 3.5 %) |

`tools/size-report.py` attributes 92.6 KB of code to `hub_znp` (the rest
is the app's generic code instantiated for it); for comparison
`hub_ezsp` 124 KB and `hub_ncp` 109 KB in the same image. The Dongle-M's
`ota_1` slot (6 MiB) keeps 2.7 MiB free.

A Z-Stack radio over TCP, its probe and the check after a reconnect add
11.7 KB of flash (`.flash.text` + `.flash.rodata`) to that build (CI,
`zrh-donglem --features znp`: 3 437 296 → 3 449 016 B): every port is
boxed (`hub_znp::host::DynTransport`: the UART's, the TCP link's, the
probe's), so the backend's code exists once (unboxed, the TCP port's copy
cost 88 KB). The Linux binaries, which run Z-Stack on both a serial port
and TCP, grew by 21 to 31 KB with this (x86_64 4 507 328 → 4 538 184 B,
mips 4 608 460 → 4 633 388 B). Images without `znp` grow only by the
probe's types and `hub/info` `ncp_fw`: 3.8 KB in the Dongle Max image
(3 430 512 → 3 434 336 B), 3.4 KB in the SLZB-06's, 1.3 KB in the Thread
BR images.

## On a CC2652P stick

SONOFF ZBDongle-P (CC2652P, 352 KiB flash, CP2102: RTS → RESET, DTR →
DIO15 backdoor), its earlier image backed up, flashed through the TI ROM
bootloader (hwlab `tibsl`) with Koenkk's
`CC1352P2_CC2652P_launchpad_coordinator_20250321` (the variant Koenkk's
table names for this stick; the CCFG keeps the bootloader and its
backdoor), then driven by `hubctl --backend znp --serial
/dev/cu.usbserial-0001 serve` on macOS:

- **Session**: `SYS_VERSION` product 1, MT 2.7.1, build 20250321; 36-byte
  association entries. The stick does not answer the first pings after
  the port opens (macOS's CP210x driver pulses the lines on open); the
  RTS reset brings it up, its `SYS_RESET_IND` 3.6 to 4.4 s later (hence
  the 6 s window), so a session starts in 5 to 11 s: connect ~5 s, the
  soft reset 1.9 to 3.3 s, `ZDO_STARTUP_FROM_APP` of a stored network
  3.3 s. Koenkk's build already has every stack setting but
  `CONCENTRATOR_DISCOVERY` (60) and `SRC_RTG_EXPIRY_TIME` (10).
- **Resume**: a stored network comes up as `STARTUP_FROM_APP` "restored",
  `STATE_CHANGE_IND` 9, then BDB notifications 13 (network restored) and
  8 (formation failure: normal after a restore, zigpy-znp notes it).
- **Forming**: on a quiet channel in 4 s once the endpoints wait for the
  network (90 s before, with them registered). On a channel with Wi-Fi
  nearby (energy 120/255) 56 s once, and twice not within 150 s in a
  bare MT script: hence the 120 s timeout and the late take-up.
- **Energy scan**: 16 channels in 2.5 s; the channels under the lab's
  Wi-Fi busy. Both `ZDO_MGMT_NWK_UPDATE_NOTIFY` and the raw notify
  arrive (one result).
- **Permit join** (60 s, then 0): `ZDO_MGMT_PERMIT_JOIN_REQ` 0xFFFC,
  `ZDO_MGMT_PERMIT_JOIN_RSP` success; no `ZDO_PERMIT_JOIN_IND`.
- **Groups**: `ZDO_EXT_ADD_GROUP` endpoint 1, group 1: success.
- **TX power** 5 dBm: success, applied again after a channel change.
- **Channel change**: update ID 1, the NIB on the new channel.
- **Tables**: Mgmt_Lqi to the coordinator (no neighbors yet).
- **Backup and restore**: a backup of the network, then
  another network formed (another channel), then the backup restored with
  `force` and `confirm` in ~35 s: extended PAN ID, PAN ID, channel,
  update ID, key and TCLK seed equal to the backup's; the NWK frame
  counter started above the replaced network's counters plus the margin
  (`floor_raised`).
- **Auto detection, `--probe`, over TCP** (the Linux daemon built for
  macOS, the same stick and network, 2026-12-01):
  - `zigbee-rs-hub --radio /dev/cu.usbserial-0001 --probe`, without and
    with `--reset dtr-rts`, and `hubctl --serial … probe`: EZSP and ZRHP
    probes unanswered, then "Z-Stack 3.x.0 20250321 (MT 2.7.1, transport
    2), IEEE 00124b00…" in 5.1 to 5.6 s; no reset, no BSL. With
    the stick's MT receiver left inside a frame first (`FE FF …` written
    to it), `hubctl --serial … --baud 115200 probe` and `--probe` found it
    too (6.6 s: the pings after the 256 skip bytes).
  - `backend = auto` on the serial port: the same, the session up 9.1 s
    after the start, the network up, `owned`;
    `hub/info` `ncp_fw` as above.
  - Behind a serial-over-TCP bridge on the same computer (the Python
    bridge of `docs/remote-radio.md`, `stream_server`'s semantics):
    `--probe` and `hubctl --tcp … probe` the same; `auto` with the hint
    asked Z-Stack only (30 ms), the session up in 5.4 s.
  - The bridge stopped for 45 s and started again: `disconnected`, then
    connected; the check after the reconnect found the session kept (one
    session, no reset). The bridge stopped, the stick reset through RTS
    (its `SYS_RESET_IND` to nobody), the bridge started again: "the NCP
    restarted while the radio link was down (the coordinator is no longer
    started)" 12 ms after the reconnect, session 2 up 5.6 s later, the
    network up and `owned`. The coordinator's tables (Mgmt_Lqi, the twin
    answers) read over TCP in 115 ms; 658 SREQs, 658 answered.
- **Not yet**: a device joining the stick (the lab's devices belong to
  other networks), so the AF and ZDO data path with a real device, the
  joins, announcements and leaves are host-tested only; a restore onto
  another stick; a Z-Stack board with its own TCP bridge (SLZB-06,
  UZG-01).

## Not verified, known gaps

- Which ZDO responses `MT_ZdoDirectCB` forwards as their own AREQ on
  every build, and the twin's delay under load (taken from TI's
  `zd_profile.c` and about 7 ms; the backend takes whichever copy comes
  first, drops the other once and checks a table page's start index).
- Whether a build's `ZDO_TC_DEV_IND` names the router as the parent of a
  device that joined or rejoined through it (from `zd_sec_mgr.c`: the
  Update-Device's source); with an unknown parent any window counts.
- The APS group table size (`APS_MAX_GROUPS`) is not reported; a full
  table refuses with `APS_TABLE_FULL`.
- Energy to dBm is an estimate.
- The frame counter restore delta behaviour of real Z-Stack builds beyond
  the stick (Z-Stack writes the counter to NV in steps).
- Active scan and fragmentation are follow-ups. The radio's
  firmware update (TI ROM bootloader over the board's BSL line) exists
  in the lite edition's firmware, outside the backend; what ran on which
  board is in the board pages and `docs/compatibility.md`.
- Over TCP: not run on an SLZB-06/-06P7 or UZG-01 yet (only a CC2652P
  stick behind a local bridge, above).

## Sources

- TI "Z-Stack Monitor and Test API" (SWRA198) and the Z-Stack 3.x.0 ZNP
  of the SimpleLink CC13xx/CC26xx SDK: frames, subsystems, commands.
- zigpy-znp (GPL-3.0): numeric facts and observed behaviour only
  (command IDs, field order, NV IDs, structure layouts, the startup,
  backup and `write_network_info` sequences); no code taken.
- zigbee-herdsman's z-stack adapter (MIT): the commissioning sequence and
  its timeouts, `znpVersion`, the bootloader skip.
- Koenkk/Z-Stack-firmware: builds, the board → variant table.
