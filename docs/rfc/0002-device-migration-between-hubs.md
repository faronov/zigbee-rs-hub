**English** | [Русский](0002-device-migration-between-hubs.ru.md)

# RFC 0002: Moving devices between hubs

> **Status: Draft / non-normative.** This RFC describes a direction. It is
> not an approved implementation and it does not change the hub API, the
> Home Assistant integration or ZRHP. Each change it names lands in its own
> reviewed pull request, which carries the normative text, the API schema
> and the tests. Phase 1 (§5) is the part proposed to be built first;
> everything in §6 is deferred until phase 1 has hardware evidence.

| | |
|---|---|
| Status | **Draft / non-normative** (opened 2026-12-10, restructured 2026-12-16) |
| Scope | `faronov/zigbee-rs-hub` (primary), `faronov/zigbee-rs` (ZRHP, NCP), `faronov/ha-zigbee-rs-hub` (Home Assistant identity) |
| Baselines | hub `8adad6a87f569480464593a91981eb5a9d68d94f` (main, after #242); zigbee-rs `45122c431d4b2bdd82bd946764efe1ef7f9bae88` (master, after #91); ha-zigbee-rs-hub `076e5150c97ebfd5cb2d9197b489d7664b405f57` (main, after #21). Citations stay at these baselines. |
| Appendix | [A: API and transfer document sketch](0002/api.md) |
| Companion | ZRHP proposal 0001, device migration between hubs (NCP side): see [§8](#8-related-documents) |
| Labels | **[I]** implemented (with a citation), **[P]** proposed here, **[U]** unverified assumption or estimate |

**Citations.** A bare `path:line` points to zigbee-rs-hub at the baseline;
`zigbee-rs:` and `ha:` prefixes point to zigbee-rs and ha-zigbee-rs-hub.
`ZRHP §x` is `zigbee-rs:docs/book/src/advanced/host-protocol.md`.
Specifications (CSA document numbers, sections read from those editions, no
text copied beyond short phrases): **[R22]** Zigbee PRO 05-3474-22,
**[R23]** 06-3474-23 (R23.2), **[BDB3.0.1]** 16-02828-012, **[BDB3.1]**
22-65816-030, **[ZCL8]** 07-5123-08, **[ZD1.1]** Zigbee Direct 20-27688-041.

---

## 1. Problem

"Move this device to another hub" is not a Zigbee operation. A device
belongs to one network: it holds that network's key, a link key shared with
its Trust Center and the Trust Center's IEEE address. No command in [R22],
[R23] or the BDB tells a device to leave one network and join a given other
one. A device can only be made to **leave** (it then resets to factory-new,
[BDB3.0.1] §9.3–9.4) and then **join** the other network like any new
device, by its own network steering ([BDB3.0.1] §8.2). Whether a device
starts steering after a leave is product behaviour; most battery devices
need a button press [U].

Today a user who wants a device on another zigbee-rs-hub removes it from
hub A and pairs it on hub B. Three things go wrong:

1. **Home Assistant identity is lost.** On A's `device_removed` the
   integration deletes the device and entity registry entries
   (`ha:custom_components/zigbee_rs_hub/hub.py:385-386,581-598,614-624`)
   [I]. B then creates new entries with new registry IDs: entity
   customisations, areas and the device IDs that device triggers and
   actions in automations reference are gone, although the entity
   `unique_id`s themselves (`zb:<ieee>:<ep>:<key>`,
   `docs/device-support.md:528-575`) are hub-independent [I].
2. **B's window is open to everyone.** An ordinary permit-join admits any
   device in range under the well-known key, not just the one being moved.
3. **Nothing is reversible.** Once the device has left A, A has forgotten
   it; if it does not arrive on B (it joined a neighbour's open network, or
   never steered), the user starts from scratch.

Whole-network moves to new hardware already work through backup/restore
and the Z2M/ZHA import (`docs/migration.md`) [I] and are not this RFC's
problem.

## 2. Goals and non-goals

**Goals (phase 1).**

- G1. Move one device, or a small set, from hub A to hub B when both are
  configured in the same Home Assistant instance, by an orchestrated leave
  and a **targeted admission** on B: only the listed IEEE addresses, only
  for a bounded time.
- G2. Targeted admission is **capability-negotiated** and fails closed: a
  hub offers it only when its backend can restrict the window, and never
  falls back to an ordinary window.
- G3. **Identity preservation**: the device keeps its IEEE-based IDs, the
  hub carries the device's user-facing record, and Home Assistant
  re-parents the existing registry entries instead of deleting and
  recreating them.
- G4. **Rollback gates**: every step before the leave can be undone with
  nothing on air; the leave is allowed only when a return path is armed;
  a device that does not arrive can be returned to A.
- G5. **No secrets of A leave A**: no network key, Trust Center link key or
  frame counter in a move. Phase 1 transfers no secrets at all.

**Non-goals.**

- A "handoff" command, a leave hint or any other non-conformant trick
  (§6.10).
- Merging two networks' keys or identities; merging networks at all is
  deferred (§6.8).
- Carrying the whole hub state of a device: groups, bindings, hub
  automations, OTA state (§6.1).
- Hub-to-hub credentials, discovery, or moves orchestrated from a hub's web
  UI (§6.2).
- Moving Green Power devices (§6.4); Touchlink (§6.6); the ZCL
  Commissioning cluster (§6.7).
- Preserving identity across two Home Assistant instances (impossible: the
  registries are separate).
- Guaranteeing that a device rejoins on its own.

## 3. Current state

### 3.1 Spec constraints

- A device answering `Mgmt_Leave_req` ([R22] §2.4.3.3.5) or a NWK Leave
  ([R22] §3.4.4) without rejoin clears all Zigbee persistent data except its
  outgoing NWK frame counter and resets to factory-new ([BDB3.0.1] §9.3,
  §9.4). The Leave options carry only Rejoin, Request and Remove-children;
  the other bits are reserved ([R22] §3.4.4.3.1).
- A factory-new node picks among "suitable" open networks by an
  application-specific rule ([BDB3.0.1] §8.2 step 5); if association fails
  (step 8) or no network key arrives (step 10) it tries the next one.
- A Trust Center may admit only listed devices ([R22] §4.7.3 Table 4-33
  `useWhiteList`, entries in `apsDeviceKeyPairSet`); with
  `bdbJoinUsesInstallCodeKey` TRUE a joiner without an entry is refused and
  one with an entry gets the network key under that entry's key
  ([BDB3.0.1] §10.3.2 steps 3–6, 12). Refusing by not sending a
  Transport-Key is conformant ([R22] §4.7.3.4). [BDB3.1] §5.6.3
  `IEEELIST_JOIN` is the related MAC-level list (list-wide expiry).

So the only conformant path is: **A makes the device leave (or the user
resets it), B admits it.**

### 3.2 Hub and backends [I]

- `devices/remove` sends `Mgmt_Leave_req` (rejoin false, children kept),
  waits for the answer (15 s mains, up to 24 h sleepy) and purges the record
  (`docs/device-support.md:2930`; `crates/hub-devices/src/hub/remove.rs:1-30,74-123`;
  `crates/hub-devices/src/zdo.rs:232-233`). Removal state is runtime-only
  (`docs/device-support.md:547`). A removed device heard again is asked to
  leave again (`removed_device_back`, `:2959-2963`).
- `network/permit_join {duration_s, target, include_gp, install_code_only}`
  (`docs/device-support.md:2925`); install codes through `NetworkAdmin`
  (`crates/hub-coord/src/admin.rs:680-706`), at most 8 pending
  (`crates/hub-coord/src/install_code.rs:17`), dropped after the join
  (`docs/install-codes.md:58-66`).
- **ZRHP**: capability 27 `INSTALL_KEYS`, `SEC_SET_INSTALL_KEY` (0x040B,
  up to 8 RAM-only `{ieee, key, ttl}` entries), `NWK_PERMIT_JOIN` flags
  bit1 "install codes only" (ZRHP §6.6, §7.5). §7.5 promises that no
  device gets the network key under the well-known key in such a window,
  so an entry holding the well-known key **must not** be used to emulate an
  allow-list. Firmware without capability 27 ignores bit1 (ZRHP §7.2).
- **EZSP**: per-EUI64 transient keys and the Trust Center policy
  `JOINS_USE_INSTALL_CODE_KEY`
  (`crates/hub-ezsp/src/coord/worker/requests.rs:459-600`; timeout 300 s,
  `crates/hub-ezsp/src/coord/mod.rs:172`). **ZNP**:
  `APP_CNF_BDB_ADD_INSTALLCODE` format 2 and
  `BDB_SET_JOINUSESINSTALLCODEKEY`
  (`crates/hub-znp/src/coord/convert.rs:176-177`). Using either with the
  well-known key as a per-device allow entry is untested [U].
- `network/active_scan` reports each heard network's `permit_join` bit
  (`docs/device-support.md:3194`).
- The persisted `DeviceSnapshot` (`crates/hub-devices/src/persist.rs:116-188`)
  holds the fingerprint, descriptors, endpoints, cached attributes,
  `user_name`, `disabled`, `pinned`, `options`, entity overrides
  (`EntitySnap`, `:67-78`) and reporting overrides (`ReportSnap`,
  `:80-95`). Groups, bindings, hub automations and OTA state live elsewhere
  (`crates/hub-devices/src/hub/zgroups.rs:85-150`;
  `docs/device-support.md:3435-3460`; `docs/ota.md:136-160`).
- `hub/info` has `name`, `api_version` and, once the NCP is up,
  `coordinator_ieee` (`docs/device-support.md:2923`); there is no
  persistent hub ID independent of the radio. The API contract is
  [`api/schema/zrh-api-1.schema.json`](../../api/schema/zrh-api-1.schema.json),
  additive within a major ([docs/api.md](../api.md)).

### 3.3 Home Assistant [I]

- Entities use the hub's `uid` as `unique_id` and `(DOMAIN, record["device"])`
  as the device identifier (`ha:custom_components/zigbee_rs_hub/entity.py:66-72`);
  devices are created per config entry with `via_device` the hub
  (`ha:custom_components/zigbee_rs_hub/hub.py:556-578`). Several hubs may
  be configured at once (`ha:custom_components/zigbee_rs_hub/__init__.py:154-160`);
  the config entry `unique_id` is the coordinator IEEE
  (`ha:custom_components/zigbee_rs_hub/config_flow.py:140-151`).
- `device_removed`, or a device missing from a reconnect snapshot
  (`ha:custom_components/zigbee_rs_hub/hub.py:601-611`), deletes the
  registry entries (§1).

## 4. Approach

A move is an **orchestrated leave and targeted rejoin**, driven by a client
that holds both hubs' API tokens (the Home Assistant integration, or
`hubctl`):

```
Orchestrator          Hub A (source)                 Hub B (target)                Device
 | plan, export ------>| read-only; device "migrating" |                               |
 | prepare, admit -------------------------------------->| stage record; allow entry;   |
 |                     |                               | read back; window (listed only)|
 |  ---- gate G2 ----  | lock A's permit join          |                               |
 | release ----------->| Mgmt_Leave_req (no rejoin) ------------------------------------->|
 |                     |                               |<---------- association --------|
 |                     |                               | TC admits listed IEEE,        |
 |                     |                               | Transport-Key, key exchange   |
 |                     |                               | check; restore; configure     |
 |<----------------------------------------------- progress "done" ---------------------|
 | finish ------------>| tombstone; device_removed {reason: moved, to: B}               |
 | HA: re-parent the registry entries from A's config entry to B's                       |
```

Two ways to trigger the leave are in phase 1:

- **M1, remote leave**: A sends the leave; for mains routers that steer
  after a leave.
- **M2, user reset**: A sends nothing; the user resets the device by its
  own procedure; the device leaves A by itself ([BDB3.0.1] §9.5) and joins
  B. The most reliable path for every class, and the only realistic one for
  sleepy devices.

Expected outcome per class, all **[U]** until the phase 1 gates measure it:

| Device class | Method | Expected |
|---|---|---|
| Mains router that steers after a leave | M1 | automatic |
| Mains router that does not steer | M1, then an M2 prompt | user action |
| Sleepy end device | M2 | user action |
| Install-code-only device | M1/M2, the user enters the code on B | as its class |
| Legacy pre-R21 or R23 device | M1/M2 (legacy join path; zigbee-rs has no DLK) | as its class |
| Green Power device | not in phase 1 (§6.4) | — |

## 5. Phase 1

### 5.1 Scope

- Orchestrators: the Home Assistant integration (primary) and `hubctl`,
  each already holding both hubs' API tokens. No hub-to-hub connection.
- One move job per hub pair at a time; devices in flight per job at most
  B's `max_inflight` (§5.2).
- Methods M1 and M2 only. Moved data: the device's core record (§5.3).
  No secrets.
- A plan step lists, per device, what phase 1 does **not** carry (groups,
  bindings, hub automations, OTA state, scenes) so the user decides before
  anything happens. For a router it lists its children (DIAG children and
  the passive map, `docs/network-map.md:13-32`): they stay on A
  (`Mgmt_Leave_req` keeps children, `crates/hub-devices/src/zdo.rs:232`)
  and must re-parent there by their own rejoin ([BDB3.1] §10.1), which for
  a sleepy child may need a user action [U].

### 5.2 Capability-negotiated admission

**What the hub advertises [P].** `hub/info.migration`:
`{version: 1, allow_list, entry_kinds, max_inflight, epoch}`.

| `allow_list` | Backend and condition | `entry_kinds` | `max_inflight` |
|---|---|---|---|
| `native` | ZRHP NCP announcing capability 28 `JOIN_ALLOW_LIST` (companion Z1) | `install_code`, `well_known` | capacity 23 (16 full, 8 compact images) |
| `install_code_only` | ZRHP NCP with capability 27, without 28 | `install_code` | capacity 22 |
| `emulated` | EZSP or ZNP with per-device install/transient keys and the codes-only policy, **off by default** until gate MV3 has passed for that backend | `install_code`, `well_known` | 8 |
| `none` | anything else (ZRHP without 27, unknown firmware) | — | 0 |

`epoch` changes whenever the backend's answer may have changed: every NCP
restart (`EVT_NCP_READY` on ZRHP), NCP firmware update, backend switch.
`auth_ok.features` gains `migration` when `version` ≥ 1.

**How the orchestrator negotiates [P].** For each device the plan
derives the entry kind it needs: `install_code` when the user supplies the
device's install code on B, otherwise `well_known`. The device is
**eligible** only if that kind is in B's `entry_kinds`. Its **return path**
(§5.4, G2) is armed only if the same kind is in A's `entry_kinds`; without
it the user must accept, per device, that a return would be an ordinary
pairing on A.

**Fail-closed rules [P].**

1. A hub never opens an ordinary (unrestricted) window for a move, and
   never maps a `well_known` entry onto an install-codes-only primitive
   (ZRHP §7.5).
2. The ZRHP backend never sets `NWK_PERMIT_JOIN` bit2 (or bit3) unless the
   NCP announced capability 28: firmware with 27 would treat the encoding
   as install-codes-only (closed), firmware without 27 would open an
   **unrestricted** window (companion §3.5).
3. After arming, B **reads the entries back** (ZRHP `SEC_GET_ADMISSIONS`;
   on `emulated` backends the hub's own record, flagged [U]) and compares
   IEEE, kind, remaining lifetime and its `tag` before gate G1 passes.
4. If `epoch` changes during a job, B re-negotiates: entries are replayed
   only if the new answer still covers every armed kind; otherwise the job
   pauses before G2, or, after it, keeps waiting with no window open.
5. Entries are RAM-only on the NCP with a TTL (ZRHP §7.5), so a hub that
   dies leaves nothing open; B replays them after a restart (as install
   codes, ZRHP §12.4).

**The window [P].** On all routers (the device may be anywhere in B's
mesh), refreshed in ≤ 254 s steps, closed by the hub once every listed
device has been admitted **and checked** (§5.5). NCP-side auto-close
(companion Z3) is deferred. Before the window opens B runs
`network/active_scan`; another open network on air stops the job before G2
unless the user continues (default wait up to 3 min). If B is on a channel
outside the BDB primary set (11, 15, 20, 25, [BDB3.0.1] §8.2 step 13), the
plan warns.

**On A [P].** A's joining must be closed: A refuses to start a job while
it is open, and from G2 until the job ends `network/permit_join` on A
answers `busy`. This replaces the deny entries of companion Z2 for phase 1:
a reset device holds no key and can only come back by association, which a
closed A refuses. A device that still sends with A's key is handled as
today (`removed_device_back`).

### 5.3 Identity preservation

**Device identity [I + P].** The IEEE does not change, so `zb:<ieee>` and
every entity `uid` are the same on B, provided B resolves the same
definition. The plan compares B's resolution with A's and reports any
`uid_changes`; a device pinned to a user definition B lacks is ineligible
until the user uploads it on B (moving the zdef is deferred, §6.1).

**Hub identity [P].** `hub/info.hub_id`: 128 random bits, created on first
start, persisted, kept across NCP and network changes, new after a factory
reset of the hub. It names hubs in jobs, tombstones and events. (A
key-derived ID, needed for sealing, is deferred, §6.2; a later identity key
is bound to the existing `hub_id`.)

**What travels [P].** The transfer document `zigbee-rs-hub/device-transfer`
v1 ([Appendix A](0002/api.md)) holds, per device: IEEE, fingerprint,
node descriptor, endpoints, cached attributes, `user_name`, `disabled`,
`pinned` (a catalog definition reference), `options`, entity overrides and
reporting overrides. `nwk` comes from the join; configure always runs on B
(B is a new coordinator IEEE, as for imports, `docs/migration.md:100-111`).
Unknown fields are kept and ignored, so deferred fields can be added within
v1.

**Events [P].** `device_removed` gains `reason` (`removed`, `left`,
`moved`) and, for `moved`, `to: {hub_id, name}`. `device_added` gains
`migrated_from: {hub_id, job}`. Both are additive (API minor bump).

**Home Assistant re-parenting [P].**

1. On `device_removed {reason: "moved"}` the integration removes the entity
   objects but keeps the registry entries, and records a pending move
   `(device id → target hub_id, deadline)`.
2. On `device_added` from config entry B for a device whose registry entry
   belongs to config entry A, with a matching pending move or
   `migrated_from`: device registry `async_update_device(device_id,
   add_config_entry_id=B, remove_config_entry_id=A, via_device_id=<hub B>)`,
   entity registry `async_update_entity(entity_id, config_entry_id=B)` for
   each entry, then B's entity objects, which find their entries by
   `unique_id`. Entity IDs, names, areas, labels, disabled/hidden flags,
   the device ID and the recorder history stay.
3. Without a match (both hubs claim the device): no duplicates; a repair
   issue "device claimed by two hubs".
4. Either event order is accepted; B's entities wait until A reports the
   device moved, at most the job TTL.
5. A pending move that never completes falls back to today's deletion
   after 24 h (configurable).

Whether these registry calls are available at the integration's minimum
Home Assistant version (2025.1, `ha:README.md:481-489`) is **[U]** and is
checked in the integration PR.

### 5.4 Rollback gates

The orchestrator advances a device through five gates. Each gate has a
check, and a defined rollback if the check fails. B persists the job
journal, A persists its marks and tombstones; every step is idempotent
under the same job ID, and restarts of A, B or the orchestrator resume at
the last passed gate.

| Gate | Passes when | On failure | State after rollback |
|---|---|---|---|
| **G0 preflight** (read-only) | Both hubs advertise `migration` v1; the device is eligible (§5.2) and its return path is armed or waived by the user; A's joining closed; B has no unrestricted window; no network job, OTA job or removal involving the device; B's definition resolves with no unaccepted `uid_changes`; B has store space | job refused with a reason per device | nothing changed |
| **G1 staged and armed** | A exported and marked the device `migrating`; B staged the record and armed the entry, **and the read-back matches**; neighbour scan clean or user-confirmed | `migration/abort`: B drops staging and entries, A clears marks | nothing on air happened |
| **G2 release** (point of no return) | G1 still holds (B's `epoch` unchanged or re-negotiated); A locks its permit join; A sends the leave (M1) or waits for the user (M2) | leave refused or unanswered: device `stayed`, abort as G1 | device still on A |
| **G3 admitted and checked** | B's Trust Center admitted the listed IEEE (authorized), and the host check passed: node descriptor, manufacturer and model match the transfer document, and no refusal of the same IEEE as "entry already used" (companion `deny_reason` 7) | not arrived by the deadline (120 s auto, then a prompt, grace 10 min, max 60): **return to A** (A arms targeted admission from its tombstone) or keep waiting (B keeps the staged record for late adoption). Mismatch or `deny_reason` 7: the device halts, B closes the window, the hub raises a security alert (§5.5) | device on A again, or staged on B, or flagged |
| **G4 finished** | B restored the record and ran configure (warnings allowed: `moved_with_warnings`); A turned the record into a tombstone (7 days) and emitted `device_removed {reason: moved}`; Home Assistant re-parented | a restore failure is a warning, not a rollback (the device is on B) | reversing is a new move B → A |

Per-device states: `planned → exported → staged → admitting → released →
left → joined → authorized → restoring → done`, terminal `moved`,
`moved_with_warnings`, `stayed`, `returned`, `lost`, `cancelled`.

Locks while a device is in a job: on A no `devices/remove`, OTA,
reconfigure or binding edits; on both hubs network jobs (`network/import`,
`restore`, `reset`, channel change) and NCP firmware updates answer `busy`
(the job lanes, `docs/device-support.md:3125`).

Timeouts (defaults [P]): router leave answer 15 s; join on B 120 s, then
the user prompt; grace 10 min (max 60); job TTL 24 h; tombstone and late
adoption 7 days (open question 2).

### 5.5 Security in phase 1

- **No secrets move.** A's network key, TCLKs and frame counters stay on A.
  B's network key reaches the device only from B's Trust Center over the
  air. A full API token is never passed between hubs; the orchestrator
  already holds both and is trusted by construction.
- **Well-known-key entries.** A `well_known` entry exposes B's network key
  to a passive sniffer during that one join, as any ordinary join does
  today, but only for the listed IEEE and a bounded window.
  `install_code` entries avoid it.
- **Spoofing.** The IEEE is visible on air. An attacker that associates
  first under a `well_known` entry is admitted and holds B's network key;
  the real device is then refused with `deny_reason` 7. Removing the
  impostor does not undo that ([R22] §4.7.3.5; ZRHP §7.5); only a
  network-key rotation does, and only when no member still uses the global
  link key (companion §4.5). The G3 check is a heuristic (an attacker
  controls the descriptors it answers). Phase 1 therefore **halts** the
  device, closes the window and raises an alert that names the exposure and
  recommends re-pairing with an install code and a key rotation; the
  automatic response (re-arm, remove, Z6, unicast rotation) is deferred
  (§6.5). Under an `install_code` entry an impostor cannot decrypt its
  Transport-Key and is removed at the delivery deadline (ZRHP §7.5).
- **LAN.** The hub API is plain WebSocket on the LAN today
  (`ha:custom_components/zigbee_rs_hub/api.py:115`); phase 1 adds no
  secret to it. Logs never carry keys or codes.

### 5.6 Phase 1 pull requests and evidence

| # | Repo | Change | Depends | Proof |
|---|---|---|---|---|
| 1 | hub | `hub/info.hub_id`, `hub/info.migration` (capability block, `epoch`), `device_removed.reason`; API schema and `docs/api.md` | — | unit tests, schema check |
| 2 | HA | keep registry entries on `reason: moved`; re-parent on `device_added`; double-claim repair; grace | 1 | HA harness with two config entries, both event orders |
| 3 | zigbee-rs | companion phase 1: Z1 in the ZRHP spec, codec, vectors, NCP | — | vectors; NCP over mock MAC |
| 4 | hub | targeted admission per backend with the §5.2 negotiation and fail-closed rules, read-back, host-side close; `emulated` off by default | 1, 3 | simulated ZRHP NCP (with and without capabilities 27 and 28), EZSP/ZNP mocks |
| 5 | hub | transfer document v1 (core record), `migration/plan`, `migration/export` (read-only) | 1 | golden documents |
| 6 | hub | target side: `migration/prepare`, `admit`, `cancel`, `status`; job journal; join adoption; restore; late adoption | 4, 5 | scenario tests, restarts at every gate |
| 7 | hub | source side: `migration/release`, `finish`, `abort`, `return`; tombstones; permit-join lock; persisted release marks | 5 | scenario tests |
| 8 | HA | orchestrator: options flow, `move_devices` service, prompts, gates G0–G4 | 2, 6, 7 | HA harness with simulated hubs |

Hardware gates (setup: two hubs on ZRHP NCPs, one hub on an EZSP NCP, a
zigbee-rs router image that accepts an install code and an overridden IEEE,
a zigbee-rs sleepy end device, at least one commercial router and one
commercial sleepy device, an 802.15.4 sniffer; published evidence carries
no network or device identifiers):

| Gate | Shows |
|---|---|
| MV1 | Router, M1, ZRHP → ZRHP: admitted through B's mesh; an unlisted device reset in the same window gets no Transport-Key (sniffer); Home Assistant entity IDs and device ID unchanged |
| MV2 | Sleepy end device, M2: user reset, B admits, reporting restored |
| MV3 | EZSP → ZRHP and back: the `emulated` allow-list admits only the listed IEEE; decides whether `emulated` may be enabled for that backend |
| MV4 | Install code entered on B: Transport-Key under the install-code key only |
| MV5 | Capability negotiation: an NCP with capability 27 only reports `install_code_only` and a `well_known` device is ineligible; an NCP without 27 reports `none`; an NCP restart during a job re-negotiates |
| MV6 | Forced limbo (B powered off after the leave): the device returns to A through A's targeted admission and its tombstone |
| MV7 | Impostor with the listed IEEE: `well_known` entry → alert and halt; `install_code` entry → impostor removed, real device admitted |

## 6. Deferred mechanisms

Each item below was evaluated in the first draft of this RFC (its full text
is in the history of this file,
[#251](https://github.com/faronov/zigbee-rs-hub/pull/251)). It is deferred, not approved, and
is revisited only after phase 1's gates pass.

### 6.1 Broader metadata

Groups (keeping IDs, remapping on conflict, names), device-to-device
bindings (re-created when both ends move; bindings across networks are
lost and listed), hub automations (moved when every referenced uid moves,
otherwise disabled on A and reported), OTA policy, user definitions (zdef
sources uploaded on B) and scene names (scene contents were cleared by the
reset, [BDB3.0.1] §9.4). Needs: phase 1's transfer document and restore
order.

### 6.2 Hub-to-hub credentials, discovery and the hub UI flow

A per-hub Ed25519 identity key, scoped one-time **transfer grants**
(challenge-response, bound to the listed devices, ≤ 60 min), a grant by
A's link button, a DNS-SD service `_zigbee-rs-hub._tcp` with a random ID in
TXT, and B's web UI acting as a client of A. Needs: a threat model for the
plain-WebSocket LAN and a reason beyond Home Assistant to have them.

### 6.3 Sealed device secrets

A keeps the derived key of a device that joined with an install code
(encrypted at rest) and exports it sealed to B: B's ephemeral X25519 key
signed by B's identity key, HKDF-SHA256 bound to the job and both hub IDs,
AES-128-GCM. Exporting A's TCLK is **rejected** (the device discards it at
the leave and it is bound to A's Trust Center). Needs: §6.2.

### 6.4 Green Power devices

On the same channel, B writes A's sink record (`GP_SINK_TABLE_PUT`, ZRHP
§7.11) and A removes its entry; only GPD keys not derived from A's network
key may move. Otherwise the GPD is re-commissioned on B. Needs: §6.3; EZSP
and ZNP sink writes [U].

### 6.5 NCP extras for the source hub and spoof response

Deny entries on A (companion Z2), NCP auto-close of the window (Z3) and the
automatic spoof response: re-arm the entry, remove the impostor, stop
admitting unknown secured rejoins (Z6), rotate the network key by unicast
only, with the stated limit that rotation does not exclude a listening
impostor while any member still uses the global link key.

### 6.6 Touchlink (M3)

| Variant | Verdict | Reason |
|---|---|---|
| Touchlink join/steal by B | Rejected | needs the Touchlink master key distributed only to certified manufacturers ([ZCL8] §13.3.4.11.5.1.1); targets may refuse stealing ([BDB3.0.1] §8.7) |
| Reset to factory new from B's coordinator | Rejected | [BDB3.0.1] §8.6 step 10 terminates the procedure on a centralized network |
| Reset from an off-network initiator, scan and identify | Deferred, low reliability | proximity only; a target on A's network may discard it ([BDB3.0.1] §9.2); needs companion Z4 and inter-PAN in the backends |

### 6.7 ZCL Commissioning cluster (M6)

Writing B's extended PAN ID, channel mask and `StartupControl` 0x03 and
sending Restart Device ([ZCL8] §13.2.2.2.1, §13.2.2.3.1) makes a device
join only B, which removes the neighbour race. Few consumer devices
implement it [U]; zigbee-rs devices could (companion Z5).

### 6.8 Merging networks (scenario 3)

A merge is a sequence of moves into the surviving network, in waves (end
devices, then routers leaf-first, the absorbed coordinator last), with
group ID remapping. Needs: §6.1 and phase 1 at scale.

### 6.9 Whole-network hub → hub import

`network/import` with `source.kind: "zigbee-rs-hub"`, reusing the transfer
document's per-device block; GP sink restore on ZRHP. R23 Trust Center
Swap-out ([R23] §4.7.4) is not implemented in zigbee-rs and is avoided by
restoring the coordinator IEEE.

### 6.10 Rejected

| Idea | Reason |
|---|---|
| A target hint in the Leave | no such field; reserved bits ([R22] §3.4.4.3.1) |
| Moving one device by channel or PAN change | the device keeps A's key and finds A again |
| Key or identity merge | devices keep their Trust Center and keys; a disguised Trust Center replacement |
| Exporting A's network key or TCLKs | unneeded and widens exposure |
| Detecting "seen on another network" passively | beacons carry no IEEE; B's join report is authoritative |
| Basic cluster Reset to Factory Defaults | resets attributes only ([BDB3.0.1] §9.1) |
| Zigbee Direct commissioning now | no deployed devices we support; no ZDD in our NCPs ([ZD1.1]) |
| R23 DLK, Device Interview | do not change which network a joiner picks ([BDB3.1] §5.6.4, §9.9) |

## 7. Open questions

Resolved for phase 1 (comments welcome): no fallback to an ordinary window
on ZRHP NCPs without capability 28 (only `install_code` devices move
there); Home Assistant and `hubctl` are the only orchestrators.

1. Should `emulated` admission on EZSP/ZNP ship at all if MV3 shows a
   backend admitting unlisted devices, or should those backends offer only
   `install_code` entries?
2. Tombstone and late-adoption windows (7 days each): acceptable for the
   store budget of the 4 MB hubs?
3. Default for routers: M1 first, or always M2 with a prompt? M1 risks the
   neighbour race; M2 needs the user.
4. Should the G3 check always show a confirmation to the user, or only on a
   mismatch?
5. Is a separate `migration/admit` better than extending
   `network/permit_join` with `allow` (Appendix A)?
6. Should a waived return path (ordinary pairing on A) be allowed at all,
   or should such devices be ineligible?
7. Does the integration's minimum Home Assistant version have every
   registry call §5.3 needs, or does re-parenting need a version gate?

## 8. Related documents

- **Companion (NCP side):** ZRHP proposal 0001, device migration between
  hubs, in zigbee-rs:
  `docs/book/src/advanced/host-protocol-proposals/0001-device-migration.md`
  ([faronov/zigbee-rs#96](https://github.com/faronov/zigbee-rs/pull/96);
  after merge
  [on master](https://github.com/faronov/zigbee-rs/blob/master/docs/book/src/advanced/host-protocol-proposals/0001-device-migration.md)).
  Its phase 1 (Z1, capability 28) is what `allow_list: native` in §5.2
  relies on; its deferred items Z2–Z6 match §6.5–§6.7.
- [Appendix A: API and transfer document sketch](0002/api.md).
- Hub: [migration](../migration.md), [install codes](../install-codes.md),
  [WebSocket API schema](../api.md).

## 9. References

- [R22] Zigbee Specification 05-3474-22: §2.4.3.3.5 Mgmt_Leave_req; §3.4.4
  Leave, §3.4.4.3.1 options; §4.4.4 Remove Device; §4.7.3 Trust Center
  policies (Table 4-33), §4.7.3.4, §4.7.3.5; Annex D.9.1.2, Table D-4.
- [R23] Zigbee Specification 06-3474-23 (R23.2): §3.4.14 Network
  Commissioning Request; §4.7.4 Trust Center Swap-out.
- [BDB3.0.1] 16-02828-012: §5.2, §6.3.4, §8.2, §8.6–8.7, §9.1–9.5, §10.1,
  §10.3.1–10.3.2.
- [BDB3.1] 22-65816-030: §5.6.1, §5.6.3 `IEEELIST_JOIN`, §5.6.4 DLK, §9.9,
  §10.1.
- [ZCL8] 07-5123-08: §13.2 Commissioning cluster; §13.3 Touchlink.
- [ZD1.1] Zigbee Direct 20-27688-041.
- ZRHP: `zigbee-rs:docs/book/src/advanced/host-protocol.md` §6.6, §7.2,
  §7.5, §7.11, §12.4.
