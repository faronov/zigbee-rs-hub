**English** | [Русский](README.ru.md)

# hub-devices

Device and entity engine of zigbee-rs-hub, as specified in
[`docs/device-support.md`](../../docs/device-support.md): interview →
fingerprint → resolution through the definition layers → entities with
stable uids → state updates, commands, configure, availability and events,
for Zigbee devices (generic ZCL tier, definitions, Tuya EF00,
self-description) and Green Power devices (generic GP tier, GP definitions,
GP bindings). `std`, sans-IO: it runs in every hub image, and its tests
run on the host without hardware.

## Modules

| Module | Contents | Spec |
|---|---|---|
| `zcl` | ZCL data types (all widths, strings, struct/array), frames, foundation commands, status names, cluster IDs | — |
| `zdo` | Node/Active EP/Simple descriptors, Bind_req, Device_annce, Mgmt_Leave | 3.1 |
| `fingerprint` | Fingerprint, canonical CBOR, 16-byte hash (identical to `zdef::Fingerprint::hash16`) | 3.2 |
| `model` | Engine-side definition model: entities, bindings, parts, transforms, triggers, configure ops, Tuya/GP flags | 6 |
| `expr` | Expression boundary: values, context, `Expression` trait | 7 |
| `zdef_adapter` | `zdef::load` + conversion into `model`; bytecode run on the `zdef` VM; scoring through `zdef::matching`; self-description decoder | 8, 12.3 |
| `generic` | Tier a: server-cluster rules, reporting defaults, client clusters → `action` events, device-level diagnostics | 5 |
| `coverage` | Support coverage of a device without a definition: what generic support does not expose (`support`, `support_gaps`) | 5.6 |
| `resolve` | Layer merge (generic < catalog < self-description < user < overrides), knobs, white labels, `present_if`, default endpoints | 3.3, 6.3 |
| `values`, `codec` | Transform pipeline (decode and inverse), named codecs (`zcl_tagged`, `tuya_schedule_day`, …) | 6.4, 6.6 |
| `hub` | Device manager and entity runtime: interview, materialization (uids, orphans), table-driven dispatch, events, availability, sleepy queue, self-description chunks, tickets | 3, 4.5–4.7 |
| `configure` | Binds, reporting, initial reads, IAS enrollment, Poll Control, definition ops, Tuya flags; idempotent with a configure hash | 5.3, 6.8, 10.3 |
| `commands` | HA service names → ZCL commands / attribute writes / Tuya DPs / hub options, per platform | 4.3, 4.5 |
| `tuya`, `tuya_rt` | EF00 frames and DPs; dispatch, de-dup, time sync, gateway status, MCU version, queries | 10 |
| `gp` | GP events, commissioning, generic GP tier, GP reports 0xA0–0xA3, GP definitions, GP bindings (on-device and hub-side) | 13 |
| `hub::zgroups` | Zigbee groups (ZCL Groups, hub endpoint via `NWK_GROUP_MEMBERSHIP`), group devices/entities with aggregated state and groupcast commands, scenes (ZCL Scenes), bindings (Bind/Unbind/Mgmt_Bind), persistence records | 14.9 |
| `api` | WebSocket JSON message model and a transport-free `ApiServer` (auth, subscriptions with snapshot + `seq`, handlers) | 14 |
| `transport` | `ZigbeeTransport` trait (the boundary to the coordinator backend: ticketed requests, outcomes) and `MockTransport`; `ApsRequest`, `ApsIndication`, `ApsDst`, `TxOptions`, `Request`, `RequestId`, `Progress`, `Terminal`, `CoordError` are re-exported from `hub-coord` | 2 |
| `persist` | `DeviceSnapshot`: what of a device survives a restart (no measured values), `Hub::snapshot_device` / `restore_device`; stored by `hub-app`'s registry | 3, 16.1 |
| `record` | compact stored form of a `DeviceSnapshot` (about 8× smaller than its JSON, lossless) | 16.1 |
| `last_values` | a device's last known values (states, `last_seen`, LQI, RSSI) for the app's store; restored states marked `restored` | 4.5 |
| `device`, `cold`, `know`, `intern` | per-device runtime; rarely used data behind one pointer; device knowledge read back from the stored record when needed (no-PSRAM images); one shared copy of equal entity definitions | 4, `docs/no-psram.md` |
| `reporting` | reporting defaults per attribute class, per-entity overrides, readback of what a device applied | 5.2, 5.3 |
| `console` | ZCL console (raw requests to one endpoint, decoded answers) and the live frame tap | 14.7 |
| `bankcat`, `held` | catalog lookups in a signed bank read in place from `hubdata` (feature `bank`); bytes that stay unchanged while held | 9.1 |
| `templates` | vendor templates a definition turns on by name (`tuya`, `lumi`, …) | 17.4 |
| `vecmap`, `num` | small-code maps and sets (`hub-vecmap`); decimal text to `f64` without core's parser | — |

