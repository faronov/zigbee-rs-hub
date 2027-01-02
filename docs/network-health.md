**English** | [Русский](network-health.ru.md)

# Network health

The **Health** tab of the web UI and the `network/health` API (1.11) say
how well each device is connected and what state the network is in, from
what the coordinator receives anyway: no airtime, nothing stored, kept in
RAM for this run (`hub_app::health`). The pieces:

- **per device**: an hourly history of its link (LQI and RSSI, minimum,
  average and maximum), its route and how often it changes (the passive
  map, [network-map.md](network-map.md)), its rejoins with their likely
  cause, the hub's requests to it that were not delivered, and a **weak
  link** flag with its reasons;
- **network**: devices, routers and end devices, weak links, and a
  **score** from 100 down with the reasons; with the extras also the
  NCP's counters, the coordinator's neighbour, child and route tables
  against their capacities, and energy scans per channel.

**Extras** (hub-app feature `health-extras`): every image has the devices'
links and the score from them; the NCP's counters and tables (and the
score's reasons from them), the energy scans with the light scan
(`network/health/set`) and a device's hours (`devices/health` `hours`, the
web UI's chart under a row) are in every image but the **4 MB S3's**
(`tools/build-hub-firmware.sh --layout 4mb`), which leaves them out for
its slot: about 14 KB of the image, 2.2 KB of it the web module's.

![The Health tab of a demo network](images/ui/health.png)

*The Health tab (simulated hub, `tools/screenshots.py`).*

**Network Doctor** suggests checks from the current flags. If two or more
weak or unavailable devices recently used the same last relay (paths up
to 15 minutes old), check it first. That relay need not be their parent
or the cause. No scan or setting change runs automatically.

**Black Box** lists recent incidents, newest first, even if the page was
closed. The hub keeps up to 64 entries with the large device table (1 KiB)
or 8 on smaller profiles (128 B), in RAM until restart or a network change.
It groups consecutive delivery failures or route changes of the same kind
and device within a minute of the first. Cleared flags are not proof of
recovery: old measurements also expire.

## Per device

Each device the hub knows gets a ring of hourly buckets (16 B each) from
the first frame, rejoin or delivery it sees:

| Field | Source |
|---|---|
| frames, LQI and RSSI min/avg/max | every unicast frame of the device: the LQI and RSSI the coordinator measured on its **last hop** (broadcasts, groupcasts and Device_annce relay through any neighbour: not counted); averages follow each frame (1/n, at least 1/255) |
| route changes | its path in the passive map changed (a Route Record naming other relays, or frames from another last hop): the hash of `[device, …relays, 0]` |
| rejoins | `CoordEvent::DeviceJoined` with a secured or trust-center rejoin |
| sent, failed | the confirms of the hub's acknowledged unicasts to it (`CoordTransport::take_deliveries`): delivered, or not (no APS ACK, no route); refusals and timeouts are not the link's |

The **last hop** matters: for a device behind routers the coordinator
measures the last router's link, not the device's. `via` names that
router; the LQI and RSSI reasons below apply only to a device whose last
hop is itself (a neighbour of the coordinator) or not known.

The **cause of a rejoin** is what the hub saw just before it: `leave_rejoin`
(it said it leaves to rejoin, within 10 min), `aged_out` (the coordinator
dropped it from its child table, within 1 h: a sleepy end device that
lost its parent), `left` (a leave without rejoin, within 10 min),
`ncp_reset` (the NCP health watchdog reset the coordinator, within 10 min),
else `unknown` (it lost its parent or decided to: the device does not
say). `how` is `secured` or `tc` (a trust-center rejoin: the device lost
its network key or frame counter).

### Weak link

Judged over the ring's hours (and evaluated once a minute):

