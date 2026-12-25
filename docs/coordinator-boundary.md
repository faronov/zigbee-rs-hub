**English** | [Русский](coordinator-boundary.ru.md)

# Coordinator backend boundary (plan phase 4)

**Status:** PRs A–G, I, H1 (backend selection, §6 "As implemented") and
H2 (the Dongle-M firmware on the EZSP backend, `docs/dongle-max.md`) are
implemented; J is open. Implements step 2 of `docs/coordinator-profiles.md` §5 against
§3–§4. The design text is the plan made on `main` 1feaac8 (open PRs #54,
#55, #56 considered); the "As implemented" notes record what the code
does where it differs. All three backends exist since: ZRHP
(`hub_ncp::coord`), EZSP (`hub_ezsp::coord`, `docs/ezsp-backend.md`) and
ZNP (`hub_znp::coord`, `docs/znp-backend.md`). NCP firmware updates of
EZSP and ZNP radios are done by the gateway firmware outside this
boundary (§5, "Firmware update").

Contents: [1. Coupling inventory](#1-current-coupling-inventory) ·
[2. Proposed boundary](#2-proposed-boundary)
([2.8 LUMI manufacturer code](#28-coordinator-manufacturer-code-while-lumi-devices-join)) ·
[3. Threading model](#3-threading-model) ·
[4. ZRHP mapping](#4-zrhp-mapping-hub_ncpcoord) ·
[5. EZSP and ZNP mapping](#5-ezsp-and-znp-mapping-validates-the-abstraction) ·
[6. Cargo features and size](#6-cargo-features-and-size) ·
[7. Migration plan](#7-migration-plan-small-prs-in-order) ·
[8. Risks and decisions](#8-risks-and-decisions-needed)

Invariants for every step: ZRHP message IDs, payloads, `CallOpts`/timeouts,
request ordering and `hubdata` bytes are unchanged; resume, `NWK_INIT`
floors and replay (`hub-ncp/src/lifecycle.rs:455-660`) are untouched; each PR
compiles, passes CI and preserves behaviour unless it lists a user-visible
change.

## 1. Current coupling inventory

| File:line | Symbol / use | Category | Needs from the backend |
|---|---|---|---|
| hub-app `transport.rs:18-22, 49-57, 139-148` | `Client::start(APS_DATA_REQUEST)`, `Ticket`, `Confirm::aps(60 s)`; the TID rendezvous blocks on the driver thread (`driver.rs:450`) | transport | non-blocking submit |
| `transport.rs:81-135`, polled in the 1 s tick (`app.rs:1069`) | `try_wait` → `ApsCounters`, `ApsFailure{zb_status = confirm[3], legacy_codes}` | transport/diag | terminal outcome per request |
| `transport.rs:154-180` | GP `call_raw` (TSN = reply byte 1), `group_membership`, `remove_device`, `permit_join_on`: **blocking on the app thread**, refused unless `Ready` (73-78) | transport | ticketed control requests |
| `transport.rs:193-245` | `network/info` from `HubStatus`, `Ownership` strings, baud/flow, `stored_tx_power` | lifecycle/diag | status snapshot and backend facts |
| `convert.rs:6-13, 79-303` (all 17 uses) | ZRHP events ⇄ engine types; ZRHP encoders | transport | neutral events (moves into the adapter) |
| `app.rs:24-25, 310-325` | `Hub`, `Message`, `SessionState`; forwarder `subscribe()` → **unbounded** input | threading | event sink |
| `app.rs:552, 630, 675-680, 1087` | `with_store` KV: catalog config, automations | storage | `KvStore` |
| `app.rs:729`; `jobs.rs:26, 158` | raw `EVT_SCAN_PROGRESS` payload | admin | `ScanProgress` event |
| `app.rs:1033-1060` | `client().state()`; `peer_cookie` gates register, maintenance, `groups_resync`, refresh | lifecycle | session epoch |
| `app.rs:1100-1118` | session info, `store_state().endpoints`, `add_endpoint` (**blocking on the app thread**) | lifecycle | endpoints as backend config |
| `app.rs:1122-1158` | `ncp_devices()` (TBL_READ/DIAG calls, **blocking on the app thread**) | lifecycle | inventory request |
| `app.rs:1163-1169` | `permit_join_remaining()` | lifecycle | snapshot |
| `registry.rs:25, 76-117, 166-246`; `laststate.rs:19, 50-63, 95-144` | `with_store`; sweeps **delete** non-live `dev/`, `grp/`, `bnd/` (registry.rs:185-192, 213-221) | storage | `KvStore` |
| `admin.rs:18-23, 166-179` | ZRHP `Status` → API codes (`failed` is the default) | errors | normalized errors |
| `admin.rs:513-549, 600-607, 682-689, 774-787` | `backup_export`, session fw/chip/build_id; KV `grp/`, `bkp/last`, `cfg/tz`, `cfg/ntp` | backup/storage | export, `KvStore` |
| `admin.rs:570-581` | `ncp_has(caps::…)` → `hub/info.maintenance` | capabilities | `Capabilities` |
| `admin.rs:644-672` | journal stats, resumes, restarts, slots | diag | status and store stats |
| `admin.rs:907-1238` | energy/active scan (`ScanResult` 969), channel, TX power, backup, restore, `leave_reset` + `form`, all on job threads | admin | blocking admin API |
| `admin.rs:1297-1365` | DIAG counters, SYS_GET_STATUS flags, frame counters, link counters, PTA | diag | neutral diagnostics |
| `topology.rs:15-19, 147-201, 301-352` | `send_aps` + private `subscribe()`; DIAG neighbours/children/routes | topology | ZDO exchange, tables |
| `ocb.rs:18-23, 113-277, 325-466` | OCB ⇄ ZRHP `Record` streams | backup | backup sink / restore encoder |
| `catalog/store.rs:31`, `catalog/local.rs:27` | `zigbee_zrhp::crc::crc32c` | storage | own CRC |
| `tests.rs`, `tests_groups.rs`, `catalog/tests_e2e.rs` | `SimNcp`, `Store`, ZRHP ids | tests | adapter via dev-dependency |
| hub-devices `transport.rs:123-140, 161-164` | `Status(u8)` shown as "ZRHP status"; the default `group_remove` returns 0x05 = ZRHP **InvalidState**, not UnsupportedCommand (0x04) | errors | `CoordError` |
| hub-devices `hub.rs:665-672, 2091-2120` | refusal → `busy`; failures matched by `p.req == f.req` (ambiguous for identical requests in flight) | transport | `RequestId` |
| hub-devices `configure.rs:592`, `zgroups.rs:1298-1306`, `gp/mod.rs:665-838`, `gp/bindings.rs:592, 970`, `api/mod.rs:503-505`, `hub.rs:2574` | synchronous results (group result, GP TSN key, permit join) | transport | async completion |
| hub-ncp `netops.rs:38, 204-210` | backend writes `cfg/tx_power` in the app's KV namespace | storage | backend-scoped keys |
| hub-ncp `store/journal.rs:26, 98` | one-shot and streaming CRC from zigbee-zrhp | storage | hub-store |
| hub-core `Cargo.toml:12`, `lib.rs:13` | unconditional `zigbee-zrhp`; the re-export has no workspace users | build | feature gate |
| firmware `main.rs:40-44, 338-374, 382, 445, 404-450` | `Store`, `Hub::start`, `set_coex` from Wi-Fi callbacks, `App::start_with(hub)` | wiring | backend construction |
| PR #55 `ota.rs` | `with_store` ×4 (`ota/cfg`, `ota/d/`), `capacity::MAX_ASDU` in the tick; hub-ota → hub-ncp only for `store::Flash` | storage/caps | `KvStore`, `max_asdu`, hub-store |

## 2. Proposed boundary

### 2.1 Crates

```text
hub-store   Flash, Journal, Store (moved unchanged), crc32c (one-shot + streaming), KvStore    no zigbee-zrhp
hub-coord   boundary types + traits; ApsRequest/ApsIndication/GP types moved
            from hub-devices (re-exported at old paths); `testkit` feature
hub-devices → hub-coord
hub-ncp     → hub-store, hub-coord, zigbee-zrhp; new `coord` module = the ZRHP adapter
hub-app     → hub-store, hub-coord, hub-devices; feature `zrhp` → hub-ncp
hub-core    `zigbee-zrhp` behind feature `zrhp`
firmware    features zrhp | ezsp | znp, exactly one
```

The adapter lives in hub-ncp. ZRHP knowledge stays in one crate, and
hub-app tests use it through the existing dev-dependency
`hub-ncp = {features = ["sim"]}` even under `--no-default-features`.

### 2.2 Requests, outcomes, events

```rust
pub struct RequestId(pub u32);              // allocated by the adapter, no rendezvous
pub enum Request {
    Aps(ApsRequest), Gp(GpRequest),
    Group { endpoint: u8, group: u16, add: bool },
    RemoveDevice { ieee: u64, nwk: Option<u16> },
    PermitJoin { duration_s: u8, target: Option<u16> },
    DeviceInventory,
}
pub enum Progress { Accepted { zcl_tsn: Option<u8> } }   // optional, at most once
pub enum Terminal {                       // exactly one per RequestId
    Delivered,                // acknowledged unicast confirmed
    Sent,                     // accepted, no positive delivery (broadcast, group, no ACK)
    NotDelivered(CoordError), // confirm failure  → engine retries or fails now
    Refused(CoordError),      // the NCP refused  → engine retries or fails now
    Unknown(CoordError),      // timeout, reset, local error → engine keeps its response timeout
    Cancelled,                // cancelled before it reached the NCP
    Done(Reply),              // control requests: Reply::{None, Inventory(Box<_>)}
}
pub enum CoordEvent {                     // large variants boxed: bounded slots are preallocated
    Session(Box<SessionEvent>),           // Up{epoch, info, caps: Arc<Capabilities>} | Down | Incompatible
    Ownership(Box<NetworkOwnership>), NetworkState(NetState), PermitJoin { remaining_s: u32 },
    Indication(ApsIndication), DeviceJoined { ieee: u64, nwk: u16, kind: JoinKind },
    DeviceAuthorized { ieee: u64, nwk: u16, result: u8 },  // ZRHP EVT_DEVICE_AUTHORIZED: a new device's interview starts
    JoinDenied { ieee: u64, nwk: u16, kind: JoinKind },  // JoinKind: Association | SecuredRejoin | TcRejoin | Direct
    DeviceLeft { ieee: u64, nwk: u16, rejoin: Option<bool>, aged_out: bool }, Gp(Box<GpEvent>),  // aged_out: ZRHP reason 4
    RouteRecord { src: u16, relays: Vec<u16> },  // a Route Record (Route Record order); ApsIndication::last_hop: MAC source
    Progress { id: RequestId, p: Progress }, Done { id: RequestId, t: Terminal },
    ScanProgress { scan: u8, done: u8, total: u8 }, Dropped { events: u32 },
}
pub trait Coordinator: Send {
    /// Never waits on I/O or a worker; refusals are immediate.
    fn submit(&mut self, req: Request, deadline: Option<Duration>) -> Result<RequestId, CoordError>;
    fn cancel(&mut self, id: RequestId);
    fn status(&self) -> CoordStatus;      // snapshot behind a short lock, no I/O
}
```

**Contract** (tested by `hub-coord::testkit`, §2.9):
- A terminal never precedes an indication that the NCP sent before it.
- `Progress` precedes `Terminal`.
- Every request gets exactly one terminal, also across a session loss.
  Requests submitted before `Session::Down` may be executed, and report
  their terminal, after the next `Session::Up`.
  - Backends that lose requests across an NCP reset (EZSP, ZNP) end the
    in-flight ones with `Unknown(DeliveryUnknown)` at `Down`.
  - ZRHP holds them (seamless resume, the host protocol's resync and
    resume) and reports their real terminal after `Up`:
    - after a resync (same NCP cookie), requests are sent again (`RETRY`)
      or released;
    - after an NCP restart, the ones already on the wire end
      `Unknown(DeliveryUnknown)` (`LinkReset`), and those not sent yet are
      executed after `Up`;
    - a control request is executed after `Up` too, and so are the
      requests behind it.
- Control requests are **barriers**: nothing submitted later reaches the NCP
  before they complete. This is today's order, which the blocking app thread
  produces.

`deadline: None` means the backend default; for ZRHP these are exactly
today's `CallOpts`.

**Engine side (PR F).** hub-devices' `ZigbeeTransport::submit(Request)`
returns the `RequestId` or refuses; `Hub::on_outcome(id, Outcome, now)`
takes the `Progress` and the `Terminal`. Since PR G, hub-app's
`CoordTransport` submits to a `Coordinator` and the outcomes come back as
events (§4, "Implemented in PR G"). The app passes APS terminals on in the
1 s tick, before `Hub::tick`, as `poll` did. It passes control outcomes on
as soon as it has them. Details:
- An API request that a control request decides answers through
  `HubEvent::Answer` and the existing deferred results, with the same
  JSON. It answers at once when the outcome is already known.
- Error texts stay as before ("ZRHP status 0x..", "NCP link down"). The
  text change of §2.3 is left for a later PR.
- A remote GP answer that arrives before its `Accepted` is kept (up to
  four) until its TSN is known.

**Endpoints** are backend configuration given at construction
(`BackendConfig { endpoints }`), not a request:
- EZSP accepts `addEndpoint` only before `networkInit`.
- ZNP needs `AF_REGISTER` after every reset.
- ZRHP keeps today's rule: add the endpoint if the store lacks it, then
  replay it on every resume.

**Coexistence** is a firmware-owned, thread-safe `RadioControl::set_coex`.
It is called from Wi-Fi callbacks (`main.rs:382, 445`, #54), not from the
app thread.

### 2.3 Errors

```rust
pub enum CoordError {
    Unsupported, Busy, LinkDown, NoAck(Code), Timeout, DeliveryUnknown,
    Backend { code: Code, kind: Kind },
    Other(Cow<'static, str>),        // any other failure, in the backend's words
    Described(Box<Described>),       // { error, text }: classify by meaning(), show text
}
pub struct Code { pub backend: BackendKind, pub value: u16, pub text: Option<&'static str> }
pub enum Kind { NoRoute, TableFull, TooLarge, Security, InvalidParameter, InvalidState,
                Denied, NotFound, Other }
```

API codes stay **per context** and are pinned by JSON goldens:
- **Engine:** refusals stay `busy` and delivery failures `not_delivered`
  (`hub.rs:665-672, 2860-2869`).
- **Admin:** keeps the `admin.rs:166-179` table, including `failed`.

`zb_status_text` and the ≤0.1.1 legacy numbering move into the ZRHP adapter
as `Code.text`, so messages stay byte-identical. The only visible text
change is the old "ZRHP status 0x.." display. The default `group_remove`
becomes `Unsupported`.

The ZRHP adapter (`hub_ncp::coord::coord_error`, PR E) keeps every host
core message: NCP statuses become `Backend` with `Code.text` = "NCP status
…"; errors with a neutral meaning but ZRHP wording (`UnsupportedCommand`,
`Busy`, link reset, driver stopped) become `Described`; host-local
failures with dynamic text become `Other`. Callers classify with
`CoordError::meaning()`.

### 2.4 Capabilities

One `Capabilities` value per session. ZRHP renegotiates after every NCP
restart or update, so values can change.

```rust
pub struct Capabilities {
    pub backend: BackendKind, pub ownership: OwnershipModel,
    pub max_in_flight: u16, pub max_asdu: u16, pub fragmentation: bool,
    pub group_membership: bool,
    pub tables: Tables,          // children, address_map, source_routes, multicast,
                                 // neighbors, routes, bindings, link_keys: Option<u16>
    pub gp: GpSupport,           // sink, proxy, sink_table
    pub coex: bool, pub radio: RadioOps,      // energy_scan, active_scan, channel, tx_power
    pub backup: BackupSupport,                // export, export_keys, restore
    pub fw_update: Option<FwUpdateMethod>,    // ZrhpAb | GeckoXmodem | TiRomBsl
    pub diagnostics: bool,
    pub manufacturer_code: bool,              // Request::ManufacturerCode (§2.8)
}
```

### 2.5 Network identity and ownership

```rust
pub enum OwnershipModel { HostStore /* ZRHP */, NcpNv /* EZSP, ZNP */ }
pub struct NetworkIdentity {
    pub ext_pan_id: [u8; 8],
    pub key_id: Option<[u8; 8]>,  // SHA-256("zigbee-rs-hub/key-id/1" ‖ key)[..8]
    pub pan_id: u16, pub channel: u8, pub key_seq: u8, pub coordinator_ieee: [u8; 8], // informative
}
pub enum NetworkOwnership { Unknown, NoNetwork, Owned(NetworkIdentity),
    Lost(Option<NetworkIdentity>), Mismatch { found: Option<NetworkIdentity>, why: String },
    Observed(NetworkIdentity) }     // as_str(): today's network/info strings
```

**Matching:** EPID must be equal, and key_id must be equal when both are
known; otherwise EPID alone decides. PAN ID (conflict resolution), channel
and key_seq are informative and are rewritten when they change.

**Authority:**
- `HostStore`: the backend decides (the ZRHP lifecycle, unchanged).
- `NcpNv`: hub-app compares the NCP's identity with the hubdata tag (§2.7).

`docs/coordinator-profiles.md` §3 must drop channel and PAN ID from the
identity list (done: they are informative there).

### 2.6 Administration (job threads only; defaults `Err(Unsupported)`)

```rust
pub trait NetworkAdmin: Send + Sync {        // debug_assert!: never on the app thread
    fn form(&self, p: FormParams) -> Result<NetworkParams, CoordError>;
    fn leave_reset(&self, announce: bool) -> Result<(), CoordError>; // announce: NWK Leave on air (explicit leave only)
    fn energy_scan(&self, mask: u32, exp: u8) -> Result<Vec<EnergyChannel>, CoordError>;
    fn active_scan(&self, mask: u32, exp: u8) -> Result<Vec<Beacon>, CoordError>;
    fn change_channel(&self, ch: u8) -> Result<ChannelChange, CoordError>;
    fn set_tx_power(&self, dbm: i8) -> Result<i8, CoordError>;
    fn tx_power_setting(&self) -> Option<i8>;
    fn coordinator_tables(&self, routes: bool) -> TablesRead;          // per-table Result
    fn zdo_request(&self, nwk: u16, cluster: u16, zdp: &[u8], t: Duration) -> Result<Vec<u8>, CoordError>; // zdp[0] = caller's TSN
    fn diagnostics(&self, groups: u8, reset: bool) -> Diagnostics;    // neutral struct; hub-app renders the JSON
    fn backup_export(&self, keys: bool, sink: &mut dyn BackupSink) -> Result<(), CoordError>;
    fn restore_encoder(&self) -> Result<Box<dyn RestoreEncoder>, CoordError>;
    fn restore_check(&self, blob: &RestoreBlob, o: RestoreOptions) -> Result<(), CoordError>; // default Ok: nothing changed on refusal
    fn backup_restore(&self, blob: RestoreBlob, o: RestoreOptions) -> Result<RestoreReport, CoordError>;
    fn firmware(&self) -> Option<&dyn NcpFirmware>;  // slots, preflight(manifest), update, confirm, pending phase
    fn watchdog(&self) -> Option<WatchdogReport>;     // no I/O; the app logs its resets (network log `ncp_reset`)
}
```

The NCP health watchdog (`hub_coord::watchdog`, device-support 14.6) is
one decision state machine every backend runs once a second on its own
thread (ZRHP: the lifecycle thread, EZSP and ZNP: the worker), fed with
their command counters (answered, unanswered), their session and network
state and their holds (operations, NCP update, `NcpControl::busy` /
`NcpLine::busy` of the firmware; the S3's H2 updater sets an
`UpdaterHold` its `H2Lines::busy` answers). It asks for a keepalive or a
reset; the backend resets through its reset line (ZRHP `NcpControl`, EZSP
`EzspOptions::line`, ZNP `ZnpOptions::line` or the transport's) or its
own soft reset. Its `WatchdogMemory` (the backoff streak, the reset
count, the last reset) is kept across hub restarts: ZRHP in the host
store (`zrhp/watchdog`), EZSP and ZNP through `EzspOptions::watchdog_store`
/ `ZnpOptions::watchdog_store` (the hub's records, `ezsp/watchdog`,
`znp/watchdog`).

The OCB JSON stays in hub-app's `ocb.rs`. ZRHP's `Record` ⇄
`BackupSink`/`RestoreEncoder` conversion moves into the adapter.
`RestoreOptions::ieee_write_once` is the operator's consent to a
coordinator IEEE the NCP can store only once (EZSP `MFG_CUSTOM_EUI_64`);
`restore_check` lets the app refuse a restore before it backs up, leaves
or retags anything. `restore_note` names the report's notes (1–4 ZRHP,
5–9 backend notes such as `ieee_written_once`). The
encoder appends the same TLVs into the same `Vec<u8>`, so RAM use and
restore bytes are identical.

### 2.7 Hub-owned storage and hubdata tagging

```rust
pub trait Kv {
    fn get(&self, k: &str) -> Option<&[u8]>;
    fn prefix<'a>(&'a self, p: &'a str) -> Box<dyn Iterator<Item = (&'a str, &'a [u8])> + 'a>;
    fn put(&mut self, k: &str, v: &[u8]) -> io::Result<()>;
    fn delete(&mut self, k: &str) -> io::Result<()>;
}
pub trait KvStore: Send + Sync {   // one lock per call, zero-copy, as with_store today
    fn with(&self, f: &mut dyn FnMut(&mut dyn Kv));
    fn stats(&self) -> StoreStats;
}
```

`impl Kv for Store`; `impl KvStore for Mutex<Store>` (EZSP/ZNP);
`impl KvStore for hub_ncp::Hub` via `with_store` (ZRHP: same journal, same
lock, same status update). One journal stays shared, so persistence is
unchanged.

**Tag.** New KV key `hub/owner` (unused prefix):
`{"v":1,"backend":"zrhp","epid":…,"key_id":…|null,"pan_id":…,"channel":…,"key_seq":…,"coordinator":…}`.

Keys are classified by exact key:

| Class | Keys |
|---|---|
| network-scoped | `dev/`, `st/`, `grp/`, `bnd/`, `gpb/` (GP bindings, and `gpb/config`: the GP settings; `bnd/gp`: the last binding ID, both are valid only with it), `auto/` (rules name device IDs), `ota/d/`, `bkp/last`, `removed` (the devices the operator removed) |
| hub-scoped | `udef/`, `usrc/`, `cfg/tz`, `cfg/tz_name`, `cfg/ntp`, `cfg/catalog`, `cfg/report`, `ota/cfg`, `bkp/replaced/<ext_pan_id>` and their order `bkp/replaced` (the backups of the last 3 networks a reset/restore replaced, written whatever the gate) |
| backend-scoped | `cfg/tx_power`, kept as is; future keys go under `zrhp/`, `ezsp/`, `znp/` |

**Foreign gate.** It is enforced in the KV layer by a prefix guard that makes
network-scoped keys read-only. Simply skipping the load would let the next
registry sweep delete every `dev/` key (registry.rs:213-221).
- `tag.backend` differs from the image's backend: network-scoped records
  are neither loaded nor writable. `network/info.registry = {"state":"foreign",…}`.
- `HostStore`: identity is checked at start against the ZRHP store's
  `NetworkRecord`, before `registry.load` (`app.rs:621`).
- `NcpNv`: the registry loads read-only ("unverified"), and `CoordTransport`
  refuses device traffic until `Session::Up` reports a matching identity.
- Operator actions `network/registry/adopt` and `network/registry/clear`
  (both require `confirm`) rewrite the tag or purge network-scoped keys and
  engine state. `network/reset` and `network/restore` are already explicit
  and rewrite the tag, and so does `network/adopt` (`confirm` `"ADOPT"`),
  which brings up a stored network an EZSP session held down (§ `NcpNv`
  in hub-app).

**Tag upkeep.** For ZRHP the adapter mirrors the tag from the stored
`NetworkRecord` on every `Owned`: after auto-adopt (`lifecycle.rs:535`),
form, restore, and channel or key changes (`lifecycle.rs:562`).

**Migration** runs on the first boot of the tagging firmware, in the ZRHP
adapter:
- A `NetworkRecord` exists: derive the tag from it. key_id is `None` when
  the stored key is all-zero (adopted without KEY_EXPORT, `lifecycle.rs:542`).
- No `NetworkRecord` but network-scoped keys exist: write `{zrhp, identity null}`
  and fill it at the first `Owned`.
- Store empty: no tag until a network is formed or adopted.

Only one KV record is written. Older ZRHP firmware ignores `hub/owner` and
compaction preserves it, so a ZRHP→older-ZRHP downgrade is safe. Older
firmware would **not** honour an EZSP tag (documented limit).

**As implemented (PR I).**
- hub-store: `kv::scope` (the table above), `Gate` (`Open`, `ReadOnly`,
  `Closed`), `Guarded` (a `Kv` behind a gate; writes fail with
  `PermissionDenied`), `Kv::gate`. hub-coord: `OwnerTag` (encode/decode)
  and `RegistryState::check` (`Untagged`, `Owned`, `Unverified`,
  `Foreign{backend, why}`). hub-ncp `coord::owner`: migration (`open`),
  upkeep (`mirror`), `adopt`, `clear`; `impl KvStore for Hub` applies the
  gate.
- Tag: EPID and coordinator IEEE big-endian hex (as the API shows EUI-64s),
  `key_id` hex in digest order; `{"v":1,"backend":"zrhp","epid":null}`
  while the identity is null. Only the hub writes it (no whitespace); a
  small field scanner reads it, an unreadable tag or another `v` is
  foreign. The coordinator is the store's `meta.ncp_ieee`.
- Migration runs in `Hub::start`, before the lifecycle thread and before
  the app's `registry.load`, so neither a resume nor a sweep sees an
  undecided state. A read-only (observing) hub tags nothing.
- Upkeep: after the resume's `Meta` commit when `Owned`, in `form` right
  after the new network is stored and again once formed (an interrupted
  formation leaves the records the stored network's), after
  `backup_restore` (forced: they rewrite a foreign tag), and after a
  channel change. A non-forced `Owned` whose stored network does not match
  the tag (an auto-adopt into a store emptied by `leave_reset`) makes the
  records foreign and writes nothing.
- The registry writes and sweeps network-scoped keys only once it loaded
  them with the gate open (`Registry::loaded`); this also covers a gate
  opened by a job thread (`network/reset`, `network/restore`) between the
  app's check and its flush. Once readable, the app loads them on its next
  tick: a stored device replaces one the engine made meanwhile in place
  (`restore_device`: `device_updated`, no removal, so its last values and
  the clients' entities stay; the interview it was in is dropped, so late
  answers and timeouts do not touch it). Rule changes
  (`automations/create`, `update`, `delete`, `enable`, `disable`, and the
  rules' enable/disable actions) and, with #55, `ota/start` and
  `ota/devices/policy` (the `ota/d/` records load, are written and are
  cleared like the registry's) are refused with `registry_read_only`
  while the gate is not open.
- `network/registry/adopt` / `clear` take `"confirm": true`. `clear` also
  drops the engine's devices, groups, bindings and rules without network
  traffic and imports the NCP's devices again. `network/info.registry`:
  `{"state": "owned" | "untagged" | "unverified" | "foreign", "backend",
  "why"}` (the last two for foreign records).
- `NcpNv`: `RegistryState::check` returns `Unverified` until the NCP's
  identity is known, `Gate::ReadOnly` keeps the records loaded and
  unwritable. The decision and `CoordTransport` refusing device traffic
  until then came with the first `NcpNv` backend (PR H1, §6).
- Size (tbr-hub 4 MB octal, `--locked`, equal-length worktree paths,
  against `main` 35fb5ac): app image +4,656 B (`.flash.text` +2,896 B,
  `.flash.rodata` +1,760 B, IRAM and DRAM unchanged). LTO moves the
  registry and automation loaders and the app thread's body out of line
  (they have two callers now): that saves 4.4 KB of the ~9 KB that the
  tag, the gate, the API and the review fixes add.

### 2.8 Coordinator manufacturer code while LUMI devices join

Some Xiaomi/Aqara (LUMI) devices read their coordinator's node descriptor
(`Node_Desc_req` to 0x0000) while they join and expect LUMI's
manufacturer code `0x115F`. Answered another, they leave again, or stay
and never report. Reported in zigbee2mqtt issues for the Aqara E1 door
sensor `lumi.magnet.acn001` (MCCGQ14LM; packet-level evidence: it works
once the coordinator answers `0x115F`), the E1 wireless remote
`lumi.remote.acn004` (WXKG17LM), the H1 wall switch `lumi.switch.n2aeu1`
(WS-EUK04), the D1 switch QBKG26LM, the T1 temperature sensor WSDCGQ12LM
and the EU plug `lumi.plug.maeu01` (the last four by users, without a
capture). The older `lumi.sensor_*` devices (Jennic OUI `00:15:8D`) drop
off for another reason (their parent's child aging), not this one.

**What others do** (behaviour only):
- zigbee-herdsman's ember adapter sets `0x115F` (EZSP `setManufacturerCode`)
  on the trust center join of a device with IEEE prefix `54:EF:44` or
  `04:CF:8C` and sets its default (`0x1049`, Silicon Labs) again when
  joining closes or a device of another prefix joins; its ZBOSS adapter
  does the same with `ZDO_SET_NODE_DESC_MANUF_CODE`.
- bellows (ZHA) sets `0x115F` on such a join and `0x1049` again 180 s
  later.
- Koenkk's Z-Stack coordinator firmware answers each `Node_Desc_req` from
  a device with those prefixes with `0x115F` itself (the stock Z-Stack
  descriptor is compiled in, `ZDConfig.c`; no MT command or NV item
  changes it). A ConBee was observed answering `0x115F` to the E1 sensor.

**Rules** (`hub_app::mfrcode`): an IEEE prefix (an OUI, a longer prefix
or one whole address, 3–8 bytes as `54:ef:44`) and the code a joiner
with it gets, `enabled`, and its source. The trigger is the joiner's IEEE
address because `Node_Desc_req` comes before the hub knows the model.
Sources, merged per prefix, a later one replacing an earlier one's:
1. **Built-in**: zigbee-herdsman's `WORKAROUND_JOIN_MANUF_IEEE_PREFIX_TO_CODE`
   (`src/adapter/const.ts`): `54:EF:44` (LUMI United Technology's OUI)
   and `04:CF:8C` (Xiaomi's, used by Aqara devices) → `0x115F`; plus
   LUMI's newer OUI `18:C2:3C` → `0x115F`, precautionary (herdsman notes
   it in a comment; no report yet). Not `00:15:8D` (Jennic's).
2. **Catalog**: the record `hub/join-workarounds` of the installed
   catalog (source `definitions/hub/join-workarounds.yaml`, for the
   handwritten definitions of `faronov/zigbee-rs-definitions` once its
   zdefc knows the key), whose
   `x-join-workarounds` (optional extension key 66) lists `{match, code}`,
   at most 32. A catalog update adds a vendor without a firmware update;
   hubs before it skip the key. The hub finds it in its catalog bank by
   its match clause (`zigbee-rs-hub` / `join-workarounds`, one index
   lookup) once a minute: hubs with the full catalog (feature
   `catalog-full`); those that fetch definitions on demand only (4 MB S3,
   lite) have the built-in and user rules.
3. **User**: at most 16, in the host store (`cfg/mfr_code`, hub-scoped,
   a compact binary record), added, changed, disabled and removed with the
   API or Settings › Join workarounds. A user rule with a built-in or catalog rule's prefix
   replaces it (`enabled: false` disables it).

A joiner takes the rule of its longest matching prefix (a whole address
over an OUI); a disabled one gives no code. Without any rule, a device
the hub knows (a rejoin, a new interview) takes the code its resolved
definition declares: `x-join-mfr-code` (optional extension key 65, the
topmost layer's; `Resolution::join_mfr_code`, source `definition`).

**Behaviour** (as zigbee-herdsman's ember adapter, plus interview holds):
- While joining is open (and 10 s after it closed), each admitted join
  (`DeviceJoined`, also through a router: EZSP's trust center join
  handler, ZRHP's `EVT_DEVICE_JOINED`) sets the joiner's code, or the
  backend's normal code when it has none (the revert herdsman does for
  another vendor's join). A `Device_annce` meanwhile only adds or renews
  the hold of a device with a rule: any device announces itself again,
  and another vendor's must not take the code from a LUMI device joining.
- A code wanted while the request for another is in flight goes out with
  that request's outcome.
- When joining closes the normal code goes back, except while a device
  that took a code is still interviewed: each such device holds its code
  (one hold per device, so concurrent joiners count) until 30 s after its
  interview completed (`interview_progress` `done`; a known device that
  rejoined and is not interviewed again: its complete interview is seen
  10 s after the join), at most 5 min after its join, or until it is
  removed or joins again without a rule. With several holds the latest
  join's code applies.
- A rejoin while joining is closed adds a hold when the device has a rule
  and changes nothing otherwise.
- `fixed` (a code, e.g. `0x115F`): that code always; `enabled: false`
  (default `true`): the normal code always, no holds.
- Normal code: ZRHP `0x0000` (what the zigbee-rs NCP always answered),
  EZSP `0x1049` (what zigbee-herdsman and bellows set at their start).
- The NCP keeps the code in RAM. The hub sets the code it wants in every
  new NCP session (`CoordStatus::epoch` changed): after an NCP reset, and
  after a hub restart, which therefore gives the normal code back even if
  the NCP kept another one (a ZRHP resume). A refusal other than
  unsupported is retried after 5 s; unsupported stops it for the session.
- `Request::ManufacturerCode { code }` (a control request, submitted with
  `CoordTransport::submit_own`, also while the records are being
  verified: it is no device traffic); `Capabilities::manufacturer_code`.
- Size: at most 51 rules of 16 B (3 built-in, 32 catalog, 16 user) and
  one hold per joining device; the settings record is at most 198 bytes;
  the web UI's card is a module loaded when Settings opens (0.7 KB
  compressed). Flash, on the lite EZSP image (`zrh-gw03`): about 13.3 KB
  (10.7 KB the rules, the joins' code and the state, 2.9 KB the
  settings), paid for in the same change by writing floats without core's
  formatter (`zdef::num::F64`, 12.7 KB less: `docs/coordinator-profiles.md`):
  the image grows by 0.6 KB over main and keeps its 128 KiB CI headroom
  (`docs/zb-gw03.md`).

**Backends:**

| Backend | How | Support |
|---|---|---|
| ZRHP | `NWK_SET_MANUFACTURER_CODE` (0x010C, `u16 code`): the zigbee-rs NCP sets its ZDO node descriptor (faronov/zigbee-rs#106). Volatile, replayed by the hub | yes; an older NCP answers `UNSUPPORTED_COMMAND`: `supported: false` |
| EZSP | `setManufacturerCode` (frame 0x0015, `uint16_t code`) in EZSP 8–18: no response parameters up to 13, `sl_status_t` from 14; EmberZNet answers `Node_Desc_req` with it. Lost at an NCP reset | yes |
| ZNP | no run-time setter in Z-Stack 3.x (MT_SYS/MT_APP_CNF/MT_ZDO, NV items). Koenkk's coordinator firmware answers LUMI devices `0x115F` by itself | no: refused at once, `supported: false` |

**API** (maintenance requests, admin types; both answer the state):
- `network/manufacturer_code`: the state.
- `network/manufacturer_code/set` {`enabled`, `fixed` (a code or null),
  `rules` (the user rules, replacing them: [{`match`, `code` (a number or
  `"0x115F"`), `enabled` (default true)}], one a prefix (`54:EF:44` and
  `54ef44` are one: the last wins, in the first's place), at most 16,
  else `no_space`)},
  each where given. A built-in or catalog rule is changed or disabled by a
  user rule with its prefix; removing that user rule gives it back.

State: {`enabled`, `fixed`, `supported` (null until the NCP was asked),
`code` (what the NCP answers now, null until the hub set it in this
session), `desired`, `normal`, `active` {`reason` (`join`,
`join_unmatched`, `interview`, `fixed`, `disabled`, `default`), `device`,
`rule` {`match`, `code`, `enabled`, `source` (`builtin`, `catalog`,
`user`, `definition`)}}, `held_by` [{`device`, `code`, `source`,
`interviewed`, `remaining_s`}], `rules` (the merged rules in force, with
their sources), `switches`, `last_error`};
also `hub/system` `app.manufacturer_code`. `hub/info` `maintenance` lists
`manufacturer_code` when the backend can set it (the web UI shows the
card then). The log says which rule a joiner took and which code the NCP
answers.

### 2.9 Contract suite (`hub_coord::testkit`)

Every backend runs one shared suite against its simulated NCP: the
`testkit` feature of `hub-coord` (tests only, a dev-dependency of the
backend). The backend implements `testkit::Harness` over its simulator
and calls `hub_coord::contract_suite!(MyHarness)` in a test module; every
scenario becomes a `#[test]` and every log is checked by
`testkit::log::check` (one terminal per request, progress before it,
`Up` and `Down` alternating). Run it with `cargo test -p <crate>
conformance`.

| Scenario | What it holds the backend to |
|---|---|
| session reports epoch, status and capabilities | `Up` with an epoch; the snapshot agrees; `backend`/`ownership` as declared; `max_asdu` is what is enforced |
| APS outcomes follow the NCP | `Delivered`, `Sent` (no ACK, group, broadcast), busy, `Unknown(Timeout)` at a deadline (a late confirm ends nothing else), `NotDelivered` |
| terminal never overtakes an indication | an indication the NCP sent first is reported first; cancelling a request on the NCP changes nothing |
| per-device submission order | one unicast per device on the NCP at a time, terminals in submission order |
| barriers and cancellation | a control request is a barrier; a queued request cancelled before it was sent ends `Cancelled`, unsent |
| command cap | `submit` refuses `Busy` at once beyond the queue cap |
| NCP restart | `Down`, a new epoch on `Up`; the request on the NCP ends `Unknown(DeliveryUnknown)` between them, the queued one goes out after `Up` |
| traffic gate | `NcpNv`: device traffic only for the session the application vouched for; a late decision about an earlier epoch opens nothing. Without a gate (`HostStore`): a request submitted at once is delivered |
| network the hub does not own | held before it is brought up, or brought up with traffic held |
| sleepy child | the simulated NCP holds the child's frame, and only its, in its indirect queue: a unicast to a router meanwhile is `Delivered`; the child's poll in the simulator releases it (`Delivered`); the poll is reported (EZSP `pollHandler`, ZRHP `EVT_CHILD_POLL`) or asserted absent (ZNP); a deadline bounds the wait |
| full event queue | events are held back in order, none dropped |

Legitimate differences are not skipped: the harness declares them in its
`testkit::Profile`, and the scenario checks the declared behaviour
instead. A scenario may take a shorter path for a profile, but only after
it checked what that profile declares (for example,
`device_traffic_waits_for_the_applications_decision` checks that a
backend without a traffic gate delivers a request at once, then ends).

| `Profile` field | ZRHP | EZSP | ZNP |
|---|---|---|---|
| `ownership` | `HostStore` | `NcpNv` | `NcpNv` |
| `busy` (NCP busy) | `Retried` (delivered) | `Reported` (`Refused(Busy)`) | `Reported` |
| `child_polls` | `Reported` | `Reported` | `NotReported` (MT has no poll indication; asserted absent) |
| `traffic_gate` | no | yes | yes |
| `held_network` | `HostStore` | `GateBeforeInit` (no `networkInit`) | `UpTrafficGated` |
| `oversize` | `ByNcp` | `AtSubmit` | `AtSubmit` |

**A new backend** must pass the whole suite before it is wired into
hub-app:
1. add `hub-coord = { workspace = true, features = ["testkit"] }` to its
   `[dev-dependencies]`;
2. implement `Harness` over its simulator: `start(Setup)` (owned or held
   network, a sleepy child, the traffic gate) and the fault hooks (hold
   and release confirms, busy, unreachable, indication, stalled control
   request, NCP restart, child poll);
3. declare its `Profile`; a difference that fits no existing variant gets
   a new variant, documented here, with the scenario checking it — never
   a `return` that checks nothing;
4. `hub_coord::contract_suite!(Harness)`.

The EZSP and ZNP workers share their request bookkeeping through
`hub_coord::worker` (tickets, queue cap, cancellation, the event outbox,
the traffic gate); a new worker-thread backend should use it rather than
copy it.

## 3. Threading model

**Today.** The app thread blocks for up to 10 s (default `CallOpts`) at
`transport.rs:157, 163, 168, 174, 179` and `app.rs:1108, 1130`. It also
waits on the driver TID rendezvous for every APS send, and on the store
mutex while the lifecycle thread commits to flash (`lifecycle.rs:393-407`).
The input channel (`app.rs:310`), the subscriber fan-out
(`lifecycle.rs:368, 439`) and the driver's `pending` map are unbounded.

**Proposed.**

```text
API/WS/MQTT ─► Input (unchanged) ─► app thread ─ submit() ─► adapter command path
backend worker ─► bounded event queue (64 slots, boxed variants)
               └─► doorbell Input::Coord (AtomicBool; at most one outstanding)
admin job threads ─► NetworkAdmin (blocking allowed)
```

1. The app thread never waits on I/O or on a worker:
   - `submit` is non-blocking;
   - `status()` is a snapshot;
   - `KvStore` keeps today's short local-flash lock.
2. On `Input::Coord` the app clears the flag, drains up to 64 events, and
   re-rings itself if events remain.
3. Workers may block: on serial I/O, on the NCP's command/response
   discipline, and on a full event queue. The app never waits for a worker,
   so there is no deadlock cycle.
4. A full event queue stops the worker from reading its link. Backpressure
   then reaches the NCP through ZRHP credits or UART flow control. ZRHP's
   lifecycle fan-out stays unbounded in phase 4 and gets a high-water
   counter in diagnostics.
5. **Command path bound.** Today's ZRHP `aps_send` never refuses.
   `refresh_unknown` sends one read per entity of every restored device
   (`commands.rs:905-916`), so a small bound would lose reads. The bound is
   an explicit cap (proposal: 2048 queued requests, plus a high-water
   counter); exceeding it returns `Busy`.
6. **In-flight capacity.** Each backend enforces `max_in_flight` for its
   own NCP.
   - ZRHP: the pump holds APS requests beyond the NCP's `max_aps_inflight`
     not yet answered (the NCP frees its slot when it takes a request, not
     at the confirm; the capacity of the last session that reported it),
     and every request behind an earlier one to the same destination, in
     submission order: to a device (NWK or IEEE unicast) until the earlier
     one's outcome (`EVT_APS_DATA_CONFIRM`, a refusal, the confirm timeout,
     a link reset, the driver gone), so the NCP has one request at a time
     per device (one frame of the hub's in a sleepy child's indirect queue,
     retries in order); to a group or a broadcast (no APS ACK) until the NCP
     answered it. Requests to other devices go on up to `max_aps_inflight`;
     control requests do not wait for them. A request the NCP refuses with
     `BUSY` goes back to its place and again after 100 ms, up to 20 times;
     the NCP takes the requests to one destination in submission order.
   - EZSP and ZNP hold excess requests in the worker FIFO.

## 4. ZRHP mapping (`hub_ncp::coord`)

- **The pump, on the `hub-lifecycle` thread** (`Hub::host_pump`: no
  thread of its own). It replaces the 4 KB forwarder (`app.rs:313-325`)
  and is fed through one unbounded queue (a `VecDeque`
  of boxed messages under a mutex, shrunk back to 64 slots once drained: no
  channel type of its own in the firmware, and no RAM kept after a burst):
  commands from the app, plus subscription messages from a new callback
  subscriber `Hub::subscribe_into` (no extra thread).
  - **Commands:** `Client::start` with the moved `convert.rs` encoders
    (verbatim, same `Confirm::aps(60 s)`).
  - **Control requests** are **tickets the pump polls**, never calls it
    waits in: GP (`call_raw`'s request), group membership, the removal
    (`NWK_REMOVE_DEVICE` then `TBL_INVALIDATE`), permit join, the
    inventory (`inventory::Reader`: one `TBL_READ` / `DIAG_GET_*` page at
    a time) and the hub endpoints' registration. Each step goes out with
    `Client::start_rung`; the driver rings the pump's inbox once its
    outcome is there, and the pump then sends the next step or emits the
    outcome (the `Hub`'s request and apply halves, shared with its
    blocking methods). While one is out, the pump takes no later message:
    later commands and the NCP's events wait in the queue, the same
    barrier as when it blocked in the call.
  - **Ordering:** the driver completes a ticket in `match_confirm` before it
    emits the event (`driver.rs:1156-1157`), but the event reaches the pump
    only after lifecycle processing. So APS terminals are emitted at the
    position of their `EVT_APS_DATA_CONFIRM` in the subscription stream,
    correlated by `req_tid`. Reply-only tickets are drained before each later
    message; the driver completes replies before it reads later frames.
    Deadlines are checked at least every 100 ms (`POLL`: the lifecycle's
    wait for the driver's next event while it hosts the pump).
- **One thread, `hub-lifecycle`.** The lifecycle's loop takes the
  driver's next event (resumes, the NCP's events into the store, requests
  from the NCP), then drives the pump (`Pump::drive`: up to 16 messages,
  then the driver's next event again) until it has nothing to do now. The
  pump never waits there: control requests are tickets, the outcomes of
  their steps ring its inbox (`DriverEvent::Wake`, coalesced), and the
  application's event queue is pushed without waiting (`try_push`): what
  it has no room for is parked in the pump, in order, and handed over
  as soon as the application takes an event (the queue's room bell,
  `EventQueue::set_room_bell`, rings the pump's inbox). A lifecycle call that waits (the watchdog's probe, a
  resume) delays the pump's next step, which waited for the same NCP
  before. Tests in `coord::pump` hold these invariants:
  - `a_control_request_across_a_session_loss_completes_after_the_resume`:
    a control request out when the session drops is held by the driver
    (not by the thread), the lifecycle runs the resume, the request is sent
    again with `RETRY` and completes once the session is up (bounded: no
    call waits for a resume its own thread has to run).
  - `a_blocked_pump_holds_the_application_not_the_store`: a control
    request out holds the application's events (a barrier) but not the
    store. The NCP's events (joins, frame-counter checkpoints) are
    committed meanwhile and reach the application after its outcome.
  - `the_store_has_an_event_before_the_application`: an event the
    application sees is already in the store.
  - `aps_outcome_follows_the_indications_the_ncp_sent_before_its_confirm`
    and `a_resync_holds_requests_and_their_outcomes_follow_up`: APS
    outcomes keep their place among the events.
  - `the_pump_runs_on_the_lifecycles_thread` and
    `a_full_application_queue_does_not_hold_the_lifecycle`: the pump's
    work is on the lifecycle's thread, and an application behind does not
    hold the NCP's events' commits; nothing is lost or reordered.
  - `a_storm_through_a_full_queue_arrives_in_order_without_polling_stalls`:
    25 devices joining and reporting 4 times each through a 4-slot queue
    and a slower application: every event in order, without waiting for
    the pump's poll after each refill.
  - `a_dropped_coordinator_stops_the_pump_during_a_control_request` and
    `a_pump_hosted_after_the_lifecycle_stopped_does_not_keep_the_hub`.

  The merge saved a stack (7 KiB on `zrh-lite`) and a task; the merged
  thread's deepest path is checked in CI (`tools/zrhp-stacks.sh`).
- **Readiness checks unchanged.** Control requests return `LinkDown` at
  once unless `Ready` (`transport.rs:73-78`); APS is refused only when
  `Stopped` or `Incompatible` (140-142).
- **Session loss.** The pump emits `Session::Down` when the session leaves
  `Ready`, and `Up` once it is back (and the endpoints are registered). It
  ends no request at `Down`: the driver holds them across a resume, as
  before (§2.2 contract). The app routes outcomes by `RequestId` alone, so
  terminals that come after `Down`/`Up` reach the engine as any other.
- **Terminal mapping and counters.** `CoordTransport` (hub-app, neutral)
  counts per a pinned table that covers every branch of `transport.rs:89-133`:

  | Today's branch | Terminal | Counters |
  |---|---|---|
  | confirm status 0, flags bit0 (the APS ACK came) | `Delivered` | accepted, delivered |
  | confirm status 0 without it (broadcast, groupcast, unicast without APS ACK: the transmission only) | `Sent` | accepted |
  | confirm status ≠ 0 | `NotDelivered` (with `zb_status`) | accepted, not_delivered |
  | Success, no confirm body | `Sent` | accepted |
  | NCP Busy reply | `Refused(Busy)` | busy |
  | other NCP status | `Refused(Backend)` | failed |
  | driver timeout | `Unknown(Timeout)` | accepted, unconfirmed |
  | reset, reject, codec, closed, driver-local `TooLarge` (`driver.rs:1374`) | `Unknown` | failed, not reported to the engine |

  ZRHP emits no APS `Accepted`: the driver holds the reply until the
  confirm (`driver.rs:1183-1188`). GP remote requests emit
  `Accepted{zcl_tsn}`.
- **Engine timing.** In phase 4 the engine receives APS terminals at its
  1 s tick (buffered), as `poll` at `app.rs:1069` does today.
- **Status and epoch.** `status()` is the same `hub.status()` +
  `client().session()` calls. The epoch is `peer_cookie`, so the app's tick
  gates and `observe_permit` are unchanged.
- **Capabilities** come from `Negotiated`:
  - capacities `MAX_APS_INFLIGHT`, `MAX_ASDU` (absent → 82, as `DEFAULT_ASDU`
    in #55), `MAX_CHILDREN`, `ADDRESS_MAP_CACHE`, `SOURCE_ROUTE_CACHE`,
    `GROUP_TABLE`, `BINDING_TABLE`, `NEIGHBOR_TABLE`, `ROUTE_TABLE`,
    `LINK_KEY_CACHE`, `GP_SINK_TABLE`;
  - caps `GROUP_MEMBERSHIP`, `GREEN_POWER_SINK/PROXY`, `PTA_COEX`,
    `ENERGY_SCAN`, `TX_POWER`, `BACKUP_RESTORE`, `KEY_EXPORT`,
    `NCP_FW_UPDATE`, `APS_FRAGMENTATION`;
  - `HostStore`, `ZrhpAb`.
- **Proof of no wire or persistence change:**
  1. encoders and decoders are moved, not rewritten (review the `git mv` diff);
  2. the same `Hub`/`Client` calls with the same `CallOpts`;
  3. barriers reproduce today's serialization;
  4. a golden sim trace (new `SimState.trace` of every request's msg_id and
     payload; deterministic test RNG) is compared as a multiset, per
     destination order, and barrier positions;
  5. a golden byte image of the journal;
  6. golden JSON for `network/info`, `hub/system`, diagnostics, OCB export,
     and restore stream bytes.
- **Sim and tests.** `hub_ncp::sim` gains only the trace field. hub-app,
  hub-mqtt and hubctl tests build the backend through `hub_ncp::coord` on
  the existing `rig()`.

**Implemented in PR G.**
- `hub_ncp::coord::ZrhpCoordinator` with the `zrhp-pump` thread
  (`PUMP_STACK` = 8 KiB: it makes the control calls, store commits and
  logging the 96 KiB app thread made). It replaces the 4 KiB forwarder, so
  the thread count is unchanged. (Since merged into `hub-lifecycle`:
  above.) The bounded queue is
  `hub_coord::EventQueue` (64 slots, 48 B each on the S3).
- The doorbell `Input::Coord` drains up to 64 events. Each event is handled
  as one input (settle, tick when due, `after_input`), as each NCP message
  was before.
- `submit` checks readiness and encodes on the app thread, so refusals and
  encoding errors stay immediate. The command cap is 2048, with a
  high-water mark (`ZrhpCoordinator::queued`). `cancel` ends a request the
  pump has not taken with `Cancelled`.
- Endpoints: the pump adds the hub endpoints the store lacks once per
  process (retried a second later on failure), then emits
  `SessionEvent::Up`. The app registers on the first `Up` (coordinator
  IEEE, `endpoint_registered`, automations `started`).
- The device inventory is the app's own `Request::DeviceInventory`
  (`CoordTransport::submit_own`); its outcome imports the devices. The
  unknown states of restored devices are read after that outcome, so the
  imported devices' interviews go first, as before.
- Removed devices (`hub_app::removed`): `devices/remove` purges the device
  on the NCP once it confirmed its leave, or at once with `force`
  (`Request::RemoveDevice`; ZRHP: `NWK_REMOVE_DEVICE`, which
  the zigbee-rs NCP answers `UNSUPPORTED_COMMAND`, then `TBL_INVALIDATE`
  of its `DEVICE` entry, spec 8.3 I5, and the host store's device record;
  EZSP: below; nothing when the device has joined again under another
  address by then) and the app remembers its IEEE in the network record
  `removed` (format byte 1, then IEEE addresses, the newest 64; written
  at once). The import skips a remembered device the inventory still
  lists (a child entry until it ages out, a router neighbor that ignored
  its leave, a removal while the session was down; logged and counted,
  `AppStatus::removed_skipped`). `CoordEvent::DeviceJoined` (a new join,
  or a rejoin while joining is open or just closed) and a device
  created any other way (a device announcement, a migration import, the
  registry) end the entry; `JobOut::Reimport` (form, reset, restore)
  drops them all, `network/registry/clear` with the record. Read with the
  other network records: removals and joins while the records are hidden
  apply on top of the stored list, and a device the import added
  meanwhile that is remembered and not in the registry goes again.
- `CoordEvent::NetworkState` carries `NetChange` (down, forming, up,
  leaving: the `network_state` API event); `NetState` stays the snapshot.
- `network/info` is rendered from `CoordStatus` plus
  `NetworkAdmin::tx_power_setting`.
- Automations: a `request` action whose control requests are still open
  waits for them (the run resumes when no control request is open), so the
  rule's next action still sees what they decided. An `automations/run`
  answer waits for such a run, so its trace is the same as before. Other
  triggers of the rule that come meanwhile fire once the run goes on, as
  they would have after a run that finished in place.
- A confirm the pump parked expires after 2 s only while its queue is
  empty, so time spent blocked does not let an APS outcome overtake the
  indications queued before it.
- Size (tbr-hub `mqtt,advanced`, local build): app image +15.4 KB (text
  +12.2 KB), above the 2–6 KB estimate of §6; the queue in place of a
  channel of its own later took 5.4 KB of it back. `AtomicUsize::fetch_max`
  is avoided: the Xtensa backend of Rust 1.90 miscompiles it ("Undefined
  temporary symbol").
- `zb_status_text`, `legacy_zb_status` and `zrhp_not_delivered` moved from
  hub-devices into `hub_ncp::coord`. ZRHP decoding and encoding
  (`convert.rs`) moved there from hub-app.
- `RadioControl`: `hub_ncp::coord::ZrhpRadio`. The firmware keeps calling
  `Hub::set_coex` until PR H wires the backend.

## 5. EZSP and ZNP mapping (validates the abstraction)

The ZNP column is implemented in `hub_znp::coord` for Z-Stack 3.x.0
(Koenkk's coordinator builds; checked on a CC2652P stick with build
20250321; details and deviations in `docs/znp-backend.md`). The EZSP column was
**pinned for EZSP 13 (EmberZNet 7.4.x, Gecko SDK 4.4.5/4.4.6, the
SONOFF Dongle Max NCP)** and checked for 14–18: frame IDs and layouts from
the SDK headers (Gecko SDK 4.4.6, Simplicity SDK 2024.6.0/2025.6.3
`ezsp-enum.h`, `command-functions.h`, `ezsp-frame-utilities.{c,h}`), the
semantics from UG100/UG101. EZSP 8–12 (EmberZNet 6.7–7.3) were added
later with their own key frames (`docs/ezsp-backend.md`, "Versions"). On
a Dongle Max (stock 7.4.5 NCP) the session start, the capacities, permit
join, the join and interview of a sleepy end device, a backup export and
a same-network restore ran; the rest is host-tested against the
simulated NCP. Implemented in `hub_ezsp::coord` (EZSP backend PR); details and
choices: `docs/ezsp-backend.md`.

| Boundary | EZSP/ASH (EmberZNet) | ZNP/MT (Z-Stack) |
|---|---|---|
| APS submit / `Accepted` | **pinned:** `sendUnicast` 0x0034 / `sendMulticast` 0x0038 / `sendBroadcast` 0x0036, `EmberApsFrame` (11 bytes), `messageTag` (u8 in 13, u16 from 14) ↔ RequestId; the send response is `Accepted` | `AF_DATA_REQUEST(_EXT)`, `TransID` ↔ RequestId; SRSP |
| Terminal | **pinned:** `messageSentHandler` 0x003F (status last in 13, first from 14): success = `Delivered` only for a unicast with APS `RETRY`, else `Sent`; `DELIVERY_FAILED` → `NotDelivered(NoAck)` | `AF_DATA_CONFIRM(endpoint, TransID, status)`; none if the SRSP failed |
| Busy / in-flight | **pinned:** `MAX_MESSAGE_LIMIT_REACHED` (0x72; `sl_status` 0x0C03 from 14), `NO_BUFFERS`, `NETWORK_BUSY` → `Refused(Busy)`; `EZSP_CONFIG_APS_UNICAST_MESSAGE_COUNT` (0x03, set to 32) = `max_in_flight`, excess waits in the worker FIFO | no capacity report: 16 unicasts wait for `AF_DATA_CONFIRM` (zigpy-znp's value for the aligned builds), excess in the worker FIFO; `MEM_ERROR`, `BUFFER_FULL`, `MAC_NO_RESOURCES` → `Refused(Busy)` |
| Max ASDU | **pinned:** `maximumPayloadLength` 0x0033 after NETWORK_UP | 82 bytes, no fragmentation; `AF_DATA_REQUEST_EXT` for every request |
| Indications, joins | **pinned:** `incomingMessageHandler` 0x0045 (separate fields in 13, `rx_packet_info` from 14; loopbacks dropped), `trustCenterJoinHandler` 0x0024 (`trustCenterPostJoinHandler` from 14, same layout) → `DeviceJoined` (its status says the `JoinKind`), a DENY_JOIN decision → `JoinDenied`, DEVICE_LEFT → `DeviceLeft { rejoin: None }` (the engine marks the device unavailable, reason `left`), `childJoinHandler` 0x0023 | `AF_INCOMING_MSG(_EXT)`, raw ZDO by `ZDO_MSG_CB_REGISTER(0xFFFF)` / `ZDO_MSG_CB_INCOMING`, `ZDO_TC_DEV_IND` → `DeviceJoined` (sent for joins and rejoins alike: `Association` only within a joining window that could admit it, else `SecuredRejoin`; no refused join reported), `ZDO_END_DEVICE_ANNCE_IND` (deduplicated with the raw announcement), `ZDO_LEAVE_IND` → `DeviceLeft { rejoin: Some(_) }` |
| Session epoch | **pinned:** every session starts with an ASH reset; an unprompted RSTACK or ERROR ends it (UG101 §5, §6); epoch = a counter per session; `stackStatusHandler` 0x0019 reports the network | `SYS_RESET_IND`, `ZDO_STATE_CHANGE_IND` |
| Endpoints | **pinned:** `addEndpoint` 0x0002 before `networkInit` 0x0017, in every session | `AF_REGISTER` after every reset once a network is up (duplicate = success; before a BDB formation it delays it by a minute or more on a CC2652P) |
| Groups | **pinned:** `setMulticastTableEntry` 0x0064; the table is written again in every session (RAM on the NCP; assumed, the replay is harmless either way) | `ZDO_EXT_ADD_GROUP` (NV: duplicates on resync) |
| Ownership | **pinned:** `NcpNv` (`networkInit`: the NCP resumes its network or answers `NOT_JOINED`); identity = `getNetworkParameters` + `getNetworkKeyInfo` 0x0116 + security manager `exportKey` 0x0114 (key ID; `None` when the key is not exportable: EPID-only match) | `NcpNv` (`ZCD_NV_*`) |
| Backup | `exportKey` 0x0114 (13: `key, status`; 14+: `status, key, context`) for the network key and the hashed TC link key root, `exportLinkKeyByIndex` 0x010F (13: `eui, key, metadata, status`; 14+: `status, context, key, metadata`), `getNetworkKeyInfo`, `getValue(APS_FRAME_COUNTER)`, child table; restore through the custom/restored EUI64 token, `setValue` NWK/APS frame counters, `setInitialSecurityState` + `NO_FRAME_COUNTER_RESET`, `importLinkKey` 0x010E, `formNetwork`, `setChildData`, NCP resets (`docs/ezsp-backend.md`) | NV reads of the NIB, `NWK_ACTIVE_KEY_INFO`, `NWK_SEC_MATERIAL_TABLE`, `TCLK_SEED`, `TCLK_TABLE` (hashed keys), `APS_KEY_DATA_TABLE` + `APS_LINK_KEY_TABLE`, the address manager; restore as zigpy-znp's `write_network_info` (a temporary network formed, then the NV written) |
| Firmware update | done outside the boundary: the gateway firmware resets the EFR32 into its Gecko bootloader through the board's lines and sends the GBL over XMODEM-CRC (`hub_core::gecko`; `launchStandaloneBootloader` 0x008F is not used); the backend reports `fw_update: None` | done outside the boundary: the gateway firmware drives the TI ROM BSL through the reset and backdoor lines (`hub_core::tibsl`, the lite edition's boards); the backend reports `fw_update: None` |

**Conclusions:**
- Both protocols are serialized command/response with asynchronous
  callbacks, so one worker per backend fits the ticket model. The tag or
  `TransID` map lives in the worker; status codes and tag width are
  version-specific.
- NV authority means the hub tag decides ownership.
- On EZSP and ZNP, GP remote provisioning is ZCL built by the host, so
  `Accepted.zcl_tsn` may be chosen by the host.
- Barrier ordering is part of the contract for every backend.

## 6. Cargo features and size

```toml
# hub-app
hub-ncp = { workspace = true, optional = true }   # zigbee-zrhp dependency removed
[features]
default = ["zrhp"]        # plus "ota-store" (implies "ota") from #55
zrhp = ["dep:hub-ncp"]
```

- **hub-app API.** `App::start_backend(Backend{coordinator, admin, kv, radio}, cfg, catalog)`
  is new. `App::start_with(ncp, …)` stays under `zrhp` as a wrapper, so
  firmware (`main.rs:435`) and hubctl (`main.rs:577`) need no change until
  PR H.
- **Workspace consumers.** #55 makes the workspace dependency
  `hub-app = {default-features = false}`. hub-mqtt's normal dependency must
  **not** enable `zrhp`; only its dev-dependency does.
- **hub-core** re-exports zigbee-zrhp behind `zrhp`.
- **Firmware** gates hub-ncp behind `zrhp` (default) and uses
  `compile_error!` unless exactly one backend is selected; `--all-features`
  is unsupported for firmware.
- **CI additions:**
  - `cargo test -p hub-app --no-default-features --features zrhp`
    (the 4 MB image combination);
  - `cargo build -p hub-app --no-default-features`;
  - `cargo tree -e normal` on hub-app, hub-mqtt and hub-ota with no backend:
    no `hub-ncp` or `zigbee-zrhp`.
- **Size estimates (assumed; measure with `tools/build-hub-firmware.sh --layout 4mb --locked`
  before and after):**
  - ZRHP image: +2–6 KB flash (adapter glue, outcome events, dynamic
    dispatch) and +2–4 KB internal RAM (the pump stack replaces the
    forwarder). Proposed gate: at most 8 KB flash growth (headroom today is
    259 KB).
  - EZSP/ZNP images: lose hub-ncp and zigbee-zrhp (~109 KB per
    `coordinator-profiles.md:233-236`) minus the hub-store journal they
    keep (a few KB).

**As implemented (PR H1).**
- **hub-app features.** `zrhp` (default, `dep:hub-ncp`), `ezsp`
  (`dep:hub-ezsp`) and `znp` (`dep:hub-znp`, `Backend::znp`, the ZNP
  backend PR); any may be on together (hubctl has all three). `--no-default-features`
  builds an app without a backend (CI builds it); zigbee-zrhp is a
  dev-dependency only. The ZRHP test modules need `zrhp`; the suite on
  both backends (`tests_backends`) needs `zrhp` and `ezsp`, and runs on
  the ZNP backend too with `znp`.
- **`Backend { coordinator, kv, radio }`.** `coordinator` is a closure
  `FnOnce(BackendConfig, Arc<EventQueue>) -> (Box<dyn Coordinator>,
  Arc<dyn NetworkAdmin>)` the app calls with its event queue and the hub
  endpoint. Deviation from the planned `admin` field: the event queue is
  the app's, and EZSP makes the coordinator and its administration from
  one worker. `kv` is `Arc<dyn Records>`: `KvStore` plus whose the
  network-scoped records are (`registry`, `adopt`, `clear`), the backend's
  ownership reports (`observe`), whether device traffic may go out
  (`verified`), the hub's reading of `network/info.ownership`
  (`ownership`), the operator replacing the network (`replacing`,
  `forming`, `replaced`), the TX power for backends that do not keep it
  (`tx_power_set`) and `hub/system`'s `store`/`ncp` objects (`system`).
  `Backend::zrhp(hub)` (`Records for hub_ncp::Hub`: the host core decides,
  as in PR I) and `Backend::ezsp(transport, clock, opts, store)`
  (`NcpNvRecords`).
- **App API.** `App::start_backend(backend, cfg, catalog)`; `App::start` and
  `App::start_with` stay under `zrhp` as wrappers; `App::radio()` hands the
  firmware the backend's `RadioControl`.
- **hub-coord.** `NetworkAdmin::status()` (default `None`): the job threads
  have no `Coordinator`, and read the network state, the current channel,
  the own network and the NCP a backup names from it.
  `Coordinator::permit_join_s()` (default: from `status()`): the app
  looks after every input (ZRHP keeps `Hub::permit_join_remaining`).
  ZRHP's `zdo_request` names a delivery failure in `CoordError::NoAck`
  (`Code.text`), so the network map no longer asks hub-ncp.
  `EzspOptions::tx_power`: the operator's TX power of an earlier run.
- **Neutral app thread.** Every KV access, `adopt`/`clear` and
  `network/info.registry` go through the records; `hub/info.maintenance`
  comes from the session's `Capabilities` (`radio.energy_scan`,
  `radio.tx_power`, `backup.export`, `backup.restore`: the same list for
  ZRHP); `hub/system` from `Records::system` (ZRHP: the same JSON).
- **Workspace.** hub-mqtt's normal dependency selects no backend, its tests
  `zrhp`; hubctl selects both; hub-core's `zrhp` re-export has no user.
  hub-ota already depended on hub-store only and took `max_asdu` from the
  capabilities (#55).
- **Firmware.** `tbr-hub` has `zrhp` (default) and stops at a
  `compile_error!` without it (the board's H2 NCP speaks ZRHP; one backend
  is all this firmware has). build.rs does not mark it, so the images'
  feature markers and the release manifest stay as they were. The app
  starts with `App::start_backend(Backend::zrhp(hub))`; coexistence goes
  through `App::radio()`. The Dongle-M firmware (`zrh-donglem`, H2) has
  no backend feature of its own: it is built with hub-app `ezsp` only
  (no ZRHP code) and starts `App::start_backend(Backend::ezsp(…))` on the
  NCP UART, the records in its own store (`files` region once claimed,
  RAM before).
- **`NcpNv` in hub-app** (§2.5, §2.7). `NcpNvRecords` keeps the records in
  the hub's own store and decides from the backend's `Ownership` reports:

  | Start | Records | Gate |
  |---|---|---|
  | no tag, nothing network-scoped, no stored ZRHP network | `untagged`: the first network-scoped record written tags it `{backend, epid: null}` (owned, no network yet); else tagged at the first network, or by form/adopt | open |
  | no tag, a ZRHP image's stored `NetworkRecord` | tag derived as ZRHP's migration does (`{zrhp, epid of the record}`): `foreign` (another backend) | closed |
  | no tag, network-scoped records, no stored network | `unverified` until `network/registry/adopt`, `clear`, or a network formed or restored over them | closed |
  | this backend's tag naming no formed network (`epid: null`, or a network being formed: channel 0) | `owned` (`network/form` may take them) | open |
  | this backend's tag of a formed network | `unverified` | read-only |
  | another backend's tag, unreadable tag | `foreign` | closed |

  An untagged store is never taken silently.

  Before any report, the EZSP session asks the records whether to bring
  the NCP's stored network up at all (`EzspOptions::network_gate`,
  `NcpNvRecords::may_bring_up`, in every image): with the NCP's EUI-64 and
  the network it stores, read without `networkInit`
  (`getValue(TOKEN_STACK_NODE_DATA)`). Only the records' own network comes
  up (their EZSP tag naming this NCP as coordinator and the stored EPID,
  or naming no NCP but the stored EPID, PAN ID and channel); an NCP that
  stores none comes up as before (`NOT_JOINED`). Anything else is held:
  no `networkInit`, `network/info` `held` and `hub/system`
  `ncp.network_held` say what the radio stores (channel, child count; no
  keys), and the operator's `network/adopt` (`confirm` `"ADOPT"`: the
  network becomes the records', as a form's), `network/reset` or
  `network/restore` decides. A fresh hub never adopts a radio's network
  by itself. `docs/ezsp-backend.md` "Stored networks" has the table.

  | The NCP reports | Records | Device traffic |
  |---|---|---|
  | `Observed` matching the tag (EPID, and the key ID when both are known), or no tag yet | `owned`; the tag written, or its informative fields rewritten (a key ID kept while the key is not exportable) | allowed |
  | `Observed` of another network | `foreign` (nothing written) | refused |
  | `NoNetwork`, `Unknown`, session down | unchanged | refused until the next match |

  `CoordTransport` refuses the engine's and the app's requests until the
  NCP's network of the session matches (`LinkDown`, "not verified"); the
  hub endpoint's group replay, the NCP device import and the state refresh
  wait for it too. For at most 3 s after the app starts or a session ends,
  while the next session's report may still verify the records
  (`Records::deciding`), the engine's requests wait in the backend instead
  of being refused (`EzspOptions::traffic_hold`; ZRHP's pump likewise
  queues requests until its session is up); they go out only once the
  flag opens for that session, and end `Refused(LinkDown)` when it does
  not. The flag is shared with the backend
  (`NcpNvRecords::traffic`, `EzspOptions::traffic`) and carries the
  session: `(epoch << 1) | open`. The EZSP worker stores `epoch << 1` when
  a session starts (before its ownership report) and 0 when it ends, and
  ends the requests queued while it is not open for its session
  `Refused(LinkDown)` instead of sending them in the next session, which
  may run another network. The records open it with a compare-and-swap for
  the epoch whose report matched, and an `Ownership` event counts only
  while the backend's status still shows it (`Records::reported`: `Ready`,
  the same ownership; adopt and clear use the current status), so a late
  report of an earlier session, handled after an NCP restart, opens
  nothing. `network/info.ownership` shows the
  hub's decision for `NcpNv` backends (`owned`, `mismatch`) instead of the
  backend's `observed`. On ZRHP (`HostStore`) an NCP that is not the
  store's, or runs another network (`Ownership::Mismatch`: a swapped NCP,
  a remote radio with its own network, `docs/remote-radio.md`), makes the
  records `unverified` (read-only) for as long as it runs:
  `Records::verified` is false (no device traffic, no import of its
  devices), and the host core does not store what it reports of its
  network (joins, leaves, address changes, frame counter checkpoints, its
  channel or table epoch), until a restore, a network reset or the store's
  NCP ends the mismatch; `network/registry/adopt` and `clear` are refused
  meanwhile (`Records::adopt_refused`): the store does not hold that
  network's keys and frame counters. `network/reset`, `network/restore` and the new
  `network/form` tell the records that the operator replaces the network:
  reports meanwhile decide nothing, and the new network becomes the
  records' (the tag is rewritten, as ZRHP's adapter does). Before
  `form`, `NcpNv` records pick the extended PAN ID (unless the request
  names one) and tag it (key ID unknown), so a form that times out with
  the network coming up later, or a reboot in between, leaves the records
  the new network's (as PR I's ZRHP fix does for ZRHP). `network/form`
  forms only where the backend reports `no_network` and takes no
  `confirm`, so it refuses (`registry_read_only`) unless the records may
  be formed over (`Records::may_form`): `untagged` or `owned` on ZRHP; on
  `NcpNv` no tag (and no records of unknown origin), or this backend's
  tag naming no formed network. Foreign or unverified records (a blank
  EmberZNet NCP over a ZRHP image's records is exactly that migration),
  or those of a network the NCP lost (mid-run or across a restart), need
  adopt/clear with `confirm`, or `network/reset` with "RESET". Records
  the hub makes before its first network (rules, groups) and the tag of a
  form that failed thus stay the hub's own across restarts. A
  restore on an `NcpNv` backend (EZSP) is checked by the backend first
  (`restore_check`), then the NCP's stored network is left and the records
  are tagged with the backup's extended PAN ID before the backend restores
  it; it needs `force` over a stored network and over records of another
  network (`Records::may_restore`). A `DeviceLeft` with `rejoin: Some(false)`
  (the device's own Leave: ZRHP, ZNP) removes the device, what the user
  typed about it kept until it joins again (`hub_app::registry`,
  [device-support.md, 4.6](device-support.md#46-availability)); with
  `None` (EZSP, a parent's report) it keeps the device: the engine marks it
  unavailable with `unavailable_reason: "left"` (`device_updated`, its
  entities' states) until its next frame or rejoin.
- **Tests.** `hub-app` `tests_backends` runs one suite on both simulated
  NCPs: join → interview → command → report, groups, permit join,
  `network/form` then `network/reset`, and on EZSP the `NcpNv` decision
  across restarts on one store (owned, unverified → owned, foreign until
  clear or adopt, another backend's records, untagged records), the
  `network/form` guard (another backend's or unknown records, a network
  the NCP lost), the first setup across restarts (a rule before the first
  network, a failed form) and queued requests across an NCP reset;
  `NcpNvRecords` unit tests cover late reports of an earlier session.
  `hubctl --backend ezsp
  --sim` runs the app on the EZSP simulator; the hubctl automations end
  to end and the Home Assistant end to end (`HUBCTL_BACKEND=ezsp`) run on
  it too. The ZRHP goldens of PR A are unchanged.
- **CI.** `cargo test -p hub-app --no-default-features --features zrhp`,
  `cargo build -p hub-app --no-default-features`, `cargo tree -e normal`
  of hub-app (no backend, with the OTA store), hub-mqtt and hub-ota
  without hub-ncp or zigbee-zrhp; the `hub-app-ezsp` job (both backends,
  the EZSP-only app and its tree, the hubctl end to end).
- **Size** (tbr-hub 4 MB octal, `--locked`, equal-length worktree paths,
  against `main` 9efb313): app image +4,608 B (2,787,552 → 2,792,160 B;
  `.flash.text` +4,180 B, `.flash.rodata` +416 B, `.dram0.data` +16 B;
  IRAM and bss unchanged): the boundary +2,848 B, the engine's handling of
  device leaves +464 B, the review fixes (the `network/form` guard,
  `Records::forming`) +480 B, then reports per session (the current
  status for events, adopt and clear) and `Records::may_form` +816 B (the
  comparison itself lives in `NcpNvRecords::reported`, not linked into
  ZRHP images). 857 B is a second copy of a BTreeMap
  rebalancing instance (`bulk_steal_left`/`_right`) that hub-store's
  `HostState::apply` now calls instead of the copy it shared with
  hub-devices (LTO's choice; no hub-store code changed). The rest is the
  boundary itself: the records behind `dyn Records`, the coordinator
  started through a boxed closure, the status of admin jobs, the `NcpNv`
  hooks (the decision itself is not linked into ZRHP images) and
  `network/form`. LTO moves code between functions here by ±0.7 KB
  (dropping `network/form` made the image larger), so the parts have no
  exact cost.

## 7. Migration plan (small PRs, in order)

Merge order: **#54 → #56 → #55**, then this plan.
- #54 and #56 change firmware `net::start` closures and must be reconciled
  with each other. #56 also touches hub-core and hub-web.
- #55 changes traffic and `hub-app/app.rs`, so the baselines are recorded
  after it.

| PR | Change | Acceptance |
|---|---|---|
| **A** Baselines (test-only) | `SimState.trace`; scripted sim scenario (resume, endpoint, permit join, join, interview, group add/remove, GP commissioning and remote pairing, remove, topology, backup, reset/form, restore); golden journal bytes; catalog area bytes; API JSON goldens | green on `main` + #55 |
| **B** hub-store | `git mv hub-ncp/src/store`; own crc32c, one-shot and streaming (RFC 3720 vectors, cross-checked against zigbee-zrhp in dev-tests); `hub_ncp::store` re-export; catalog CRC switched | journal and catalog goldens byte-identical; no zigbee-zrhp in `cargo tree -p hub-store` |
| **C** hub-coord | types and traits; ApsRequest/GP types moved with re-exports | all dependents compile unchanged |
| **F** Ticketed engine transport | hub-devices: `RequestId` returns, `on_outcome`, `CoordError`; GP waits keyed by RequestId then TSN; group/configure/permit results deferred through the existing deferred-result path (`api/mod.rs:1115-1124`, same JSON); `MockTransport` manual and auto completion; `NcpTransport` still blocking inside | hub-devices and hub-mqtt tests (adapted only where they asserted synchronous effects, listed); a test where the event precedes `Accepted`; wire golden identical |
| **D** KvStore | registry, laststate, automations, catalog config, admin clock/backup-last, #55 `ota.rs` | golden journal identical; recorded KV call sequence identical |
| **E** `ZrhpAdmin` | admin, topology and ocb use `NetworkAdmin`; record codec moved | OCB and restore bytes identical; diagnostics/topology JSON identical; `Status`→API table test |
| **G** ZRHP Coordinator | pump, `CoordTransport`, `RadioControl`, endpoint config | wire golden identical; **sim `stall` of GP_SINK_CONFIG: the app still answers API requests** (today it blocks for 10 s); counter-table test |
| **H** Features | hub-app `zrhp`, `start_backend`; hub-core gate; hub-ota → hub-store; OTA `max_asdu` from caps; firmware, hubctl, hub-mqtt wiring | `--no-default-features` builds; cargo-tree check; 4 MB size gate (H1 done, §6; H2 done: the Dongle-M firmware on EZSP) |
| **I** Tagging | `hub/owner`, migration, KV guard, adopt/clear | untagged golden journal → only `hub/owner` added; foreign start + shutdown leaves KV bytes identical; identity matrix (PAN change, key rotation, key unknown) |
| **J** Surfacing | caps in `hub/info` and `network/info.capabilities` (additive); additive delivery outcome in command results; testkit conformance (Mock + ZRHP sim); docs | goldens updated only additively |

C and B can land in parallel with #55. F conflicts with #55's `hub.rs` and
`api/mod.rs` changes, so it goes after #55. D precedes E because both edit
`admin.rs` `with_store` calls.

## 8. Risks and decisions needed

1. **Error taxonomy extension:** adopt `Backend{code, kind}` with a `kind`
   hint so the existing API codes (`invalid_value`, `unauthorized`,
   `not_found`, `failed`) survive?
2. **Command cap:** use 2048 queued requests, or pace `refresh_unknown` in
   the engine (a behaviour change)?
3. **Barriers:** keep strict barriers (today's order, more latency) for all
   backends, or relax them later per request type?
4. **Delivery failures:** keep them at the 1 s tick, or switch to immediate
   handling later (changes retry timing)?
5. **Identity rule:** EPID plus key_id when both are known. Accept EPID-only
   when the key is not exportable (ZRHP without KEY_EXPORT, some EZSP
   builds)?
6. **Foreign registry:** confirm the API names (`network/registry/adopt`,
   `network/registry/clear`) and that `auto/` is network-scoped.
7. **Backend KV keys:** keep `cfg/tx_power` in place (moving it is a
   persistence change)?
8. **ZRHP host records in EZSP/ZNP images:** hub-store keeps the ZRHP
   host-record codec in those images (a few KB, enables foreign detection),
   or gate it behind a feature?
9. **RAM:** approve the internal-RAM budget for the pump stack and the
   preallocated event slots; measure the high-water mark on hardware.
10. **EZSP/ZNP facts:** the EZSP commands and layouts of §5 are pinned
    for EZSP 13–18 from the SDK headers (8–12 added later); on a real NCP
    the Dongle Max ran the core paths (§5), while callback timing under
    load and key export under Secure Vault are still open. The ZNP column
    is implemented and ran on a CC2652P stick (`docs/znp-backend.md`).