## Boundary to the coordinator backend (`hub-coord`; adapter: `crates/hub-app`)

The engine never blocks. Outgoing traffic goes through
`ZigbeeTransport::submit(Request)`, which returns a `RequestId` at once (or
refuses the request); the outcome follows through
`Hub::on_outcome(id, Outcome, now)`: at most one `Progress::Accepted`, then
one `Terminal` (`docs/coordinator-boundary.md` §2.2). Everything else
incoming is a method call with the current time.

- APS: a refusal at submit fails the waiting command with `busy`;
  `NotDelivered` and `Refused` outcomes retry once, then fail it with
  `not_delivered` (matched by `RequestId`); other outcomes leave it to the
  response timeout. A request too long for one radio message
  (`CoordError::is_too_long`) fails with `invalid_value` and is never
  repeated.
- Control requests (GP, group membership, removal, permit join) carry what
  follows their outcome. An API request they decide (`network/permit_join`,
  `groups/create` and `groups/update` of the hub endpoint, `gp/config`,
  `gp/commissioning/*`, removing a GPD) is answered at once when the outcome
  is already known, otherwise later as `HubEvent::Answer` through the API's
  deferred results, with the same JSON.
- A remote GP request waits by `RequestId` until `Accepted { zcl_tsn }`,
  then by the TSN; an `EVT_GP_REMOTE_*` that comes first is kept until then.
