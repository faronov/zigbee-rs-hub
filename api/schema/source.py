"""Source of the WebSocket API schema (`zrh-api-1.schema.json`, docs/api.md).

`tools/api_schema.py generate` makes the schema from this file and from
`inventory.json`, which the hub's tests generate from the code (every
request type the hub handles; the parameters the engine's parser requires,
with their JSON types). Here: what the code cannot say, the meaning, the
optional parameters, the results and the events. Every request type of the
inventory needs an entry in `REQUESTS` (a summary at least); an entry the
inventory lacks fails, unless it is a platform's (`provider="platform"`:
handled by a firmware's hooks, outside the hub's application) or answered
before `auth` (`provider="preauth"`).

Conventions (docs/api.md, "Schema"):

- Parameters: `params` lists those this schema describes. `complete=True`
  says they are all the request takes: a client sending another one is
  wrong (the hub ignores unknown fields, the schema refuses them).
- Results and events describe what clients may rely on: `required` fields
  are always sent; every object may gain fields in a minor version, so
  clients ignore what they do not know.
- Within major 1, a change is additive only (`tools/api_schema.py compat`).
- An enumeration of a value the code's enum makes (inventory.json `enums`)
  lists exactly the values it serializes to.
"""

from __future__ import annotations

from typing import Any

S: dict[str, Any] = {"type": "string"}
I: dict[str, Any] = {"type": "integer"}
U: dict[str, Any] = {"type": "integer", "minimum": 0}
N: dict[str, Any] = {"type": "number"}
B: dict[str, Any] = {"type": "boolean"}
ANY: dict[str, Any] = {}
O: dict[str, Any] = {"type": "object"}
A: dict[str, Any] = {"type": "array"}


def opt(s: dict[str, Any]) -> dict[str, Any]:
    """`s` or null."""
    if "enum" in s:
        s = {**s, "enum": [*s["enum"], None]}
    t = s.get("type")
    if isinstance(t, str):
        return {**s, "type": [t, "null"]}
    if isinstance(t, list):
        return {**s, "type": [*t, "null"]} if "null" not in t else s
    return {"anyOf": [s, {"type": "null"}]}


def arr(items: dict[str, Any], **kw: Any) -> dict[str, Any]:
    """An array of `items`."""
    return {"type": "array", "items": items, **kw}


def enum(*values: Any) -> dict[str, Any]:
    """One of `values` (strings)."""
    return {"type": "string", "enum": list(values)}


def obj(props: dict[str, Any] | None = None, required: tuple[str, ...] | list[str] = (), **kw: Any) -> dict[str, Any]:
    """An object; `required` keys always present."""
    o: dict[str, Any] = {"type": "object"}
    if props:
        o["properties"] = props
    if required:
        o["required"] = sorted(required)
    o.update(kw)
    return o


def ref(name: str) -> dict[str, Any]:
    """A shared definition (`$defs/<name>`)."""
    return {"$ref": f"#/$defs/{name}"}


def desc(s: dict[str, Any], text: str) -> dict[str, Any]:
    """`s` with a description."""
    return {**s, "description": text}


DEVICE_ID = desc(S, "Device ID: `zb:<IEEE, 16 hex digits>`, `gp:<GPD source ID, 8 hex digits>` or `grp:<group, 4 hex digits>`")
UID = desc(S, "Entity uid: `<device ID>:<endpoint>:<key>`")
TS = desc(N, "Unix time, seconds (fractional)")

