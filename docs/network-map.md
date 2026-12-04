# Network map

The hub draws the Zigbee network two ways (web UI › Map; API
device-support 14.6):

- **Active map**, `network/topology`: a scan. The coordinator's own tables,
  then every router it finds is asked for its neighbour table
  (Mgmt_Lqi_req) and routing table (Mgmt_Rtg_req) over the air, breadth
  first (`hub_app::topology`). It shows who hears whom and how well, but it
  costs airtime (two requests per router and page, up to 150 s), sleepy
  devices answer nothing, and a router's tables say where a frame *could*
  go, not where it went.
- **Passive map**, `network/paths` (API 1.9): the path each device's
  frames actually took to the coordinator, learned from traffic the
  coordinator receives anyway (`hub_app::paths`). No airtime, always as
  fresh as the device's last frame, and it includes sleepy end devices,
  which the active map only sees through their parent's table.

A scan merges the passive map in: its links say which side knows them,
and the hops only the traffic shows are added (below). The web UI's
**Actual routes** toggle draws each device's path over the map.

## Where the passive map comes from

1. **Route Records.** The coordinator runs as a concentrator: it
   broadcasts a many-to-one route request now and then, and before a
   device's next frame to the coordinator its routers send a Route Record,
   which lists the relays the frame passed. The backend
   reports it as `CoordEvent::RouteRecord { src, relays }`, relays in Route
   Record order: the first nearest the device, the last the coordinator's
   neighbour, none for a neighbour. An end device's parent sends it for
   its child.
2. **The last hop of every frame.** `ApsIndication::last_hop` is the MAC
   source of a unicast frame: the device itself when it is a neighbour of
   the coordinator, else the last relay. With it, the LQI and RSSI the
   coordinator measured on that hop.

