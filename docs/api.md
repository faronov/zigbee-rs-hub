**English** | [Русский](api.ru.md)

# WebSocket API: schema and versioning

The hub's WebSocket JSON API (device-support §14: `auth`, client-chosen
request `id`s, `result` frames, subscriptions with a snapshot and
`seq`-numbered deltas) has a machine-readable contract:
[`api/schema/zrh-api-1.schema.json`](../api/schema/zrh-api-1.schema.json),
a JSON Schema (2020-12) of every frame both ways. Its `x-api-version` is
the hub's `api_version` (`major.minor`). Clients (the Home Assistant
integration, the web UI, scripts) can validate what they send and what
they receive against it instead of re-reading the prose and the Rust code.

The schema is a development tool: nothing of it is built into the
firmware.

## What it covers

| Part | `$defs` | Covers |
|---|---|---|
| Frames | `frames/<type>`, `client_frame`, `server_frame` | `auth`; `auth_required`, `auth_ok`, `auth_invalid`, `result`, `event`, `job_result`, `ota/block_needed` |
| Requests | `request`, `requests/<type>` | every request type the hub handles (184 in 1.14), each with its parameters; `x-provider`: `engine` (hub-devices' typed parser), `app`, `platform` (a firmware's hooks: `firmware/safeboot`, `firmware/updater/*`, `storage/*`, the gateways' NCP flashers), `preauth` (`hub/link/start`) |
| Results | `results/<type>`, `job_results/<kind>` | the `result` of the requests clients read (32 in 1.14: `hub/info`, `network/info`, the device, entity and state lists, `subscribe`, the status requests, …) and of the network map job |
| Events | `event_body`, `events/<topic>` | the snapshot and the deltas (22 topics); `x-topic` names the subscription topic an event comes under |
| Records | `device`, `entity`, `state`, `network`, `group`, `error` | shared by results and events |
| Topics | `topic`, `x-topics` | the subscription topics, with the build feature a topic needs (`frames`: advanced images) |

A request whose parameters are all described refuses others
(`additionalProperties: false`): the hub ignores unknown fields, but a
client sending one has drifted from the API. Results and events never
refuse fields: a minor version adds them, and clients ignore what they do
not know.

## How it is made and checked

- `api/schema/inventory.json` is **generated from the code** by hub-app's
  tests (`crates/hub-app/src/tests_api_schema.rs`): the API version, the
  subscription topics, every request type the hub handles (each candidate,
  a string literal of the crates that route requests, sent to the app: an
  unknown type answers `unknown request`), and for the engine's typed
  requests the parameters their parser requires, with the JSON types it
  takes; and the values the code's enums serialize to (the device's
  `logical_type`, `power`, a definition layer's `source`, an entity's
  `category`, the NCP's `backend`, a GP binding's `executor`), each by the
  JSON pointer of its enumeration in the schema.
- `api/schema/source.py` says what the code cannot: summaries, optional
  parameters, results and events.
- `tools/api_schema.py generate` makes the schema from the two; a request
  type the hub handles without an entry in `source.py`, an entry the hub
  does not handle, a parameter whose type disagrees with the parser, or an
  enumeration with other values than the code's enum, fails. The firmwares' request hooks (`firmware/`, the files with a
  `hub_app::RequestHook`) are scanned for the types they match: each needs
  an entry with `provider="platform"`.
- `api/golden/session.jsonl` is a recorded client session, made by the
  same tests: auth, `hub/info`, a subscription with its snapshot, the
  status and list requests Home Assistant makes, a command and its state
  event, permit join, and refused requests (`"invalid": true`: requests
  the schema must refuse). Volatile values keep their JSON type (numbers
  0, strings `"<volatile>"`), so a client can replay the session.

- The web UI's requests (`crates/hub-web/web/`: the calls with a literal
  request type, and their parameters when they are a literal flat object)
  must be request types and parameters the schema has.

CI (`tools/api_schema.py check`) fails when the schema is not up to date
with `source.py` and the inventory, when it uses JSON Schema keywords the
checker does not implement, when the web UI sends what the schema lacks,
when the session, the coordinator-boundary API
goldens (`crates/hub-app/tests/golden/baseline/api/`, `contract/routing.txt`)
do not validate, or when it breaks compatibility with the last release's
schema (below). The hub-app tests fail when the inventory or the session
changed and the files were not rewritten.

After changing the API:

```sh
UPDATE_GOLDENS=1 cargo test -p hub-app --features advanced --lib tests_api_schema
# describe the change in api/schema/source.py, then
python3 tools/api_schema.py generate
python3 tools/api_schema.py check
```

## Versioning

`api_version` is `major.minor`. Clients check the major and feature-test
additions by the minor (or by a field's presence).

Within a major, changes are **additive only**. `tools/api_schema.py
compat OLD NEW` (run by `check` against the newest file in
`api/schema/released/`) flags as breaking:

- a request type, frame type, event topic or subscription topic removed;
- what clients send: a parameter newly required, a parameter's type
  narrowed (a number now an integer), its values narrowed (`enum`,
  `const`), its limits tightened (`minimum`, `maximum`, their `exclusive`
  forms, `minLength`, `maxLength`, `minItems`, `maxItems`), a new or
  changed `pattern`, an alternative (`anyOf`, `oneOf`) dropped, a parameter
  or unknown fields refused that were taken (`additionalProperties` false,
  or a schema where any value was taken);
- what the hub sends (results, events, frames): a field no longer always
  sent (dropped from `required`), a field that may now have another type
  (null included; a number where an integer was), new values (`enum`,
  `const`), looser limits, a dropped or changed `pattern`, a new
  alternative (`anyOf`, `oneOf`: paired with the release's by their
  constant property, such as firmware/status's `method`, else in order);
- a new request type, event topic or subscription topic without a new
  minor version, and an `x-api-version` older than the release's.

Not breaking: new optional parameters, new fields in results and events,
new error codes (`error.code` is an open set), descriptions. A breaking
change needs a new major (`zrh-api-2.schema.json`), which clients refuse
until they support it.

On a release, copy the schema to
`api/schema/released/hub-vX.Y.Z.schema.json`: the next changes are checked
against it. `hub-v0.7.1.schema.json` is the first: the schema generated
from hub 0.7.1's code (API 1.12; its inventory and recorded session are
the same as on main when the schema was introduced). It was corrected once
before any client relied on it: the device's `logical_type` takes
`unknown` too (a reserved Node descriptor value), which 0.7.1 already
sends.

## Clients

- The Home Assistant integration
  ([faronov/ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub))
  vendors the schema and the recorded session of a pinned hub release and
  of the hub's main, replays them through the integration and validates
  every frame it sends.
- Other clients: validate frames with any JSON Schema 2020-12 validator
  (`$defs/client_frame`, `$defs/server_frame`; a `result` against
  `$defs/results/<request type>`), or `tools/api_schema.py validate
  session.jsonl` for a recorded session (JSON lines of `{"send": frame}`,
  `{"recv": frame}`).
