**English** | [Русский](api.ru.md)

# RFC 0002, Appendix A: API and transfer document sketch

> **Status: Draft / non-normative.** A sketch for review, not an API
> contract. Names, fields and errors may change; the implementing pull
> requests define them in
> [`api/schema/zrh-api-1.schema.json`](../../../api/schema/zrh-api-1.schema.json)
> and [docs/api.md](../../api.md). Every addition is additive within API
> major 1. Main text: [RFC 0002](../0002-device-migration-between-hubs.md).

Conventions follow the hub's WebSocket API (`docs/device-support.md`
§14.1): requests `{"id", "type", …}`, results
`{"id", "type": "result", "success", "result" | "error": {"code", "message"}}`,
events on subscribed topics. New topic: `migration`. All of this is
**[P]**.

## A.1 Phase 1

### Identity and capabilities

| Type | Change |
|---|---|
| `hub/info` | adds `hub_id` (32 hex, random, persisted; new after a hub factory reset) and `migration` `{version: 1, allow_list: "native" \| "install_code_only" \| "emulated" \| "none", entry_kinds: ["install_code", "well_known"], max_inflight, epoch}` (RFC §5.2) |
| `auth_ok` | `features` gains `migration` when `migration.version` ≥ 1 |
| event `device_removed` | adds `reason` (`removed`, `left`, `moved`) and, for `moved`, `to: {hub_id, name}` |
| event `device_added` | adds `migrated_from: {hub_id, job}` |

### Source hub (A)

| Type | Parameters | Result |
|---|---|---|
| `migration/plan` | `devices`, `target` `{hub_id}` | Read-only. Per device: `class` (`router`, `end_device`, `sleepy`, `green_power`), `method` (`leave`, `await_user`), `entry_kind` (`install_code` \| `well_known`), `eligible` + `reason`, `return_path` (`armed` \| `waivable` \| `none`), `user_action` (a hint from the definition, or null), `children`, `not_carried` (`groups`, `bindings`, `rules`, `ota`, `scenes`), `warnings`. Job: `joining_open` (must be false), `capacity` |
| `migration/export` | `job` (UUID from the orchestrator), `devices` | The transfer document (A.2), chunked as the import document is (`more: true`); marks devices `migrating` (persisted). Idempotent per `job`. Errors: `busy`, `not_found`, `blocked` (OTA running, removal in progress) |
| `migration/release` | `job`, `device`, `method` (`leave` \| `await_user`), `deadline_s` | Gate G2. Locks A's permit join for the job. `leave`: the leave of `devices/remove`, tagged `moved`, persisted and re-queued after a restart; `await_user`: nothing sent. Result `{status: "left" \| "leaving" \| "awaiting_user"}` |
| `migration/finish` | `job`, `device`, `outcome` (`moved` \| `returned` \| `lost`) | `moved`: record → tombstone (7 days), event `device_removed {reason: "moved", to}`. `returned`: marks cleared. `lost`: tombstone kept |
| `migration/abort` | `job` | queued leaves dropped, marks cleared, permit-join lock released |
| `migration/return` | `device` | needs A's `entry_kinds` to cover the device's kind (else `unsupported` unless the user waived it): arms a targeted admission on A for that IEEE and restores from the tombstone when it joins |
| `migration/tombstones` | — | `[{device, to, at, expires}]` |
| `migration/status` | `job` | per-device states (RFC §5.4) |

### Target hub (B)