# Shared definitions (`$defs`), referenced as ref(name); `topic` (the
# subscription topics) is generated from the inventory.
DEFS: dict[str, Any] = {
    "error": obj(
        {
            "code": desc(
                S,
                "Error code. Known: invalid_format, invalid_value, not_found, unsupported, busy, failed, "
                "no_space, timeout, unauthorized, verification_failed, registry_read_only, remove_failed, "
                "device_unavailable, network_required, invalid_state, not_delivered, zcl_status, cancelled, "
                "internal_error, network_not_up (1.15), ncp_layout_mismatch (1.15), insufficient_space (1.15: no "
                "room on the Linux hub's file system for a download or an upload, the message says how much is needed "
                "and available), stored_network_not_up (1.17: `network/reset` of a stored network that is not up, "
                "which no backup can be taken of: `skip_backup` with the same `token` replaces it), token_required "
                "(1.17: a `network/reset` that would erase a network, sent without `token`), network_changed (1.17: "
                "the radio's network is not the one the `token` confirmed; nothing was changed), in_doubt (1.17: sent, "
                "but the NCP's link reset before it answered: it may have been done); a minor version may add codes",
            ),
            "message": S,
            "reason": desc(
                S,
                "API 1.15: why, as a word (`network_not_up`: no_network, lost, mismatch, held, starting, not_up; "
                "`ncp_layout_mismatch`: the code)",
            ),
            "hint": desc(S, "API 1.15: what the operator can do about it, for people"),
        },
        ("code", "message"),
    ),
    "definition_layer": obj(
        {
            "source": enum("generic", "catalog", "fetched", "self_description", "user"),
            "id": S,
            "revision": U,
            "content_hash": opt(S),
            "partial": B,
            "score": opt(N),
        },
        ("source", "id"),
    ),
    "device": desc(
        obj(
            {
                "id": DEVICE_ID,
                "ieee": opt(S),
                "nwk": opt(U),
                "src_id": opt(S),
                "manufacturer": opt(S),
                "model": opt(S),
                "model_id": opt(S),
                "definition_model": opt(S),
                "sw_version": opt(S),
                "hw_version": opt({"type": ["integer", "string"]}),
                "name": opt(S),
                "via": S,
                "power": enum("mains", "battery", "energy_harvesting"),
                "available": B,
                "last_seen": opt(TS),
                "lqi": opt(U),
                "rssi": opt(I),
                "warnings": arr(S),
                "interview": enum("in_progress", "partial", "complete", "imported"),
                "disabled": B,
                "definition": arr(ref("definition_layer")),
                "logical_type": desc(enum("coordinator", "router", "end_device", "unknown"), "The Node descriptor's logical type; unknown: a reserved value"),
                "rx_on_when_idle": B,
                "sleepy": B,
                "link_stale": B,
                "unavailable_reason": S,
                "unavailable_since": TS,
                "interview_since": TS,
                "interview_failed": arr(S),
                "interview_quirk": S,
                "removal": enum("removing", "remove_failed"),
                "removal_since": TS,
                "removal_deadline": TS,
                "removal_reason": S,
                "removal_message": S,
                "rejoins": U,
                "announces": U,
                "leaves": U,
                "support": desc(
                    enum("definition", "generic_complete", "generic_partial"),
                    "API 1.13 (spec 5.6): a definition matched, else whether generic support exposes everything the device has",
                ),
                "support_gaps": desc(
                    arr(ref("support_gap")),
                    "API 1.13, `generic_partial` only: what generic support does not expose (at most 8)",
                ),
            },
            ("id", "name", "available", "interview"),
        ),
        "Device record (spec 4.1); a group's device (`grp:`) has fewer fields",
    ),
    "support_gap": desc(
        obj(
            {
                "kind": enum(
                    "interview_incomplete",
                    "tuya_ef00",
                    "mfr_cluster",
                    "unmapped_cluster",
                    "mfr_attribute",
                    "reporting_refused",
                    "gp_manufacturer",
                ),
                "endpoint": U,
                "cluster": U,
                "attribute": U,
                "manufacturer": U,
            },
            ("kind",),
        ),
        "What generic support does not expose (spec 5.6); clients show kinds they do not know generically",
    ),
    "entity": desc(
        obj(
            {
                "uid": UID,
                "device": DEVICE_ID,
                "endpoint": U,
                "key": S,
                "platform": S,
                "device_class": opt(S),
                "unit": opt(S),
                "state_class": opt(S),
                "category": opt(enum("config", "diagnostic")),
                "enabled_default": B,
                "name": opt(S),
                "translation_key": opt(S),
                "precision": opt(I),
                "capabilities": O,
                "source": S,
                "orphaned": B,
            },
            ("uid", "device", "endpoint", "key", "platform"),
        ),
        "Entity record (spec 4.2)",
    ),
    "state": desc(
        obj(
            {
                "uid": UID,
                "state": ANY,
                "attributes": O,
                "available": B,
                "last_changed": opt(TS),
                "last_reported": opt(TS),
            },
            ("uid", "state", "attributes", "available"),
        ),
        "State message (spec 4.5): the entity's state as Home Assistant takes it",
    ),
    "alarm_panel": desc(
        obj(
            {
                "enabled": B,
                "state": enum("disarmed", "armed_home", "armed_night", "armed_away", "arming", "pending", "triggered"),
                "alarm": enum("none", "burglar", "fire", "emergency", "police_panic", "fire_panic", "emergency_panic"),
                "seconds_remaining": U,
                "code_set": B,
                "arm_requires_code": B,
                "exit_delay_s": U,
                "entry_delay_s": U,
            },
            ("enabled", "state", "alarm", "seconds_remaining", "code_set"),
        ),
        "The alarm panel keypads talk to (device-support 5.4, API 1.16)",
    ),
    "network": desc(
        obj(
            {
                "state": desc(S, "up, down, forming, …"),
                "channel": opt(U),
                "pan_id": opt(U),
                "ext_pan_id": opt(S),
                "nwk_update_id": U,
                "permit_join_s": U,
                "tx_power": opt(I),
                "session": S,
                "ownership": S,
                "registry": O,
                "token": desc(
                    S,
                    "API 1.17: the network token, what `network/reset` confirms: this start of the hub, the radio and "
                    "its session, the network's state and identity and every network-state change since; absent while "
                    "the session is not ready",
                ),
                "restore_pending": desc(
                    obj({"kind": enum("restore", "import", "unknown"), "ext_pan_id": S, "attempts": U, "since": U}, ("kind", "ext_pan_id", "attempts", "since")),
                    "API 1.17: a restore or an import changed the radio and did not end well: the radio's network may be incomplete; "
                    "a retry restores the radio again, its frame counters above the interrupted attempt's. Absent otherwise",
                ),
                "fault": desc(
                    obj(
                        {"code": enum("ncp_layout_mismatch"), "message": S, "hint": S, "flash_kib": U},
                        ("code", "message", "hint"),
                    ),
                    "API 1.15: the radio runs no Zigbee stack (a firmware built for a larger flash than the radio's); "
                    "absent otherwise. Requests that need the network answer an error with this code",
                ),
                "stack": desc(
                    obj(
                        {
                            "restarts": U,
                            "last_restart_s": opt(U),
                            "previous_restart_s": opt(U),
                            "failing": obj({"for_s": U, "failures": U, "restart_in_s": U, "message": S}, ("for_s", "failures", "restart_in_s", "message")),
                        },
                        ("restarts", "last_restart_s", "previous_restart_s"),
                    ),
                    "API 1.19: the radio's Zigbee stack kept failing (zigbee-rs NCPs after 0.1.14): how often the radio restarted itself "
                    "for it since the hub's start, the seconds since the last two of these restarts, and `failing` while it fails now. "
                    "Absent when neither happened",
                ),
                "time": N,
                "time_utc": ANY,
                "time_synced": B,
                "capacity": obj({"asdu": U, "in_flight": U}),
                "ncp": obj(
                    {
                        "backend": enum("zrhp", "ezsp", "znp"),
                        "board": opt(S),
                        "product": opt(S),
                        "fw": opt(S),
                        "ieee": opt(S),
                        "chip": ANY,
                        "protocol": opt(S),
                        "baud": U,
                        "flow_control": B,
                        "flash_kib": opt(U),
                    }
                ),
            },
            ("state",),
        ),
        "`network/info`, the snapshot's `network`",
    ),
    "firmware_slots": desc(
        obj(
            {
                "running": ANY,
                "version": opt(S),
                "target": S,
                "target_size": U,
                "target_holds": opt(S),
                "replaces_stock": B,
                "state": enum("idle", "uploading", "ready"),
                "written": opt(U),
                "size": opt(U),
                "ready_version": opt(S),
                "ready_authenticity": opt(S),
                "ready_release": opt(S),
                "trust": ANY,
                "chunk": U,
                "trial": S,
                "board": opt(S),
                "busy": ANY,
                "method": desc(S, "API 1.15: `linux`, the Linux hub's own binary (firmware/linux `selfupdate`); absent on the ESP hubs"),
                "allowed": desc(B, "The Linux hub may replace its binary (`why_not` says why not)"),
                "why_not": opt(S),
                "online": desc(B, "The Linux hub downloads releases itself (`firmware/check`, `firmware/update`)"),
                "unsigned_uploads": B,
                "job": desc(opt(enum("checking", "downloading", "failed")), "The Linux hub's own check or download, or its failure (`message`)"),
                "message": opt(S),
                "latest": desc(opt(O), "The release `firmware/check` found: `tag`, `version`, `newer`, `signature`, `notes_url`, `file`, `size`"),
                "asset": S,
                "staged": opt(S),
                "backup": opt(S),
            },
            ("state",),
        ),
        "`firmware/status` of a hub that updates its other app slot (hub-app `selfupdate`), or of the Linux hub's binary "
        "(`method` linux, firmware/linux `selfupdate`)",
    ),
    "firmware_safeboot": desc(
        obj(
            {
                "method": {"const": "safeboot"},
                "running": S,
                "version": opt(S),
                "trial": S,
                "board": opt(S),
                "safeboot": opt(S),
                "trust": ANY,
                "last_good_board": opt(S),
                "last_good": opt(S),
                "last_update": ANY,
                "upload_url": S,
                "status_url": S,
                "offline_s": U,
                "updater": desc(
                    opt(
                        obj(
                            {
                                "state": desc(
                                    enum("ok", "installing", "broken"),
                                    "`installing`: `factory` being written; `broken`: an install did not finish (or no updater image): nothing starts the updater, app updates are refused, the hub runs on",
                                ),
                                "message": opt(S),
                                "install": opt(
                                    obj(
                                        {
                                            "pass": enum("verify", "write"),
                                            "done": U,
                                            "total": U,
                                            "version": opt(S),
                                            "release": S,
                                            "keys": arr(S),
                                        },
                                        ("pass", "done", "total"),
                                    )
                                ),
                                "chunk": U,
                                "passes": U,
                                "factory_size": U,
                            },
                            ("state",),
                        )
                    ),
                    "API 1.14: the updater itself and its install through `firmware/updater/*` (docs/safeboot.md, \"Updating the updater\")",
                ),
            },
            ("method",),
        ),
        "`firmware/status` of a safeboot layout (its updater in `factory`; espapp `safeboot::status`)",
    ),
    "updates": desc(
        obj(
            {
                "catalog": B,
                "ota": enum("store", "stream", "off"),
                "ncp": enum("online", "manual", "off"),
            },
            ("catalog", "ota", "ncp"),
        ),
        "What the Linux hub downloads and updates on its own (API 1.15)",
    ),
    "topology": desc(
        obj(
            {
                "nodes": arr(obj({"nwk": U, "ieee": opt(S), "device": opt(DEVICE_ID), "name": opt(S), "type": S}, ("nwk", "type"))),
                "links": arr(obj({"source": U, "target": U, "lqi": opt(U), "relationship": S}, ("source", "target"))),
                "routes": arr(obj({"source": U, "dst": U, "next_hop": U, "status": S})),
                "notes": arr(S),
            },
            ("nodes", "links"),
        ),
        "A network map (`network/topology`)",
    ),
    "group": obj(
        {
            "id": U,
            "name": S,
            "device": S,
            "entity": opt(S),
            "members": A,
            "scenes": A,
            "hub_member": B,
            "deleting": B,
            "hub_error": opt(S),
        },
        ("id", "name"),
    ),
}

