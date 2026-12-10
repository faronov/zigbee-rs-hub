# RFC 0002: Moving devices between zigbee-rs-hub instances

| | |
|---|---|
| Status | **Draft** (2026-12-10). Research and architecture only; no production code changes. |
| Date | 2026-12-10 |
| Scope | `faronov/zigbee-rs-hub` (primary), `faronov/zigbee-rs` (ZRHP, NCP, device runtime), `faronov/ha-zigbee-rs-hub` (Home Assistant identity) |
| Baselines | hub `8adad6a87f569480464593a91981eb5a9d68d94f` (main, after #242); zigbee-rs `45122c431d4b2bdd82bd946764efe1ef7f9bae88` (master, after #91); ha-zigbee-rs-hub `076e5150c97ebfd5cb2d9197b489d7664b405f57` (main, after #21) |
| Appendices | [A: API and transfer document drafts](0002/api.md) |
| Companion | ZRHP proposal `zigbee-rs:docs/book/src/advanced/host-protocol-proposals/0001-device-migration.md` (branch `zrhp-migration-proposal`): the normative message drafts for the NCP side |

**Labels.** Each statement about code or behaviour carries one of these labels:
- **[I] Implemented**: current code or documentation, with a citation.
- **[P] Proposed**: this RFC's design.
- **[U] Unverified**: an assumption, a field report, or a claim nobody has measured on our hardware.

**Citations.** A bare `path:line` points to zigbee-rs-hub at the baseline. `zigbee-rs:` and `ha:` prefixes point to zigbee-rs and ha-zigbee-rs-hub at their baselines. `ZRHP §x` is `zigbee-rs:docs/book/src/advanced/host-protocol.md`. Specification references use the CSA document numbers and section numbers of the editions named in §16: **[R22]** Zigbee PRO 05-3474-22, **[R23]** 06-3474-23 (R23.2), **[BDB3.0.1]** 16-02828-012, **[BDB3.1]** 22-65816-030, **[ZCL8]** 07-5123-08, **[ZD1.1]** Zigbee Direct 20-27688-041. Section numbers were read from those documents; no text is copied beyond short phrases.

---

## 1. Summary

"Move this device to another hub" is not a Zigbee operation. A Zigbee device belongs to exactly one network: it holds that network's key, a link key shared with that network's Trust Center, and the Trust Center's IEEE address. No command in [R22], [R23] or the BDB tells a device "leave this network and join that one". A device can only be made to **leave** (it then resets to a factory-new state, [BDB3.0.1] §9.3–9.4) and must then **join** the other network as any new device does, by its own network steering ([BDB3.0.1] §8.2). Everything else (names, entities, bindings, automations, Home Assistant identity) is hub metadata that we can carry across.

This RFC therefore designs device moves as an **orchestrated leave-and-targeted-rejoin**, with three properties that make it a signature feature rather than "remove and pair again":

1. **Targeted admission on the target hub.** The target hub B opens joining in a mode that admits **only devices presenting the IEEE addresses being moved**, for a bounded time. The admission decision is a standard Trust Center policy ([R22] §4.7.3 Table 4-33 `useWhiteList`, with the entries in `apsDeviceKeyPairSet`; [BDB3.0.1] §10.3.2 steps 3–4 and 12). [BDB3.1] §5.6.3 `IEEELIST_JOIN` is the MAC-level counterpart (a list routers use to filter Enhanced Beacon Requests, with a list-wide expiry); per-entry lifetimes are our extension. EZSP and ZNP can emulate it with their install-code primitives [I] (§3.3); the ZRHP companion makes it native (`JOIN_ALLOW_LIST`) [P].
2. **Metadata and identity follow the device.** The source hub A exports the device's hub record (name, pinned definition, options, entity overrides, reporting overrides, groups, bindings, hub automations, OTA policy) in a transfer document derived from the existing import document [I: `docs/migration.md:240`]; B restores it when the device joins. Entity `unique_id`s are already hub-independent (`zb:<ieee>:<ep>:<key>`, `docs/device-support.md:569`) [I], so the Home Assistant integration can **re-parent** the existing device and entity registry entries from hub A's config entry to hub B's instead of deleting and recreating them [P]: entity IDs, areas, device IDs used by automations, and history stay.
3. **No secrets of A leave A.** The network key, the Trust Center link keys and A's frame counters are never exported in a device move [P]. The device gets fresh keys from B. Only device-owned secrets (an install-code key, a Green Power device key) may travel, sealed to the target hub's authenticated identity key [P].

What it cannot promise: that every device rejoins on its own. Whether a device starts steering after a leave is product behaviour, not specified ([BDB3.0.1] §8.2 says nothing about when steering starts; §9.4 only defines the reset). Mains routers of the large lighting ecosystems commonly do; most battery devices need a button press [U]. The design makes the user step explicit, narrow (only a device presenting a listed IEEE is admitted in that window; §11.5 covers spoofing) and recoverable (the device can be returned to A, whose record is kept as a tombstone).

Whole-network moves (scenario 1) already work through backup/restore and the Z2M/ZHA import [I]; §4 lists only their gaps. Merging two networks (scenario 3) is repeated device moves with dependency ordering (§6); merging network keys or identities is rejected as non-conformant (§5.8).

---

## 2. Terms and scenarios

| Term | Meaning |
|---|---|
| Source hub **A** | The hub whose network the device is on now |
| Target hub **B** | The hub whose network the device should end up on |
| Orchestrator | The client that drives a move: the Home Assistant integration (holds both hubs' API tokens), `hubctl`, or B's web UI acting as a client of A [P] |
| Move job | One orchestrated move of a set of devices from A to B, with an ID, a deadline and per-device states [P] |
| Targeted admission | A permit-join window in which the Trust Center admits only listed IEEE addresses, optionally with a per-device pre-provisioned key [P, built on I] |
| Tombstone | A's retained copy of a moved device's record, kept for a bounded time so that the device can be returned [P] |

Scenarios:

1. **Whole network to new hardware or another hub instance** (reference, §4).
2. **One device or a selection** from A's network to B's different network (§5, §7–§9).
3. **Merging** two networks into one (§6).

---

## 3. Current state

### 3.1 Whole-network migration and backups [I]

- `network/backup` returns an Open ZigBee Coordinator Backup v1 document from the NCP's export plus the hub's devices without keys (`docs/device-support.md:3207`). `network/restore`, `network/reset` and `network/import` keep the replaced network's backup (`bkp/replaced/<ext_pan_id>`, `docs/migration.md:182-200`).
- `network/import` (Z2M/ZHA) restores the network (key, PAN, channel, frame counters with margins) and takes the source's device records: names, endpoints, clusters, fingerprint, cached attributes, groups (`docs/migration.md:112-145`). The normalized `zigbee-rs-hub/import` v1 document is the only input the hub reads (`docs/migration.md:240-290`); converters live in the browser, `hubctl` and the HA integration (`docs/migration.md:318-335`).
- Not carried (`docs/migration.md:146-180`): Green Power devices (sink entries belong to the source), Z2M/ZHA per-device settings and reporting, areas (the hub has none; HA applies them), device-to-device bindings (they survive on the devices because the network is the same).
- "Never run the old coordinator again" (`docs/migration.md:18-20`): one network, one coordinator.
- A coordinator IEEE change makes the hub run each device's configure again on first contact (`docs/migration.md:100-111`, `:207-225`).

### 3.2 Device removal [I]

- `devices/remove` sends ZDO `Mgmt_Leave_req` with rejoin false and children kept, waits for the device's confirmation (15 s for mains, up to 24 h for sleepy devices), and purges the record when the device answers, the coordinator reports the leave, or the NCP ages it out (`docs/device-support.md:2930`; `crates/hub-devices/src/hub.rs:4197-4210`; `crates/hub-devices/src/hub/remove.rs:1-30,74-123`; payload `crates/hub-devices/src/zdo.rs:232-233`).
- A removed device heard again while joining is closed (it kept the network key) is asked to leave again (event `removed_device_back`, `docs/device-support.md:2959-2963`).
- The ZRHP NCP admits a secured rejoin of a device it does not know with network-level membership only, unless the product clears `trust_center_admit_secured_rejoins` (ZRHP §7.5, `zigbee-rs:docs/book/src/advanced/host-protocol.md:1896-1955`).

### 3.3 Permit join, install codes and Trust Center admission [I]

- `network/permit_join {duration_s 0–254, target, include_gp, install_code_only}` (`docs/device-support.md:2925`); backends receive `Request::PermitJoin` (`crates/hub-coord/src/coord.rs:23`) and the install-code calls `install_code_add/remove/list` of `NetworkAdmin` (`crates/hub-coord/src/admin.rs:680-706`). At most 8 pending codes (`crates/hub-coord/src/install_code.rs:17`), kept 1 h by default (`docs/install-codes.md:58-66`).
- **ZRHP:** `SEC_SET_INSTALL_KEY` (0x040B) holds up to 8 RAM-only admission entries `{ieee, key, ttl}`; `NWK_PERMIT_JOIN` flags bit1 refuses every association without an entry or a durable install-code key; capability bit 27 (ZRHP §6.6 and §7.5, `zigbee-rs:…/host-protocol.md:1349,1689-1800`). The Trust Center code accepts any non-zero key, including the well-known `ZigBeeAlliance09` key (`zigbee-rs:zigbee-bdb/src/trust_center.rs:433-458`), and treats an entry as "listed" for its whitelist policy (`zigbee-rs:zigbee-bdb/src/trust_center.rs:645-660`, `use_whitelist` at `zigbee-rs:zigbee-bdb/src/attributes.rs:196`).
- **EZSP:** per-EUI64 transient keys plus the Trust Center policy `JOINS_USE_INSTALL_CODE_KEY` (`crates/hub-ezsp/src/coord/worker/requests.rs:459-600`; transient key timeout 300 s, `crates/hub-ezsp/src/coord/mod.rs:172`).
- **ZNP:** `APP_CNF_BDB_ADD_INSTALLCODE` format 2 (the derived key) and `BDB_SET_JOINUSESINSTALLCODEKEY` (`crates/hub-znp/src/coord/convert.rs:176-177`, test at `crates/hub-znp/src/coord/tests.rs:792-834`).
- Consequence: on all three backends a window that "admits only devices with an entry" already exists; an entry whose key is the well-known key admits that one IEEE with an ordinary join. On EZSP and ZNP this is the basis of targeted admission (§7.3) [P]; the well-known-key use is **[U]** (tested only with real install codes). **On ZRHP it is not usable as is**: ZRHP §7.5 promises that no associating device gets the network key under the well-known key in an install-codes-only window (`zigbee-rs:…/host-protocol.md:1764-1776`), and such admissions would be counted as install-key joins (DIAG `0x0506`) with origin 3. ZRHP needs the native allow-list of the companion (Z1).
- `network/active_scan` reports every network heard with its `permit_join` bit (`docs/device-support.md:3194`) [I]: the hub can see whether a neighbour's network is open.

### 3.4 Per-device metadata the hub holds [I]

The persisted device snapshot `DeviceSnapshot` (`crates/hub-devices/src/persist.rs:116-188`) holds: `id` (`zb:<ieee>`), kind (IEEE + NWK, or GPD ID), fingerprint, node descriptor, active endpoints, interview flags, cached attributes, `user_name`, `disabled`, `pinned` (definition), hub `options`, configure hash and results, failed reporting configs, warnings, GP specifics (`GpSnap`: sink record and security level), self-description schema, entity overrides (`EntitySnap`: uid, name, enabled; `:67-78`) and reporting overrides (`ReportSnap`; `:80-95`). Not in it: areas (the hub has none, `docs/migration.md:125`), history.

Other per-device state:

| State | Where | Citation |
|---|---|---|
| User definitions (uploaded zdef) | host store `udef/<id>` | `docs/device-support.md:1735-1760`, upload `:3030` |
| Groups, members, scenes (id and name only; scene contents live on the devices) | `ZgState` | `crates/hub-devices/src/hub/zgroups.rs:85-110`, API `docs/device-support.md:3564-3617` |
| Bindings (hub's view of each device's binding table, pending ops) | `DeviceBindings` | `crates/hub-devices/src/hub/zgroups.rs:117-150`, API `docs/device-support.md:3618-3628` |
| Hub-local automations (reference entity uids) | `hub-app` automations | `docs/device-support.md:3435-3460` |
| OTA identity, policy (`manual`/`auto`/`off`) and job | host store `ota/d/<device>` | `docs/ota.md:136-160` |
| GP bindings | `crates/hub-devices/src/gp/bindings.rs:165` | `docs/device-support.md:2569` |
| Network health, passive path map | runtime | `docs/network-health.md`, `docs/network-map.md:13-32` |

### 3.5 Hub API, authentication and discovery [I]

- WebSocket JSON API modelled on Home Assistant's; `auth_required` → `auth {token}` → `auth_ok {hub, api_version, features}` (`docs/device-support.md:2708-2760`). One API token per hub; `hub/token/rotate` (`:3229`).
- Link button (API 1.12): `hub/link/start` before `auth`, only from a client on one of the hub's subnets; a 3–10 s press of the hub's button returns the token (`docs/device-support.md:3230`).
- `hub/info` carries `name` (e.g. `zrs-hub-7cdfa1`), `api_version`, and once the NCP is up `coordinator_ieee`, `ncp_product`, `maintenance` (`docs/device-support.md:2923`). There is no persistent hub ID independent of the radio.
- mDNS: the ESP hubs answer `<host>.local` and announce their web UI as `<host>._http._tcp.local` (`crates/hub-core/src/dns.rs:11-16`); the Linux hub announces nothing (`docs/linux.md:365-367`). No Zigbee-hub-specific service type exists.

### 3.6 Home Assistant identity [I]

- Device records: `id` = `zb:<ieee>`; entity `uid` = `<device id>:<endpoint>:<key>`, "the HA unique_id (stable)" (`docs/device-support.md:528-575`). Neither contains a hub or network identifier.
- The integration uses the hub's `uid` as the entity `unique_id` and `(DOMAIN, record["device"])` as the device identifier (`ha:custom_components/zigbee_rs_hub/entity.py:66-72`); devices are created per config entry with `via_device` the hub (`ha:custom_components/zigbee_rs_hub/hub.py:556-578`).
- Config entry `unique_id` = the coordinator IEEE (`ha:custom_components/zigbee_rs_hub/config_flow.py:140-151`; adoption later `ha:custom_components/zigbee_rs_hub/__init__.py:329-342`). Several hubs may be configured at once (`ha:custom_components/zigbee_rs_hub/__init__.py:154-160`).
- On the hub's `device_removed`, the integration deletes the entities' registry entries and the device registry entry (`ha:custom_components/zigbee_rs_hub/hub.py:385-386,581-598,614-624`); the same happens for a device missing from a reconnect snapshot (`:601-611`). **This is what destroys identity today when a device moves**: A's removal deletes the registry entries before B re-creates them, and the new entries get new registry IDs (device triggers and device actions in automations reference the device registry ID).
- Hub-scoped entities use `{entry_id}_…` (`ha:custom_components/zigbee_rs_hub/entity.py:165-171,231-238`) and are not affected by device moves.
- The integration has no zeroconf discovery; setup is by address, token, or the add-on's Supervisor discovery (`ha:custom_components/zigbee_rs_hub/config_flow.py:72-76,163-220`).

### 3.7 Gaps against this RFC

| Gap | Kind |
|---|---|
| No hub-to-hub transfer of device records; the import document reads Z2M/ZHA only | hub API |
| No "admit only these IEEEs" window as a named operation (exists only as the install-code-only window) | hub API, ZRHP naming |
| `device_removed` has no reason; the integration cannot tell "moved" from "deleted" | hub API, HA |
| No persistent hub ID; no discovery service for hubs | hub API |
| No scoped credential: B can only act on A with A's full API token, which also reads A's network key through `network/backup` | security |
| Install-code keys are dropped once the device joined (`docs/install-codes.md:58-66`): an install-code-only device cannot be re-admitted elsewhere without the code | hub store |
| Green Power devices are never moved (`docs/migration.md:148-150`) although ZRHP can write a sink entry (`GP_SINK_TABLE_PUT`, ZRHP §7.11) | hub |
| No Touchlink/inter-PAN anywhere (hub backends or ZRHP; capability bit 19 `INTERPAN` reserved, ZRHP §6.6) | ZRHP, backends |

---

## 4. Scenario 1: whole-network move (reference and gaps)

What exists [I] (§3.1): restore of the network identity and keys from an OCB backup onto another radio (with the coordinator IEEE when the radio can take it), import of the device records, re-configure on an IEEE change, Z2M/ZHA sources.

Gaps for **hub → hub** whole-network moves [P]:

1. **Hub as an import source.** `network/import` cannot read another zigbee-rs-hub's records. The hub's own backup already contains the OCB part plus the device list without keys (`docs/device-support.md:3207`). Proposed: `source.kind: "zigbee-rs-hub"` in the import document, with an optional `hub` block per device carrying the same fields as the device-move transfer document (Appendix A §A.4): user settings, overrides, groups, bindings, automations, OTA policy. One format serves scenarios 1 and 2.
2. **Green Power devices.** On the same network and channel, a GPD's sink entry (`GP_SINK` record, ZRHP §9.3, which is already in the ZRHP backup) can be restored instead of skipped when the target is a ZRHP NCP [P]; other backends keep `skip` until their GP sink-table write is implemented [U].
3. **HA identity.** A whole-network import creates the same uids (same IEEEs); when the old hub's config entry is then deleted, its entities go. The re-parent operation of §9 applies unchanged.
4. **R23 Trust Center Swap-out** ([R23] §4.7.4) lets R23 devices accept a replaced Trust Center with a new EUI64 by hashing their link key. zigbee-rs does not implement it [I: no hit in `zigbee-rs:zigbee-bdb`, `zigbee-aps`]; our restore keeps the coordinator IEEE where the radio allows it, which avoids the swap-out case. Tracked, not proposed here.

---

## 5. Scenario 2: mechanisms evaluated

### 5.1 The constraint

- A device answers a `Mgmt_Leave_req` ([R22] §2.4.3.3.5) or a NWK Leave request ([R22] §3.4.4) without rejoin (a router only when its `nwkLeaveRequestAllowed` is TRUE, [R22] §3.6.1.10.3.1) by clearing all Zigbee persistent data except the outgoing NWK frame counter and resetting to factory-new ([BDB3.0.1] §9.3, §9.4). Bindings, groups and the Trust Center link key go with it.
- The NWK Leave command options carry only Rejoin, Request and Remove-children bits; bits 0–4 are reserved ([R22] §3.4.4.3.1, Figure 3-17). `Mgmt_Leave_req` has no field naming a destination network.
- A factory-new node steering for a network picks "suitable" open networks by an application-specific rule ([BDB3.0.1] §8.2 step 5), joins by association, and if the association fails (step 8) or it does not receive the network key (step 10) it **tries the next suitable network** ([BDB3.0.1] §8.2). BDB does not say when a node that was told to leave starts steering again.
- A Trust Center may admit only known devices ([R22] §4.7.3 Table 4-33 `useWhiteList`: only IEEE addresses in `apsDeviceKeyPairSet`), and BDB defines the "pre-configured entry" path: with `bdbJoinUsesInstallCodeKey` TRUE, a joiner without an `apsDeviceKeyPairSet` entry is refused (step 4 → step 12) and one with an entry gets the network key under that entry's key (step 6) ([BDB3.0.1] §10.3.2). Refusing by not sending a Transport-Key is conformant ([R22] §4.7.3.4). [BDB3.1] §5.6.3 adds the MAC-level `IEEELIST_JOIN` policy with `mibJoiningIeeeList` (Enhanced Beacon Request filtering by routers). [BDB3.1] §5.6.1 Table 9 suggests `requireInstallCodesOrPresetPassphrase` = require; admitting a joiner on the well-known key is the backwards-compatible setting that every ordinary permit-join of our hubs already uses.

So the only conformant path is: **A makes the device leave (or the user resets it), B admits it.** The mechanisms below differ in how the leave is triggered and how B recognizes the device.

### 5.2 M1: remote leave + targeted admission on B (primary for routers) [P]

1. B adds an allow-list entry for the device's IEEE (well-known key, or the device's install-code key) and opens an allow-list-only window ([BDB3.0.1] §10.3.2; §3.3 primitives).
2. A sends `Mgmt_Leave_req` (rejoin false, children kept), the existing `devices/remove` path with reason `moved` (§3.2).
3. The device resets. If it starts steering, it finds B open, associates through any B router or B's coordinator, B's Trust Center admits it with the entry's key, and the ordinary key exchange follows.
4. Any other joiner in that window is refused at the Trust Center (no Transport-Key), and by BDB moves on to the next suitable network ([BDB3.0.1] §8.2 step 10): neighbours pairing their own devices lose a few seconds, nothing else.

Conformance: every step is standard behaviour of a device and a Trust Center. Risk: the device may pick another open network nearby first (§5.9). Reliability: depends on the device steering on its own after a leave (§5.10).

### 5.3 M2: user-assisted reset + targeted admission (primary for sleepy devices) [P]

B opens the allow-list window and the user resets the device by its own procedure (long press, power cycles). A BDB device reset by a local action leaves its network first ([BDB3.0.1] §9.5: NLME-LEAVE.request without rejoin). A hears it when it is an end device (its parent reports it with Update-Device; `EVT_DEVICE_LEFT` reason 1 or 2, ZRHP §7.2) or a router within one hop of the coordinator (a router's own Leave is a one-hop broadcast, [R22] §3.6.1.10.1); otherwise it does not. A needs to send nothing either way: B's join report is authoritative and completes the move (§7.4).

This is the most reliable path for any device class because it needs no remote cooperation, and the allow-list makes it safe: an unrelated device reset at the same moment cannot join B.

### 5.4 M3: Touchlink

| Variant | Verdict | Reason |
|---|---|---|
| Touchlink **join/steal** by B (Network Join Router/End Device Request) | **Rejected** | The network key is encrypted with the Touchlink pre-configured link key; production devices accept the secret Touchlink master key, distributed only to certified manufacturers (key index 4, [ZCL8] §13.3.4.11.5.1.1), and the published certification key only in certification testing (key index 15, §13.3.4.11.5.1.2; [BDB3.0.1] §6.3.4 states the bit numbers the other way round, the ZCL numbering is used here). Using a key we were not issued is not an option. Targets may also refuse stealing from a centralized network ([BDB3.0.1] §8.7). |
| Touchlink **reset to factory new** by B's coordinator | **Rejected** | A reset must follow the first 12 steps of the initiator procedure ([BDB3.0.1] §9.2), and step 10 terminates the procedure (`NOT_PERMITTED`) when the initiator is on a centralized security network (`apsTrustCenterAddress` set; [BDB3.0.1] §8.6). A Trust Center is always on one. |
| Touchlink reset from an **off-network initiator** | **Accepted as a low-reliability fallback** [P] | A radio that is on no network and is address-assignment capable (step 11), e.g. a spare zigbee-rs NCP or dongle attached to a hub with no network formed (companion Z4). Unsecured inter-PAN by design ([BDB3.0.1] §9.2). Works only within Touchlink proximity (product-specific RSSI threshold, [BDB3.0.1] §8.7) and only for Touchlink-capable devices; a target that is on a centralized network MAY discard the reset ([BDB3.0.1] §9.2), which is exactly the case of a device on A. After a reset the device steers and B's allow-list admits it (M1 from step 3). |
| Touchlink scan and identify | Accepted (UX) [P] | Steps 3–7 of [BDB3.0.1] §8.6 precede the step-10 check; lets the user confirm which lamp is meant. |

None of our backends implements inter-PAN today [I: §3.7]. ZNP (`AF_INTER_PAN_CTL`) and EZSP (raw/inter-PAN messages) can send inter-PAN frames, which is how zigbee-herdsman implements touchlink scan/identify/factory reset on both [U for our backends]; done from a coordinator that runs a network, the reset is outside [BDB3.0.1] §8.6 step 10. ZRHP needs the companion's Touchlink-initiator subset (companion Z4), with the reset only while the NCP has no network.

### 5.5 M4: install codes and pre-provisioned TCLK admission

- **Devices that require an install code** (they cannot decrypt a Transport-Key under the well-known key): B's entry must carry the install-code-derived key ([BDB3.0.1] §10.1, §10.3.1). A drops the key once the device joined (§3.3); proposed: A keeps the derived key of a device that joined with an install code, encrypted at rest, flagged `install_code_known`, and exports it sealed in the transfer (§11.3) [P]. Without it, the user enters the code again on B (the existing `network/install_code/add` path).
- **A's unique TCLK for the device is useless to B** and is not exported: the device discards it at the leave ([BDB3.0.1] §9.4), and it is bound to A's Trust Center EUI64. Exporting it would only widen the exposure of A's secrets. **Rejected.**
- **Devices that keep their membership across a leave** (non-conformant, [U] whether any exist) would keep A's key; B cannot admit them without A's network key. Out of scope; such a device needs a manual factory reset (M2).

### 5.6 M5: R23 features

| Feature | Helps a move? | Verdict |
|---|---|---|
| Join policy `IEEELIST_JOIN` + `mibJoiningIeeeList` ([BDB3.1] §5.6.3; [R22] Annex D.9.1.2 Table D-4: list, policy, `mibIeeeExpiryInterval` 1–1440 min, default 5) | Yes: it **is** targeted admission, with standard expiry semantics | **Adopted as the model** for the ZRHP allow-list (companion Z1). The distribution of the list to routers (`Mgmt_NWK_IEEE_Joining_List_rsp`, [R22] §2.4.4.4.11; request §2.4.3.3.11, cluster 0x003A) filters Enhanced Beacon Requests only, which 2.4 GHz joiners do not send; the Trust Center check is what matters. Distribution deferred. |
| Dynamic Link Key (DLK, key negotiation, [BDB3.1] §5.6.4, §9.4–9.5) | No: it changes how a joiner and the TC derive a key, not which network the joiner picks. DLK requires a pre-shared secret (install code or passphrase) for authenticated joins | Neutral. zigbee-rs implements no DLK [I: no hit]; R23 joiners fall back to the legacy join [U]. |
| Device Interview ([BDB3.1] §9.9) | Marginal: lets the TC exchange application messages before releasing the network key | Not needed: the allow-list already identifies the device by IEEE. |
| Trust Center Swap-out ([R23] §4.7.4) | Only for whole-network replacement (§4) | Out of scope for device moves. |
| Zigbee Direct / NWK Network Commissioning Request ([ZD1.1]; [R23] §3.4.14) | In principle a phone (ZVD) could commission a ZDD-capable device into B over BLE | **Rejected for now**: no deployed devices we support, no ZDD in our NCPs. Revisit when devices exist. |
| "Network Commissioning cluster" | — | That is a Matter cluster; Zigbee has the ZCL Commissioning cluster (M6). |

### 5.7 M6: ZCL Commissioning cluster (0x0015), opportunistic [P, U]

[ZCL8] §13.2 defines a server cluster whose Startup Parameters (`ExtendedPANId`, `ChannelMask`, `StartupControl`, `UseInsecureJoin`, …; §13.2.2.2.1) are installed by **Restart Device** (§13.2.2.3.1). A writes, in one Write Attributes command as §13.2.2.2.1 recommends, B's extended PAN ID, B's channel mask and `StartupControl` 0x03 ("start from scratch", MAC association, Table 13-5), never a key (the `NetworkKey` and `PreconfiguredLinkKey` attributes stay untouched), and issues Restart Device: the device leaves, installs the set and associates **with B's extended PAN ID**. Under the R22 startup procedure a device with a known extended PAN ID may first try a rejoin; B refuses that Trust Center rejoin of an unknown device (no Transport-Key) and the association follows [U per product]. This narrows the neighbour race (§5.9) to the device's own fall-back behaviour; the messages are standard, the outcome is product behaviour. Few consumer devices implement the cluster [U: to be counted from the definition catalog]. Proposed: the planner uses it when a device's simple descriptor lists server cluster 0x0015, and zigbee-rs device firmware implements this subset (companion Z5), which makes our own devices deterministic movers. A "suitable network" restricted to one EPID is allowed by [BDB3.0.1] §8.2 step 5 (application specific).

### 5.8 Rejected mechanisms

| Idea | Why rejected |
|---|---|
| A "hint" in the Leave (target EPID/channel) | No field exists; reserved bits must be zero ([R22] §3.4.4.3.1). Non-conformant. |
| Unicast `Mgmt_NWK_Update_req` channel change to one device, PAN ID change, "narrow window on the device's last channel" | The device keeps A's key and PAN; it finds A again by its rejoin scan ([BDB3.1] §10.1) or is orphaned. B's network is on one channel; B cannot open a window elsewhere. |
| Key/identity merge: B distributes A's network key, then switches PAN/channel | Devices would still name B's coordinator as Trust Center (`apsTrustCenterAddress`) with B-specific link keys; A's TC cannot serve them without B's keys and EUI64; the swap-out logic of [R23] §4.7.4 would treat it as a Trust Center replacement. It also sends A's key over B's network. Unsafe and non-conformant. |
| Exporting A's network key or device TCLKs to B | Unneeded (the device resets) and widens exposure of A's secrets. |
| Passive "device seen on another network" detection by A's NCP | Beacons carry no IEEE; data frames from B's network are filtered by PAN ID and channel; A would need a promiscuous radio on B's channel. B reports the join directly, which is the authoritative signal. |
| Touchlink steal | §5.4. |
| Basic cluster Reset to Factory Defaults | Resets attributes only; network settings, groups and bindings stay ([BDB3.0.1] §9.1). |

### 5.9 Races and concurrency on the air

- **A must not be open** while a device leaves it: a reset device could rejoin A. The orchestrator closes A's window and refuses to start a move while A has joining open [P]. At `release` (when A sends the leave, and at the start of an `await_user` release) A installs a **deny entry** for the moved IEEE on its Trust Center (companion Z2) for 10 minutes or until the job ends, refusing its association and Trust Center rejoin [P]. `migration/return` replaces it with an allow entry.
- **Neighbours' open networks.** A factory-new device picks among all open networks it hears ([BDB3.0.1] §8.2 step 5). Before releasing, B runs `network/active_scan` (§3.3) and the job reports any other network with `permit_join` set; the orchestrator waits (default up to 3 min) or asks the user to continue [P]. M6 avoids the race.
- **B's own refusals.** While B's window is allow-list-only, foreign joiners are refused by B's TC; BDB makes them try the next network ([BDB3.0.1] §8.2 step 10). Their association to a B router still creates a transient unauthenticated child entry that the parent ages out [U: per router vendor].
- **Channel choice.** BDB scans the primary channel set (11, 15, 20, 25) before the secondary set ([BDB3.0.1] §8.2 step 13). If B is on a secondary channel, a moved device may first find other primary-channel networks; the planner warns [P].
- **Two moves at once.** One move job per hub pair at a time; devices in flight per job = B's admission capacity: 8 on EZSP/ZNP emulation and compact ZRHP images, 16 on full ZRHP images (companion capacity 23) [P].

### 5.10 Reliability by device class

Expected outcome of the recommended mechanism. "Auto" = no user action. All entries are **[U]** until the HIL plan (§14) measures them; vendor behaviour is from field reports.

| Device class | Recommended mechanism | Expected | Notes |
|---|---|---|---|
| Mains router that steers after a leave (many BDB lights and plugs) | M1 | Auto, high | Children re-parent on A (§7.8). |
| Mains router that does not steer after a leave | M1 then M2 prompt ("power-cycle", "hold button") | User, high | Planner shows a per-definition hint when the catalog has one [P]. |
| Touchlink-capable light that ignores the leave or does not steer | M2 (power-cycle reset sequence) first; M3 reset from an off-network initiator | User, medium (M2) / low (M3) | M3: proximity only, and the target may discard a reset while on A's network. |
| Sleepy end device (sensors, remotes) | M2 | User, high | Remote leave (M1) is queued until the next poll and most such devices then sleep instead of steering. |
| Install-code-only device | M1/M2 with the install-code key on B (§5.5) | As its class | Fails if neither A kept the key nor the user has the code. |
| Legacy pre-R21 device (no key exchange) | M1/M2 | As its class | B's `tc_require_key_exchange` default 0 admits it (ZRHP §7.1 config 0x000C) [I]. |
| R23 device | M1/M2 | As its class | DLK not offered by zigbee-rs; legacy join path [U]. |
| zigbee-rs device | M6 (after companion Z5), else M1 | Auto, deterministic | A router removed from one network and joined to another is already covered by a regression test (`zigbee-rs:zigbee-runtime/src/tests/resume/leave.rs:50-53`) [I]. |
| Green Power device, same channel on B | Sink-entry transfer (§8.6), no leave exists | Auto | GPDs are not network members; only key types that do not derive from A's network key are moved (§11.4). |
| Green Power device, other channel or NWK-key-derived key | Re-commission on B (button) | User | GPD channel procedure per product. |

### 5.11 When the device does not come over

| Situation | Device state | Action |
|---|---|---|
| Leave refused or not answered (`remove_failed`) | Still on A, unchanged | Job marks it `stayed`; nothing to roll back. User may reset it (M2). |
| Left A, not on B by the deadline | Factory-new, off-network ("limbo") | Prompt with the device's reset hint; B keeps its entry and window (refreshed) for the grace period (default 10 min, max 60). Then: **return to A** (A opens a targeted window for it and restores from its tombstone) or **keep waiting** (B keeps the staged record for 7 days; any later join of that IEEE on B adopts it) [P]. |
| Joined a neighbour's network | Member of a third network | Neither hub sees it. Same prompt; the user must remove it there. |
| Joined B, restore partly failed (configure, bindings) | On B | Job ends `moved_with_warnings`; per-item errors as today's configure results. |

---

## 6. Scenario 3: merging two networks

There is no conformant way to merge two networks' keys or identities (§5.8). A merge is **a sequence of device moves into the surviving network** [P]:

1. **Pick the survivor** (default: more routers, then more devices; user can override). The absorbed hub's network is drained into it.
2. **Plan waves** from the absorbed network's topology (active and passive maps, `docs/network-map.md:1-32`) so that the absorbed mesh keeps routing until its last devices have left:
   - wave 1: end devices (M2 needs the user anyway; batch prompts by area);
   - then routers in post-order of the routing tree (a router after every device whose parent or path goes through it), leaf routers first;
   - the absorbed coordinator last (its hub keeps running empty, or is reset).
3. **Coverage**: a device can only join the survivor where a survivor router or coordinator is in range. Unknown in advance (the absorbed network's tables contain only its own devices). Each wave is verified before the next; a device that does not arrive falls back per §5.11. The planner suggests moving a router near the border first where the passive map shows a path to the survivor's area [U: heuristic].
4. **Groups and bindings** are merged with ID remapping (§8.3).
5. **Batching**: devices in flight = B's admission capacity (8 or 16, §5.9), at most one job per hub pair.

A merge of N devices costs N targeted admissions and, for sleepy devices, N user actions. The plan shows this before it starts.

---

## 7. Recommended design

### 7.1 Roles [P]

- **A (source)**: plans and exports a device set, releases devices (leave or await user), keeps tombstones, emits `device_removed {reason: "moved"}`.
- **B (target)**: stages the transfer document, runs targeted admission, recognizes the joining IEEE, restores metadata, re-configures, owns the job state (persisted, survives restarts).
- **Orchestrator**: any client holding credentials for both hubs. The Home Assistant integration is the primary orchestrator (it already holds both API tokens and owns the HA identity step); `hubctl` and B's web UI are the others. Sealed secrets pass through it as ciphertext; a token-holding orchestrator is nonetheless trusted (§11.3).

The hubs never need a persistent connection to each other. Only in the "B's web UI" flow does B open a WebSocket to A, as a client with a scoped transfer grant (§7.2).

### 7.2 Hub identity, discovery and authentication [P]

- **Hub ID and identity key**: each hub creates an Ed25519 identity key pair on first start (host store; never exported). `hub/info.hub_id` is the first 128 bits of SHA-256 of the public key, so it is independent of the radio and the network and self-certifying. Moves, tombstones, sealing (§11.3) and HA re-parenting refer to it.
- **Discovery**: the ESP hubs add a DNS-SD service `<host>._zigbee-rs-hub._tcp.local` next to the existing `_http._tcp` (`crates/hub-core/src/dns.rs:11-16`) with TXT `id=<hub_id>`, `api=<major.minor>`, `mig=1`. No coordinator IEEE, EPID or name of the network in TXT. The Linux hub stays address-configured (`docs/linux.md:365`). The HA integration may add a zeroconf matcher later (a separate decision; today setup is manual or Supervisor discovery).
- **Credentials**, three options, all scoped to one move job:
  1. **HA or `hubctl` orchestrator**: uses the API tokens it already has. No new trust.
  2. **Transfer grant** created on A by an authenticated admin (`migration/grant`): a one-time secret (128-bit) plus A's `hub_id`, shown as text and QR, bound to the listed devices, valid ≤ 60 min, usable only for `migration/export`, `migration/release`, `migration/finish`, `migration/abort`, `migration/status` on those devices. Stored hashed; revocable. B authenticates with it by challenge-response (HMAC over a hub nonce and both identity keys), so the secret never crosses the plain-WebSocket LAN, and B learns A's identity key bound to the `hub_id` the user carried over.
  3. **Link button on A**: B sends `migration/grant/request` before `auth` (same subnet rule as `hub/link/start`, `docs/device-support.md:3230`); the user presses A's button or approves in A's UI; A answers with a grant (never the API token).
- A full API token is never handed from A to B: it would also read A's network key (`network/backup`).

### 7.3 Targeted admission on B [P]

`network/permit_join` gains `allow: [{device|ieee, install_code?|key?}]` (or a separate `migration/admit`, Appendix A). The hub maps it to:

| Backend | Mapping | Status |
|---|---|---|
| ZRHP with companion Z1 | `SEC_SET_ADMISSION` entries + `NWK_PERMIT_JOIN` flags bit2 `allow_list_only` | [P] |
| ZRHP today (capability 27) | install-code keys only (`SEC_SET_INSTALL_KEY` + flags bit1); a well-known-key entry would break ZRHP §7.5's guarantee (§3.3), so moves of devices without install codes need Z1 | [I] |
| EZSP | `importTransientKey(eui64, ZigBeeAlliance09 or IC key)` per device, no wildcard key, policy `JOINS_USE_INSTALL_CODE_KEY` | [I] primitives, [U] this use |
| ZNP | `APP_CNF_BDB_ADD_INSTALLCODE` format 2 (key) per device + `BDB_SET_JOINUSESINSTALLCODEKEY` | [I] primitives, [U] this use |

The window opens on all routers by default (the device may be anywhere in B's mesh), at most 254 s per `Mgmt_Permit_Joining_req`, refreshed by B until every listed device is admitted or the job deadline passes, and closed once every listed device has been authorized (`EVT_DEVICE_AUTHORIZED` result 0 or 1). That authorization proves the right device only for **install-code entries**: an impostor without the install-code key cannot decrypt its Transport-Key. For **well-known-key entries** it proves nothing: the Transport-Key under the well-known key is decryptable by anyone and the IEEE is visible on air, so an attacker who associates first is authorized, uses up the entry (the real device is then refused) and would close the window. Hence the hub never asks the NCP to auto-close a window holding a well-known-key entry (companion Z3 forbids it); it closes the window itself after checking the admitted device (§11.5), and re-arms the entry when the check fails. Entries expire by TTL even if the hub dies (RAM-only on the NCP, ZRHP §7.5).

Old firmware and the new flag (companion §3.5): an NCP with capability 27 but not 28 treats the new encoding (flags bit1 + bit2) as an install-codes-only window, so it fails closed; firmware without capability 27 ignores bit1 as well (ZRHP §7.2, `NWK_PERMIT_JOIN`) and would open an **unrestricted** window. The safety rule is therefore on the host: the ZRHP backend **never sets bit2 or bit3 unless the NCP announced capability 28** (the next free capability bit; bit 27 `INSTALL_KEYS` is the highest one used today).

### 7.4 Move sequence (one device, M1) [P]

```
Orchestrator            Hub A (source)                   Hub B (target)                  Device
 | migration/plan ------->| analyse: class, children,     |                                 |
 |<-- plan ---------------|   bindings, groups, rules     |                                 |
 | migration/export ----->| doc (+ sealed secrets for B's |                                 |
 |   (B's public key)     |   key); device -> "migrating"  |                                 |
 |<-- transfer doc -------|                                |                                 |
 | migration/prepare ------------------------------------->| stage records (awaiting_join)  |
 | migration/admit --------------------------------------->| active scan; allow-list entry; |
 |                        |                                | window open (allow-list only)  |
 | migration/release ---->| Mgmt_Leave_req (no rejoin) ------------------------------------>|
 |                        |<---------------------------------------------- Mgmt_Leave_rsp --|
 |                        | deny entry; state "left"       |                                 | reset, steer
 |                        |                                |<------------ association ------|
 |                        |                                | TC admits (entry), Transport-Key|
 |                        |                                |<--- Device_annce, key exchange -|
 |                        |                                | restore: configure, reporting, |
 |                        |                                | groups, bindings, options      |
 |<----------------------------------------- migration_progress {device, "done"} ---------|
 | migration/finish ----->| purge; tombstone; device_removed {reason: moved, to: B}        |
 | HA: re-parent registry entries from A's config entry to B's (§9)                         |
```

M2 replaces `migration/release` with `method: "await_user"`: A sends nothing and waits for the device's own leave or for B's `done`.

Default timeouts [P]: router leave answer 15 s (as `devices/remove`); join on B after the leave: 120 s auto, then the user prompt; user grace 10 min (max 60); job TTL 24 h; tombstone 7 days; B's late-join adoption 7 days.

### 7.5 Per-device states [P]

`planned → exported → staged → admitting → released → left → joined → authorized → restoring → done`, with terminal `moved`, `moved_with_warnings`, `stayed` (never left A), `returned` (rejoined A), `lost` (left A, not seen on B by the end of the grace period; staged for late adoption), `cancelled`. B persists the job; A persists `migrating` marks and tombstones; both are idempotent on retry (same job ID).

### 7.6 Concurrency and locking [P]

- One move job per hub (as a source or a target); network jobs (`network/import`, `restore`, `reset`, channel change) answer `busy` while a job runs, and vice versa (the hub's job lanes, `docs/device-support.md:3125`).
- On A, devices in a job refuse `devices/remove`, OTA start, reconfigure and binding edits (`busy`) until released or aborted.
- A must have joining closed; B must not have an unrestricted window open (the job refuses to start, or closes it with the user's consent).

### 7.7 Rollback [P]

- Before `release`: `migration/abort` drops B's staged records and entries and A's marks. Nothing on air happened.
- After `left`: "return to A" is a move in the other direction with A's tombstone as the transfer document (A opens a targeted window for the IEEE; the device restores from A's own record with a configure run, because its tables were reset).
- After `done`: the move is complete; reversing it is a new move.

### 7.8 Routers with children and dependents [P]

The plan lists, from A's tables and maps:

- **Children** of the router (DIAG children, the passive map's parent links, `docs/network-map.md:13-32`): they lose their parent at the leave. A BDB end device that loses its parent runs the rejoin procedure ([BDB3.1] §10.1) and **may** come back through another A router, but whether and when it does is product behaviour, triggered for a sleepy device only by its own polls failing [U, measured by MV6]. The plan therefore assumes that each sleepy child of a moved router may need a user action (a button press or a power cycle near another A router) and lists those children with the router's prompt; children whose only known path is this router are flagged as likely to need it. A child with no other A router in range becomes unavailable on A.
- **Routes through it**: the mesh repairs; flagged as a coverage risk when the passive map shows devices whose only path crosses it.
- **Bindings into it** from devices that stay on A (a remote bound to the light): they cannot cross networks. Options shown: move the source too (the plan computes the closure of bindings and offers to add it), or accept the loss. Group bindings work only if the members stay on the same network as the remote.
- `Mgmt_Leave_req` keeps children (the hub's `RemoveChildren` false, `crates/hub-devices/src/zdo.rs:232`) [I]: children are never dragged along.

---

## 8. Metadata transfer

### 8.1 What travels [P]

The transfer document `zigbee-rs-hub/device-transfer` v1 (Appendix A §A.4) extends the import document's device entry (`docs/migration.md:240-290`) with a `hub` block. Rules per field:

| Data | Transfer | Rewrite on B |
|---|---|---|
| IEEE, fingerprint, node descriptor, endpoints, cached attributes (`persistent_value`) | yes | `nwk` comes from the join |
| `user_name`, `disabled` | yes | — |
| Area | in the document for non-HA consumers; in HA the device registry keeps it (§9) | — |
| `pinned` definition | yes | if pinned to a **user definition**, its zdef source travels too and is uploaded on B if absent (`definitions/upload`, `docs/device-support.md:3030`); a catalog definition B lacks is fetched on demand or reported |
| Hub `options` | yes | values are written to the device by the definition's configure on B |
| Entity overrides (name, enabled) | yes | same uids (§9) |
| Reporting overrides (`ReportSnap`) | yes | applied by configure (always runs: B is a new coordinator IEEE) |
| Configure state | no | configure runs again on B |
| Groups | yes (membership, names) | ID remap §8.3 |
| Scenes | names only | scene contents lived on the device and were cleared by the reset ([BDB3.0.1] §9.4); listed as not restored |
| Bindings | yes (hub's view of the device's table) | rewritten §8.4 |
| Hub automations | yes, when every uid they reference moves | §8.5 |
| OTA | policy and identity | a running OTA job blocks the move; B offers the update again if it has the image |
| GP device | sink record | §8.6 |
| Install-code key | sealed (§11.3), if A kept it | B's admission entry |
| Network/health statistics, last values, history | no | — |
| A's TCLK, network key, frame counters | **never** | — |

### 8.2 Restore order on B [P]

On the first authenticated frame after the join (as today's imported devices, `docs/migration.md:182-238`): adopt the staged record → identity reads → definition configure (binds to B's coordinator, reporting, IAS CIE enrolment with B's IEEE) → reporting overrides → group membership (mapped IDs) → device-to-device bindings → hub automations enabled → `done`. Sleepy devices are restored in their wake windows as today.

### 8.3 Groups [P]

- A group of A whose ID is free on B keeps its ID; if B already uses the ID for another group, B allocates a new ID and the plan shows the mapping. Group names travel.
- Remotes or switches bound to a group on A that stay on A lose the moved members; the plan lists them.
- In a merge, groups with the same name may be merged by the user.

### 8.4 Bindings [P]

| Source → destination | After the move |
|---|---|
| moved device → B's coordinator (A's coordinator on A) | re-created by configure on B |
| moved → moved (both in the same job) | re-created on B, destination IEEE unchanged |
| moved → a device staying on A | **lost** (cross-network); listed in the plan |
| staying on A → moved device | **lost** (A unbinds it to keep A's tables clean); listed |
| moved → group | re-created with the mapped group ID |

### 8.5 Hub automations [P]

A rule moves when all uids it references belong to moved devices or to B's existing devices (uids are hub-independent). A rule referencing devices that stay on A cannot run on either hub alone; it stays on A, is disabled, and is reported ("references a device moved to hub B"), suggesting an HA automation instead. Rule IDs that collide on B get a suffix.

### 8.6 Green Power devices [P]

A GPD is not a network member; it transmits on one channel, secured with its own key (or none). If B's network is on the GPD's channel, B writes A's sink record (`GP_SINK` record, ZRHP §9.3; `GP_SINK_TABLE_PUT` with "send GP Pairing AddSink", ZRHP §7.11) with A's last frame counter, and A removes its entry with "send GP Pairing RemoveGPD" (`GP_SINK_REMOVE`, flags bit0). No user action. Restrictions: §11.4. Otherwise the GPD is re-commissioned on B by its button procedure. EZSP/ZNP: not until their GP sink writes exist [U].

---

## 9. Home Assistant identity preservation

### 9.1 Facts [I]

- Entity `unique_id` and device identifier are hub-independent (`zb:<ieee>…`, §3.6). The same device on B produces the same identifiers, provided B resolves the same definition (pinned definition and user definitions travel, §8.1).
- The integration deletes registry entries on `device_removed` (§3.6); this loses entity IDs' registry entries, customisations and device IDs.

### 9.2 Design [P]

1. **Hub event**: A's `device_removed` gains `reason` (`removed`, `left`, `moved`) and, for `moved`, `to: {hub_id, name}` (an additive field, API minor bump). B's `device_added` gains `migrated_from: {hub_id, job}`.
2. **Integration on `device_removed {reason: moved}`**: remove the entity objects and stop tracking, but **do not** delete entity or device registry entries. Record a pending move `(device id → target hub_id, deadline)`.
3. **Integration on `device_added`** from config entry B for a device ID whose device registry entry belongs to config entry A:
   - if a pending move or `migrated_from` matches, **re-parent**: device registry `async_update_device(device_id, add_config_entry_id=B, remove_config_entry_id=A, via_device_id=<hub B device>)`; for each entity registry entry of that device `async_update_entity(entity_id, config_entry_id=B)`; then create B's entity objects, which find their registry entries by `unique_id`. Entity IDs, names, areas, labels, disabled/hidden flags and the device ID stay; the recorder continues the same entity IDs' history.
   - otherwise (both hubs claim the device, e.g. a misconfiguration): do not create duplicates; raise a repair issue "device claimed by two hubs".
4. **Ordering**: as orchestrator, the integration calls `migration/finish` on A before B's entities are created. For moves orchestrated elsewhere it accepts either order: B's `device_added` before A's `device_removed` waits (entities not created) until A drops the device or reports it `moved`, at most the job TTL.
5. **Grace**: a pending move that does not complete (B is not configured in this HA, or the device was lost) falls back to today's deletion after 24 h (configurable).
6. **Not in this HA**: if B is connected to another HA instance, A's HA deletes as today; the other HA creates new entries. Identity can only be preserved inside one HA instance.

The HA registry calls named above exist in Home Assistant core (`config_entry_id` on entity registry updates; `add_config_entry_id`/`remove_config_entry_id` on device registry updates) [U: to be verified against the integration's minimum version 2025.1, `ha:README.md:481-489`, in PR H2 of §13].

### 9.3 HA flow [P]

- **Options flow of hub A's config entry** → "Move devices to another hub": multi-select devices (search by name/area), pick the target hub among configured entries, show the plan (per device: method, user action needed, children, lost bindings, groups mapping, rules), confirm. Progress via `async_show_progress` and a persistent notification; per-device user prompts ("Hold the button of *Kitchen sensor* for 5 s now") as repair-style issues with a deadline.
- **Service** `zigbee_rs_hub.move_devices {source, target, devices, method?, dry_run?}` for scripts.
- **Hub web UI**: Devices › select › *Move to another hub…* with the grant or link-button flow (§7.2).

---

## 10. ZRHP extensions (summary)

Normative drafts, message layouts, capability bits, error codes, memory estimates and conformance notes are in the companion proposal in zigbee-rs. Summary:

| ID | Proposal | Verdict | Parity on EZSP / ZNP |
|---|---|---|---|
| Z1 | **Allow-list admission** (`JOIN_ALLOW_LIST` capability, `SEC_SET_ADMISSION`, `SEC_GET_ADMISSIONS`, `NWK_PERMIT_JOIN` flags bit2, deny reason appended to `EVT_DEVICE_JOINED`, capacity `admission_table`) modelled on `IEEELIST_JOIN` | Accepted | Emulated with per-device install/transient keys and the codes-only policy (§7.3) [U] |
| Z2 | **Deny entries** (quarantine a moved IEEE on A: refuse association and Trust Center rejoin, Remove-Device on a parent's Update-Device) | Accepted | EZSP/ZNP: association only (no per-EUI rejoin deny) [U] |
| Z3 | Auto-close the window when every listed device was authorized; only for windows whose entries are all install-code entries | Accepted (optional) | Host-side emulation |
| Z4 | **Touchlink initiator subset**: scan and identify on any NCP; reset to factory new only while the NCP has no network ([BDB3.0.1] §8.6 step 10); no Touchlink join | Accepted (P3, low priority) | Both have inter-PAN [U for our backends] |
| Z5 | zigbee-rs **device-side** ZCL Commissioning cluster subset (not a ZRHP message) | Accepted | n/a (device feature) |
| Z6 | Volatile config `0x000E tc_admit_secured_rejoins` (the existing zigbee-rs Trust Center setting, made switchable by the host for a key rotation) | Accepted | no equivalent exposed [U] |
| — | Leave hints, per-device channel moves, beacon-based "seen elsewhere" events, key/identity merge, device TCLK export for moves, Touchlink steal, Zigbee Direct now | Rejected | — |
| — | Joining-list distribution to routers; R23 TC swap-out | Deferred | — |

Host changes for Z1–Z6 are small: the ZRHP backend maps `allow` entries to Z1 when capability 28 is present; without it, only install-code devices can be moved with a restricted window (§7.3).

---

## 11. Security analysis

### 11.1 Assets and trust boundaries

Assets: A's and B's network keys, Trust Center link keys and frame counters; device-owned secrets (install-code keys, GPD keys); hub API tokens; the integrity of who is admitted to B. Boundaries: the LAN (the hub API is plain WebSocket on the LAN today [I: the integration builds `ws://` URLs, `ha:custom_components/zigbee_rs_hub/api.py:115`; TLS only where a proxy such as HA ingress adds it]), the radio, the HA host.

### 11.2 Network secrets [P]

- No network key, TCLK, or frame counter of A is part of a device move. B's network key reaches the device only through B's Trust Center over the air, protected as for any join.
- The well-known key is used on air only as for any ordinary join (Transport-Key under the key-transport key of the well-known key) unless an install-code key is known; this is the same exposure as `network/permit_join` today, but limited to the listed IEEE and a bounded window. A passive sniffer present at that moment learns B's network key, exactly as with any non-install-code join; devices with install codes avoid it.
- A's frame counters are untouched; B's NWK incoming counters for the device start fresh (the device keeps its outgoing NWK counter through the reset, [BDB3.0.1] §9.4, which B accepts as a new source).

### 11.3 The hub-to-hub channel [P]

- Credentials are scoped (grant) or pre-existing (orchestrator tokens); A's admin token is never sent to B (§7.2).
- Device-owned secrets in the transfer document are **sealed to B**: B's ephemeral X25519 public key travels **signed by B's identity key** (§7.2); A checks the signature against B's identity key and checks that it hashes to the target `hub_id` it was given (by the orchestrator's job, or the user through the grant flow), then encrypts the `secrets` object with a key derived by HKDF-SHA256 from the X25519 shared secret, bound to the job ID and both hub IDs, AEAD (AES-128-GCM). A relay or a LAN man-in-the-middle that only forwards messages cannot substitute its own key without B's identity key.
- **What this does and does not protect.** It protects against passive LAN observers and against an active relay that does not control which `hub_id` A is told to trust. An orchestrator holding both hubs' API tokens (HA, `hubctl`) is trusted by construction: it chooses the target `hub_id` and could read keys through `network/backup` anyway. With the grant flow the target `hub_id` comes from the user (B's UI shows its own `hub_id` and A's UI the requester's; the user confirms they match). A leaked install-code key would let an eavesdropper of the device's next join decrypt the Transport-Key and so learn B's network key, which is why sealing is mandatory for these fields and Phase 1 transfers no secrets at all (§13). TLS on the hub API remains desirable and is out of scope here.
- Replay: the job ID and a per-job nonce are bound into the AEAD; B accepts each job once.
- Logs never contain keys, codes or grant secrets (as ZRHP §13 requires for the NCP).

### 11.4 Green Power keys [P]

Only GPD keys that do not derive from A's network key are moved: individual out-of-the-box keys and derived individual keys. GPDs using the network key or a network-key-derived group key are re-commissioned on B (moving their key would disclose material derived from A's network key). Unsecured GPDs (level 0) move without a key; their weakness is unchanged (ZRHP §13).

### 11.5 Admission abuse [P]

- Spoofed IEEE: an attacker in radio range who knows the moved device's IEEE (it is visible on air) can associate first and be admitted under the well-known key during the window; it then holds B's network key. This is the exposure of any open window today, reduced to one IEEE and seconds-to-minutes. **Removing it does not undo the admission**: a Remove-Device or Leave is not a secure removal ([R22] §4.7.3.5; ZRHP §7.5), only a network-key rotation is. Mitigations: install-code keys wherever known (the Transport-Key is then useless to an impostor, and only then does "authorized" identify the real device); short windows; a fingerprint comparison (manufacturer, model, node descriptor against the transfer document) as a **heuristic** only, since an attacker controls those answers. On a mismatch, after the user confirms, B:
  1. re-arms the entry (replacing it clears its used state, companion §3.3) so the real device can still join, and keeps the window open;
  2. removes the impostor (`NWK_REMOVE_DEVICE`), knowing this alone excludes nothing;
  3. turns off the admission of secured rejoins by unknown devices for the rotation (zigbee-rs `trust_center_admit_secured_rejoins`, on by default, `zigbee-rs:zigbee-bdb/src/attributes.rs:207,297`; a ZRHP setting for it is proposed as companion Z6), so the removed impostor, which still holds the current network key, cannot come back by a secured rejoin before the switch;
  4. rotates the network key by **unicast only** (`SEC_ROTATE_NETWORK_KEY` mode 1). Broadcast rotation (mode 0) sends the new key under the current network key, which the impostor holds (ZRHP §7.5, "No unicast network key"). Unicast rotation sends each member the new key under that member's link key; for a member still on the default global link key (a legacy device, allowed by the default `tc_require_key_exchange` 0, ZRHP §7.1 config 0x000C) that is the well-known key again, so **the rotation does not exclude a listening impostor while any member holds the global link key**. The hub reports such members; excluding the impostor then needs those devices paired again with install codes or replaced.
- Denial of service: for an **install-code entry**, an attacker associating with the listed IEEE cannot decrypt its Transport-Key; it is removed at the delivery deadline (ZRHP §7.5) and the entry stays for the real device's retry. For a **well-known-key entry** the attacker can decrypt it, is authorized and uses up the entry; the real device's association is then refused (companion `deny_reason` 7, "entry already used"). The hub treats a refusal of a listed IEEE whose entry is used as an alarm: it raises the mismatch flow above (re-arm, remove, rotate) instead of waiting for a fingerprint check. NCP-side auto-close (companion Z3) is not used with such entries, so the attacker cannot also close the window.
- A rogue "target hub" needs A's grant or token; a grant only allows releasing the listed devices.

### 11.6 Touchlink reset abuse [P]

A Touchlink reset (companion Z4) factory-resets any Touchlink-capable device in proximity, including a neighbour's. The hub accepts it only for IEEEs in an active move job, only after a scan and an Identify the user confirmed, at most a few per minute, and logs each one. It is not reachable through a transfer grant.

### 11.7 Privacy

The DNS-SD TXT record carries a random hub ID and API version only. The transfer document contains names and areas; it travels only between authenticated parties and is not persisted on B beyond the job and the late-adoption window.

---

## 12. Failure modes

| Failure | Detection | Effect | Handling |
|---|---|---|---|
| Orchestrator disappears mid-job | B's job heartbeat | none on air if before release | B and A keep state; any orchestrator can resume by job ID; the job TTL ends it |
| B restarts during admission | B's job journal | NCP entries are RAM-only and dropped (ZRHP §7.5) | B replays entries and the window on resume (as install codes today, ZRHP §12.4) |
| A restarts after the leave was queued | A's persisted job mark | a sleepy device's queued leave is lost: today's removal state is runtime-only ("this run, not stored", `docs/device-support.md:547`) [I] | A persists `migrating`/`released` marks and re-queues the leave on start [P] |
| Device leaves but steers into a neighbour network | not on B by deadline | device off both networks | §5.11 prompt; return to A possible only after the user removes it elsewhere |
| Device rejoins A (A was open) | A's `EVT_DEVICE_JOINED` | stays on A | job `returned`; Z2 deny entries prevent it |
| Wrong device admitted (spoof) | fingerprint mismatch (heuristic); or the real device refused with `deny_reason` 7 | foreign device holds B's network key; with a well-known-key entry the real device is locked out | re-arm the entry, remove the impostor, disable unknown secured rejoins, unicast key rotation after user confirmation; ineffective while a member holds the global link key (§11.5) |
| Definition differs on B (other catalog version) | resolution diff | some uids change | plan shows the diff; user definitions travel; HA re-parent covers unchanged uids only |
| Group ID conflict on B | prepare | — | remap (§8.3) |
| B's store full | prepare | — | refuse before release (`storage full`) |
| Capacity: more than 8 devices | plan | — | waves |
| HA not connected to B | integration | identity not preserved | grace then delete as today (§9.2) |

---

## 13. Phased implementation plan (small PRs)

Each PR is independently reviewable; docs and tests in the same PR. "H" = hub, "Z" = zigbee-rs, "HA" = integration.

| # | Repo | PR | Depends | Proof |
|---|---|---|---|---|
| 1 | H | `hub/info.hub_id` (persisted), `device_removed.reason` (`removed`/`left`), API minor bump | — | unit tests |
| 2 | HA | Do not delete registry entries on `device_removed {reason: moved}`; re-parent on `device_added` (§9.2); repair issue for double claims | 1 | HA test harness with two config entries |
| 3 | H | Targeted admission over existing primitives: `network/permit_join.allow` on EZSP and ZNP, and on ZRHP capability 27 for install-code devices only (§7.3); host-side close after the admitted device is checked | — | simulated NCPs (ZRHP sim, EZSP/ZNP mocks) |
| 4 | H | Transfer document v1 (export of `DeviceSnapshot` user parts, groups, bindings, rules, OTA policy) + `migration/plan` + `migration/export` (read-only) | 1 | golden documents |
| 5 | H | Target side: `migration/prepare`, `migration/admit`, staged records, join adoption, restore order (§8.2), late adoption | 3, 4 | scenario tests on the simulated backends |
| 6 | H | Source side: `migration/release` (leave / await user), tombstones, `migration/finish`, `migration/abort`, `device_removed {reason: moved, to}` | 4 | scenario tests |
| 7 | HA | Orchestrator: options flow, `move_devices` service, progress and prompts | 2, 5, 6 | HA harness + simulated hubs |
| 8 | H | Group ID remap, binding rewrite, automation split (§8.3–8.5) | 5 | unit + scenario |
| 9 | Z | ZRHP Z1 + Z2 (+ Z3, Z6) in the spec, `zigbee-zrhp` codec and vectors, NCP implementation | — | vectors, NCP over mock MAC |
| 10 | H | ZRHP backend uses Z1/Z2 when capability 28 is present (never bit2/bit3 without it), Z6 for the spoof response, `deny_reason` 7 alarm | 3, 9 | simulated NCP, impostor scenario |
| 11 | H | Hub identity key, transfer grants (challenge-response), link-button grant, DNS-SD service, signed-ephemeral sealing, install-code key retention | 6 | unit, fuzz of the grant parser, seal tests with a substituted key |
| 12 | H | GP sink transfer (ZRHP) | 5 | simulated NCP |
| 13 | Z | Z4 Touchlink initiator subset (spec, codec, NCP; reset only without a network) | — | mock MAC, then hardware |
| 14 | H | Touchlink scan/identify in the planner; reset through an auxiliary off-network NCP (§5.4, §11.6) | 13 | hardware |
| 15 | Z | Z5 Commissioning cluster subset in zigbee-rs devices; planner uses it | — | runtime tests, hardware |
| 16 | H | Merge planner (waves, §6) | 5–8 | scenario tests |

Phases: **P1** (1–7): moves of ordinary devices with HA identity, no secrets transferred. **P2** (8–12): full metadata, scoped grants, install-code and GP keys, native ZRHP allow-lists. **P3** (13–16): Touchlink fallback, deterministic zigbee-rs devices, merges.

---

## 14. Test and HIL plan

### 14.1 Host and simulation [P]

- Transfer document round trips (A export → B prepare) with golden files; schema evolution tests.
- Scenario tests on the simulated backends: allow-list admits only the listed IEEE, refuses others; window refresh and close (host-side close for well-known-key entries, NCP auto-close only for install-code entries); a consumed entry refusing the real device and its re-arm; never bit2/bit3 without capability 28; leave → join → restore; deadline → limbo → return to A; restarts of A and B at every state.
- HA harness: two config entries, re-parent preserves entity IDs, device ID, area, customisations; both event orders; grace deletion.
- Security: grant scope enforcement; sealed-secret AEAD failure handling; no key material in logs (grep in tests).

### 14.2 Hardware (lab) [P]

Hubs: Thread BR S3 hub (ZRHP), SONOFF ZBBridge-PR2 hub (ZRHP), SONOFF Dongle Max (EZSP backend on the Linux hub), ESP32-S31 hub (ZRHP). Devices: EK2703A (EFR32MG24 zigbee-rs router; install-code capable), ESP32-C5 and ESP32-H2-Zero with zigbee-rs firmware as router and sleepy end device, plus whatever commercial devices are at hand. A sniffer capture is required for every security-relevant gate.

| Gate | Setup | Evidence |
|---|---|---|
| MV1 | Thread BR → PR2 (ZRHP → ZRHP), EK2703A router, M1 | Leave on A's channel; association and Transport-Key on B's; B refuses a second, unlisted router reset in the same window (`EVT_DEVICE_JOINED` decision 1, no Transport-Key on air); HA entity IDs and device ID unchanged |
| MV2 | Same, H2-Zero sleepy end device, M2 | user reset; A reports the leave; B admits; reporting restored |
| MV3 | Dongle Max (EZSP) → S31 (ZRHP) and back | cross-backend allow-list emulation on EZSP; same as MV1 |
| MV4 | Install-code device (EK2703A with a known code) | B's entry carries the install-code key; no well-known-key Transport-Key on air |
| MV5 | Race: a third network (any hub) open on a primary channel | the job's active scan reports it; with M6 on a zigbee-rs device the device ignores it |
| MV6 | Router with a sleepy child (H2-Zero under EK2703A on A) | child re-parents on A; plan's warnings match |
| MV7 | Return to A after a forced limbo (B powered off after the leave) | device back on A with its metadata |
| MV8 | Merge: two small networks (≥ 2 routers, ≥ 2 end devices each) | waves complete; groups remapped; lost bindings reported |
| MV9 | Touchlink fallback (after Z4): an auxiliary ESP32-H2-Zero NCP with no network next to a Touchlink-capable bulb on A | scan and identify from B's NCP; reset only from the off-network NCP; whether the bulb accepts it while on A's network is recorded, not assumed |
| MV10 | GP sink transfer on the same channel (a GPD with an individual key) | GPD frames accepted by B, refused by A |
| MV11 | Impostor: a zigbee-rs router given the moved device's IEEE associates first, with a well-known-key entry and then with an install-code entry | well-known key: impostor admitted, real device refused with `deny_reason` 7, hub alarm, re-arm/remove/unicast rotation, impostor excluded only when no member is on the global link key (sniffer); install code: impostor removed at the delivery deadline, real device admitted |

Not covered by the lab today: R23 devices with DLK, Zigbee Direct, EZSP/ZNP Touchlink [U].

---

## 15. Open questions

0. ZRHP §7.5 forbids well-known-key admissions in an install-codes-only window; should the hub move devices without install codes on ZRHP NCPs before Z1 ships (no restricted window, i.e. an ordinary window), or wait for Z1?
1. Is the HA integration the default orchestrator, with the hub UI flow (grant/link button) in P2, or should both land in P1?
2. Tombstone and late-adoption windows (7 days each): acceptable for the 4 MB hubs' store budget (`docs/device-support.md` §16)?
3. Should A keep install-code keys of joined devices by default (encrypted at rest), or only on request?
4. Hub automations that span both hubs: disable on A and suggest HA (as proposed), or allow cross-hub rules later?
5. Default for routers: M1 (remote leave) first, or always M2 with a prompt? M1 risks the neighbour race; M2 needs the user.
6. Should B show a fingerprint confirmation step before `done` (spoofing, §11.5) or only on mismatch?
7. Do we want the joining-list distribution to routers (`Mgmt_NWK_IEEE_Joining_List_rsp`) for sub-GHz readiness, or keep it deferred?
8. Merge survivor rule: most routers, most devices, or user choice only?

---

## 16. References

- [R22] Zigbee Specification, document 05-3474-22 (2017): §2.4.3.3.5 Mgmt_Leave_req; §2.4.3.3.11 / §2.4.4.4.11 Mgmt_NWK_IEEE_Joining_List; §3.4.4 Leave command, §3.4.4.3.1 options; §4.4.4 Remove Device services; §4.6.3.2.1–4.6.3.2.2 Authorization (router and Trust Center operation); §4.7.3 Trust Center policy values (Table 4-33, `allowJoins`, `useWhiteList`); Annex D.9.1.2 and Table D-4 (joining list, policy, expiry).
- [R23] Zigbee Specification, document 06-3474-23 (R23.2): §3.4.14 Network Commissioning Request; §3.6.1.10.4 and §4.7.4 Trust Center Swap-out.
- [BDB3.0.1] Base Device Behavior Specification v3.0.1, document 16-02828-012: §6.3.4 Touchlink pre-configured link key; §8.2 network steering for a node not on a network; §8.6–8.7 Touchlink; §9.1–9.5 resets; §10.1 install codes; §10.3.1–10.3.2 Trust Center admission.
- [BDB3.1] Base Device Behavior Specification v3.1, document 22-65816-030: §5.6.3 join policy (`IEEELIST_JOIN`); §5.6.4 DLK; §9.9 Device interview; §10.1 rejoin.
- [ZCL8] Zigbee Cluster Library rev. 8, document 07-5123-08: §13.2 Commissioning cluster (§13.2.2.2.1 Startup Parameters, §13.2.2.3.1 Restart Device); §13.3 Touchlink commissioning.
- [ZD1.1] Zigbee Direct specification v1.1, document 20-27688-041.
- ZRHP: `zigbee-rs:docs/book/src/advanced/host-protocol.md` §6.6, §7.2, §7.5, §7.11, §9.3, §12.4, §13.