| Type | Parameters | Result |
|---|---|---|
| `migration/prepare` | `job`, `source` `{hub_id, name}`, the transfer document (chunked) | Validates and stages. Per device: `status` (`staged`, `conflict` (already B's device), `skip` + `reason`), `definition` (as `network/import/preview`), `uid_changes` |
| `migration/admit` | `job`, `devices` (≤ `max_inflight`), per device `install_code` (optional), `window_s` (60–3600, refreshed in ≤ 254 s steps), `scan_first` (default true), `force` | Gate G1: arms entries, reads them back, opens a listed-only window. Result `{neighbours_open: [{channel, ext_pan_id, pan_id}], admitting, allow_list, epoch}`. Errors: `neighbour_open` (without `force`), `unsupported` (no entry kind for a device), `readback_mismatch` |
| `migration/cancel` | `job`, `device` (optional) | entries removed; staged records dropped unless already joined |
| `migration/status` | `job` | per-device states and deadlines |

Events (topic `migration`): `migration_progress {job, device, side,
state, detail}`; `migration_prompt {job, device, text, deadline}` for user
actions; `migration_alert {job, device, kind: "mismatch" |
"entry_already_used"}` (RFC §5.5).

Errors (both sides): `unauthorized`, `busy`, `not_found`, `conflict`,
`unsupported`, `invalid_value`, `storage_full`, `neighbour_open`,
`readback_mismatch`, `blocked`, `timeout`.

## A.2 Transfer document `zigbee-rs-hub/device-transfer` v1 (phase 1)

The device entry is the import document's (`docs/migration.md:240-290`)
plus a `hub` block; there is no `network` part and no `secrets` part.
Unknown fields are kept and ignored. Identifiers below are placeholders.

```json
{
  "format": "zigbee-rs-hub/device-transfer", "version": 1,
  "job": "00000000-0000-4000-8000-000000000000",
  "source": {"hub_id": "<32 hex>", "name": "Kitchen hub", "api_version": "1.x"},
  "devices": [{
    "ieee": "<16 hex>", "name": "Hall light",
    "type": "router", "manufacturer": "Example", "model": "Bulb-1",
    "manufacturer_code": 4660, "power_source": 1,
    "node_descriptor": {"logical_type": 1, "mac_capabilities": 142, "manufacturer_code": 4660},
    "endpoints": [{"id": 11, "profile": 260, "device_id": 269, "in": [0, 3, 4, 5, 6, 8, 768], "out": [25]}],
    "attributes": [{"ep": 11, "cluster": 768, "attr": 16394, "value": 31}],
    "hub": {
      "disabled": false,
      "pinned": {"id": "<catalog definition id>", "source": "catalog"},
      "options": {"power_on_behavior": "previous"},
      "entities": [{"uid": "zb:<ieee>:11:light", "name": "Hall", "enabled": true}],
      "reporting": [{"ep": 11, "cluster": 768, "attr": 7, "report": [1, 300, 10]}]
    }
  }]
}
```

Field rules: `entities[].uid` must start with the device's id; a `pinned`
definition B cannot resolve makes the device `skip` with
`reason: "definition"`.

## A.3 Home Assistant integration (phase 1)

| Area | Change |
|---|---|
| `hub.py` `_remove_device` / `_remove_entity` (`ha:custom_components/zigbee_rs_hub/hub.py:581-624`) | on `reason: "moved"` remove entity objects, keep registry entries, record a pending move |
| `hub.py` `_sync_device` (`:556-578`) | a device whose registry entry belongs to another config entry of this domain: re-parent when a pending move or `migrated_from` matches, else a repair issue |
| Entity creation (`entity.py:66-72`) | update the registry entries' `config_entry_id` before adding entities of a re-parented device |
| Options flow, services | "Move devices to another hub" (plan, confirm, progress, prompts); `move_devices`, `return_device` |
| Diagnostics | job and per-device states |

## A.4 Deferred (RFC §6)

Sketched in the first draft (history of this file,
[#251](https://github.com/faronov/zigbee-rs-hub/pull/251)), not part of
phase 1:

- `migration/grant`, `migration/grant/request`, `migration/grant/revoke`
  and a challenge-response `auth` with a grant; an `identity_key` in
  `hub/info`; the DNS-SD service `_zigbee-rs-hub._tcp` (RFC §6.2).
- `migration/export.seal` and a transfer document `secrets` object
  (`x25519-hkdf-aes128gcm`) for install-code and GPD keys (RFC §6.3).
- `hub` block fields `groups`, `bindings`, `ota`, `gp`,
  `install_code_known`; top-level `definitions` and `rules`;
  `migration/prepare.options` for group conflicts (RFC §6.1, §6.4).
- `method` values `touchlink_reset`, `commissioning_cluster`, `gp_sink`
  (RFC §6.4, §6.6, §6.7).