# Client → hub frames other than requests.
CLIENT_FRAMES: dict[str, Any] = {
    "auth": desc(obj({"type": {"const": "auth"}, "token": S}, ("type", "token"), additionalProperties=False), "The first frame of a client: its token"),
}

# Hub → client frames.
SERVER_FRAMES: dict[str, Any] = {
    "auth_required": desc(
        obj(
            {
                "type": {"const": "auth_required"},
                "hub": S,
                "api_version": desc({"type": "string", "pattern": "^[0-9]+\\.[0-9]+$"}, "`major.minor`"),
                "link": desc(O, "API 1.12: the hub's link button (`press`, `window_s`); absent on a hub without one"),
            },
            ("type", "hub", "api_version"),
        ),
        "The hub's first frame",
    ),
    "auth_ok": desc(
        obj(
            {
                "type": {"const": "auth_ok"},
                "hub": S,
                "api_version": {"type": "string", "pattern": "^[0-9]+\\.[0-9]+$"},
                "zdef_versions": arr(U),
                "features": desc(arr(S), "What this hub's engine implements (definition `requires`)"),
            },
            ("type", "hub", "api_version", "zdef_versions", "features"),
        ),
        "The token is accepted; requests may follow",
    ),
    "auth_invalid": desc(obj({"type": {"const": "auth_invalid"}, "message": S}, ("type", "message")), "The token is refused; the hub closes the connection"),
    "result": desc(
        {
            "type": "object",
            "properties": {
                "type": {"const": "result"},
                "id": desc(U, "The request's `id` (0 when the request had none it could read)"),
                "success": B,
                "result": desc(ANY, "The answer (`$defs/results/<request type>`); absent or null for some requests"),
                "error": ref("error"),
                "backup": desc(O, "`network/reset`, `network/restore` refused: the backup made before (spec 13.7)"),
                "previous_backup": desc(O, "`network/restore` refused: the replaced network's backup summary (API 1.4)"),
            },
            "required": ["type", "id", "success"],
            "if": {"properties": {"success": {"const": False}}},
            "then": {"required": ["error"]},
        },
        "The answer to a request",
    ),
    "event": desc(
        obj(
            {
                "type": {"const": "event"},
                "id": desc(U, "The subscription: the `id` of its `subscribe`"),
                "seq": desc(U, "Increases with every delta (the snapshot's is the `seq` of the `subscribe` result)"),
                "event": ref("event_body"),
            },
            ("type", "id", "seq", "event"),
        ),
        "A subscription's snapshot or delta",
    ),
    "job_result": desc(
        obj(
            {
                "type": {"const": "job_result"},
                "job": U,
                "kind": S,
                "partial": B,
                "result": ANY,
                "error": ref("error"),
                "cancelled": B,
            },
            ("type", "job", "kind", "partial"),
        ),
        "A background job's result (`network/topology`, scans, …), to the session that started it",
    ),
    "ota/block_needed": desc(
        obj({"type": {"const": "ota/block_needed"}, "session": U, "offset": U, "len": U}, ("type", "session", "offset", "len")),
        "A streamed OTA image: the hub asks its client for bytes (`ota/block_data`)",
    ),
}


def R(
    summary: str,
    params: dict[str, Any] | None = None,
    required: tuple[str, ...] = (),
    *,
    complete: bool = False,
    result: dict[str, Any] | None = None,
    since: str | None = None,
    provider: str = "app",
    feature: str | None = None,
) -> dict[str, Any]:
    """A request type."""
    return {
        "summary": summary,
        "params": params or {},
        "required": required,
        "complete": complete,
        "result": result,
        "since": since,
        "provider": provider,
        "feature": feature,
    }


OK_STATUS = obj({"status": S}, ("status",))
JOB = desc(obj({"job": U, "kind": S}, ("job",)), "A background job started: its `job_result` follows")
CONFIRM = desc({"const": "RESET"}, "Confirmation: the string RESET")
CHUNK = {"data": desc(S, "Base64"), "offset": U}
# What the ZCL console addresses (14.7).
ZCL_TARGET = {"device": DEVICE_ID, "endpoint": U, "cluster": ANY, "manufacturer": ANY}