- Clusters of the application (`Hub::app_clusters`, hub-app's OTA server):
  device commands go to `Hub::take_app_frames`; the application's frames
  (`Hub::send_app_zcl`) are APS requests with a `RequestId` (`None` while
  queued for a sleepy device), whose final outcomes go to
  `Hub::take_app_outcomes` (with the ID a queued frame got when sent), not
  to the engine's retries; one missing for 10 minutes is reported
  `Unknown`.
- `MockTransport` completes control requests at once (`completed()`), or
  nothing with `manual`, for tests that pass outcomes themselves.

The engine knows no backend: hub-app's `CoordTransport` submits its
requests to a `hub_coord::Coordinator` (ZRHP, EZSP or ZNP,
`docs/coordinator-boundary.md`). On ZRHP they map to the host core
(`hub-ncp`, translated by `hub_ncp::coord`) as follows:

| Engine | ZRHP host core (`hub-ncp`) |
|---|---|
| `Request::Aps` | `APS_DATA_REQUEST` through `Client::start` (non-blocking); `Hub::send_aps` blocks on the confirm, so an adapter must run it off the engine thread or use `start` |
| `Request::Gp`, `Accepted { zcl_tsn }` | `Client::call(&GpPairingConfiguration / GpTranslationUpdate / GpTranslationRequest / GpRemoteSinkTableRequest / GpRemoteProxyTableRequest / GpSinkCommissioning / GpSinkRemove / GpSinkConfig)`, `zcl_tsn` from `GpRemoteRsp` (0x0A08–0x0A0D are in the pinned `zigbee-zrhp`) |
| `Request::Group { add }` | `NWK_GROUP_MEMBERSHIP` op 1 / 2 (`Hub::group_membership`) |
| `Request::RemoveDevice` | `NWK_REMOVE_DEVICE`, `TBL_INVALIDATE` of the `DEVICE` entry, the store's device record (`Hub::purge_device`) |
| `Request::PermitJoin` | `Hub::permit_join_on(secs, target)` |
| `Hub::on_aps_indication` | `EVT_APS_DATA_INDICATION` from `Hub::subscribe()` |
| `Hub::on_device_joined` | `EVT_DEVICE_JOINED` with an admitted decision |
| `Hub::on_gp_event` | `EVT_GP_FRAME`, `EVT_GP_COMMISSIONING`, `EVT_GP_COMMISSIONED`, `EVT_GP_COMMISSIONING_FAILED`, `EVT_GP_DECOMMISSIONED`, `EVT_GP_REMOTE_*` (owned mirrors in `gp::types`, re-exported from `hub_coord::gp`, field names 1:1 with `zigbee_zrhp::msg::gp`) |
| `Hub::tick(now)` | a 1 s timer |

The hub endpoint (1, HA profile) must be registered with `add_endpoint`.
Wanted later: remote GP request timing from the APS confirm (spec 13.8;
the engine uses 5 s from the send).

## zdef: what is used, and the API requests

Used: `zdef::load` (canonical decode, validation, verifier, `requires`),
the model, `expr::Vm` with a `Host`, `matching::score_clause` through
`Definition::match_score`, `ContentHash`, `Fingerprint::hash16` (equal to
the engine's fingerprint hash, property-tested), the zdefc golden CBOR of
`definitions/examples` (the scenarios load exactly those bytes).

Not used, and why:

1. **`zdef::resolve` for the merge — decided: the engine keeps its own
   merge.** The generic tier needs behaviour that a `zdef::Entity` cannot
   carry and the hub cannot compile at run time (zdef has no compiler):
   attribute-derived scaling (Metering/Electrical multiplier and divisor
   attributes, unless a layer fixes `mul`/`div`), cluster-command write paths
   (On/Off, Move to Level with On/Off, Move to Color Temperature, Go To Lift
   Percentage, Lock/Unlock), mireds ↔ kelvin, IAS zone bits. Making
   `Entity` expressive enough would put engine semantics into the v1 wire
   format. Instead the definition layers are pinned to the reference: every
   vendor scenario checks that the `(endpoint, key)` set a catalog definition
   contributes equals what `zdef::resolve` yields for the same definition
   and fingerprint (`scenarios::assert_zdef_resolve_agrees`).
2. **`expr::Host` lifetimes.** `state()`/`opt()` return `Value<'a>` borrowed
   for the evaluation; a host with owned state needs an arena (the adapter
   uses `typed-arena`). Still open (an owned/`Cow` return or an arena hook).

Closed in `zdef-size` (2026-11-20): `ConfigureOp::Cmd` has an optional
`payload` expression (evaluated when the configure plan is built, with
options and state); part keys `color_x`, `color_y`, `hue`, `saturation`,
`command`; the GP score follows the spec (600, no extras); `GpFingerprint`
carries `switch_info` and `security_level`; `codec.tuya_schedule_week` is
implemented (variants `multi_dp`, `single_dp`, `trv602z`, `trv603wz`, byte
vectors checked against zigbee-herdsman-converters) and the engine loads
with all of `HubFeatures::v1()`; `fp.manufacturer`/`fp.model` in
`present_if`.

## Decisions worth knowing

- **ZCL codec is local.** zigbee-rs `zigbee-zcl` was evaluated and not
  reused: device-side (server) code with 32 B string and 128 B payload
  `heapless` buffers, no `int24`/`uint40`/`int48` or composite types, no
  client-side builders or response parsers. `zigbee-gp` is reused (git
  dependency, the workspace's zigbee-rs revision): the commissioning payload decoder and the
  GP default translation (`Derived` payloads of hub-side bindings).
- **API parameter names.** The envelope's `id` is the request ID, so the
  spec's `id` parameters are named `device`, `definition` and `binding`.
- **uids** are `<device>:<endpoint>:<key>`; device-level diagnostics
  (`linkquality`, `rssi`, `last_seen`) use endpoint 0, GP devices 242.
- **Composite states**: the primary part is the HA state (`on_off`,
  `hvac_mode`, `state`, cover position → open/closed); other parts are
  attributes under their part names; lights expose HA's `brightness`,
  `color_temp_kelvin`, `xy_color`, `hs_color`, `color_mode`.
- **Hub-side GP bindings** de-duplicate (frame counter, command) for 2 s in
  addition to the NCP; contact-mask triggers (0x69/0x6A) are hub-side only
  (a Translation Table entry cannot express a contact mask); a group
  binding needs its members to run on-device, otherwise it is one groupcast.
- The Tuya magic packet is one Read of six Basic attributes (the herdsman
  frame), the only read above the five-attribute rule.

## Tests

`cargo test -p hub-devices`: unit tests per module, golden scenarios in
`src/scenarios/` (plain ZCL sensor and colour light, Efekta settings,
Aqara P1, Philips RWL022 and SML001, Innr SP 120, a generic remote,
zigbee-rs self-description over ZRDS chunks, Tuya ME167 TRV and T/H
sensor, FlowerX GP variants, BGT1 GP, zigbee-rs GP sensor/switch, EnOcean
PTM 216Z, generic GP tier, GP bindings on-device and hub-side), WebSocket
API flows (`src/api/tests.rs`) and property tests (`src/scenarios/props.rs`).
A device simulator (`src/testutil/sim.rs`) answers ZDO/ZCL/EF00. The YAML
loader and the reference expression interpreter in `src/testutil/` are
test-only; a cross-check test asserts that they and the zdefc CBOR + zdef VM
path produce identical states.
