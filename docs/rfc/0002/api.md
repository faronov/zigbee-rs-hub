# RFC 0002, Appendix A: API and transfer document drafts

All of this is **[P] Proposed**. Message conventions follow the hub's WebSocket API (`docs/device-support.md` §14.1): requests `{"id", "type", …}`, results `{"id", "type": "result", "success", "result" | "error": {"code", "message"}}`, events on subscribed topics. Every addition is additive within API major 1 (one minor bump for P1, one for P2). New topic: `migration`.

## A.1 Identity, discovery, credentials

| Type | Parameters | Result |
|---|---|---|
| `hub/info` (extended) | — | adds `hub_id` (32 hex: the first 128 bits of SHA-256 of the hub's Ed25519 identity public key, created at first start; a factory reset of the hub makes a new one), `identity_key` (base64 public key), `migration` {`version`: 1, `allow_list`: `native` \| `emulated` \| `none`, `max_inflight` (B's admission capacity: 8 or 16), `touchlink`: bool, `gp_transfer`: bool, `seal`: [`x25519-hkdf-aes128gcm`]} |
| `migration/grant` | `devices` [device ids], `ttl_s` (60–3600, default 1800), `label` | admin only. `grant` (`ZRT1-` + 26 base32 characters, shown once, plus A's `hub_id` in the text/QR form), `expires`. Stored hashed with its scope. |
| `migration/grant/request` | `hub_id`, `name`, `devices` (sent **before** `auth`, same subnet rule as `hub/link/start`) | waits for approval in A's UI or a press of A's button within 60 s; result `grant`. Errors: `forbidden`, `timeout`, `unsupported` |
| `migration/grant/revoke` | `grant` (or `all`) | `revoked` |
| `auth` (extended) | challenge-response: `auth_required` carries `nonce` and A's `identity_key`; the client sends `{"type": "auth", "grant_id": "<first 8 chars>", "identity_key": "<B's>", "mac": HMAC-SHA256(grant secret, nonce \|\| A key \|\| B key)}` — the secret never crosses the wire | `auth_ok` with `scope: "migration"`; any request outside the grant's scope answers `unauthorized` |

DNS-SD (ESP hubs): `<host>._zigbee-rs-hub._tcp.local`, SRV port 80, TXT `id=<hub_id>`, `api=1.13`, `mig=1`, `path=/api`.

## A.2 Source hub (A)

| Type | Parameters | Result |
|---|---|---|
| `migration/plan` | `devices`, `target` (optional: `{hub_id, channel}` to evaluate channel and GP rules) | Read-only. Per device: `class` (`router`, `end_device`, `sleepy`, `green_power`), `method` (`leave`, `await_user`, `touchlink_reset`, `commissioning_cluster`, `gp_sink`), `user_action` (null or a hint text from the definition), `install_code_known`, `children` [device ids], `sole_path_for` [device ids], `bindings_lost` [{`from`, `to`, `cluster`}], `bindings_closure` [device ids that would keep them], `groups` [{`id`, `name`, `members_staying`}], `rules` {`move`: [ids], `split`: [ids]}, `ota_job` (blocking if running), `warnings`. Job-level: `joining_open` (A must close it), `capacity` |
| `migration/export` | `job` (UUID from the orchestrator), `devices`, `seal` {`alg`, `pub` (B's ephemeral X25519 public key, base64), `sig` (Ed25519 signature by B's identity key over `alg \|\| pub \|\| job \|\| A hub_id`), `identity_key` (B's), `target_hub_id`} — A refuses (`seal_failed`) unless the signature verifies and `identity_key` hashes to `target_hub_id` | The transfer document (A.4), chunked as the import document is (`more: true`); marks devices `migrating` (persisted). Idempotent per `job`. Errors: `busy` (another job, a network job), `not_found`, `blocked` (OTA running, removal in progress) |
| `migration/release` | `job`, `device`, `method` (`leave` \| `await_user`), `deadline_s` | Installs a deny entry for the IEEE on A's Trust Center (10 min or until the job ends; ZRHP Z2, else best effort). `leave`: the leave request as `devices/remove` (`wait` semantics), tagged `moved`, re-queued after a restart; `await_user`: nothing is sent. Result `{status: "left" \| "leaving" \| "awaiting_user"}` |
| `migration/finish` | `job`, `device`, `outcome` (`moved` \| `returned` \| `lost`) | `moved`: the record goes, a tombstone stays (7 days), event `device_removed {id, reason: "moved", to: {hub_id, name}}`; the deny entry from `release` lapses. `returned`: marks and the deny entry cleared. `lost`: tombstone kept, record goes |
| `migration/abort` | `job` | queued leaves dropped, marks cleared |
| `migration/tombstones` | — | [{`device`, `to`, `at`, `expires`}] |
| `migration/return` | `device` | replaces the deny entry with an allow entry, opens a targeted window on A for that IEEE and restores from the tombstone when it joins |
| `migration/status` | `job` | per-device states (RFC §7.5) |

Events (topic `migration`): `migration_progress {job, device, side: "source", state, detail}`.

## A.3 Target hub (B)

| Type | Parameters | Result |
|---|---|---|
| `migration/prepare` | `job`, `source` {`hub_id`, `name`}, the transfer document (chunked), `options` {`group_conflicts`: `remap` \| `merge_by_name`, `rules`: bool, `late_adoption_days` (0–7)} | Validates and stages. Per device: `status` (`staged`, `conflict` (the IEEE is already B's device), `skip` + `reason`), `definition` (as `network/import/preview`), `uid_changes` (entities whose uid would differ on B), `group_map` [{`from`, `to`}], `secrets` (`sealed_ok` \| `seal_failed` \| `none`). Also returns B's `seal.pub` for the export when called before it (two-step flow) |
| `migration/admit` | `job`, `devices` (≤ `max_inflight`), `window_s` (60–3600, refreshed in ≤ 254 s steps), `target` (`all` or a router device id), `scan_first` (default true), `force` | Starts admission. Result `{neighbours_open: [{channel, ext_pan_id, pan_id}], admitting: [device ids], allow_list: "native" \| "emulated"}`. With `neighbours_open` non-empty and no `force`: error `neighbour_open` |
| `migration/cancel` | `job`, `device` (optional) | entries removed; staged records discarded unless the device already joined |
| `migration/status` | `job` | per-device states, deadlines |

Events: `migration_progress {job, device, side: "target", state: "admitting" \| "joined" \| "authorized" \| "restoring" \| "done" \| "moved_with_warnings" \| "lost", detail}`; `device_added` gains `migrated_from {hub_id, job}`; `migration_prompt {job, device, text, deadline}` for user actions.

Errors (both sides): `unauthorized`, `busy`, `not_found`, `conflict`, `unsupported`, `invalid_value`, `storage_full`, `neighbour_open`, `blocked`, `seal_failed`, `timeout`.

## A.4 Transfer document `zigbee-rs-hub/device-transfer` v1

The device entry is the import document's (`docs/migration.md:240-290`) plus a `hub` block; `network` is absent (a device move carries no network part). A whole-network hub → hub import (RFC §4) uses `zigbee-rs-hub/import` with `source.kind: "zigbee-rs-hub"` and the same per-device `hub` block.

```json
{
  "format": "zigbee-rs-hub/device-transfer", "version": 1,
  "job": "7f9c2d0e-…", "source": {"hub_id": "…", "name": "Kitchen hub", "api_version": "1.13"},
  "devices": [{
    "ieee": "0017880100f1e2d3", "name": "Hall light", "area": "Hall",
    "type": "router", "manufacturer": "Signify Netherlands B.V.", "model": "LCT015",
    "manufacturer_code": 4107, "power_source": 1,
    "node_descriptor": {"logical_type": 1, "mac_capabilities": 142, "manufacturer_code": 4107},
    "endpoints": [{"id": 11, "profile": 260, "device_id": 269, "in": [0, 3, 4, 5, 6, 8, 768], "out": [25]}],
    "attributes": [{"ep": 11, "cluster": 768, "attr": 16394, "value": 31}],
    "hub": {
      "disabled": false,
      "pinned": {"id": "user:hall-light", "source": "user"},
      "options": {"power_on_behavior": "previous"},
      "entities": [{"uid": "zb:0017880100f1e2d3:11:light", "name": "Hall", "enabled": true}],
      "reporting": [{"ep": 11, "cluster": 768, "attr": 7, "report": [1, 300, 10]}],
      "groups": [{"id": 4097, "name": "Hall"}],
      "bindings": [{"ep": 11, "cluster": 6, "dst": {"device": "zb:000d6ffffe1a2b3c", "ep": 1}}],
      "ota": {"policy": "manual"},
      "install_code_known": true,
      "gp": null
    }
  }],
  "definitions": [{"id": "user:hall-light", "format": "zdef", "source": "…"}],
  "rules": [{"v": 1, "id": "hall-night", "…": "…"}],
  "secrets": {"alg": "x25519-hkdf-aes128gcm", "pub": "…", "nonce": "…", "ct": "…"}
}
```

`secrets` plaintext (only inside the AEAD): `{"devices": {"<ieee>": {"install_code_key": "<32 hex>", "gp_key": "<32 hex>", "gp_key_type": 4}}}`. Associated data: `format`, `version`, `job`, source and target `hub_id`. B's ephemeral key is signed by B's identity key (A.2 `migration/export`). HKDF-SHA256: IKM = X25519(A_eph, B_eph); salt = SHA-256(A identity key \|\| B identity key); info = `"zrh-mig-v1" || job || source hub_id || target hub_id`; 16-byte key, 12-byte nonce. A GP device's `gp` block carries the sink record without the key (ZRHP `GP_SINK` record fields as JSON); its key, when movable (RFC §11.4), is in `secrets`.

Field rules: unknown fields are kept and ignored (as in the import document); `entities[].uid` must start with the device's id; `bindings[].dst.device` naming a device that is neither in the document nor on B is reported as `bindings_lost` on B and not created; `rules` are moved only when every uid they reference is in the document or already on B.

## A.5 Home Assistant integration changes

| Area | Change |
|---|---|
| `hub.py` `_remove_device` / `_remove_entity` (`ha:custom_components/zigbee_rs_hub/hub.py:581-624`) | Honour `reason: "moved"`: remove entity objects, keep registry entries, record a pending move |
| `hub.py` `_sync_device` (`:556-578`) | On a device whose registry entry belongs to another config entry of this domain: re-parent when a pending move or `migrated_from` matches, else raise a repair issue |
| Entity creation (`entity.py:66-72`) | Before adding entities for a re-parented device, update their registry entries' `config_entry_id` |
| Options flow | "Move devices to another hub" (plan, confirm, progress, prompts) |
| Services | `move_devices`, `return_device` |
| Diagnostics | job state and per-device states, no secrets |