REQUESTS: dict[str, dict[str, Any]] = {
    # Subscriptions (14.1)
    "subscribe": R(
        "Subscribes to topics: the result has the `seq`, a `snapshot` event of the topics follows, then deltas",
        {"topics": arr(ref("topic"))},
        ("topics",),
        complete=True,
        result=obj({"seq": U}, ("seq",)),
    ),
    "unsubscribe": R("Ends a subscription", {"subscription": U}, ("subscription",), complete=True),
    # Hub
    "hub/info": R(
        "The hub's identity, API version and abilities",
        complete=True,
        result=obj(
            {
                "name": S,
                "api_version": {"type": "string", "pattern": "^[0-9]+\\.[0-9]+$"},
                "advanced": B,
                "version": desc(S, "API 1.20: the hub's firmware version, e.g. 0.7.8"),
                "edition": desc(S, "standard, devtools"),
                "developer_mode": B,
                "features": arr(S),
                "seq": U,
                "devices": U,
                "entities": U,
                "maintenance": desc(arr(S), "Maintenance requests this hub and its NCP answer (feature-test these)"),
                "coordinator_ieee": opt(S),
                "ncp_board": opt(S),
                "ncp_fw": opt(S),
                "ncp_product": opt(S),
                "automations": obj({"format": U, "max_rules": U}),
                "ota": desc(
                    obj({"store": B, "stream": B, "max_streams": U, "capacity": U, "chunk_max": U, "stream_chunk": U}),
                    "Zigbee OTA server (hub feature `ota`); absent without it",
                ),
            },
            ("name", "api_version", "advanced", "features", "seq", "devices", "entities"),
        ),
    ),
    "hub/system": R(
        "Runtime facts: version, uptime, heap, store, NCP, the app's counters",
        complete=True,
        result=obj(
            {
                "version": S,
                "uptime_s": U,
                "heap": obj({"free": U, "min_free": U, "largest_block": U}),
                "store": obj({"state": S}),
                "ncp": O,
                "app": O,
                "boot_id": S,
                "time": N,
                "time_synced": B,
                "disk": desc(O, "The Linux hub's data directory's file system: `total_kib`, `available_kib`, `reserve_kib`, `used_by_hub_kib`"),
                "updates": desc(O, "The Linux hub's update settings in effect"),
                "firmware": desc(O, "The hub's own update (`firmware/status`)"),
                "restore_pending": desc(
                    obj({"kind": enum("restore", "import", "unknown"), "ext_pan_id": S, "attempts": U, "since": U}, ("kind", "ext_pan_id", "attempts", "since")),
                    "API 1.17: a restore or an import changed the radio and did not end well: the radio's network may be incomplete; "
                    "a retry restores the radio again, its frame counters above the interrupted attempt's. Absent otherwise",
                ),
            }
        ),
    ),
    "hub/logs": R("The hub's recent log lines", {"lines": U}),
    "hub/time": R(
        "The hub's clock and time zone",
        complete=True,
        result=obj(
            {
                "time_utc": ANY,
                "time_synced": B,
                "tz": opt(S),
                "tz_name": opt(S),
                "tz_offset_s": I,
                "dst": ANY,
                "local": S,
                "source": S,
                "servers": arr(S),
                "last_set": opt(N),
            },
            ("time_synced",),
        ),
    ),
    "hub/time/set": R("Sets the time zone (POSIX TZ) and SNTP servers", {"tz": S, "tz_name": opt(S), "servers": arr(S)}),
    "hub/wifi/set": R("Sets the Wi-Fi credentials", {"ssid": S, "password": S}),
    "hub/token/rotate": R("A new API token"),
    "hub/reboot": R("Restarts the hub", complete=True, result=obj({"rebooting": B})),
    "hub/identify": R("Blinks the hub's LED"),
    "hub/mode/set": R("Switches the hub's mode (normal, bridge, …)", {"mode": S}),
    "hub/developer/set": R("Developer mode on or off", {"enabled": B}),
    "hub/crash": R(
        "Crash reports (API 1.10)",
        {"record": ANY},
        result=obj({"records": A, "coredump": ANY, "coredump_kept": B, "firmware": ANY}),
    ),
    "hub/crash/coredump": R("A piece of the stored core dump", {"offset": U, "length": U}),
    "hub/crash/ack": R("Marks a crash report seen", {"record": ANY}),
    "hub/crash/clear": R("Clears the crash reports"),
    "hub/radio": R("The radio setting (local NCP or a remote radio)"),
    "hub/radio/set": R("Sets the radio"),
    "hub/link/start": R("Before `auth`: asks for a token with the hub's link button (API 1.12)", since="1.12", provider="preauth"),
    # Network (14.5, 13.7)
    "network/info": R("The network and the NCP", complete=True, result=ref("network")),
    "network/events": R("Recent network events"),
    "network/permit_join": R(
        "Opens or closes joining; `target` a router's device ID or all",
        {
            "duration_s": desc({"type": "integer", "minimum": 0, "maximum": 255}, "0 closes"),
            "target": opt(S),
            "include_gp": B,
            "install_code_only": desc(B, "Only devices with an install code (API 1.10)"),
            "confirm_unsaved": desc(B, "Join although the host store cannot save new devices"),
        },
        complete=True,
    ),
    "network/energy_scan": R("Energy scan of the channels (a job)", {"passes": U, "duration_exp": U, "channels": ANY}, result=JOB),
    "network/active_scan": R("Active scan for other networks (a job)", result=JOB),
    "network/change_channel": R("Moves the network to another channel", {"channel": U}),
    "network/set_tx_power": R("Sets the NCP's transmit power", {"dbm": I}),
    "network/ncp_log": R("The NCP's log level and forwarding", {"level": ANY}),
    "network/diagnostics": R("NCP counters, frame counters, watchdog", complete=True, result=O),
    "network/topology": R(
        "The network map: a scan (a job; `job_result` has the map), or with `refresh` false the last map (null: none yet)",
        {"refresh": B, "routes": B},
        result={"anyOf": [JOB, ref("topology"), {"type": "null"}]},
    ),
    "network/paths": R("Routes the hub knows"),
    "network/health": R(
        "Network health: score, devices' links (API 1.11)",
        {"offset": U, "limit": U, "refresh": B, "incidents": B},
        result=obj({
            "score": opt(N), "grade": opt(S), "devices": A, "total": U, "offset": U,
            "incidents": arr(obj({"age_s": U, "kind": S, "device": DEVICE_ID, "count": U, "reasons": arr(S)}, ("age_s", "kind"))),
        }),
    ),
    "network/health/set": R("Network health settings", {"light_scan_h": U}),
    "network/backup": R("The network's backup (Open Coordinator Backup)", {"keys": ANY}, result=O),
    "network/backup/last": R(
        "The last automatic backup",
        {"fuller": desc(B, "API 1.19: instead the older backup kept because it has link keys the last one lacks (null: none)")},
    ),
    "network/backup/replaced": R("Backups of replaced networks", {"ext_pan_id": S}),
    "network/jobs": R("Running and finished jobs", complete=True, result=obj({"running": A, "results": A}, ("running", "results"))),
    "network/job/result": R("A finished job's result (by `job`, or the last of a `kind`)", {"job": U, "kind": S}),
    "network/job/cancel": R("Cancels a job", {"job": U}),
    "network/restore": R(
        "Restores a backup onto the NCP",
        {
            "backup": O,
            "force": B,
            "skip_backup": B,
            "allow_ieee_change": B,
            "confirm_fewer_keys": desc(B, "API 1.19: go on although the radio cannot keep every link key of the backup"),
            "devices": ANY,
            "groups": ANY,
            "gp_bindings": ANY,
            "more": B,
        },
        result=O,
    ),
    "network/import/preview": R(
        "What an import (zigbee2mqtt, ZHA) would do",
        {"document": ANY, "devices": ANY, "groups": ANY, "network_devices": ANY, "reconfigure": ANY, "more": B},
    ),
    "network/import": R(
        "Imports devices from another coordinator's records",
        {
            "document": ANY,
            "devices": ANY,
            "groups": ANY,
            "network_devices": ANY,
            "reconfigure": ANY,
            "more": B,
            "force": B,
            "confirm_fewer_keys": desc(B, "API 1.19: as in `network/restore`"),
        },
    ),
    "network/reset": R(
        "Leaves the network and forms a new one (backs up the old one first)",
        {
            "confirm": CONFIRM,
            "channel": U,
            "channels": arr(U),
            "pan_id": U,
            "ext_pan_id": S,
            "skip_backup": B,
            "token": desc(
                S,
                "API 1.17: `network/info` `token` of the network the client decided on; required when the reset erases "
                "a network (`token_required` without it, `network_changed` when the radio's network is another one now)",
            ),
        },
        result=O,
    ),
    "network/form": R("Forms a network on an NCP without one"),
    "network/adopt": R("Adopts the NCP's network", {"confirm": S}),
    "network/registry/adopt": R("Adopts another backend's device registry"),
    "network/registry/clear": R("Clears the device registry"),
    "network/install_code/add": R(
        "Adds an install code (API 1.10; `ieee` or `device`, `code` or `key`)",
        {"ieee": S, "device": DEVICE_ID, "code": S, "key": S, "ttl_s": U},
    ),
    "network/install_code/remove": R("Removes an install code (`ieee` or `device`)", {"ieee": S, "device": DEVICE_ID}),
    "network/install_code/list": R("Install codes"),
    "network/manufacturer_code": R("The manufacturer code the NCP announces"),
    "network/manufacturer_code/set": R("Sets the manufacturer code rules"),
    # Devices (14.2)
    "devices/list": R("Device records", complete=True, result=arr(ref("device"))),
    "devices/get": R(
        "A device record with endpoints and resolution",
        {"device": DEVICE_ID},
        complete=True,
        result={"allOf": [ref("device"), obj({"endpoints": A, "resolution": O})]},
    ),
    "devices/update": R("Renames, disables a device", {"device": DEVICE_ID, "name": opt(S), "disabled": opt(B)}, complete=True),
    "devices/remove": R(
        "Removes a device (leave request; `force` without it)",
        {"device": DEVICE_ID, "force": B, "wait": opt(B), "cancel": B},
        complete=True,
    ),
    "devices/reinterview": R("Interviews a device again", {"device": DEVICE_ID}, complete=True),
    "devices/reconfigure": R("Configures a device's reporting and bindings again", {"device": DEVICE_ID}, complete=True),
    "devices/diagnostics": R("A device's interview, frames, resolution", {"device": DEVICE_ID}, complete=True, result=O),
    "devices/pin_definition": R("Pins a definition to a device (null unpins)", {"device": DEVICE_ID, "definition": opt(S)}, complete=True),
    "devices/health": R("A device's link history (API 1.11)", {"device": DEVICE_ID}),
    # Entities (14.3)
    "entities/list": R("Entity records", {"device": opt(DEVICE_ID)}, complete=True, result=arr(ref("entity"))),
    "entities/states": R("State messages", {"uids": opt(arr(UID))}, complete=True, result=arr(ref("state"))),
    "entities/command": R(
        "A command to an entity (turn_on, set_value, …)",
        {"uid": UID, "command": S, "params": ANY},
        complete=True,
        result=opt(obj({"status": S, "ticket": U})),
    ),
    "entities/refresh": R("Reads an entity's value from the device", {"uid": UID}, complete=True),
    "entities/update": R(
        "Renames, enables an entity, sets a value or its reporting",
        {"uid": UID, "name": opt(S), "enabled": opt(B), "value": ANY, "report": ANY, "part": opt(S)},
        complete=True,
    ),
    "entities/delete": R("Deletes an orphaned entity", {"uid": UID}, complete=True),
    "entities/reporting": R("Reporting settings of an entity or device", {"uid": opt(UID), "device": opt(DEVICE_ID), "read": B}, complete=True),
    "reporting/defaults/get": R("The default reporting per class", complete=True, result=obj({"classes": A})),
    "reporting/defaults/set": R("Sets the default reporting", {"defaults": ANY}, complete=True),
    # The alarm panel keypads talk to (device-support 5.4, API 1.16)
    "alarm/get": R("The alarm panel: its state and settings (never the code)", complete=True, result=ref("alarm_panel"), since="1.16"),
    "alarm/set": R(
        "Sets the alarm panel's state (arming through the exit delay, `pending` through the entry delay); `code`, when "
        "given, must be the panel's. An armed state while `pending` or `triggered` is refused (`invalid_state`, not "
        "ready: disarm first)",
        {"state": enum("disarmed", "armed_home", "armed_night", "armed_away", "pending", "triggered"), "code": opt(S)},
        ("state",),
        complete=True,
        result=ref("alarm_panel"),
        since="1.16",
    ),
    "alarm/config": R(
        "Changes the alarm panel's settings (what is missing stays): `enabled` needs a `code` (1 to 16 characters; null "
        "removes it and disables the panel)",
        {
            "enabled": opt(B),
            "code": opt(S),
            "arm_requires_code": opt(B),
            "exit_delay_s": opt({"type": "integer", "minimum": 0, "maximum": 255}),
            "entry_delay_s": opt({"type": "integer", "minimum": 0, "maximum": 255}),
        },
        complete=True,
        result=ref("alarm_panel"),
        since="1.16",
    ),
    # Definitions and catalog (14.4, 9.3)
    "definitions/validate": R("Checks a definition (CBOR, base64)", {"cbor": S}, complete=True),
    "definitions/upload": R(
        "Stores a user definition",
        {"cbor": S, "replace": opt(S), "source": opt(S), "source_format": opt(S)},
        complete=True,
    ),
    "definitions/delete": R("Deletes a user definition", {"definition": S}, complete=True),
    "definitions/list": R(
        "Definitions, paged",
        {"source": opt(S), "device": opt(DEVICE_ID), "query": opt(S), "offset": opt(U), "limit": opt(U)},
        complete=True,
    ),
    "definitions/get": R("A definition", {"definition": opt(S), "content_hash": opt(S), "format": opt(S)}, complete=True),
    "definitions/preview": R("What a definition would make of a device", {"device": DEVICE_ID, "cbor": S}, complete=True),
    "definitions/scaffold": R("A definition skeleton for a device", {"device": DEVICE_ID}, complete=True),
    "definitions/fetch": R("Fetches a device's definition from the catalog", {"device": DEVICE_ID}, complete=True),
    "catalog/status": R(
        "The catalog store: installed release, definitions",
        complete=True,
        result=obj(
            {
                "definitions": U,
                "user_definitions": U,
                "features": arr(S),
                "unavailable": S,
                "automatic_off": desc(B, "Automatic updates are off by the hub's configuration (the Linux hub's `catalog_updates`)"),
            }
        ),
    ),
    "catalog/config": R("Catalog settings (base URL, automatic updates)", {"base_url": S, "auto_update": B, "auto_fetch": B}),
    "catalog/upload_chunk": R(
        "A piece of a catalog file",
        {"target": S, "offset": U, "data": S, "size": U, "sha256": S},
    ),
    "catalog/commit": R("Installs the uploaded catalog file", {"target": S, "shard": ANY, "force": B}),
    "catalog/abort": R("Drops an upload"),
    "catalog/mode/get": R("Catalog mode (full or on demand, API 1.11)"),
    "catalog/mode/set": R("Sets the catalog mode", {"mode": S}),
    "catalog/missing": R("Shards the hub wants"),
    "catalog/update": R("Has the hub update its catalog now"),
    # Green Power (13)
    "gp/commissioning/open": R(
        "Opens GP commissioning",
        {"duration_s": U, "involve_proxies": B, "exit_on_first_pairing": B},
        complete=True,
    ),
    "gp/commissioning/close": R("Closes GP commissioning", complete=True),
    "gp/commissioning/status": R("GP commissioning state", complete=True),
    "gp/devices/list": R("GP devices", complete=True),
    "gp/devices/remove": R("Removes a GP device", {"device": DEVICE_ID, "send_remove": B}, complete=True),
    "gp/config": R("Sets the sink's security level, communication mode", {"security_level": U, "communication_mode": U}, complete=True),
    "gp/config/get": R("The sink's settings", complete=True),
    "gp/bindings/list": R("GP bindings", {"gpd": opt(S), "target": opt(S)}, complete=True),
    "gp/bindings/create": R(
        "Binds a GP command to an action on a target",
        {
            "gpd": S,
            "trigger": obj({"command_id": U, "contact_mask": U, "contact_value": U}, ("command_id",)),
            "target": O,
            "action": obj({"profile": U, "cluster": U, "command": U, "payload": ANY}, ("cluster", "command", "payload")),
            "executor": enum("auto", "device", "hub"),
        },
        ("target", "action"),
        complete=True,
    ),
    "gp/bindings/update": R(
        "Changes a GP binding",
        {"binding": U, "executor": opt(enum("auto", "device", "hub")), "action": opt(O), "trigger": opt(O)},
        complete=True,
    ),
    "gp/bindings/delete": R("Deletes a GP binding", {"binding": U}, complete=True),
    "gp/bindings/verify": R("Asks the targets that GP bindings wait for now", {"binding": opt(U)}, complete=True),
    "gp/targets/probe": R("What a device offers as a GP target", {"device": DEVICE_ID}, complete=True),
    "gp/targets/cleanup": R("Takes off a device the GP devices it still runs and the hub has no binding on it for (`gp/cleanup` events)", {"device": DEVICE_ID}, complete=True, since="1.17"),
    # ZCL console (14.7, advanced images)
    "zcl/read": R("Reads attributes (advanced images)", {**ZCL_TARGET, "attributes": ANY}, feature="advanced"),
    "zcl/write": R(
        "Writes attributes (advanced images)",
        {**ZCL_TARGET, "attribute": ANY, "data_type": ANY, "value": ANY},
        feature="advanced",
    ),
    "zcl/configure_reporting": R(
        "Configures reporting (advanced images)",
        {**ZCL_TARGET, "attribute": ANY, "data_type": ANY, "min": U, "max": U, "change": ANY},
        feature="advanced",
    ),
    "zcl/read_reporting": R("Reads a reporting configuration (advanced images)", {**ZCL_TARGET, "attributes": ANY}, feature="advanced"),
    "zcl/discover": R("Discovers attributes or commands (advanced images)", {**ZCL_TARGET, "what": S, "start": ANY}, feature="advanced"),
    "zcl/command": R(
        "Sends a cluster command (advanced images)",
        {**ZCL_TARGET, "command": ANY, "payload": ANY, "global": B, "to_client": B, "disable_default_response": B},
        feature="advanced",
    ),
    "tuya/send": R("Sends a Tuya data point (advanced images)", feature="advanced"),
    # Groups, scenes, bindings (14.6)
    "groups/list": R("Groups", complete=True, result=arr(ref("group"))),
    "groups/endpoints": R("Endpoints that can be group members"),
    "groups/create": R("Creates a group", {"name": S, "group": U, "hub_member": B}),
    "groups/update": R("Renames a group", {"group": U, "name": S}),
    "groups/delete": R("Deletes a group", {"group": U, "force": B}),
    "groups/add_member": R("Adds a device's endpoint to a group", {"group": U, "device": DEVICE_ID, "endpoint": U}),
    "groups/remove_member": R("Removes a device's endpoint from a group", {"group": U, "device": DEVICE_ID, "endpoint": U}),
    "groups/membership": R("A device's group memberships", {"device": DEVICE_ID}),
    "groups/view": R("A group's record", {"group": U}),
    "groups/identify": R("Identifies a group's members", {"group": U}),
    "scenes/store": R("Stores a scene", {"group": U, "scene": U, "name": S}),
    "scenes/recall": R("Recalls a scene", {"group": U, "scene": U}),
    "scenes/remove": R("Removes a scene", {"group": U, "scene": U}),
    "scenes/update": R("Renames a scene", {"group": U, "scene": U}),
    "scenes/view": R("A scene's record", {"group": U, "scene": U}),
    "bindings/list": R("ZDO bindings the hub knows", {"device": DEVICE_ID}, result=A),
    "bindings/read": R("Reads a device's binding table", {"device": DEVICE_ID}),
    "bindings/create": R(
        "Binds a device's clusters to a target (`cluster`: one)",
        {"device": DEVICE_ID, "endpoint": U, "cluster": U, "clusters": arr(U), "target": ANY},
    ),
    "bindings/delete": R(
        "Unbinds a device's clusters (`cluster`: one)",
        {"device": DEVICE_ID, "endpoint": U, "cluster": U, "clusters": arr(U), "target": ANY},
    ),
    # Automations
    "automations/list": R(
        "Automation rules",
        complete=True,
        result=obj({"rules": A, "time_synced": B, "local_time": S}, ("rules",)),
    ),
    "automations/get": R("A rule", {"automation": ANY}),
    "automations/validate": R("Checks a rule"),
    "automations/create": R("Creates a rule"),
    "automations/update": R("Changes a rule"),
    "automations/delete": R("Deletes a rule", {"automation": ANY}),
    "automations/enable": R("Enables a rule", {"automation": ANY}),
    "automations/disable": R("Disables a rule", {"automation": ANY}),
    "automations/run": R("Runs a rule's actions now", {"automation": ANY}),
    "automations/traces": R("A rule's recent runs", {"automation": ANY, "limit": U}),
    # Hub firmware (self-update)
    "firmware/status": R(
        "The hub's own firmware update: the app's two slots (`state`), or a safeboot layout's updater (`method` safeboot, a firmware's hook); unsupported on a hub with neither",
        result={"anyOf": [ref("firmware_slots"), ref("firmware_safeboot")]},
    ),
    "firmware/begin": R(
        "Starts an upload of the hub's firmware (the Linux hub: `reinstall`, `downgrade`)",
        {"size": U, "sha256": S, "release": ANY, "replace_stock": B, "reinstall": B, "downgrade": B},
    ),
    "firmware/chunk": R("A piece of the hub's firmware", CHUNK),
    "firmware/end": R("Checks and activates the uploaded firmware"),
    "firmware/abort": R("Drops an upload"),
    "firmware/safeboot": R(
        "Restarts into the updater (safeboot layouts)",
        {"for": desc(enum("upload", "online", "idle"), "What the updater does (default upload)"), "tag": desc(S, "`online`: the release tag (hub-v…)")},
        provider="platform",
    ),
    "firmware/updater/begin": R(
        "Starts an install of the updater itself (safeboot layouts, a confirmed hub): the release statement of the board's updater file (`image-signatures.json`, role `safeboot`), checked against the hub's release keys; the file then goes up twice (`pass` verify, then write). Refused (`busy`) while another client's install runs",
        {
            "size": desc(U, "The file's size"),
            "sha256": desc(S, "The file's SHA-256 (hex), if known: it must be the statement's"),
            "release": desc(
                obj(
                    {
                        "statement": desc(S, "The file's statement text (`zigbee-rs-release-image 1` …)"),
                        "signature": desc({"anyOf": [O, S]}, "Its detached signature object (`alg`, `key_id`, `signature`), or that object as text"),
                    },
                    ("statement", "signature"),
                ),
                "The file's entry of the release's `image-signatures.json`",
            ),
        },
        ("size", "release"),
        result=obj(
            {
                "install": desc(U, "This install's id: `chunk`, `end` and `abort` name it"),
                "chunk": U,
                "pass": enum("verify"),
                "release": S,
                "key_id": S,
                "current": opt(S),
            },
            ("install", "chunk", "pass"),
        ),
        since="1.14",
        provider="platform",
    ),
    "firmware/updater/chunk": R(
        "A piece of the updater file: in order, 4096 B each but the last (the second pass sends the same pieces)",
        {"install": desc(U, "begin's `install`"), **CHUNK},
        ("install", "offset", "data"),
        since="1.14",
        provider="platform",
    ),
    "firmware/updater/end": R(
        "Ends a pass: the first checks the file against its statement (`pass` write: send it again), the second writes the first sector and reads the updater back (`installed`)",
        {"install": desc(U, "begin's `install`")},
        ("install",),
        since="1.14",
        provider="platform",
    ),
    "firmware/updater/abort": R(
        "Drops this client's updater install (the updater is broken if its second pass had begun); another client's is refused",
        {"install": desc(U, "begin's `install`")},
        ("install",),
        since="1.14",
        provider="platform",
    ),
    "firmware/check": R(
        "The Linux hub checks a release of its own (the newest, or `tag`) in the background: `firmware/status` `latest`",
        {"tag": S},
        result=obj({"started": B}),
        since="1.15",
        provider="platform",
        feature="firmware",
    ),
    "firmware/update": R(
        "The Linux hub downloads, checks and installs a release of its own (the newest, or `tag`), then restarts "
        "(`restart` false: it keeps running)",
        {"tag": S, "reinstall": B, "downgrade": B, "restart": B},
        result=obj({"started": B}),
        since="1.15",
        provider="platform",
        feature="firmware",
    ),
    "updates/get": R(
        "The Linux hub's update and download settings: `running`, `next` (after a restart), `fixed` (set in its "
        "configuration), `self_update`, `disk`",
        result=obj(
            {"running": ref("updates"), "next": ref("updates"), "restart_required": B, "fixed": arr(S), "self_update": O, "disk": O},
            ("running", "next"),
        ),
        since="1.15",
        provider="platform",
        feature="updates",
    ),
    "updates/set": R(
        "Changes the Linux hub's update settings for its next start (`preset`: default or small-flash)",
        {"catalog": B, "ota": enum("store", "stream", "off"), "ncp": enum("online", "manual", "off"), "preset": enum("default", "small-flash")},
        since="1.15",
        provider="platform",
        feature="updates",
    ),
    "storage/status": R("The gateway's file storage (the hub's `files` window)", provider="platform"),
    "storage/claim": R("Claims the gateway's storage for the hub (erases it)", {"confirm": B, "recover": ANY}, provider="platform"),
    # NCP firmware
    "ncp/status": R("The NCP's firmware and bootloader"),
    "ncp/update/status": R(
        "The NCP firmware update's state (`release_board`: the board's release image; API 1.21, the S3 hubs: `silent`: null, or what the hub knows of a radio that does not answer)",
        result=O,
    ),
    "ncp/update/begin": R(
        "Starts an upload of NCP firmware",
        {"size": U, "sha256": S, "release": ANY, "part": ANY, "online": ANY, "verify": B, "crc32": ANY},
    ),
    "ncp/update/chunk": R("A piece of NCP firmware", CHUNK),
    "ncp/update/end": R("Checks the uploaded NCP firmware"),
    "ncp/update/abort": R("Drops an upload"),
    "ncp/update/probe": R("API 1.21: reads the flash size and layout of a radio that does not answer through its ROM loader (the S3 hubs)", provider="platform"),
    "ncp/update/start": R(
        "Flashes the uploaded NCP firmware",
        {
            "confirm": ANY,
            "force": B,
            "foreign": B,
            "restore": ANY,
            "reinstall": B,
            "method": desc(S, "auto, zrhp, rom; API 1.21, the S3 hubs: recover (a release's whole signed set onto a radio that does not answer)"),
            "outage": desc(U, "API 1.21: the outage the owner saw (`ncp/update/status` `silent.outage`); refused when the radio has answered since"),
            "lose_network": desc(B, "API 1.21, recover: the network on the radio may not be found by the new firmware"),
        },
    ),
    "ncp/update/online": R("Downloads and flashes an NCP release", {"confirm": B, "tag": S, "method": S}),
    "ncp/update/reset": R("Resets the NCP after an update (a firmware's flasher)", provider="platform"),
    "ncp/update/restore": R("Restores the network onto the flashed NCP (a firmware's flasher)", {"confirm": B, "confirm_fewer_keys": desc(B, "API 1.19: as in `network/restore`")}, provider="platform"),
    "ncp/backend/set": R("Switches the NCP backend (ZRHP, EZSP, ZNP)"),
    # Zigbee OTA server
    "ota/status": R("The OTA server: settings, store, streams", result=O),
    "ota/settings/set": R("OTA server settings"),
    "ota/images/list": R("Stored OTA images"),
    "ota/images/delete": R("Deletes a stored OTA image"),
    "ota/upload/begin": R("Starts an OTA image upload", {"name": S, "size": U, "sha256": S, "min_file_version": ANY}),
    "ota/upload/chunk": R("A piece of an OTA image", {**CHUNK, "upload": U}),
    "ota/upload/commit": R("Stores the uploaded OTA image", {"upload": U}),
    "ota/upload/abort": R("Drops an upload", {"upload": U}),
    "ota/store/format": R("Formats the OTA image store"),
    "ota/stream/offer": R("Offers an image the client streams (`ota/block_needed` asks for bytes)", {"name": S, "size": U, "header": ANY}),
    "ota/stream/close": R("Ends a stream", {"session": U}),
    "ota/block_data": R("Bytes of a streamed image", {"session": U, **CHUNK}),
    "ota/devices/list": R("Devices' OTA state", result=A),
    "ota/devices/check": R("Asks devices for their image"),
    "ota/devices/policy": R("A device's OTA policy", {"device": DEVICE_ID, "policy": opt(S)}),
    "ota/start": R("Upgrades a device", {"device": DEVICE_ID, "image": ANY, "force": B}),
    "ota/abort": R("Stops a device's upgrade"),
    # MQTT bridge
    "mqtt/status": R("The MQTT bridge's state (unsupported without the bridge)"),
    "mqtt/config/get": R("MQTT settings"),
    "mqtt/config/set": R("MQTT settings", {"enabled": B, "host": S, "port": U, "username": S, "password": S}),
    # Matter bridge
    "matter/status": R("The Matter bridge's state"),
    "matter/pairing": R("Pairing codes"),
    "matter/commissioning/open": R("Opens Matter commissioning"),
    "matter/reset": R("Resets the Matter fabric", {"confirm": B}),
    "matter/config/set": R("Matter bridge settings (applied at the next start)", {"enabled": B}),
}

