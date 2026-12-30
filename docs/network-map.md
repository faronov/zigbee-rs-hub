**English** | [Русский](network-map.ru.md)

# Network map

The hub draws the Zigbee network two ways (web UI › Map; API
device-support 14.6):

- **Active map**, `network/topology`: a scan. The coordinator's own tables,
  then every router it finds is asked for its neighbour table
  (Mgmt_Lqi_req) and routing table (Mgmt_Rtg_req) over the air, breadth
  first (`hub_app::topology`). It shows who hears whom and how well, but it
  costs airtime (two requests per router and page, up to 150 s), sleepy
  devices answer nothing, and a router's tables say where a frame *could*
  go, not where it went. A map takes at most 16 links and 16 routes per
  device the hub knows, and 256 more; `notes` counts any it left out.
- **Passive map**, `network/paths` (API 1.9): the path each device's
  frames actually took to the coordinator, learned from traffic the
  coordinator receives anyway (`hub_app::paths`). No airtime, always as
  fresh as the device's last frame, and it includes sleepy end devices,
  which the active map only sees through their parent's table.

A scan merges the passive map in: its links say which side knows them,
and the hops only the traffic shows are added (below). The web UI's
**Actual routes** toggle draws each device's path over the map.

![The Map tab: a scan of a demo network](images/ui/map.png)

*The Map tab after a scan (demo network, `tools/screenshots.py`).*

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
| ZRHP (zigbee-rs NCP) | yes: `EVT_ROUTE_RECORD` (0x0185) from an NCP with capability bit 26, which the hub opts in to ([below](#zrhp-the-route-record-event)); older NCPs: no | yes: `EVT_APS_DATA_INDICATION` `last_hop_nwk` | yes / yes |

So every device's path is known hop by hop once it sends a Route Record.
With a zigbee-rs NCP before 0.1.8, or a compact one ([below](#zrhp-the-route-record-event)),
a device behind routers shows only its last hop: `[device, last hop, coordinator]` with `exact: false` (other routers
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
| Lite edition | 33 (its 25 devices and 8 more), ZNP and EZSP 41 (33 and 8) | 1.2 KiB, ZNP and EZSP 1.6 KiB |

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

`EVT_ROUTE_RECORD` (0x0185: `u16 src_nwk, [8] src_ieee (0 if unknown),
u8 n, n×u16 relays`, Route Record order) comes from a zigbee-rs NCP that
advertises capability bit 26 `ROUTE_RECORD_EVENTS` (zigbee-rs spec 7.2,
zigbee-rs PR #58, on top of the concentrator PR #44; NCP 0.1.8 and newer). The hub opts in:
`hub_ncp::driver::host_caps_for` sets `host_caps` bit5 when the NCP has
bit 26 (an older NCP never gets the bit), and `hub_ncp::coord::convert`
turns each event into `CoordEvent::RouteRecord`. The NCP sends one per
Route Record it accepts as a concentrator, at most one per device per
discovery period (60 s by default) unless the device's path changed, within
a budget of 16 events and then 10/s; counters `0x070B`–`0x070D` count
the events sent, held back and dropped. A device whose record the NCP held
back keeps the path it reported before.

Bit 26 says the image *can* report: records reach the hub only while the
NCP's many-to-one concentrator runs (config `0x000D`, mode ≠ 0). The hub
reads that config with every session of an NCP with bit 26 (the
`SYS_GET_CONFIG` after `SYS_GET_INFO`; it sends no `NWK_CONCENTRATOR`, so
the value cannot change within a session from the hub's side) and sets
the coordinator capability `route_records` only when both hold;
`network/paths` and `network/health` keep their "no Route Records" note
otherwise. The full-capacity images run the concentrator by default; the
`compact` images (the CC2652P7 tier) do not, and the hub leaves it off
there: their source-route cache (64 paths) cannot serve the 128 devices
the tier is sized for, and the RAM is the tier's device capacity.

Until an NCP with bit 26 and a running concentrator is in use, a ZRHP
device behind routers shows only its last hop, as described above; `DIAG_GET_SOURCE_ROUTES` (the NCP's stored
paths) could fill the passive map at scan time, but it is a request per
page, not traffic the hub gets for free.

## Not verified on hardware

- The relay order: the hub takes all three backends' lists in Route Record
  order (the first relay nearest the device), as zigpy reads EmberZNet's
  and Z-Stack's; a reversed list would draw the relays of a two-relay
  path the wrong way round (the last hop, `last_hop`, is unaffected).
- Tested on the simulated NCPs (EZSP, Z-Stack, ZRHP with and without
  `EVT_ROUTE_RECORD`, and with bit 26 but the concentrator off) and with `hubctl --sim-devices` (its sensor reports
  through the first plug on every backend).