| Reason | When |
|---|---|
| `low_lqi` | average LQI below 80 (the map's red), at least 3 frames, its own link; clears from 90 |
| `low_rssi` | average RSSI below −85 dBm, likewise; clears from −82 dBm |
| `route_changes` | 12 or more route changes a day (scaled to the hours seen), at least 3 |
| `delivery_failures` | a fifth or more of at least 5 acknowledged unicasts not delivered |
| `rejoins` | 3 or more rejoins |

A device whose reasons change sends the event `health` (topic `network`):
`{"topic": "health", "device", "weak_link", "reasons", "lqi", "rssi"}`.

## Network

**Devices.** `devices`, `routers`, `end_devices` (from the devices' node
descriptors), `sleepy`, `unavailable` and `weak_links` of the devices the
engine knows.

**NCP counters** (extras). The hub reads them (with the coordinator's tables) on
the light job lane five minutes after the start and then hourly
(`network/health` with `refresh: true` reads them at once), and keeps the
samples about an hour apart over the ring's hours: `value` is the
counter now, `delta` its change over the samples kept (an NCP that
restarted counts from 0 again). Every backend's counters come under one
key, summed where a backend splits them:

| Key | ZRHP (zigbee-rs NCP, spec 7.8) | EZSP (EmberZNet) | ZNP (Z-Stack) |
|---|---|---|---|
| `mac_tx` | `mac_tx` | `mac_tx_unicast_success` + `_failed` + `mac_tx_broadcast` | — |
| `mac_tx_failures` | `mac_tx_no_ack` (per attempt) | `mac_tx_unicast_failed` (after retries) | — |
| `mac_retries` | — | `mac_tx_unicast_retry` | — |
| `mac_rx_retransmissions` | `0x0230` (NCP 0.1.7: frames repeated because the device missed the coordinator's ACK) | — | — |
| `cca_failures` | `mac_tx_errors` | `phy_cca_fail_count` | — |
| `coex_denied` | `coex_denied` | `pta_lo_pri_denied` + `pta_hi_pri_denied` | — |
| `rx` | `nwk_secured_rx` | `mac_rx_unicast` + `mac_rx_broadcast` | — |
| `nwk_decrypt_failures` | `nwk_decrypt_failures` | `nwk_decryption_failure` | — |
| `replay_drops` | `nwk_replay_rejects` | `nwk_frame_counter_failure` | — |
| `aps_tx`, `aps_tx_failed` | `aps_tx`, `aps_tx_failed` | `aps_data_tx_unicast_success` + `_failed`, `_failed` | — |
| `aps_retries` | — | `aps_data_tx_unicast_retry` | — |
| `route_discoveries` | — | `route_discovery_initiated` | the host's `route_discoveries` |
| `indications_dropped` | `indications_dropped` | the host's `dropped_callbacks` | the host's `dropped_callbacks` |
| `hub_delivered`, `hub_not_delivered` | the hub's own confirms (`hub/system` `app.aps`), every backend | | |

A sample (or a light scan) refused because another job runs counts only
once its job starts: the next evaluation, a minute later, tries again.

**Tables** (extras). `neighbors` (of them `routers`), `children`, `routes`
(route table entries not inactive) with the capacities the NCP reports
(`neighbors_max`, `children_max`, `routes_max`), read with the counters.

**Energy scans** (extras). The operator's `network/energy_scan` results are kept
(average and peak per channel), with those of the optional **light scan**
(`network/health/set` `light_scan_h`: 0 off, the default; 1–24 h): each
channel alone at the shortest duration (15.36 ms × 3 = 46 ms), the
network's channel first, half a second apart, each only while nothing
waits on the radio (no APS request in flight, joining closed, no other
job, no device's OTA transfer: its next block request may come any
moment, no hub or NCP firmware update; it waits up to a minute per
channel, else it ends there). While the
coordinator measures another channel it hears nothing on its own: frames
sent to it then are repeated by the MAC and APS retries, which a busy
network may still miss. Off by default for that reason.

### Score

100 less each reason's penalty (at least 0); `good` from 80, `fair` from
50, else `poor`. The counters' reasons need two samples; they, the
tables' and the channel's come with the extras only.

| Reason (`code`) | Penalty | `value` |
|---|---|---|
| `weak_links` | 8 a device, at most 40 | devices |
| `mac_tx_failures` | 10 from 5 %, 20 from 15 % of at least 100 MAC sends | % |
| `delivery_failures` | 10 from 5 %, 20 from 20 % of at least 20 hub requests | % |
| `lost_acks` | 5 from 5 % repeated frames of at least 100 received (ZRHP) | % |
| `cca_failures` | 10 from 10 % of the MAC sends | % |
| `replay_drops`, `decrypt_failures` | 5 from 10 | count |
| `route_table_full` | 10 from 90 % | % |
| `child_table_full` | 5 from 90 % | % |
| `channel_energy` | 10: the last scan of the network's channel averaged 128 or more | energy |
| `rejoins` | 5 from 5 rejoins of all devices | rejoins |
| `ncp_resets` | 10: the watchdog reset the NCP | resets |

The event `health` without a device, `{"topic": "health", "score",
"grade", "reasons"}`, follows a change of the grade or of the score by 5
or more.

## API

`network/health` (answers at once from what the hub holds; with
`refresh: true` it reads the NCP's counters first, a light job; without
the extras there is nothing to read and it answers at once): `offset`,
`limit` (a page of the devices, sorted by IEEE), `refresh`.

- With `incidents: true`, the first page includes `incidents` as space
  allows: `age_s`, `kind` (`route_changed`, `not_delivered`, `rejoined`,
  `left`, `leave_rejoin`, `aged_out`, `ncp_reset`, `weak_link`,
  `flags_cleared`), `device` except for resets, `count` for a burst and
  `reasons` for flag changes.
- `time`, `hours` (the ring's), `capacity`, `tracked`, `evicted`,
  `ram_bytes`;
- `score`, `grade`, `reasons` [{`code`, `penalty`, `value`}];
- `network` {`devices`, `routers`, `end_devices`, `sleepy`, `unavailable`,
  `weak_links`, `tables` (extras) {`age_s`, `neighbors`, `neighbors_max`,
  `routers`, `children`, `children_max`, `routes`, `routes_max`}};
- `counters` (extras) {`age_s`, `window_s`, `items` [{`key`, `value`,
  `delta`}]};
- `energy` (extras) {`channel`, `light_scan_h`, `scans` [{`age_s`,
  `light`, `channels` (16: 11–26, null where not scanned), `max`}]};
- `devices` [{`device` (its name, address, role, availability and last
  seen are the device list's: `devices/list`, the `devices` snapshot),
  `tracked` (false: not heard since the start), `frames`,
  `lqi`, `lqi_min`, `lqi_max`, `rssi`, `rssi_min`, `rssi_max`, `via` (the
  router its LQI and RSSI are of), `lqi_h` (the average of each hour,
  oldest first, null without frames), `route` {`path`, `exact`, `hops`,
  `parent`, `age_s`}, `route_changes`, `route_changes_per_day`,
  `route_since_s`, `rejoins`, `rejoins_total` (this run), `last_rejoin`
  {`age_s`, `how`, `cause`}, `sent`, `failed`, `weak_link`, `reasons`}];
- `total`, `offset`, `next` (the next page's offset; null: the last);
  `notes`.

A page stays within `Resources::health_reply_bytes`, three quarters of a
client's send budget as for `network/paths` (96 KiB with PSRAM, 12 KiB
without; the lite edition 9 KiB): a full table of 256 devices takes two
pages, a no-PSRAM one (6 hours; the lite edition 3) one or two. The devices are written straight into
the frame (reserved once, for the limit and one device more); the one
that goes past the limit is taken back for the next page.

`devices/health` (`device`): one device as above plus `time`, `totals`
{`route_changes`, `sent`, `failed`} (this run) and with the extras
`hours` [{`frames`, `lqi` [min, avg, max], `rssi` [min, avg, max],
`routes`, `rejoins`, `sent`, `failed`} or null], oldest first, and
`hour_age_s` (since the newest hour began). `not_found` for a device the
hub does not know.

`network/health/set` (`light_scan_h` 0–24, extras; `unsupported` without
them): kept in the host store (`cfg/health`). `hub/info` `maintenance`
lists `health`.

## Memory

RAM only (nothing stored but the setting), bounded by the resources
profile (`hub_core::resources`):

| Profile | Devices (`health_devices`) | Hours (`health_hours`) | Per device | At most |
|---|---|---|---|---|
| With PSRAM (S3, Dongle Max, Linux) | 256 | 24 | 440 B (56 + 24 × 16) | 110 KiB devices + 3.1 KiB samples and scans (extras; PSRAM) |
| No PSRAM (SLZB-06) | 32 | 6 | 152 B (56 + 6 × 16) | 4.8 KiB + 0.7 KiB (internal) |
| Lite edition | 33 (the engine holds 25), ZNP and EZSP 41 (33) | 3 (6 until 0.7.1) | 104 B (56 + 3 × 16) | 3.4 KiB (33 devices; ZNP and EZSP 4.2 KiB) + 0.4 KiB |

The rings grow with the devices heard, in blocks of at least four (1 KiB
and more with PSRAM: smaller blocks would stay in internal RAM; the scans
too, 1.5 KiB). Only
devices the engine knows are tracked; a removed device goes at the next
evaluation, and another network (reset, form, restore, import) clears it
all.

Code (CI, against main 2e8a19e, before the catalog modes): about 32 KB
of flash per image with the extras (the 8 MB S3 +31.9 KB, the Dongle Max
+31.8 KB, the SLZB-06 +31.6 KB, the lite images +31.8 KB), 4.9 KB of it
the web module; the 4 MB S3 without them +18.8 KB (2.7 KB the web
module), 72 928 B left in its slot then (octal 71 744 B). Static RAM
+16 B.

## Home Assistant

The integration (`ha-zigbee-rs-hub`) adds a hub sensor **Network health
score** (the grade and reasons as attributes) and per device a
**Weak link** binary sensor (diagnostic, disabled by default; its reasons
as attributes), from `network/health` and the `health` events.

## Not verified on hardware

Tested on the simulated NCPs (ZRHP, EZSP, ZNP) with varied LQI, route
changes, rejoins and failed deliveries, and with a synthetic day
(`hub_app::health` goldens). The thresholds are first guesses from the
map's LQI colours and common RSSI sensitivity; the light scan's effect on
traffic has not been measured.