# Event bodies (`event` of an `event` frame) by `topic`. The subscription
# topic (`subscribe`) they come under is `on`.
EVENTS: dict[str, dict[str, Any]] = {
    "snapshot": {
        "on": "*",
        "schema": obj(
            {
                "devices": arr(ref("device")),
                "entities": arr(ref("entity")),
                "states": arr(ref("state")),
                "groups": arr(ref("group")),
                "bindings": A,
                "gp_bindings": A,
                "gp_commissioning": O,
                "network": ref("network"),
                "ota": O,
                "catalog": O,
            }
        ),
        "summary": "The subscribed topics' state, once after `subscribe` (keys of the topics subscribed)",
    },
    "device_added": {"on": "devices", "schema": obj({"device": ref("device")}, ("device",)), "summary": "A device joined (or was imported)"},
    "device_updated": {"on": "devices", "schema": obj({"device": ref("device")}, ("device",)), "summary": "A device record changed"},
    "device_removed": {"on": "devices", "schema": obj({"id": DEVICE_ID, "reason": desc(S, "API 1.17, only when nobody asked for it: `left` (it left the network by itself; it has its name and settings again if it joins again); an open set")}, ("id",)), "summary": "A device is gone"},
    "interview_progress": {"on": "devices", "schema": obj({"device": DEVICE_ID, "step": S}, ("device", "step")), "summary": "An interview step"},
    "resolution_changed": {
        "on": "devices",
        "schema": obj({"device": DEVICE_ID, "added": A, "orphaned": A, "removed": A, "layers": opt(A)}, ("device",)),
        "summary": "A device's definitions and entities changed",
    },
    "entity_added": {"on": "entities", "schema": obj({"entity": ref("entity")}, ("entity",)), "summary": "A new entity"},
    "entity_updated": {"on": "entities", "schema": obj({"entity": ref("entity")}, ("entity",)), "summary": "An entity record changed"},
    "entity_removed": {"on": "entities", "schema": obj({"uid": UID}, ("uid",)), "summary": "An entity is gone"},
    "entity_state": {"on": "entities", "schema": ref("state"), "summary": "An entity's state (a state message with the topic)"},
    "entity_reporting": {"on": "entities", "schema": obj({"uid": UID}), "summary": "An entity's reporting configuration"},
    "entity_event": {
        "on": "events",
        "schema": obj({"uid": UID, "event_type": S, "attributes": O, "time": TS}, ("uid", "event_type")),
        "summary": "A device's event (a button press, …)",
    },
    "permit_join": {"on": "network", "schema": obj({"remaining_s": U}, ("remaining_s",)), "summary": "Joining opened or closed"},
    "network_state": {"on": "network", "schema": obj({"state": S}, ("state",)), "summary": "The network went up or down"},
    "hub_updated": {"on": "network", "schema": O, "summary": "`hub/info` fields that changed (API 1.4)"},
    "job_progress": {"on": "network", "schema": obj({"job": U, "kind": S, "progress": N}, ("job", "kind")), "summary": "A job's progress"},
    "job_done": {"on": "network", "schema": obj({"job": U, "kind": S}, ("job", "kind")), "summary": "A job ended"},
    "job_failed": {"on": "network", "schema": obj({"job": U, "kind": S, "error": ref("error")}, ("job", "kind")), "summary": "A job failed"},
    "device_removal": {"on": "network", "schema": obj({"device": DEVICE_ID, "status": S}, ("device", "status")), "summary": "A removal's progress (API 1.6)"},
    "store": {"on": "network", "schema": obj({"state": S, "fill_pct": N}, ("state",)), "summary": "The host store's state changed"},
    "store_refused": {"on": "network", "schema": obj({"device": DEVICE_ID}, ("device",)), "summary": "A device record the store could not save"},
    "health": {"on": "network", "schema": O, "summary": "Network health changed (API 1.11)"},
    "alarm_panel": {"on": "network", "schema": ref("alarm_panel"), "summary": "The alarm panel's state or settings changed (API 1.16)"},
}

# Results of background jobs (`job_result` `result`) by `kind`.
JOB_RESULTS: dict[str, Any] = {"topology": ref("topology")}

# The subscription topics, with the build feature a topic needs.
TOPIC_FEATURES: dict[str, str] = {"frames": "advanced"}