| Backend | Route Records | Last hop per frame | LQI / RSSI of the last hop |
|---|---|---|---|
| EZSP (EmberZNet) | yes: `incomingRouteRecordHandler` | no (`incomingMessageHandler` names the sender only) | yes / yes |
| ZNP (Z-Stack 3.x.0) | yes: `ZDO_SRC_RTG_IND` (Z-Stack's source route table took a Route Record) | yes: `AF_INCOMING_MSG(_EXT)` `MacSrcAddr` (AF frames; ZDO frames have none) | yes / no (Z-Stack reports none) |
| ZRHP (zigbee-rs NCP) | the hub takes `EVT_ROUTE_RECORD` (0x0185), but no zigbee-rs NCP sends it yet ([below](#zrhp-the-route-record-event)) | yes: `EVT_APS_DATA_INDICATION` `last_hop_nwk` | yes / yes |

So on EZSP and ZNP every device's path is known hop by hop once it sends a
Route Record. On ZRHP today a device behind routers shows only its last
hop: `[device, last hop, coordinator]` with `exact: false` (other routers
may be between the two), which is the whole path for an end device whose
parent is a neighbour of the coordinator.

How a path is chosen (one per device):

- its last Route Record, unless a later frame came from another neighbour
  (the route changed since): then the device and that neighbour, `exact:
  false`;
- no Route Record: the last hop of its frames (`[device, coordinator]`
  when the device is the neighbour);
- neither (EZSP before the first Route Record): no path; the device is
  still listed (`path: null`) with its frames and link quality.

Frames that do not follow the device's route count as heard but leave
the path and the averages alone: groupcasts, broadcasts
(`ApsIndication::broadcast`: EmberZNet's `BROADCAST` message type,
Z-Stack's `WasBroadcast`, ZRHP's destination mode 0x0F; no last hop) and
the Device_annce (a broadcast that the first neighbour to relay it
delivers). A frame without a last hop (EmberZNet's, Z-Stack's ZDO frames)
is taken to come the way the device's others do. LQI and RSSI are averages over the
frames from one neighbour (each new frame weighs 1/4); when the neighbour
changes the average starts again.

## The table

One entry per short address, in RAM only: nothing is stored, a hub
restart starts it empty. About 40 B each (`hub_app::paths::Entry`: the
short address, the last hop, up to 6 relays (a longer path keeps the
coordinator's side, `relays_cut`), the averages, counts and three times),
in a vector that grows with the devices heard and never past the bound:

| Profile (`hub_core::resources`) | Devices (`passive_paths`) | RAM at most |
|---|---|---|
| With PSRAM (S3 8 MB / quad, Dongle Max, Linux) | 256 | 10 KiB (PSRAM) |
| No PSRAM (SLZB-06, `docs/no-psram.md`) | 32 (its 24 devices and 8 it has not met) | 1.3 KiB internal |
| Lite edition | 26 (its 18 devices and 8 more), ZNP 41 (33 and 8) | 1.0 KiB, ZNP 1.6 KiB |

- Full: the least recently heard device makes room (`evicted` counts
  them).
- Not heard for 24 h (`AGE_OUT_S`; sleepy devices report hourly or less
  often): dropped.
- A device that left (not one that leaves to rejoin, nor a child that
  only aged out of the coordinator's child table) is dropped; one that
  joins or rejoins keeps its counts but its path is unknown until it is
  heard again; one heard at a new address (its frames, a join, or a
  Device_annce of a device the hub knows, also without a rejoin: an
  address conflict) loses the old address's entry.
- Another network (`network/reset`, `network/form`, a restore or an
  import): every entry goes.

Against the ~3.8 KB a device takes in the engine and the store (32-bit,
[no-psram.md](no-psram.md)) the entry adds 1 %. A request
copies the table (40 B per device) and writes its answer as text, about
0.5 KB per device, at most `Resources::paths_reply_bytes` (below).

## API

`network/paths` (no parameters; answers at once, no job, no airtime):
the passive map in the shape of the active one, so a client can draw it
alone. Fields without a value are left out.

- `time`, `capacity`, `evicted`, `age_out_s`, `omitted` (below);
- `nodes` [{`nwk`, `type`, `ieee`, `device`, `name`}]: the coordinator and
  every address on a path; `type` from the device's node descriptor,
  `router` for one that relays for another, else `unknown`; `ieee`,
  `device` and `name` for the devices the hub knows (`ieee` also for the
  coordinator);
- `links` [{`source`, `target`, `origin: "passive"`, `lqi`, `exact`,
  `count`, `devices`, `age_s`, `rssi`}]: each hop of the current paths
  once, as the receiver (`source`) reports the sender (`target`), the
  active map's way; `lqi` and `rssi` only on hops into the coordinator (it
  measured them); `devices` whose path takes it, `count` their frames and
  Route Records, `age_s` since the freshest of those paths was learned;
  `exact: false` for a device-to-last-hop hop with unknown routers
  between;
- `paths` [{`nwk`, `path` (`[device, …relays, 0]`), `exact`,
  `path_age_s`, `relays` (its last Route Record), `relays_cut` (when
  cut), `route_age_s`, `last_hop` (absent: the NCP does not say), `lqi`,
  `rssi` (averages of the last hop), `frames`, `records`, `age_s` (since
  last heard)}];
- `notes`: what the backend can tell (above), that no device was heard
  yet, or that devices were left out.

**Reply limit.** A full table with PSRAM (256 devices, long names, two
relays each) writes some 135 KB, over the 128 KiB a client may have
queued (`Resources::ws_client_bytes`; beyond it the hub closes a client
with frames queued). The reply is kept within
`Resources::paths_reply_bytes`, three quarters of that budget (96 KiB
with PSRAM, 12 KiB without; the rest for frames already queued, as for
the kept network map): the devices heard longest ago are left out until
it fits, and `omitted` counts them.

`network/topology` (the scan) merges the passive map as it is when the
scan ends:

- every link gets `origin`: `active` (only in a neighbour table), `both`
  (also a hop of a device's current path; then `age_s`, the path's
  freshness), `passive` (a hop only the traffic shows: the fields of a
  `network/paths` link, `relationship` and `depth` null);
- nodes get `origin` the same way; a node only on a passive path has
  `scanned: false`;
- the per-device `paths` are not repeated (the kept map stays within its
  budget); clients read them from `network/paths`.

Each device's path and how often it changes also feed its link health
([network-health.md](network-health.md): route changes a day, the
neighbour its LQI is of).

`hub/info` `maintenance` lists `paths`. Home Assistant's integration
reads `relationship` and `depth` of the links, which passive links leave
null: it needs no change.

## Web UI

Map › **Actual routes** (remembered in the browser): `network/paths` when
switched on, on opening the tab and after each scan. With a scan, its own
nodes and links plus the passive map's; without one, the passive map
alone (no scan needed). Each device's path is a wide band over the links:
strong when learned in the last 15 min, faint when older, dotted when
hops between are unknown; tapping a device shows its route and those
through it on top, with the route's age and last-hop LQI and RSSI in its
details. Switched off, the map is the scan's (its passive-only links and
nodes left out). The code is in the page (about 0.75 KB compressed), not a
module.

## ZRHP: the Route Record event

The ZRHP protocol has `EVT_ROUTE_RECORD` (0x0185: `u16 src_nwk, [8]
src_ieee (0 if unknown), u8 n, n×u16 relays`, Route Record order) and the
hub takes it (`hub_ncp::coord::convert`), but the zigbee-rs NCP does not
send it: before zigbee-rs PR #44 it is no concentrator (no many-to-one
route requests, so routers send no Route Records), and #44 stores the
Route Records for its own source routing without reporting them. Until it
does, the hub shows ZRHP devices behind routers by their last hop. What
the NCP needs (zigbee-rs, after #44):

1. A capability bit `ROUTE_RECORD_EVENTS` (the next free one, after
   `CHILD_POLL_EVENTS`) and a `host_caps` opt-in bit (`1 << 5`, after
   `CHILD_POLL_EVENTS`' `1 << 4`): only a host that asks gets the events,
   as with `EVT_CHILD_POLL`.
2. While a concentrator, for each Route Record it accepts (also one with
   no relays, from a neighbour), `EVT_ROUTE_RECORD` with the relays as
   received and the originator's IEEE from its address map.
3. At most one event per device per `max_s` of `NWK_CONCENTRATOR` unless
   the path changed, and a burst limit for all devices (as
   `EVT_CHILD_POLL`'s); the ones not sent counted in a DIAG counter.
   Routers send a Route Record after every many-to-one route request, so
   without the limit every device costs an event per period.
4. No new state: the last report time can live in the source route cache
   entry the Route Record updates (2–4 B).

On the hub: `hub_ncp::driver::host_caps_for` sets the opt-in bit when the
NCP advertises the capability (one line); nothing else changes. Until
then, `DIAG_GET_SOURCE_ROUTES` (the NCP's stored paths) could fill the
passive map at scan time, but it is a request per page, not traffic the
hub gets for free.

## Not verified on hardware

- The relay order: the hub takes all three backends' lists in Route Record
  order (the first relay nearest the device), as zigpy reads EmberZNet's
  and Z-Stack's; a reversed list would draw the relays of a two-relay
  path the wrong way round (the last hop, `last_hop`, is unaffected).
- Tested on the simulated NCPs (EZSP, Z-Stack, ZRHP with and without
  `EVT_ROUTE_RECORD`) and with `hubctl --sim-devices` (its sensor reports
  through the first plug on every backend).
