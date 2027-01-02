**English** | [Русский](device-support.ru.md)

# Device support: generic ZCL, declarative definitions, self-description, Green Power

Design specification of 2026-11-19, with the user's decisions D1–D25
(D24 and D25 added later). All open questions of the drafts are decided.
Most of it is implemented and the text is kept up to date with the code:
the definition format (sections 3.2–3.3, 6–9, 12.1, 13.3, 14.4) in
`crates/zdef` and `crates/zdefc` ([`zdef.md`](zdef.md)); the device and
entity engine (3–5, 10–13) in `crates/hub-devices`
([README](../crates/hub-devices/README.md)); the catalog, storage and the
WebSocket API (9, 14, 16) in `crates/hub-app` and `crates/hub-web` (API
version 1.21; each addition names the version that brought it). Not
implemented: the WASM hook (6.9, reserved only). Sections 17 and 18 mix
measurements with the test plan. Code fragments are illustrations, not
APIs, except where they name those crates.

Scope: how the hub turns joined Zigbee and Green Power devices into
entities, without reflashing the hub for new devices. The spec was written
for the ESP32-S3 hub with its ZRHP NCP; the same engine runs on every
image and coordinator backend (ZRHP, EZSP, ZNP:
[coordinator-boundary.md](coordinator-boundary.md)), so "NCP" and ZRHP
event names below stand for the backend's equivalent events. It covers
the three support tiers, the definition format (YAML source, CBOR on the hub),
the expression language, Tuya EF00, the zigbee-rs self-description protocol,
Green Power, the entity model and its 1:1 mapping onto Home Assistant, the
WebSocket API surface, storage budgets, the zigbee-herdsman-converters
generator with measured coverage, testing, and open questions.

Sources and conventions:

- ZRHP = the zigbee-rs host protocol, `docs/book/src/advanced/host-protocol.md`
  in faronov/zigbee-rs (cited as "ZRHP 7.11" etc.). GP NCP state:
  `docs/book/src/advanced/green-power.md` there ("GP doc").
- ZCL = Zigbee Cluster Library revision 8. Cluster and attribute IDs below were
  checked against the zigbee-reference knowledge base and zigbee-herdsman
  (`zspec/zcl/definition/cluster.ts`).
- zhc = zigbee-herdsman-converters (MIT). Device facts cite the zhc source file
  and model; the coverage numbers in section 17 were measured on zhc 26.130.0
  (the newest npm release on 2026-11-19; git master was 26.134.0, whose
  sources were used for the examples).
- Hex IDs are `0xHHHH`. "Hub" is the S3 application, "NCP" the H2 running the
  zigbee-rs coordinator NCP.
- Normative words (must, should, may) apply to the hub implementation.

## Contents

1. [Decisions and goals](#1-decisions-and-goals)
2. [Architecture](#2-architecture)
3. [Device lifecycle: interview, match, entities](#3-device-lifecycle-interview-match-entities)
4. [Entity model and the Home Assistant mapping](#4-entity-model-and-the-home-assistant-mapping)
5. [Tier a: generic ZCL](#5-tier-a-generic-zcl)
6. [Tier b: declarative definitions](#6-tier-b-declarative-definitions)
7. [Expression language](#7-expression-language)
8. [CBOR encoding, versioning and hashing](#8-cbor-encoding-versioning-and-hashing)
9. [Catalog: banks, signatures, on-demand fetch, OTA, user definitions](#9-catalog-banks-signatures-on-demand-fetch-ota-user-definitions)
10. [Tuya EF00](#10-tuya-ef00)
11. [Example: an Efekta-style settings device](#11-example-an-efekta-style-settings-device)
12. [Self-description for zigbee-rs devices](#12-self-description-for-zigbee-rs-devices)
13. [Green Power devices](#13-green-power-devices)
14. [WebSocket API surface](#14-websocket-api-surface)
15. [Boundary to a Home Assistant integration](#15-boundary-to-a-home-assistant-integration)
16. [Storage and RAM budgets](#16-storage-and-ram-budgets)
17. [herdsman generator and measured coverage](#17-herdsman-generator-and-measured-coverage)
18. [Testing strategy](#18-testing-strategy)
19. [Open questions](#19-open-questions)
20. [Appendix: measured sizes of the examples](#20-appendix-measured-sizes-of-the-examples)

---

## 1. Decisions and goals

User decisions (2026-11-19) this spec implements:

| # | Decision |
|---|---|
| D1 | Three tiers, none needs a hub reflash: **(a)** generic ZCL auto-exposure with automatic reporting and bindings (ZHA-like, no definition data); **(b)** declarative device definitions (data, not code) matched on manufacturer/model and fingerprints, with manufacturer-specific attributes, Tuya EF00 datapoints, custom commands/events and a small bounded expression language compiled to bytecode; **(c)** definitions are authored in YAML, compiled to deterministic, schema-versioned, content-hashed CBOR; a generator translates the declarative part of zigbee-herdsman-converters with a coverage report. |
| D2 | WASM plugins are a later option. The format reserves a hook (8.5, 6.9); this spec does not define it. |
| D3 | The hub stores a curated catalog in the converter bank (2 × 256 KiB on 4 MB, A/B with atomic switch). Definitions for unknown devices are fetched on demand from a signed definitions repository. User definitions uploaded through the WebSocket API take precedence over built-ins. |
| D4 | zigbee-rs devices describe their own settings and entities over the air (self-description), so the hub needs no external definition for them. |
| D5 | The entity model maps 1:1 onto Home Assistant platforms, device classes, units, state classes and entity categories, so a later HA custom integration over the WebSocket API is a thin bridge. |
| D6 | Green Power devices (switches and sensors) are first-class: identity, generic GP tier, declarative GP definitions, commissioning through the WebSocket API. The NCP runs the GP sink (`NCP_SINK`); the hub handles the GPD commands. |
| D7 | Budgets: ~150–300 B per simple definition; ~1 600–2 000 compressed definitions per 256 KiB bank; definitions loaded lazily per device; the index in PSRAM. |

User decisions (2026-11-19, second batch), answering the first draft's open
questions:

| # | Decision | Where |
|---|---|---|
| D8 | **Manufacturer code 0x6D6B for everything zigbee-rs**: Zigbee devices (Node descriptor, manufacturer-specific frames), Green Power devices (Manufacturer ID), the self-description and settings clusters. It replaces the 0x1234 placeholder of the zigbee-rs products. 0x6D6B is **not registered with the CSA** (it is not in zigbee-herdsman's `ManufacturerCode` table, checked 2026-11-19); it is already used as GP Manufacturer ID by DIYRuZ FlowerX GP and EfektaLab BGT1 GP. **CSA registration is not planned** (D17). Caveat that remains: the CSA could assign 0x6D6B to another member at any time; frames with this code would then be ambiguous for stacks that key behaviour on the code (the hub itself keys self-description on cluster 0xFC6B plus a valid SchemaFormat, 12.3, and GP models on Manufacturer ID + Model ID, so it would only need catalog entries for such a device). Cluster IDs: Device Schema **0xFC6B**, zigbee-rs Settings **0xFC6C** (12.2). | 12, 13.3 |
| D9 | **Definitions repository `faronov/zigbee-rs-definitions`**, separate from the hub. The catalog (bank files, manifest, index shards) is published as **GitHub Releases** assets. The Ed25519 signing key lives in that repository's **GitHub Actions secrets**; the user owns it. | 9.3, 9.4 |
| D10 | **64 KiB local-definition area** on 4 MB boards (user uploads, fetched definitions, self-description schemas); free space in `hubdata` becomes 160 KiB. | 9.2, 16.1 |
| D11 | **Self-description above the catalog**; a catalog definition can still demote a known-buggy firmware (`self_description: under` / `ignore`). | 3.3, 12.5 |
| D12 | **4 MB bank curation by popularity, fully translated definitions only** (no partial definitions in the bank). | 17.2 |
| D13 | **Vendor template order: Hue light, then Lumi, then Tuya specifics** (schedule codecs, time-sync variants). | 6.6, 17.4 |
| D14 | **GP sink security level stays 0x00**, with a UI warning on every GPD that is commissioned unsecured (or below its definition's `security_min`). | 13.1, 13.7 |
| D15 | **YAML is compiled client-side** (`zdefc` CLI and its WebAssembly build in the UI); **the hub accepts CBOR only**. | 14.4 |
| D16 | GP facts from the user's ZHA quirks become definitions (FlowerX GP, BGT1 GP, zigbee-rs GP sensor and switch), and the **GP model-ID space under 0x6D6B** is tracked in an allocation table. Every accepted GP report refreshes `last_seen` and the entity states even if the values are unchanged. | 13.3, 13.6 |

User decisions (2026-11-19, third batch), closing the remaining questions:

| # | Decision | Where |
|---|---|---|
| D17 | **No CSA registration of 0x6D6B is planned.** The collision caveat of D8 stays documented. | D8, 12.2 |
| D18 | **Popularity for the 4 MB curation = model mentions in Zigbee2MQTT / ZHA GitHub issues**, counted by `tools/herdsman-coverage/popularity.py` (method in 17.2). | 17.2 |
| D19 | **FlowerX GP / BGT1 GP report intervals are unknown**: they keep the 25 h unavailability default for GP sensors; any definition can set `gp.report_interval_s` or `device.availability.timeout_s` to change it. | 4.6, 13.6 |
| D20 | **8 MB layout approved**: banks 2 × 576 KiB, local definitions 128 KiB. | 16.2 |
| D21 | The other proposals of the drafts are accepted: on-demand fetch on by default (with a setting); availability defaults of 4.6; zhc expose property names as entity keys; the HA integration's domain and distribution are decided when it is built. | 4.6, 9.3, 15, 17.2 |
| D23 | **GP bindings (2026-11-19):** a GPD button or command can be bound to a device endpoint or a group with a ZCL command and payload. Two executors were decided, one per binding; so far only (b) is offered: **(a) on-device**, programmed into a target that is a GP sink with CT-based commissioning and a Translation Table (gpsFunctionality bits 11 and 18) through ZRHP remote GP provisioning (GP Pairing Configuration + GP Translation Table Update); **(b) hub-side virtual binding**, the hub turning the NCP's `EVT_GP_FRAME` into ZCL commands to any light or group, including proxy-only lamps. Listing, removal, persistence in `hubdata`; GP event entities always still fire. | 13.8, 14.5 |
| D22 | **Source formats (2026-11-19):** the canonical form in the definitions repository is **strict YAML 1.2** (core schema); `zdefc` also accepts **JSON, JSONC and JSON5** (one data model, one JSON Schema, identical CBOR). JSON5 is the alternative for authors who prefer explicit typing: it has comments, hexadecimal numbers and no implicit booleans. Catalog CI normalises contributed JSON/JSON5 files to the canonical YAML. | 6.1, 14.4 |
| D24 | **S3 layouts (2026-11-20):** 8 MB boards are the product (two 3 MiB app slots, A/B OTA, `hubdata` 1 920 KiB); 4 MB samples get a development layout (one 2 944 KiB app slot, no OTA, `hubdata` 1 MiB holding the 896 KiB areas of 16.1); no 1.5 MiB app target. | 16.1, 16.2, 16.5 |
| D25 | **S3 safeboot layouts (2026-12-01; supersedes D24's slots):** both flash sizes get an updater in `factory` and one app slot (docs/safeboot.md): 4 MB (the boards people have: N4R8, N4R2): updater 832 KiB, app 2 944 KiB, `hubdata` 256 KiB (journal 128 KiB, catalog on demand only, no banks, no web tools), no core dump partition, no TLS in the hub; 8 MB: updater 1 MiB, app 4 MiB, `hubdata` 2 944 KiB (the 1 920 KiB map, the journal's 192 KiB extension, the device OTA store 1 MiB). | 16.1, 16.2, 16.5 |

Design goals derived from these:

- **One entity runtime, three sources of entities.** Generic rules,
  definitions and self-descriptions all produce the same entity records
  (section 4). There is no second code path per tier.
- **Data never runs unbounded code.** Every computation in a definition is
  either a built-in behaviour selected by name from a closed, versioned set,
  or a verified bytecode expression with a static size and step bound.
- **Stable identities.** An entity's unique ID depends only on the device
  identity, endpoint and entity key, never on which tier produced it, so a
  catalog update, a new definition or a firmware update does not orphan HA
  entities.
- **Forward compatible.** Definitions carry the schema version and the
  hub features they need (`requires`); an older hub skips what it cannot
  run and falls back to the next layer instead of misbehaving.

Non-goals (v1): arbitrary JavaScript, porting herdsman's custom converters
one by one, Zigbee Light Link touchlink, hub-side automations beyond what
event entities need (GP bindings, D23, are a bounded binding table, not a
rule engine), an HA integration itself (only its boundary, 15). Two of
them came later outside this spec's v1: local automations (14.8) and the
Home Assistant integration (its own repository, 15).

## 2. Architecture

```text
                    ESP32-S3 hub application
 +---------------------------------------------------------------------+
 |  WebSocket JSON API (14)          catalog OTA / fetch (9)           |
 |      |   ^ state/events                ^                            |
 |      v   |                             |                            |
 |  +----------------+   resolve   +--------------+   load   +--------+ |
 |  | Device manager |-----------> |  Resolver    |--------->| Def.   | |
 |  | (registry,     |  fingerprint|  (3.3 layers)|  lazily  | store  | |
 |  |  interview,    |<----------- |              |<---------| (16)   | |
 |  |  availability) |  resolved   +--------------+   CBOR   +--------+ |
 |  +----------------+  entity set        |                            |
 |      |   ^                              v                           |
 |      v   |                     +-------------------+                |
 |  +----------------------+      | Entity runtime    |  bytecode VM   |
 |  | ZCL / EF00 / GP codec |<--->| (bindings, value  |  (7), named    |
 |  | (frames <-> values)   |     |  transforms, state)|  codecs (6.6)  |
 |  +----------------------+      +-------------------+                |
 |      |   ^                                                          |
 |      v   | ZRHP v1 (UART 460 800): APS_DATA_REQUEST / EVT_APS_DATA_  |
 |          |   INDICATION, ZDO over APS, EVT_DEVICE_*, GP_* / EVT_GP_* |
 +----------|----------------------------------------------------------+
            v
       ESP32-H2 NCP: Zigbee PRO coordinator + Trust Center + GP combo
       (proxy, NCP sink, TempMaster)
```

Responsibilities:

| Component | Does | Does not |
|---|---|---|
| NCP (ZRHP) | Network, security, APS, ZDO server, GP sink (commissioning, security, counters, de-duplication, Sink Table) | Interpret ZCL application payloads; translate GPD commands (no translation endpoint, ZRHP 7.11) |
| Device manager | Device registry, interview, fingerprint, availability, sleepy-device send queue, configure (bind/report) | Know device-specific behaviour |
| Resolver | Choose and merge layers (generic, catalog, self-description, user) into one resolved entity set per device | Talk to devices |
| Entity runtime | Decode frames into entity states, encode commands, run expressions and named codecs, keep last state | Store definitions |
| Definition store | Banks, index, local definitions, self-description cache, signature checks | Decide precedence |

Two rules keep this bounded on the S3:

1. Definitions are **resolved and compiled once per device** (at join, at
   boot from the persisted resolution, and when a layer changes). The runtime
   then works on small per-device tables; the CBOR is dropped.
2. Frame dispatch is table-driven: `(ieee, endpoint, cluster, attribute or
   command)` → list of entity bindings. No per-frame search through
   definitions.

## 3. Device lifecycle: interview, match, entities

### 3.1 Join and interview (Zigbee devices)

Triggered by `EVT_DEVICE_JOINED` with `decision` admitted, by an unknown
`Device_annce` (forwarded as `EVT_APS_DATA_INDICATION`, ZRHP 7.2), or by a
user "re-interview" request. On the ZRHP backend a new device (a join or a
trust center rejoin, not a secured rejoin: that device holds the network
key) is listed at its join but interviewed once the trust center has seen
it use the network key: `EVT_DEVICE_AUTHORIZED` (the zigbee-rs NCP since
0.1.5 sends it at the device's first authenticated Device_annce, for
legacy devices that never exchange a link key too), the device's own
Device_annce, or 5 s after the join for older NCPs (as zigbee-herdsman's
ZRHP adapter). On EZSP the interview starts at the join, as before.

| Step | Request (over `APS_DATA_REQUEST`, ZDO on profile 0) | Stored |
|---|---|---|
| 1 | Node_Desc_req | logical type, manufacturer code, MAC capabilities (RxOnWhenIdle), max buffer sizes |
| 2 | Active_EP_req | endpoint list |
| 3 | Simple_Desc_req per endpoint, the GP endpoint 242 last | profile, device ID, version, input and output clusters; 242 (a GP proxy, profile 0xA1E0) is kept for matching only (zigbee-herdsman-converters' fingerprints list it): GP-profile endpoints get no entities, binds or reporting, and a failure on 242 does not make the interview partial |
| 4 | Basic (0x0000) Read Attributes on the first endpoint with Basic, one attribute per request as zigbee-herdsman reads them (old Xiaomi devices do not answer a read of several): the identity first, 0x0005 ModelIdentifier, 0x0004 ManufacturerName, then the optional 0x0007 PowerSource, 0x0000 ZCLVersion, 0x0001 ApplicationVersion, 0x0002 StackVersion, 0x0003 HWVersion, 0x0006 DateCode, 0x4000 SWBuildID (UNSUPPORTED_ATTRIBUTE tolerated; a failed optional read, or a Default Response instead of the answer, does not make the interview partial) | identity strings and versions |
| 5 | Resolve (3.3) with what is known so far | candidate definition |
| 6 | Definition-requested reads (e.g. Tuya "magic packet", 10.4) | — |
| 7 | If a server cluster is the zigbee-rs Device Schema cluster (12): read the schema hash, fetch the schema if not cached | self-description |
| 8 | Final resolve, materialize entities (4), configure (5.3): binds, reporting, initial reads, IAS enrollment | resolved entity set, configure hash |

In the opposite direction, a device can read the hub endpoint's Basic
ZCLVersion (8), PowerSource (unknown) and Time attributes. The IKEA
E1524/E1810 (`TRADFRI remote control`) also gets ApplicationVersion (99, as
from Zigbee2MQTT: after a low version it is said to send arrow clicks instead
of hold and release; not verified on a device). The hub returns
`UNSUPPORTED_ATTRIBUTE` for each attribute it does not serve, including
manufacturer-specific reads, rather than leaving the device waiting.

Sleepy end devices (Node descriptor RxOnWhenIdle = 0) are awake for a few
seconds after joining; steps 1–8 run back to back with
`APS_DATA_REQUEST.tx_options` bit5 (extended timeout). What does not finish
is kept in a per-device **pending queue** and sent when the device next talks
to the hub, like herdsman's `sendPolicy: "queue"`: any frame from it counts
(a report, a command it sends to a group or broadcasts, a ZDO answer, its
Device_annce, a Poll Control Check-in, 5.3), and so does its rejoin (the
coordinator's join event) and, on a zigbee-rs NCP that reports them, its
data polls (below). Settings writes from the UI to sleepy devices
use the same queue; the entity shows the requested value as `pending`
until the write response arrives, and a binding or group request shows
`queued` until it is sent (the web UI says "press a button on the device
to wake it" while a sleepy device's interview or binding table read
waits). A request that times out or is not delivered goes back into the
queue for the device's next frame, so its tries are wake-ups: a sleepy
device's request is sent at most 6 times for the Node descriptor, twice
for the endpoint list, a Simple descriptor and each Basic attribute (the
counts of zigbee-herdsman's interview), 3 times for anything else (as to
a mains device), then it fails like any other (the step is skipped,
configure records the failure, the binding table read ends with its
error). A command that would do something else when done twice is not
repeated once the radio took it, whatever the device: Toggle, Move and
Step, a thermostat's Raise/Lower and manufacturer-specific commands. The
device may have done it although its ACK or answer was lost, so the
command fails with `not_delivered` or `timeout`. A device that rejoined under a new short address (its join, its
Device_annce, or a frame with its IEEE from the new address) gets what
waited for it there, the ZDO descriptor requests with the new address of
interest. Otherwise the hub hears only frames: a device whose uplinks the
NCP does not pass on (groupcasts to a group the coordinator is not a
member of, e.g. an IKEA E1524/E1810 remote with firmware before 2.3.075,
which sends its presses to a group; data polls, below) is never seen awake.

**Data polls (ZRHP, zigbee-rs NCP images after 0.1.3).** A sleepy device
is reachable right after it polls its parent (MAC Data Request). An NCP
that offers `EVT_CHILD_POLL` (capability bit 25) reports the polls of its
own children once the hub asks for them (`host_caps` bit 4, set in a
second `SYS_NEGOTIATE` of the session when the first answer shows the
capability: an NCP without it, 0.1.3 and EmberZNet, never gets the bit).
The hub takes a report as a frame from the device: seen
(`last_seen`, available), awake for 5 s, and its queue goes out at once (to
the short address it polled from); the hub hands the NCP one of the
device's frames at a time, the next once the NCP reported the previous
one delivered or not, and the NCP holds it for the device's next poll. A
report whose ACK had Frame Pending set (the NCP is delivering a frame to
the device) sends nothing. A sleepy device's request
the NCP still holds is never sent again: its response timeout (20 s) runs
from its delivery, so a device that polls every 30 s or more gets it once. A device that polls but rarely sends (a SONOFF SNZB-01
button) gets its configure and reads without a press. Reports are hints:
the NCP sends at most one per child every 2 s (or when its ACK's Frame
Pending changes) and 10 per second in all, tracks 32 children, and does
not see the polls of children of other routers; frames still go out at any
frame from the device, and the End Device Timeout (`EVT_DEVICE_LEFT`)
stays the liveness authority.

Basic attributes are learnt from any Read Attributes Response or Report
Attributes of the device, not only the interview's reads: an interview
read stores what it got, any other frame (Xiaomi devices report their
ModelIdentifier unasked) only fills what is unknown; strings end at a NUL.
A device whose endpoint list is unknown (Active_EP_req failed) gets a stub
endpoint (device ID 0xFFFF, no clusters but Basic once Basic frames came
from it) for each endpoint it sends from, as zigbee-herdsman creates
endpoints on the fly: the Basic reads find it; stubs give no entities, a
Simple descriptor replaces them, and a resumed interview asks for theirs.

A device whose interview cannot complete gets tier-a entities from what is
known (for example only the Node descriptor and Simple descriptors) and a
`interview: partial` flag; resolution reruns when more is learned. When it
next rejoins or announces itself (the coordinator's join event, or its
`Device_annce`: the moment a sleepy device is awake) the hub resumes the
interview asking only the answers it lacks (the Node descriptor, the
endpoint list, the Simple descriptors it has not got, then the Basic reads
again), so a failure then loses nothing it knew; descriptors are replaced
only by a successful answer, and the user's names and settings stay. Then
it resolves and configures as after a join. At most 5 times per device and
hub run (not stored: a restart allows as many again), the first at once,
the next ones at least 10, 20, 40 and 80 min after the previous one however
often it announces; `devices/reinterview` starts over and resets the count.
A rejoin during an interview sends its current step again only when no
request of it is in flight to the device's current address.
`devices/diagnostics` counts the resumptions (`interview_resumes`). A
complete interview is never resumed.

A device imported from another coordinator's records (`network/import`,
[`docs/migration.md`](migration.md)) is resolved from the imported
fingerprint without an interview and shows `interview: imported` until it
is first heard from; then the configure is taken as done (the same
coordinator IEEE) or runs again (another), and a record without
endpoints is interviewed.

New firmware changes Basic 0x0006 DateCode and 0x4000 SWBuildID, which
definitions and white labels may match (`date_code`, `sw_build`). After an
OTA upgrade (the OTA server sees the device run its target image, 14.11)
and on a rejoin (Device_annce; at most once an hour after the last read)
the hub reads both again, like Zigbee2MQTT after an upgrade; when they
changed it stores the fingerprint and re-resolves the device (3.4).

**Xiaomi (`lumi.*`) devices.** Old Xiaomi end devices (the WXKG01LM
button, `lumi.sensor_switch`) answer an interview's ZDO and Basic requests
poorly or not at all, but report their ModelIdentifier unasked: after
joining and when the button is held until the LED blinks (which also
rejoins it). The hub completes their interview from it, as
zigbee-herdsman's `interviewQuirks` and zigpy's `XiaomiQuickInitDevice`
do. A model of the hub's table (exact match, from zhaquirks' signatures:
`lumi.sensor_switch` WXKG01LM, endpoint 1, profile 0x0104, device 0x0104,
server 0x0000 0x0003 0x0019 0xFFFF, client 0x0000 0x0004 0x0003 0x0006
0x0008 0x0005 0x0019; `lumi.sensor_magnet` MCCGQ01LM, the same with server
0x0000 0x0003 0xFFFF 0x0019; `lumi.sensor_motion` RTCGQ01LM, server 0x0000
0xFFFF 0x0019 0x0003, client 0x0000 0x0019 0x0003 0x0004 0x0006 0x0008
0x0005) as soon as a step of its interview has failed
once (a timeout, before or after the model arrived); any other `lumi.`
model once a step finally fails (its tries spent), with the stub endpoints
it sent from. What the interview did not learn is filled in (manufacturer
`LUMI`, code 0x1037; without a Node descriptor an end device, asleep when
idle; battery unless the MAC says mains), the table's endpoints replace
missing descriptors, the device resolves and the interview is done:
`partial`, with `interview_quirk: "lumi"` in `devices/diagnostics` (this
run), so its next rejoin resumes the real interview, which may refine it.
Not when the resolution needs IAS enrollment, or binds or reporting a
definition asks for: the interview then goes on. Lumi devices get no binds
and no reporting configuration a definition does not ask for (5.3), and
no DateCode/SWBuildID re-read on a rejoin (after an OTA upgrade and as an
imported device's probe they are read). On the receive side, Basic 0xFF01 and
0xFF02 come with any manufacturer code (often a bogus 0x1234) and are taken
as standard attributes; Report Attributes frames are parsed leniently
(records before a malformed one are kept, a tail too short for a record is
ignored, a 0xFF01/0xFF02/0xFCC0 0x00F7 struct typed as a character string
with a length byte one off is an octet string, the length taken that leaves
a parsable rest, as zhaquirks does); a ZCL-structure 0xFF02 binds by element
index (`struct: {…, tag: 1}`: the WXKG01LM's battery voltage, mV). A
button's reports of its On/Off client cluster fire its remote events (5.4).
zigbee-herdsman-converters' lumi definitions need the `lumi` vendor template
(17.4: battery and voltage from these structs, the WXKG01LM's single,
double and hold clicks from 0x0006 0x0000/0x8000 and a timer, Multistate
Input clicks, the Opple switches' event mode, the 0xFCC0 settings); the
hub implements the common helpers, a definition that needs others is
refused (`catalog_refused`, `template.lumi.<helper>`) and its device runs
on the generic tier.

### 3.2 Fingerprint

The fingerprint is the canonical, hashable record of the interview:

```text
Fingerprint {
  manufacturer_name: Option<String>, model_id: Option<String>,
  mfr_code: u16, logical_type, power_source, rx_on_when_idle,
  app_version, stack_version, hw_version, zcl_version, date_code, sw_build_id,
  endpoints: [(ep, profile, device_id, in_clusters[], out_clusters[])],
  self_description: Option<SchemaHash>,
}
```

Green Power devices have their own fingerprint from the commissioning
payload (13.2). The fingerprint hash (SHA-256 over its canonical CBOR, first
16 bytes; the CBOR is a map with keys 0 manufacturer_name, 1 model_id,
2 mfr_code, 3 logical_type, 4 power_source, 5 rx_on_when_idle,
6 app_version, 7 stack_version, 8 hw_version, 9 zcl_version, 10 date_code,
11 sw_build_id, 12 endpoints as `[ep, profile, device_id, [in], [out]]`
sorted by endpoint, 13 self_description; absent fields omitted) is stored with the resolution; a different hash after a
re-interview or a rejoin with a new firmware triggers re-resolution.

### 3.3 Resolution: layers and precedence

Each device is resolved into one entity set by merging **layers** from
bottom (lowest precedence) to top:

| Order | Layer | Source | Present when |
|---:|---|---|---|
| 1 | Generic | Tier-a rules (5) over the fingerprint's clusters | always (unless a higher layer sets `generic.disable`) |
| 2 | Catalog | Best-matching catalog definition: bank (built-in) or fetched-on-demand cache (9) | a definition matches |
| 3 | Self-description | The device's own schema (12) | the device publishes one and no higher layer disables it |
| 4 | User definition | Definition uploaded through the API (14.4); matched like catalog definitions | the user uploaded one that matches |
| 5 | Device overrides | Per-device user settings: names, disabled entities, option values, reporting overrides (5.2), a pinned definition | the user changed something |

Precedence rules:

- **Choosing the definition for layers 2 and 4.** Match clauses (6.2) are
  scored by specificity; the highest score wins:

  | Score | Clause content |
  |---:|---|
  | 600 | GP: SrcID / IEEE range plus DeviceID, or manufacturer ID + model ID (13.3) |
  | 500 | manufacturer name exact AND model exact |
  | 400 | model exact AND manufacturer prefix (`{prefix: _TZE2}`) |
  | 300 | model exact only (herdsman `zigbeeModel`) |
  | 200 | fingerprint only: endpoints/clusters/device IDs, optionally Node descriptor manufacturer code |
  | +0…+50 | each extra constraint (app version range, SW build pattern, power source) adds 10 |

  Shapes the table does not list: manufacturer exact + model prefix = 400;
  any other names-only combination (model prefix, manufacturer only) = 250;
  a GP clause without DeviceID and without manufacturer + model ID = 100. Extra
  constraints (+10 each, at most +50): `mfr_code` (part of the base for
  fingerprint-only clauses), each version range, `sw_build`, `date_code`,
  `power`, `logical_type`, and `endpoints` when names are present. One point
  less (a tie-break, below any extra constraint) for a model ID that equals
  the clause only after name normalization (6.2; not for its case), and for `endpoints` that
  are not exactly the device's endpoint list: zigbee-herdsman-converters
  looks the raw model ID up first and compares endpoint lists as a whole. A
  clause marked `x-white-label` scores as if it had no manufacturer (it only
  carries white-label names, 8.4; white labels rename a definition, they
  do not select it). GP clauses take
  the table of 13.3 without extras (the FlowerX clause, DeviceID +
  manufacturer + masked model, scores 600). A clause without any field never
  matches.

  Ties: the higher explicit `priority` field, then the user source over the
  catalog, then the newer `revision`. A definition may be **pinned** per device
  (layer 5) to override scoring.

  Parity with zigbee-herdsman-converters is measured, not assumed: the
  ignored test `hub-devices/tests/zhc_parity.rs` resolves the vectors of
  the definitions repository (`tools/conformance/zhc-vectors.cjs`: zhc's
  `findByDevice` choice for every fingerprint, zigbeeModel and white-label
  fingerprint, a white-label fingerprint without a model ID once per
  zigbeeModel, and each white-label fingerprint without, or with another
  value of, each field beyond the names) against all shard records of a
  built catalog, with the endpoints the interview stores
  (`hub::interview_endpoints`); where zhc finds no definition the hub must
  find none. Vectors whose definition needs features this hub lacks are
  resolved again as a hub with every feature would (same shards, index and
  scoring, no feature gate): they must pick zhc's definition too, so a
  feature gap cannot hide an index or selection difference. Only those
  this hub resolves generic only are a tolerated feature gap (counted
  apart, by missing feature); where it runs another definition meanwhile
  they count as mismatches. `ZHC_PARITY_MAX` tolerates mismatches,
  `ZHC_PARITY_SAME` sets the minimum of identical choices.
  `hub-devices/tests/catalog_lookup.rs` checks the same on the shard path
  (`fingerprint_keys` → shard → `shard_matches`) for Tuya TS011F plugs,
  white-label and unknown manufacturer names included, without a built
  catalog.
  zhc 26.130.0: 6,081 of the 6,082 vectors (of 8,216) whose definition
  this hub can load pick zhc's definition and white label; 2,134 more need
  features the hub lacks. The one left cannot be: zhc gives the white
  label MOT-C2Z10 to the model ID `"MOT-C2Z10\0\0…"` but not to
  `"MOT-C2Z10"`, and the interview stores both without the trailing NULs.
  Against the published catalog-2026.11.24 and the vectors of the same
  definitions commit: 5,749 of 7,574 the same (5,733 before the template
  `tuya_metering_zero_debounce`); 1,707 need features and resolve generic
  only (`template.hue_light` 952, `template.tuya` 557, `template.lumi`
  198); 118 mismatches: 110 where zhc's definition needs `template.tuya`
  and the hub runs another definition meanwhile — 51 of them TS011F
  devices (`TS011F_plug_2`/`_3`, multi-gang strips, DIN relays) that get
  `TS011F_plug_1`, zhc's `zigbeeModel` definition, 59 other Tuya models
  (e.g. `TS0001` for zhc's `WHD02`) — and 8 white-label differences
  (Paulmann software builds and the like, which the generator changes
  merged after that release address). Every vector that needs features
  picks zhc's definition with them.
- **Self-description over catalog** (decided, D11). A device's own schema is generated from
  its firmware and versioned by hash, so it is more precise than a catalog
  entry written for some firmware. A catalog definition can still win where a
  firmware is known to describe itself wrongly: `self_description: ignore`
  (drop layer 3) or `self_description: under` (put layer 3 below layer 2).
- **User over everything published.** A user definition replaces the catalog
  definition for the matched device (it does not merge with it); it merges
  with generic and self-description like a catalog definition would.
- **Merging** is by entity **key** within an endpoint:
  - a higher layer entity with an existing key **replaces** the lower one
    (fields not given are *not* inherited, except when the layer uses
    `generic.patch`, which is an explicit field-level patch);
  - `generic.exclude: [key...]` removes generic entities, `generic.disable:
    true` drops layer 1, `generic.only_endpoints` restricts it;
  - entities with new keys are added;
  - device-level fields (`device:` power, battery curve, check-in) are
    field-wise overridden by higher layers.
- **Requires.** A definition whose `requires` (8.5) lists a feature this hub
  build lacks is skipped as if it did not match, and the device's diagnostics
  say why (`definition_skipped: requires codec.tuya_schedule_day`). A shard
  definition the hub cannot run is not stored (9.3), so the catalog service
  names it instead: `catalog_refused` in `devices/diagnostics`, `refused` in
  `catalog/status` `missing` and `definitions/fetch` (when it would be
  chosen over what the device resolves to), and the web UI's Find
  definition says so rather than "no definition". A family vendor
  template (`tuya`, `lumi`, 17.4) adds what its helpers need beyond those
  this firmware implements as features it lacks, `template.<family>.<helper>`
  (an argument: `template.tuya.tuya_on_off.inchingSwitch`; an expose no
  implemented helper gives: `template.lumi.expose.<key>`). (Hub 0.3.0 kept
  Tuya TS011F plugs generic this way: their zhc definitions need the
  vendor templates `tuya` and `tuya_metering_zero_debounce`, 17.4. Hub 0.4
  implemented the latter, so `TS011F_plug_1`, zhc's `zigbeeModel` choice,
  resolved, and where zhc picks a TS011F definition that needs `tuya`
  (`TS011F_plug_2`/`_3`, multi-gang strips, DIN relays) it used
  `TS011F_plug_1` and named the other; with `tuya` they run as zhc picks
  them. Where the better definition still needs something this firmware
  lacks, the fallback is marked: the device record's `definition_approximate`
  `{better: "<id> (<vendor> <model>)", needs: [features]}` (also in
  `devices/diagnostics`; the web UI shows an "approx." badge explaining
  that Zigbee2MQTT uses the other definition, which needs the feature,
  until it is supported). To
  replay it: `hubctl --sim --sim-ts011f serve --token T` (a simulated
  `_TZ3000_gjnozsaz` joins), then `hubctl catalog-push
  ws://127.0.0.1:8099/api --token T --dir <release>`: the plug becomes NEO
  NAS-WR01B, `definition_model` TS011F_plug_1, the two pictures the web UI
  tries.)

### 3.4 Materialization and stability

The merged set is compiled into the per-device runtime tables and persisted
in the host store journal as a **resolution record**: layer sources (ids,
revisions, content hashes), the fingerprint hash, the configure hash, and the
entity table (key, platform, endpoint, binding, flags). At boot the hub
restores the record and only reloads the referenced definitions (lazily, on
the first frame or API access); it does not re-resolve unless a layer changed.

Re-resolution happens when: a referenced definition's hash changed (catalog
OTA, user upload), a better match appears (new catalog), the fingerprint
changed, the self-description hash changed, or the user asks. Effects:

- entities with unchanged key keep their unique ID and state;
- new keys appear. A key that vanishes while the fingerprint stayed the
  same (a catalog installed or updated, a user definition uploaded or
  deleted, a pin) is **removed**: `entity_removed`, and HA deletes it. A key
  that vanishes because the fingerprint changed (re-interview, firmware
  update) becomes **orphaned**: kept with `available: false` and
  `orphaned: true` until the user deletes it (its endpoint may come back);
- a generic Identify button exists once per device (the lowest endpoint
  with the cluster) unless a definition declares per-endpoint ones; an
  endpoint name is added to an entity's name only when the same key exists
  on several endpoints (herdsman endpoint maps name every endpoint);
- configure (binds, reporting) is redone only if the configure hash (the
  canonical CBOR of all binds, reporting configs and configure ops) changed.
  The queue of configure ops is not stored: a device restored at boot
  rebuilds its ops at its first frame and sends those without a result
  (nothing done is repeated).
  A device already configured under a definition (every op of it has a
  result), or paired by an earlier build (its record's `paired`, the
  templates' revision when it joined, differs; 0 for one saved before
  this field, or imported), that gets another resolution (a new
  definition, a firmware that now runs one) keeps the attributes a
  setting entity controls (select, switch, number): their configure
  writes that were never sent — a remote's operation mode — are counted
  done, not sent, as Zigbee2MQTT writes them at pairing only. A device paired by this build whose first definition
  comes after its interview (fetched in a shard) sends them, as do
  `devices/reconfigure` and a new pairing (after removing the device); a
  write that failed is retried, also when reporting settings change.

## 4. Entity model and the Home Assistant mapping

### 4.1 Device record

| Field | Zigbee | Green Power | HA device registry |
|---|---|---|---|
| `id` | `zb:<ieee>` (16 hex) | `gp:<srcid>` (8 hex) or `gp:<ieee>:<ep>` | `identifiers: {(DOMAIN, id)}` |
| `ieee` / `src_id` | IEEE | SrcID or IEEE + endpoint | `connections: {("zigbee", ieee)}` (Zigbee only) |
| `nwk` | short address (API 1.1), null: a device of a former network, not joined to this one | null | (diagnostic) |
| `manufacturer` | definition `vendor`, else Basic 0x0004 | definition `vendor`, else manufacturer ID as hex | `manufacturer` |
| `model` | definition `model`, else Basic 0x0005 | definition `model`, else "GPD 0x<device id>" | `model` |
| `model_id` | Basic 0x0005 | `0x<mfr>/0x<model>` | `model_id` |
| `definition_model` | `model` of the resolved definition (the white label's base model when `model` is a white label); null without a definition | same | — (web UI device pictures: `https://www.zigbee2mqtt.io/images/devices/<model>.png`, `/`, `:`, `'` and space replaced by `-`, tried for `model`, then `definition_model`) |
| `definition_approximate` | only while the device runs a catalog definition and a better-scoring one it matches needs features this firmware lacks (3.3, 9.3): `{better: "<id> (<vendor> <model>)", needs: [features]}` | same | — (web UI "approx." badge) |
| `sw_version` / `hw_version` | Basic 0x4000 / 0x0003 | — | `sw_version` / `hw_version` |
| `name` | user name, else `model` | same | `name` (user-editable in HA) |
| `via` | the hub | the hub | `via_device` |
| `power` | mains / battery / energy_harvesting | battery / energy_harvesting | (diagnostic) |
| `sleepy` | `true` only for a sleepy end device (requests wait until it is heard from) | — | — (web UI hint) |
| `logical_type`, `rx_on_when_idle` | API 1.4: `coordinator`, `router`, `end_device` (Node descriptor) and the receiver's MAC capability bit; absent until known | — | (diagnostic) |
| `rejoins`, `announces`, `leaves` | API 1.4: rejoins the trust center admitted, Device_annce frames, leaves the coordinator reported, this run (not stored; absent: none) | — | (diagnostic) |
| `removal`, `removal_since`, `removal_deadline`, `removal_reason`, `removal_message` | API 1.6, while a removal waits or after it failed (14.2 `devices/remove`; this run, not stored): `removal` `removing` (asked to leave, waiting for its answer until `removal_deadline`) or `remove_failed` (the device stays; `removal_reason` `no_response`, `refused`, `not_delivered` or `busy`, `removal_message` the text), `removal_since` when that began (the hub's clock); absent otherwise | — | (diagnostic) |
| `interview_since`, `interview_failed`, `interview_quirk` | API 1.4, while `interview` is `partial`: since when (this run; absent after a restart) and the steps that failed in its last attempt (`node_descriptor`, `active_endpoints`, `simple_descriptor_<n>`, `basic_<n>`); `interview_quirk`: `lumi` when the lumi quirk completed it (3.1). A `devices/reinterview` request sends `device_updated` at once (`interview: in_progress`) | — | repair issues (15) |
| `availability`, `last_seen`, `lqi`, `rssi`, `unavailable_reason`, `unavailable_since` | 4.6 | 4.6 | device availability |
| `warnings` | e.g. configure failures (`configure_failed`; with a done interview the web UI's "configure partial", 5.3); `not_saved`: the host store refused the device's record (`storage full`; API 1.11 also while its compactions are stuck, `store` state `error`): the device is gone after a restart unless room is made (not stored; cleared once the record is taken); `record_unreadable`: without PSRAM, the device's stored record could not be read when its interview knowledge was needed ([no-psram.md](no-psram.md#cold-device-data)): the device keeps working and is interviewed again (cleared once it is done) | `gp_unsecured` (13.1) | repair issues (15) |
| `definition` | resolved layers, bottom (`generic`, always) to top: `source`, `id`, `revision`, `content_hash`; `partial: true` on a partially translated catalog definition (`x-partial`, 17.2: generic support gives what it lacks) | same | diagnostics only |
| `support`, `support_gaps` | API 1.13 (5.6): `definition` (a layer above the generic one), `generic_complete` (generic support exposes everything the interview found) or `generic_partial`; `support_gaps` only with `generic_partial`: what it does not expose, at most 8 | same | repair issue of the devices without a definition (15) |

### 4.2 Entity record

```json
{
  "uid": "zb:00158d0001a2b3c4:1:temperature",
  "device": "zb:00158d0001a2b3c4", "endpoint": 1, "key": "temperature",
  "platform": "sensor",
  "device_class": "temperature", "unit": "°C", "state_class": "measurement",
  "category": null, "enabled_default": true,
  "name": null, "translation_key": "temperature",
  "precision": 1,
  "capabilities": {},
  "source": "generic"
}
```

- `uid` = `<device id>:<endpoint>:<key>` is the HA `unique_id` (stable, 3.4).
  GP devices use endpoint 242.
- `key`: snake_case, unique per device and endpoint. Generic keys are fixed
  by section 5 (`temperature`, `humidity`, `battery`, `light`, …); keys on
  several endpoints are disambiguated in names, not keys (the endpoint is in
  the uid). `endpoints: {2: left}` in a definition only changes the display
  name ("Switch left").
- `name: null` means HA derives the name from `device_class` or
  `translation_key` ("has_entity_name" style); a definition can give `name`.
- `capabilities` carries the platform-specific static data HA needs (4.3).
- `source`: generic, catalog, self_description, user (diagnostics only).

### 4.3 Platforms

Every entity has exactly one HA platform. The platform defines the state
type, the commands, and the `capabilities` fields.

| Platform | State | Commands | Capabilities (HA attribute) | Typical sources |
|---|---|---|---|---|
| `sensor` | number, string, enum label, timestamp | — | `options` (enum), `suggested_display_precision` | attributes, DPs, struct tags, GP reports |
| `binary_sensor` | bool | — | — | IAS zone bits, occupancy, DP bool |
| `number` | number | `set_value` | `native_min_value`, `native_max_value`, `native_step`, `mode` (auto/box/slider) | writable attributes, DPs |
| `select` | label | `select_option` | `options` | enum attributes, DPs |
| `switch` | bool | `turn_on`, `turn_off` | — | On/Off (non-light), bool settings |
| `button` | — | `press` | — | commands, one-shot writes |
| `text` | string | `set_value` | `native_min`, `native_max`, `pattern`, `mode` | string attributes, schedules |
| `light` | on/off + brightness, color mode, color temp, xy/hs, effect | `turn_on` (brightness, transition, color_temp_kelvin, xy_color, hs_color, effect), `turn_off` | `supported_color_modes`, `min/max_color_temp_kelvin`, `effect_list`, `supported_features` (transition, effect) | 0x0006 + 0x0008 + 0x0300 |
| `cover` | position, tilt, open/closed/opening/closing | `open_cover`, `close_cover`, `stop_cover`, `set_cover_position`, `set_cover_tilt_position` | `supported_features` | 0x0102, DPs |
| `climate` | hvac_mode, hvac_action, current/target temperatures, preset, fan_mode | `set_hvac_mode`, `set_temperature`, `set_preset_mode`, `set_fan_mode` | `hvac_modes`, `min_temp`, `max_temp`, `target_temperature_step`, `preset_modes`, `fan_modes`, `supported_features`, `temperature_unit` | 0x0201, DPs |
| `lock` | locked/unlocked/jammed/locking/unlocking | `lock`, `unlock`, `open` | `supported_features` | 0x0101, DPs |
| `fan` | on/off, percentage, preset | `turn_on`, `turn_off`, `set_percentage`, `set_preset_mode` | `speed_count`, `preset_modes`, `supported_features` | 0x0202 |
| `event` | — (fires) | — | `event_types` | received commands, GPD commands, DP actions |
| `siren` | on/off | `turn_on` (tone, duration, volume), `turn_off` | `available_tones`, `supported_features` | 0x0502 IAS WD |
| `valve` | position or open/closed | `open_valve`, `close_valve`, `set_valve_position` | `reports_position`, `supported_features` | DPs, 0x0006 on valves |
| `update` | installed/latest version | `install` | `supported_features` | 0x0019 OTA (later) |
| `scene` | — | `activate` (`transition`, s) | — | group scenes (14.9): ZCL Recall Scene groupcast; not in definitions |

Composite platforms (`light`, `cover`, `climate`, `lock`, `fan`, `siren`,
`valve`) are built from **parts**: each HA property is its own binding
(`parts:` in a definition, 6.3). Part names are the HA property names
(`hvac_mode`, `target_temperature`, `current_temperature`, `hvac_action`,
`preset`, `brightness`, `color_temp`, `position`, `tilt`, …), so the
mapping to HA is mechanical.

### 4.4 Device classes, units, state classes, categories

The hub uses **HA's own strings** for these and stores them as small
integers in CBOR (8.3). The tables are copied from HA's constants
(`SensorDeviceClass`, `BinarySensorDeviceClass`, `NumberDeviceClass`,
`ButtonDeviceClass`, `EventDeviceClass`, `CoverDeviceClass`,
`SwitchDeviceClass`, `ValveDeviceClass`; `UnitOf*` values; `SensorStateClass`;
`EntityCategory`), and the generator fails a build if a definition uses a
string not in the table. Rules:

- A `sensor` with a numeric state and a `state_class` must have a unit that HA
  accepts for its device class (HA rejects for example `°C` on `humidity`);
  the compiler checks the pairs against an HA-derived table.
- Energy and gas meters use `total_increasing` (or `total` with a reset
  attribute); power, temperature, humidity and similar use `measurement`.
- `category: config` for writable settings (numbers, selects, switches,
  buttons that configure the device); `category: diagnostic` for read-only
  device health (battery voltage, LQI, RSSI, firmware counters). Primary
  measurements and controls have no category.
- `enabled: false` sets HA's `entity_registry_enabled_default = False`
  (noisy diagnostics such as LQI, voltage when a percentage exists).

### 4.5 State updates and commands

State message (WebSocket, 14.3):

```json
{"uid": "zb:00158d0001a2b3c4:1:temperature", "state": 21.37,
 "attributes": {}, "available": true,
 "last_changed": 1795098123.402, "last_reported": 1795098123.402}
```

- `state` is the native value in the entity's unit (after transforms), or
  `null` for unknown (an invalid raw value, a failed expression).
- A live illuminance reading from 0x0400/0x0000 also carries `attributes.raw`.
  The web UI can show it instead of lux without changing the reported state.
- `last_reported` changes on every report; `last_changed` only when the value
  changes (HA semantics). The hub never suppresses a report with an
  unchanged value, because HA statistics and "last seen" depend on it: every
  received report (ZCL attribute report, Tuya DP report, GP attribute report)
  produces an `entity_state` message for each entity it carries, and updates
  the device's `last_seen` (D16; required for GP sensors such as the BGT1 GP,
  which report the same temperature for hours).
- After a restart the hub shows the last known states it kept (`st/<device
  id>` in the host store: values, part values, `last_changed`,
  `last_reported`, and the device's `last_seen`, LQI and RSSI; times only
  when the hub knew the time). Such a state carries `attributes.restored:
  true` until the device reports it again; the hub reads restored states
  like unknown ones. A device is written at most every 15 min when its
  states changed, every 6 h when only diagnostic values did (`last_seen`,
  LQI, RSSI, diagnostic entities), and at once on a clean reboot or stop.
  `last_seen` is the kept time until the device's next frame, in Unix time
  also while the hub does not know the time yet. A kept time that turns out
  to be in the future (the hub's clock was wrong) is not shown.
- Commands are HA service names with HA's parameter names
  (`{"uid": …, "command": "set_temperature", "params": {"temperature":
  21.5}}`). The hub validates them against the capabilities, encodes them
  through the binding, and answers with the ZCL/EF00 status.

### 4.6 Availability

| Device | Rule (defaults, per device overridable) |
|---|---|
| Mains Zigbee (router, RxOnWhenIdle) | Unavailable after 10 min without any frame **and** a failed active check (read Basic 0x0000 ZCLVersion, 3 tries over 30 s). Checks start after 10 min of silence. |
| Battery Zigbee | Unavailable after `max(2.5 × longest configured max reporting interval, 2.5 × check-in interval, 25 h)` without any frame. No active checks. |
| GP sensor with a known report interval | Unavailable after 3 × `gp.report_interval_s` without an accepted GPDF (13.6). |
| GP sensor without a known interval | Unavailable after 25 h without an accepted GPDF (D19; FlowerX GP and BGT1 GP today). |
| Any device, per definition | `device.availability.timeout_s` replaces the computed timeout; `gp.report_interval_s` sets 3 × that for GP sensors. |
| GP switch or energy harvesting | Never unavailable. `last_seen` only. |
| A Zigbee device that says itself that it leaves for good | Removed at once (below). |
| A Zigbee device the coordinator reports as left, without knowing that it is for good | Unavailable at once, device record `unavailable_reason: "left"`, no checks; kept until its next frame or rejoin, or `devices/remove`; the web UI says "left the network" and offers **Force remove**. A leave with the rejoin flag keeps the device available (it comes back), and so does a ZRHP child timeout (reason 4: the NCP dropped a child that missed its End Device Timeout, or a router child it no longer hears directly, which routes through others): the rules above decide. A leave of a short address the device no longer has keeps it available too: it rejoined under a new one, and the report of the old one came after the rejoin's join event or announcement (its parent's Update-Device, its own broadcast). The network log (14.2) has them either way (`left`, `aged_out`). |
| A Zigbee device the coordinator reports as joined (a join or rejoin it admitted) | Available at once, whatever made it unavailable. |

**After a restart** the silence counts from the start: the hub may have
been off, and a frame just before a power cut may not have been kept. A
device with a timeout also becomes unavailable, within about a minute, when
its kept `last_seen` is older than the newest one of all devices by the
timeout and 6 h: it was silent for that long while the hub was on. The hub
has to know the time for this. After a restore, an import or an adoption of
records everything counts from there.

While a device is unavailable its record says why (`unavailable_reason`,
API 1.4 for all but `left`): `left`, `no_response` (a mains device failed
the active check), `timeout` (silent beyond its timeout), and since when
(`unavailable_since`, the hub's clock in s; this run: a restart forgets it,
`left` stays derived).

**Devices that leave by themselves** (API 1.17). A device whose own NWK
Leave was heard, without the rejoin flag, is removed from the hub at once,
as with `devices/remove`: from the lists, the web UI, Home Assistant, MQTT
and Matter. Its `device_removed` event says `"reason": "left"`, the network
log keeps the entry. It counts only when nothing else can be meant: the
report names the device's IEEE and the short address it has now, no
`devices/remove` asked it to leave (also not one that was cancelled), the
NCP's network is up and no job resets, restores or moves it to another
channel, and the host store took the copy described below. Any other leave
leaves the device on the hub as in the table. What a backend knows:

| Backend | Report | The hub |
|---|---|---|
| ZRHP | `EVT_DEVICE_LEFT` reason 1: the NCP heard the device's own Leave, with its rejoin bit | removes it, or keeps it when it rejoins |
| ZRHP | reason 2, a parent router's Update-Device "device left" (also of a child the router lost); 3, removed by the trust center; 0, unknown | unavailable, `left`: nobody heard a rejoin bit |
| ZRHP | reason 4, aged out of the NCP's child table | not a leave |
| ZNP | `ZDO_LEAVE_IND`: a NWK Leave the coordinator heard, with its request and rejoin bits. Z-Stack 3.0.2 (`ZDSecMgrUpdateDeviceInd`) drops a router's report without telling the host | removes it, or keeps it when it rejoins; a leave request is ignored |
| EZSP | `trustCenterJoinHandler` DEVICE_LEFT: the device's own Leave and a router's report look the same, neither with a rejoin bit; `childJoinHandler` has none either | never removes: unavailable, `left` |

So a device several hops away is removed only if the coordinator itself
heard its Leave. A battery device whose Leave nobody heard becomes
unavailable by its timeout. A Leave is secured with the network key: only
who has that key can forge one.

The device is gone as after `devices/remove`: its place in groups, its
bindings, readings, OTA policy, what the hub learnt about it. Automations
that name it stay and do nothing, as then. The coordinator is not asked to
purge it: the radio dropped it on its Leave, and it may be joining again.

Many devices send a Leave when their button pairs them again, to the same
hub. The device's record (`dev/<device>`, 16.1) is therefore not deleted but
rewritten, in one write, to what the user typed about the device itself (its
name, options and disabled flag, its entities' names and enabled flags) and
the network's extended PAN ID. It is not loaded and not counted in the
device limit. When the same IEEE joins the same network again (or is
imported) it is interviewed as a new device and has these from its first
event on, an entity's once the entity appears; its new record replaces the
old before that event. A record of another network, or one that cannot be
read then, gives nothing back. A
pinned definition and changed reporting are not kept. At most 16 devices
that left are kept (8 on a hub without PSRAM); the one that left first goes
first, there is no limit in days. `devices/remove` with the device's ID,
`network/reset`, forming, adopting or restoring a network and
`network/registry/clear` forget them. An older hub version does not know
such a record: it lists it among those it cannot read
(`app.registry_unreadable`), and pairing the device again replaces it.

`available` is per device; HA marks all its entities. `last_seen`, `lqi` and
`rssi` (from `EVT_APS_DATA_INDICATION` / `EVT_GP_FRAME`) are device fields and
also exposed as disabled-by-default diagnostic sensors (`linkquality`,
`rssi`, `last_seen` as a timestamp sensor). After a hub restart `lqi` and
`rssi` are the ones kept before it (with the last values, 14.4) and the
device record says `link_stale: true` until the device's next frame
measures them again (the field is absent otherwise); the web UI shows no
LQI or RSSI meanwhile.

### 4.7 Events

`event` entities fire `{event_type, attributes}`. HA's `event` platform
requires the full `event_types` list at entity creation, so every event
binding declares it (definitions) or derives it (generic rules from the
commands of the client cluster, 5.4; GP from the GPD command list, 13.4).
Event attributes are flat JSON scalars (button number, duration, raw
command ID for diagnostics). Device triggers in HA can be derived from
`event_types` by the integration (15).

## 5. Tier a: generic ZCL

Tier a runs for every Zigbee device and needs no data. Rules match server
(input) clusters, or client (output) clusters for remotes, on an endpoint,
and produce entities with fixed keys. A rule fires only if the cluster is in
the Simple descriptor; optional attributes are created only after a
successful read or report (an UNSUPPORTED_ATTRIBUTE read removes them).

### 5.1 Server-cluster rules

`Efekta_Air_Freshener` uses endpoint 1 as a **Spray** switch, not a
remote. It sends Off when done. The hub also accepts On/Off attribute
reports and does not retry a spray after a missing answer.

| Cluster | Condition | Entities (key: platform, device class, unit; ZCL attribute) | Notes |
|---|---|---|---|
| 0x0006 On/Off | endpoint device ID is a light (HA profile 0x0100, 0x0101, 0x0102, 0x010C, 0x010D; ZLL profile 0xC05E 0x0000, 0x0100, 0x0200, 0x0210, 0x0220) or 0x0300 is present | `light`: light (part on_off 0x0000) | merged with 0x0008/0x0300 into one light |
| 0x0006 On/Off | otherwise | `switch`: switch (device class `outlet` for device IDs 0x0009 mains power outlet, 0x0051 smart plug, 0x010A on/off plug-in unit; ZLL 0x0010) | none on a battery (or sleepy) device's controller endpoint (device ID 0x0000 On/Off Switch, 0x0001, 0x0006 Remote Control, 0x0103–0x0105, the ZLL controllers 0x0800–0x0830): a button that sends commands from its On/Off server (Tuya TS004x), whose presses are events (5.4) |
| 0x0006 | attribute 0x4003 StartUpOnOff readable | `power_on_behavior`: select config {0 off, 1 on, 2 toggle, 255 previous} | |
| 0x0008 Level | with a light | light part brightness (0x0000 CurrentLevel, commands Move to Level with On/Off 0x04) | |
| 0x0008 | 0x0011 OnLevel, 0x0010 OnOffTransitionTime readable | `on_level`, `transition`: number config | disabled by default |
| 0x0300 Color | with a light | light parts: color_temp (0x0007, mireds ↔ kelvin), xy (0x0003/0x0004), hs (0x0000/0x0001, enhanced 0x4000), color_mode 0x0008 | color modes from ColorCapabilities 0x400A; limits from 0x400B/0x400C |
| 0x0402 Temperature | | `temperature`: sensor temperature °C, measurement; 0x0000 int16 / 100, invalid 0x8000 | |
| 0x0405 Humidity | | `humidity`: sensor humidity %, measurement; 0x0000 uint16 / 100, invalid 0xFFFF | |
| 0x0403 Pressure | | `pressure`: sensor pressure hPa; 0x0000 int16 (0.1 kPa = 1 hPa); if 0x0010 ScaledValue and 0x0014 Scale exist: ScaledValue × 10^Scale kPa → hPa | |
| 0x0400 Illuminance | | `illuminance`: sensor illuminance lx; 0x0000 uint16, lx = 10^((x − 1) / 10000), 0 → 0, 0xFFFF invalid | |
| 0x0406 Occupancy | | `occupancy`: binary_sensor occupancy; 0x0000 bit 0. `occupancy_timeout`: number config s, 0x0010 PIROccupiedToUnoccupiedDelay | A Xiaomi device (manufacturer `LUMI`, code 0x115F or model `lumi.*`): from its reports only (not read), off 90 s after the last one (zhc `occupancy_with_timeout`: the sensors report motion, never its end). Xiaomi descriptors leave out measurement clusters the devices report (the RTCGQ01LM's 0x0406): for such a device a cluster 0x0400–0x0406 it reported counts as a server cluster (its first report re-resolves the device and is its entity's first value) |
| 0x040D CO2 (and 0x040C–0x042F concentration clusters) | | `co2`: sensor carbon_dioxide ppm; 0x0000 single × 10^6 | the other concentration clusters map to their HA device class (pm25, pm10, volatile_organic_compounds_parts, carbon_monoxide …) where HA has one, else a sensor with the unit only; gases in ppm (× 10^6), TVOC (`voc`) and formaldehyde in ppb (× 10^9: their readings are fractions of a ppm), particles in µg/m³ |
| 0x042A PM2.5 | | `pm25`: sensor pm25 µg/m³; 0x0000 single | |
| 0x0408 Soil moisture | | `soil_moisture`: sensor moisture %; 0x0000 / 100 | |
| 0x0001 Power Configuration | battery powered (Node descriptor / Basic 0x0007), or a sleepy end device whatever Basic 0x0007 says (e.g. DC source 0x04: `power` stays `mains`) | `battery`: sensor battery %, 0x0021 / 2 (0.5 %), invalid 0xFF; a 0 read (not reported) while it has no value stays unknown until a report (Tuya remotes answer 0 until they have measured); `battery_voltage`: sensor voltage V, diagnostic, disabled, 0x0020 / 10 | definitions may derive % from voltage (`device.battery`) |
| 0x0002 Device Temperature | | `device_temperature`: sensor temperature °C, diagnostic, disabled; 0x0000 int16 | |
| 0x0500 IAS Zone | | binary sensors from ZoneType 0x0001: 0x000D motion → `motion`; 0x0015 contact → `contact` (door); 0x0028 fire → `smoke`; 0x002A water → `water_leak` (moisture); 0x002B CO → `carbon_monoxide`; 0x002D vibration → `vibration`; 0x0225/others → `alarm` (safety). Plus `tamper` (bit 2, diagnostic), `battery_low` (bit 3, battery, diagnostic) | state from ZoneStatus 0x0002 and Zone Status Change Notification (command 0x00), bit 0 Alarm1; enrollment 5.3. Not on an endpoint where a definition maps ZoneStatus 0x0002 (an entity other than `tamper`/`battery_low`: its `occupancy`, `contact` …) |
| 0x0502 IAS WD | | `siren`: siren (Start Warning 0x00, Squawk 0x01) | |
| 0x0201 Thermostat | | `thermostat`: climate; parts current_temperature 0x0000, target_temperature 0x0012 (heat) / 0x0011 (cool), hvac_mode 0x001C SystemMode, hvac_action from 0x0029 RunningState, min/max from 0x0015/0x0016; `local_temperature_calibration`: number config 0x0010 int8 / 10 °C; `pi_heating_demand`: sensor % 0x0008 | hvac modes from ControlSequenceOfOperation 0x001B |
| 0x0204 Thermostat UI | | `keypad_lockout`: select config 0x0001; `temperature_display_mode`: select config 0x0000 | |
| 0x0202 Fan Control | | `fan`: fan; FanMode 0x0000 {0 off, 1 low, 2 medium, 3 high, 4 on, 5 auto, 6 smart}, presets from FanModeSequence 0x0001 | |
| 0x0102 Window Covering | | `cover`: cover; position from 0x0008 CurrentPositionLiftPercentage, tilt from 0x0009; commands 0x00 Up/Open, 0x01 Down/Close, 0x02 Stop, 0x05 Go To Lift Percentage, 0x08 Go To Tilt Percentage | HA position = 100 − ZCL percentage (ZCL 0 % = open); `invert: true` in a definition flips it for devices that report the other way |
| 0x0101 Door Lock | LockState 0x0000 not refused (read at configure); a Xiaomi device's (manufacturer `LUMI`, code 0x115F or model `lumi.*`) must have answered it | `lock`: lock; state 0x0000 LockState {0 not fully locked → jammed, 1 locked, 2 unlocked}; commands 0x00 Lock, 0x01 Unlock; `lock_event`: event from Operation Event Notification 0x20 | PIN management is out of scope for v1. Xiaomi sensors report other things on Door Lock (the DJT11LM its vibrations): without the lock state the cluster is a support gap (5.6), not a lock that shows `jammed` |
| 0x0702 Metering | | `energy`: sensor energy kWh, total_increasing, 0x0000 CurrentSummationDelivered (uint48) × Multiplier 0x0301 / Divisor 0x0302, unit from 0x0300 UnitOfMeasure (0 kWh; 1 m³ → gas/water volume); `power`: sensor power W from 0x0400 InstantaneousDemand (int24, same scaling, kW → W) if no 0x0B04 | |
| 0x0B04 Electrical Measurement | | `power` W 0x050B ActivePower × 0x0604/0x0605; `voltage` V 0x0505 RMSVoltage × 0x0600/0x0601; `current` A 0x0508 RMSCurrent × 0x0602/0x0603; `power_factor` % 0x0510; `frequency` Hz 0x0300 × 0x0400/0x0401 | multipliers/divisors read once at configure and cached; definitions may fix them (`innr-sp120.yaml`) |
| 0x0003 Identify | | `identify`: button identify, config | |
| 0x0020 Poll Control | | — (behaviour, 5.3) | |
| 0x000F Binary Input, 0x000C Analog Input, 0x0012 Multistate Input | | `binary_input` binary_sensor 0x0055 PresentValue; `analog_input` sensor 0x0055 (single); `multistate_input` sensor 0x0055 | names come from 0x001C Description if present; low value without a definition, created disabled |
| 0x0B05 Diagnostics | | diagnostic sensors for a few counters, disabled | |
| 0x0019 OTA | | `update` (later) | |

Device-level entities for every device: `linkquality`, `rssi` (diagnostic,
disabled), `last_seen` (timestamp, diagnostic, disabled).

### 5.2 Reporting defaults

Configured on every reportable attribute a rule exposes, on the endpoint that
has it. `min`/`max` in seconds, `change` in raw attribute units. Modelled on
ZHA's `REPORT_CONFIG_*` and herdsman's `reporting.*` presets; a definition
can change any of them (`report: [min, max, change]`), or set `report: off`.

| Attribute(s) | min | max | change |
|---|---:|---:|---:|
| On/Off 0x0006/0x0000 | 0 | 900 | — |
| Level 0x0008/0x0000 | 1 | 900 | 1 |
| Color temp 0x0300/0x0007, X/Y 0x0003/0x0004, hue/sat | 1 | 900 | 1 |
| Temperature 0x0402/0x0000 | 30 | 900 | 50 (0.5 °C) |
| Humidity 0x0405/0x0000 | 30 | 900 | 100 (1 %) |
| Pressure 0x0403/0x0000 | 30 | 900 | 1 |
| Illuminance 0x0400/0x0000 | 30 | 900 | 500 |
| Occupancy 0x0406/0x0000 | 0 | 900 | — |
| Soil moisture 0x0408/0x0000 | 30 | 900 | 100 (1 %) |
| CO2 0x040D/0x0000 (and the other gases measured as a fraction, 0x040C–0x0416) | 30 | 900 | 0.000025 (25 ppm) |
| Formaldehyde 0x042B/0x0000 (fraction) | 30 | 900 | 0.00000001 (10 ppb) |
| TVOC 0x042E/0x0000 (fraction) | 30 | 900 | 0.00000001 (10 ppb) |
| PM2.5 0x042A, PM1 0x042C, PM10 0x042D (µg/m³) | 30 | 900 | 1 (1 µg/m³) |
| Battery % 0x0001/0x0021 | 3600 | 21600 | 2 (1 %) |
| Battery voltage 0x0001/0x0020 | 3600 | 21600 | 1 |
| ActivePower 0x0B04/0x050B | 5 | 900 | 10 (raw) |
| RMSVoltage 0x0505, RMSCurrent 0x0508 | 5 | 900 | 10 / 10 |
| CurrentSummationDelivered 0x0702/0x0000 | 10 | 900 | 1 |
| InstantaneousDemand 0x0702/0x0400 | 5 | 900 | 1 |
| Thermostat LocalTemperature 0x0201/0x0000 | 30 | 900 | 10 |
| Thermostat setpoints, SystemMode, RunningState | 0 | 900 | 1 / — |
| PIHeatingDemand 0x0201/0x0008 | 30 | 900 | 5 |
| Window covering 0x0102/0x0008, 0x0009 | 1 | 900 | 1 |
| Door lock state 0x0101/0x0000 | 0 | 900 | — |
| Fan mode 0x0202/0x0000 | 0 | 900 | — |

For battery devices the hub caps `max` at the device's check-in or 6 h,
whichever is shorter, so availability (4.6) has a signal. A failed Configure
Reporting (UNSUPPORTED_ATTRIBUTE, UNREPORTABLE_ATTRIBUTE) is recorded and the
entity is polled instead only if it is a primary measurement on a mains
device (every `max` seconds); sleepy devices are never polled, nor a device
while it is unavailable or has left (its next frame resumes the polls).

**User settings.** The table is editable per attribute class (global
defaults), and the reporting of any ZCL-bound value of an entity can be
overridden (layer 5, `entities/update` `report`, 14.3). Configure
Reporting is per attribute, so an override belongs to the attribute —
`(endpoint, cluster, attribute, manufacturer code)` — and entities bound to
the same attribute share it (Aqara's occupancy and illuminance on
0xFCC0/0x0112, struct entities of one attribute): set through one of them,
it applies to all, and `entities/reporting` lists the others as `shared`.
Precedence for one attribute, highest first:

1. the user's override;
2. the definition: a `configure: - report:` op with `[min, max, change]`
   (6.8; sent after the entity records; an op with `report: off` sends
   nothing and does not count), then the `report` of the first entity
   bound to it (a definition entity, or `generic.patch`);
3. the edited global default of the attribute's class;
4. the built-in table above.

An override replaces a definition's `configure: report` op for its
attribute: the op is not sent while the override exists, and is sent again
once the override is removed.

Global defaults apply where the built-in table does: to the generic tier's
values (a definition entity without `report` still gets no Configure
Reporting, 6.3). Classes and their attributes (`reporting/defaults/get`
lists them with the built-in values): `on_off` (0x0006/0x0000), `level`
(0x0008/0x0000), `color` (0x0300/0x0007, 0x0003, 0x0004, 0x0000, 0x0001),
`temperature`, `humidity`, `pressure`, `illuminance`, `occupancy`,
`soil_moisture` (0x0408), `co2` (0x040D), `pm25` (0x042A), `pm1`
(0x042C), `pm10` (0x042D), `voc` (0x042E), `formaldehyde` (0x042B),
`battery_pct`
(0x0001/0x0021), `battery_voltage` (0x0001/0x0020), `power`
(0x0B04/0x050B), `voltage` (0x0505), `current` (0x0508), `energy`
(0x0702/0x0000), `demand` (0x0702/0x0400), `local_temperature`
(0x0201/0x0000), `setpoint` (0x0011, 0x0012), `thermostat_state`
(0x001C, 0x0029), `pi_heating_demand` (0x0008), `cover` (0x0102/0x0008,
0x0009), `lock` (0x0101/0x0000), `fan` (0x0202/0x0000). Other attributes
(manufacturer-specific ones too) are changed per entity.

A setting is `[min, max, change]` (`change` may be left out: 0), `"off"`,
or `"default"` / null (back to the inherited one). Checks, failing with
`invalid_value` before anything changes: `min ≤ max`, `max ≤ 65534`
(0xFFFF is what `off` sends), `change` only for analog types (integers,
floats, time) and within the attribute's ZCL type, a non-negative number;
on a battery or sleepy device an override's `max` must not exceed the cap
above (a global default is capped per device instead, as the built-in
values are). A composite entity names the part (`part`: `brightness`,
`current_temperature`, …).

`off` set by the user (override or global default) sends Configure
Reporting with the maximum interval 0xFFFF, which tells the device to stop
reporting the attribute; the hub binds nothing for it and never polls it,
even if the device refuses (an explicit `off` means no reporting and no
polling). `report: off` in a definition still means "send nothing".

Removing an override sends what the attribute inherits. When it inherits
no Configure Reporting at all (a definition entity without `report`, or
with `report: off`), the hub sends the ZCL "revert to default" record
(minimum 0xFFFF, maximum 0x0000, change 0; ZCL r8 2.5.7.1.5–6), so a
device silenced by `off` goes back to its own default configuration. It
stays part of the configure (a reconfigure sends it again) until a new
override replaces it or a definition starts configuring the attribute.
A device that ignores Configure Reporting never answers this record
either, so it is not tried for ever:

- An override that failed, with no setting of the attribute confirmed
  before it (as far as the hub knows since its start), leaves nothing to
  revert: the hub drops it and sends nothing.
- `"default"` again, once the record itself failed, drops it.
- The hub gives it up by itself when the device leaves it unanswered for
  an hour although it is heard (the 7th failure when nothing else fails;
  one line in the log). A device that is off or out of reach still gets it
  when it is back. If the device had taken the override, it may keep it.

What was dropped is gone from the device's record, and `configure_failed`
(5.3) with it when nothing else failed; `devices/diagnostics` `configure`
keeps the results until a restart.
Devices older than ZCL r7 may take the record literally (no periodic
reports, changes at most every 18 h); give them an explicit setting.

Global defaults are kept in the host store as `cfg/report` (JSON, the
edited classes only; no key while nothing is edited); overrides are part
of the device's registry snapshot (`reporting`: [{`ep`, `cluster`, `attr`,
`mfr`, `report`}], `report` also `"revert"` for a pending revert; absent
without overrides, so snapshots of devices without overrides are
unchanged; earlier builds ignore the field, and snapshots of earlier
builds load without it).

### 5.3 Configure: binds, reporting, enrollment, sleepy devices

At configure (and when the configure hash changes), per endpoint:

1. **IAS Zone enrollment** first (zigbee-herdsman enrolls during the
   interview, and many zones leave the network when they are not enrolled
   soon after joining): write 0x0500/0x0010 IAS_CIE_Address = coordinator
   IEEE, then, once that write succeeded, send a Zone Enroll Response
   (0x00, code 0 success, the zone's ID) without waiting for a request:
   the auto-enroll-response method, for zones that send no Zone Enroll
   Request (`devices/diagnostics` `configure` `enroll:<ep>`). A Zone
   Enroll Request (command 0x01) is answered with a Zone Enroll Response
   too, and 0x0000 ZoneState / 0x0001 ZoneType are read. Zone IDs: each
   zone endpoint gets the lowest ID (0x00–0xFE) no other zone of the hub
   has, kept in the device's record (as `zone:<ep>=<id>` among its
   configure results, which earlier builds keep unread) and freed when
   the device is removed; zones of records without one get theirs when the
   records are loaded. With every ID taken the answer is Too Many Zones
   (0x03) with the ID 0xFF. The enrollment stays first when it is retried
   (a write the sleeping zone missed) or redone. A zone
   finds its CIE with a Match_Desc_req for an IAS Zone client: the
   coordinator's stack (Z-Stack, EmberZNet, the zigbee-rs NCP) answers it
   from the hub endpoint 1, which lists IAS Zone 0x0500 as a client
   cluster; a lookup for a cluster the hub endpoint does not list (a
   manufacturer's) gets no answer, as with zigbee-herdsman. A zone that
   left the network and joins again is enrolled again at once (the write
   and the Zone Enroll Response go out again, a configure request still
   waiting for its previous address is dropped; its binds and reporting
   stay).
2. **Bind** every server cluster that has a reported attribute, and every
   client cluster whose commands become events (5.4), to the hub's endpoint
   1 (`Bind_req`, destination = the coordinator IEEE, endpoint 1). The
   client-cluster binds (a remote's, a button's) are listed in the
   device's binding record (14.9) once the device confirmed them. Remotes
   that only send to groups get, in addition, a hub group: the hub adds its
   endpoint to the group (`NWK_GROUP_MEMBERSHIP`; EZSP: a multicast table
   entry) when a definition asks for it (`configure: - group: …`), and
   for IKEA remotes that bind to a group only (below).
3. **Configure Reporting** (ZCL 0x06) per attribute, at most 3 records per
   frame so responses fit without fragmentation.
4. **Read** the initial value of every exposed attribute (≤ 5 per Read).
5. **Poll Control** (0x0020): bind, write 0x0000 Check-in Interval if a
   definition asks. Endpoint 1 advertises the Poll Control client. Answer
   Check-in before sending queued work. Request fast polling for up to 10 s
   only with queued or outstanding work, then send Fast Poll Stop when
   that work finishes while the device is awake.
6. Definition `configure:` ops (6.8) after the generic ones.

Xiaomi (`lumi.*`) devices report on their own and refuse most binds:
they get the binds and reporting a definition asks for (its `configure:`
ops and its entities' `report:`), none of the generic tier's, and no Poll
Control bind.

IKEA remotes of zigbee-herdsman-converters' `ikeaConfigureRemote`
(E1524/E1810 TRADFRI remote control, E1743 on/off switch, E1766 open/close
remote, E1841 KNYCKLAN) with a SWBuildID below 2.3.075 accept a binding to
one group only. As zhc and zigbee-herdsman do, the hub endpoint joins group
901 (zhc's default bind group) and group 0x0000 (where such a remote sends
while it is bound to nothing), the remote's On/Off is bound to 901 (its
other commands follow that binding) and none of its client clusters is
bound to the hub. Its groupcasts fire its events like unicasts (the
sender's short address names the device). A press while it is still
unbound reaches the hub through group 0x0000: the remote counts as awake
and the waiting bind goes out. Newer firmware (2.3.075 on, and the 24.x
versions) gets the generic binds to the hub endpoint; without a SWBuildID
nothing changes (zhc binds nothing then).

The groups the hub endpoint joins for configure (definitions' `group` ops,
the IKEA bind groups) are joined again at the start of every NCP session,
like the groups with `hub_member` (14.9), and when a migration imports
the device (docs/migration.md), and count toward the coordinator's group
table (`network/info` `capacity.hub_groups`; EZSP: the multicast table, 8
entries on the Dongle Max). A join the table refuses is recorded
`TABLE_FULL` (`devices/diagnostics` `configure`) and not tried again until
the hub endpoint leaves a group or a new NCP session starts; a failed join
backs off like a mains device's step, also for a sleepy device. The hub
endpoint stays in such a group when the user deletes a group of the same
ID; it is not taken out of one that no device needs any more (an NCP reset
drops it).

Every step is idempotent and its result is recorded per attribute, so a
failed configure is retried after 60 s, then exponential up to 1 h (a
sleepy device: at its first contact after that) without repeating what
worked.

**Configured by the definition (on demand).** In the on-demand catalog
mode (9.3) the configure of an interview waits for the device's catalog
definition when the device resolves generic only, has a model ID and has
index keys in shards not checked for it under this catalog version (a
published manifest lists every shard): the device is a fetch target from its
configure on (`catalog/status` `missing`, `definition_needed`, the hub's
own fetch), the shard is fetched and installed, and the device is
configured by its definition. The wait ends when the definition comes,
when every such shard was checked without one, or after 60 s (nobody
fetching); for a sleepy device already 2 s before it is taken to sleep
(5 s after its last message, so that its configure goes out while it is
awake — every message it sends extends the wait, up to the 60 s). The
device is then configured generically, and again by its definition once
that comes. Whenever the plan changes (a new definition, other
reporting settings), the ops it no longer has are reconciled: queued ones
are dropped, one parked for a sleepy device is not sent, one sent
already and still waiting for its answer is retired (not sent again at
its timeout, its late answer ignored; a group membership the NCP is
still doing has its result ignored), and their failures are forgotten (with
`configure_failed` once none is left). While it waits, the interview's step stays `configure`. In
full mode the bank resolves the device right after Basic: nothing waits.

**`x-configure`.** A definition may list the ZCL attributes (or clusters)
whose generic configure it asks for (top-level extension
`x-configure: ['0402/0000', '0001/0021']`, key 68: `cluster/attribute`
or `cluster`, 4 hex digits each; zigbee-herdsman-converters configures
what a definition's extends and `configure` ask for, nothing else): the
generic entities get Configure Reporting only for the attributes it
lists and binds only for the clusters it lists (the entities' naming and
classification — `switch` or `light` — do not matter; a `generic.patch`
`report` of an attribute the list leaves out has no effect: the
generator lists such attributes). A reporting setting the user made
(5.2) still goes out, and so does its removal. The definition's own
entities, its `configure:` ops and the IAS enrollment are unchanged.
Without `x-configure` (hubs before it ignore the key) the whole generic
layer is configured as above.

**The interview's configure never stalls.** One pass: an op that fails
during the interview is not sent again before the interview is done (the
IAS enrollment excepted: it goes again first, once at once, then when its
retry is due, also during the interview, ahead of the binds and reporting
parked for a sleepy zone's wake, which follow right after it with their
tries kept, encoded anew: a fresh TSN, the current coordinator). The
interview is done
when its ops drained or 15 min after its configure started at the latest
(ops a device never answers, a sleepy device that stays silent): the ops
left go on in the background, a failed one when its retry is due (the
backoff above, also for those the interview left failed; no rebuild of the plan — a re-resolution, a new reading —
sends it earlier, and a sleepy device that never takes an op is not sent
it at every wake). An op queued, parked for a sleepy device or sent
already is not queued again. A device whose interview reached its
configure is stored as interviewed: after a restart it is done (a catalog
fetch target), and its first frame queues the ops without a result and
retries the failed ones. A device whose interview is done with ops that
failed has the warning `configure_failed` (the web UI's "configure
partial" badge), cleared once they succeed; it keeps working.

**Lost configuration.** A device can lose what configure gave it without
a leave the hub sees (a factory reset that rejoins at once, a reset while
the hub was down, an NCP restored with another IEEE address), while its
results stay recorded as done. The hub checks on evidence instead of
rewriting (zigbee-herdsman's interview check of ZoneState and the CIE
address): when an interviewed, configured device joins again without an
observed leave (any join kind) or announces itself (Device_annce), it
reads ZoneState (0x0000) and IAS_CIE_Address (0x0010) of each enrolled
zone endpoint and Read Reporting Configuration of the first attribute
whose reporting it configured with real intervals (not a user's `off` nor
a return to the device's default, which a device need not read back, and
no attribute with a user override; none: no reporting read); on the
device's first frame since the hub started, only the zone read. A zone
not enrolled or enrolled to another CIE address is enrolled again
(first); a reporting configuration the device does not have (`NOT_FOUND`)
or has with another maximum interval (its default after a reset) makes
the device's binds and reporting go out again. A device that keeps
another maximum than the one sent (clamped to its limit) is reconfigured
once: the maximum it answered is kept in RAM, and the same answer at the
next check is its own. An answer that shows nothing lost changes nothing, so an ordinary
rejoin or announcement costs at most two reads; none is sent while the
device's configure runs or a check of it waits, and `devices/diagnostics`
counts `configuration_lost`. A coordinator with another IEEE address
(the NCP's address changed while the hub runs, or a zone's recorded CIE
write names another coordinator after a restart) makes every device's
binds to the hub and IAS enrollment go out again at its next frame (group
binds and reporting stay). An explicit leave keeps its own path (above).
Not in zrh-gw03 (feature `no-config-recheck`, short of flash): there done
results stay done until the device leaves or **Reconfigure**.

Reporting settings (5.2) are part of the Configure Reporting op keys, so
changing a global default or an override changes the configure hash, and
the changed configuration is sent at once (mains) or at the next contact
(sleepy), at most 3 records per frame as above, nothing else. Results of
superseded reporting configs are forgotten, so going back to an earlier
setting sends it again; a superseded frame already queued for a sleeping
device still goes out, but its result is not recorded and the current
config follows it. An attribute configured again learns anew whether the
device refuses it.

**Readback.** `entities/reporting` (14.3) with `read` asks the device what
it applied: ZCL Read Reporting Configuration (0x08, direction 0, ≤ 3
attributes per frame) on the bound endpoint. Each answer record is kept in
the device state (not persisted): its status (`SUCCESS`;
`UNSUPPORTED_ATTRIBUTE`; `UNREPORTABLE_ATTRIBUTE`; `NOT_FOUND`: nothing
configured), `[min, max, change]` or `off` (max 0xFFFF), and the time. A
device without the command answers a Default Response, whose status
(`UNSUP_GENERAL_COMMAND`) is kept the same way. A sleeping device is asked
when it is next heard from; when its answers are in, the event
`entity_reporting` (topic `entities`) carries the result.

### 5.4 Client clusters → events (remotes)

On endpoints whose client (output) cluster list contains On/Off, Level,
Scenes, Color Control, Window Covering or IAS ACE, and which are bound to the
hub, received cluster commands become one `action` event entity per device
(keys `action`, endpoint in attributes), with event types:

| Cluster/command | Event types |
|---|---|
| 0x0006: 0x00 Off, 0x01 On, 0x02 Toggle, 0x40 Off with effect, 0x42 On with timed off | `off`, `on`, `toggle`, `off`, `on` |
| 0x0008: 0x01/0x05 Move (with on/off), 0x02/0x06 Step, 0x03/0x07 Stop, 0x00/0x04 Move to level | `brightness_move_up`/`_down` (mode byte 0/1), `brightness_step_up`/`_down`, `brightness_stop`, `brightness_move_to_level` (attribute `level`) |
| 0x0005: 0x05 Recall scene | `recall_<scene id>` for the scene IDs listed by the definition, else `recall_scene` with attribute `scene` |
| 0x0300: 0x4B Move color temp, 0x4C Step color temp, 0x0A Move to color temp | `color_temperature_move_up`/`_down`/`_stop`, `color_temperature_step_up`/`_down`, `color_temperature_move` |
| 0x0102: 0x00, 0x01, 0x02 | `open`, `close`, `stop` |
| 0x0006 of a Tuya device (`_TZ…`, `_TYZB…`): 0xFD, payload 0 / 1 / 2 | `single`, `double`, `hold` (the button: the event's `endpoint`; zhc's `tuya.fz.on_off_action`, whose definitions name them `<button>_single`, …) |

A battery (or sleepy) device's controller endpoint (5.1: device ID
0x0000, 0x0001, 0x0006, 0x0103–0x0105, 0x0800–0x0830) with an On/Off
*server* cluster counts as one with the client: its On/Off commands are
`action` events too, and it gets no `switch`. Tuya's TS0044 and its kin
announce On/Off as an input cluster on each button's endpoint and send
0xFD from it.

Xiaomi buttons (WXKG01LM, also the MCCGQ01LM's contact) ignore the
direction: they send Report Attributes of their On/Off *client* cluster's
OnOff (0 pressed, 1 released) instead of commands. Such a report from an
endpoint that has On/Off as a client cluster only is taken as the command
it stands for (false Off, true On): the WXKG01LM's press is `off`, its
release `on`. A Xiaomi sensor (a measurement cluster 0x0400–0x0406
described or reported) gets no `action`: its descriptor lists remote
clusters (the RTCGQ01LM On/Off, Level Control, Scenes) it sends nothing
from.

Event payload attributes are the decoded command fields (step size,
transition time, rate). Duplicates (the same APS counter and ZCL sequence
within 2 s, from retries) are dropped.

**Keypads (IAS ACE).** A keypad's IAS ACE commands (0x0501, client to
server) fire `action` events: Arm → `arm_disarm`, `arm_day`, `arm_night`,
`arm_all` (ArmMode 0–3), Emergency, Fire, Panic → `emergency`, `fire`,
`panic`. The hub also has one alarm panel, the IAS ACE server keypads
talk to (ZCL r8 §8.3; zigbee-herdsman-converters answers a keypad from
the user's automations, `arm_mode`, ZHA from a panel of its own, which
this follows). It is off until the operator sets a code and enables it
(`alarm/config`, 14.3). Off, the requests that have a response of their
own get a Default Response UNSUP_COMMAND (0x81), also when the keypad
disabled Default Responses: no keypad is told it armed. On, each gets its
own response with the request's TSN, server to client, and no Default
Response besides:

| Request | Response |
|---|---|
| 0x00 Arm (mode, code, zone) | 0x00 Arm Response: 0x00 all zones disarmed (disarm with the code), 0x01/0x02/0x03 day-home / night / all zones armed (the arming starts), 0x04 invalid arm/disarm code (disarming without the code, or arming with `arm_requires_code`), 0x05 not ready to arm (in alarm or the entry delay), 0x06 already disarmed |
| 0x01 Bypass | 0x07 Bypass Response: every zone 0x02 not allowed (bypass is not supported) |
| 0x05 Get Zone ID Map | 0x01: 16 bitmaps of the hub's zone IDs (5.3) |
| 0x06 Get Zone Information | 0x02: zone ID, ZoneType, IEEE address, label (the device's name, ≤ 32 bytes); an unknown ID: type 0xFFFF, address all ones, no label |
| 0x07 Get Panel Status | 0x05: PanelStatus, seconds remaining, audible notification 0x01 (default sound), AlarmStatus |
| 0x08 Get Bypassed Zone List | 0x06 Set Bypassed Zone List: none |
| 0x09 Get Zone Status | 0x08: the zones from the starting ID on (at most the number asked; with the mask flag those whose ZoneStatus has a bit of the mask), complete when none was left out |

Emergency, Fire and Panic put the panel in alarm (AlarmStatus emergency
panic, fire panic, police panic) and get the Default Response they ask
for. The panel's states: `disarmed`, `armed_home`, `armed_night`,
`armed_away` (PanelStatus 0x00–0x03), `arming` (exit delay, 0x04, with
the seconds remaining), `pending` (entry delay, 0x05), `triggered` (in
alarm, 0x07). Arming (from a keypad or `alarm/set`) goes through
`exit_delay_s`, `pending` through `entry_delay_s` to `triggered` (burglar);
disarming needs the code from a keypad (`alarm/set` takes the request of
an authenticated session; a `code` given must be right). In alarm or its
entry delay, arming is refused, as a keypad's Arm (not ready, 0x05) and
`alarm/set` to an armed state (`invalid_state`): disarming ends them. Every keypad
heard since the start (at most 16) gets a Panel Status Changed (0x04) when
the state changes. The panel does not trigger on zones by itself:
automations do, with `alarm/set` `pending` or `triggered`. Its settings
and state are kept in the host store (`cfg/alarm`; a delay running at a
restart ends at once in its state). Not in zrh-gw03 (feature
`no-ias-ace`, short of flash): there keypads get their events and the
generic Default Response, and `alarm/*` answers `unsupported`.

### 5.5 Knobs for definitions

Generic entities can be patched per key without redefining them (6.3):

```yaml
generic:
  exclude: [power_on_behavior]   # drop
  only_endpoints: [2]            # restrict
  patch:
    current: {div: 1000}         # field-level patch, e.g. fixed divisor
    temperature: {report: [60, 3600, 20]}
    occupancy_timeout: {max: 65535}
  disable: false                 # true = no generic entities at all
```

### 5.6 Support coverage

A device without a definition is not necessarily missing anything: a
standard ZCL sensor (temperature, humidity, battery) is served completely
by the rules above. The device record says which it is (API 1.13):
`support` is `definition` when a layer above the generic one applies
(catalog, fetched, self-description, user), else `generic_complete` when
generic support exposes everything the hub knows of the device, else
`generic_partial` with `support_gaps`, a list of what it does not expose
(at most 8, in this order; integers, clients format them):

| `kind` | Fields | When |
|---|---|---|
| `interview_incomplete` | — | the interview is in progress, partial or the record imported and not verified yet (`interview` is not `complete`): what the device has is not known |
| `tuya_ef00` | `endpoint` | the Tuya cluster 0xEF00 (datapoints need a definition, 10) |
| `mfr_cluster` | `endpoint`, `cluster` | a manufacturer-specific server cluster (0xFC00 and above); of a Green Power device (endpoint 242): one it reported |
| `unmapped_cluster` | `endpoint`, `cluster` | a standard server cluster of a non-ZDO, non-GP endpoint that no generic entity reads, writes or sends a command to; of a Green Power device (endpoint 242): one it announced or reported that no generic entity shows |
| `mfr_attribute` | `endpoint`, `cluster`, `attribute`, `manufacturer` (absent: the frames had no code) | an attribute the device answered or reported with a manufacturer code, or with an ID ZCL keeps from standard attributes (0x5000–0xFFFC, as Xiaomi's 0xFF01 or Tuya's 0x80xx), outside the clusters above |
| `reporting_refused` | `cluster` | the device refused Configure Reporting of an attribute an entity shows (5.3: mains devices are polled instead) |
| `gp_manufacturer` | — | a Green Power device with the manufacturer-specific device ID 0xFE or commands 0xB0–0xBF (announced, or sent once) |

Not gaps: client (output) clusters (binding sources; 5.4 makes their
events), and the server clusters that need no entity: Basic, Identify,
Groups, Scenes, Alarms, Time, Commissioning, Partition, OTA, Poll Control,
Green Power, Keep-Alive, Diagnostics, Touchlink, Device Temperature (its
entity exists when the device has the attribute), and Power Configuration
of a device that is not battery powered.

The cluster and attribute part is computed when the device is resolved
(the interview, an attribute the hub learns, a GPD's first report of an
attribute or first manufacturer command, a catalog change) from the
Simple descriptors, the attribute knowledge and the generic entities, and
kept with the resolution (a few bytes per device; none with a
definition); the interview's state and the refused reporting are added
when the record is made. A change sends `device_updated`. The web UI
shows "generic, complete" or "generic: missing …" on the device card and
page; the Home Assistant integration lists only `generic_partial` devices
in its repair issue (15).

---

## 6. Tier b: declarative definitions

### 6.1 File and top-level structure

Source formats (D22): the canonical form is one YAML document per
definition; `zdefc` also accepts the same structure as JSON, JSONC or JSON5
(`.json`, `.jsonc`, `.json5`). All of them are parsed into one data model,
validated by one JSON Schema and compiled to identical CBOR. JSON5 keeps
comments and hexadecimal numbers (`0x0402`) without YAML's implicit typing;
multi-line expressions are written with `\` line continuations there.
The rules below apply to the YAML form.

One YAML document per definition (YAML 1.2 core schema; `on`, `off`, `yes`,
`no` must be quoted where they are values, and are never keys; the core
schema has no signed hexadecimal, so negative values are written in decimal,
e.g. `invalid: -32768` for 0x8000 of an int16). `zdefc` accepts only plain
scalars that YAML 1.1 and 1.2 parsers read the same way: null (`null`, `~`,
empty), `true`/`false`, integers `-?(0|[1-9][0-9]*)` and `0x…`, floats
`-?(0|[1-9][0-9]*).[0-9]+`; it rejects as ambiguous `y/n/yes/no/on/off` in
any case, leading-zero and `0o`/`0b` integers, `_` separators, exponents,
`+` signs, sexagesimal numbers, `.inf`/`.nan` and timestamps (quote them).
Anchors, aliases, tags, merge keys, duplicate keys and several documents
per file are errors. JSON files are RFC 8259; JSONC adds comments and
trailing commas; JSON5 is the full JSON5 grammar. Object keys that must be
integers (`map`, `endpoints`, `bitmap_flags`) are written as `"0"` or
`"0x10"` in JSON. The schema is `schema/zdef-v1.schema.json` (JSON Schema
2020-12, generated by `zdefc schema`). Examples are
in `definitions/examples/`.

| Key | Type | Required | Meaning |
|---|---|---|---|
| `zdef` | int | yes | schema major version, `1` (8.5). A self-description fragment uses `zdef_fragment: 1` and has no `match`. |
| `id` | string | yes | stable ID `vendor/model-slug`, `[a-z0-9._/-]{3,64}`; user definitions use `user/...` |
| `revision` | int | yes | increases with every published change of this `id` |
| `vendor`, `model` | string | yes | display identity (HA device manufacturer/model) |
| `description` | string | no | stripped from catalog banks (fetched with the UI help) |
| `match` | list | yes | match clauses, OR-ed (6.2) |
| `white_label` | list | no | `{vendor, model, manufacturer: [names], model_id: [names], sw_build: [names], logical_type, hw_version: [ints], endpoints: {ep: {profile, device_id, in, out}}}`; the first entry whose constraints all hold sets the display identity (at least one given): each list contains the device's value (Basic ManufacturerName, ModelIdentifier, SWBuildID 0x4000, HWVersion 0x0003; names compare without trailing NULs and spaces only, so leading spaces count, as in zigbee-herdsman-converters' exact white-label fingerprints), the node descriptor's logical type equals, and `endpoints` are exactly the device's endpoints (zigbee-herdsman-converters' fingerprint rule: the same endpoint IDs, each with the given profile and device ID and the same cluster sets, order free; an empty list is no constraint), unlike a clause's subset match |
| `requires` | list | no | hub features needed (8.5); computed by the compiler, may be written |
| `priority` | int | no | tie-break between equal scores (3.3) |
| `device` | map | no | `power` (mains/battery/energy_harvesting), `sleepy`, `battery` (`voltage_to_percent: [min_mV, max_mV]` linear, or a named curve `3V_2100`, `3V_1500_2800`, `CR2032`), `checkin_s`, `availability` (`timeout_s`), `ota` (bool) |
| `generic` | map | no | tier-a knobs (5.5) |
| `endpoints` | map | no | endpoint display names `{1: left, 2: right}` |
| `self_description` | enum | no | `ignore` / `under` / `over` (default `over`, 3.3) |
| `configure` | list | no | extra configure ops (6.8) |
| `ignore` | list | no | `{ep?, cluster, cmd?}`: frames that must not create generic events or warnings |
| `entities` | list | no | entity definitions (6.3) |
| `tuya` | map | no | EF00 flags (10.3) |
| `gp` | map | no | Green Power device fields (13.5) |
| `x-wasm` | map | no | **reserved** (6.9) |

### 6.2 Match clauses

A clause is a map; all its fields must match (AND); a definition matches if
any clause matches (OR).

| Field | Value | Compared with |
|---|---|---|
| `manufacturer` | string, `{any: [...]}`, `{prefix: "..."}` | Basic 0x0004, exact, case-sensitive, after normalization: cut at the first NUL that follows text, then trimmed (zhc `normalizeModelID`; a name that starts with a NUL only loses trailing NULs), clause and device strings alike, also for index keys |
| `model` | same forms | Basic 0x0005, normalized alike; ASCII case-insensitive in a clause of model names and nothing else (`{model: …}`, zhc `zigbeeModel`, which zhc looks up and compares lowercased), exact in any other clause (zhc fingerprints compare `modelID` as it is) |
| `mfr_code` | int | Node descriptor manufacturer code |
| `app_version`, `stack_version`, `hw_version` | `{min, max}` | Basic 0x0001 / 0x0002 / 0x0003 |
| `sw_build` | string or `{prefix}` | Basic 0x4000 |
| `date_code` | string or `{prefix}` | Basic 0x0006; needs feature `match.date_code` |
| `power` | mains / battery | Basic 0x0007 / Node descriptor |
| `logical_type` | coordinator / router / end_device | Node descriptor logical type |
| `endpoints` | `{<ep>: {profile, device_id, in: [...], out: [...]}}`; `in`/`out` must be subsets | Simple descriptors |
| `gp` | 13.3 | GP commissioning data |

Indexing (9.1): each clause yields one or more **index keys**: `(manufacturer,
model)` pairs for exact names (one key per name of an `any` list), `(*,
model)` for model-only and prefix clauses, `(manufacturer, *)` for
manufacturer-only clauses, and `(mfr code, profile, device ID)` of the
lowest fully specified endpoint for fingerprint-only clauses. Prefix and
range constraints are re-checked after the index lookup.

Model ID case (zigbee-herdsman-converters 26.143.0 `findDefinition`): zhc
looks the device's model ID up lowercased (raw first, then normalized),
returns the only candidate if it has a `zigbeeModel`, then tries
fingerprints, whose `modelID` and `manufacturerName` it compares as they
are, and last compares `zigbeeModel` lowercased. The hub does the same per
clause: a clause of model names only matches the device's model ID in any
ASCII case (a model ID differing only in case scores as the exact name),
every other clause and every manufacturer name compares exactly. Index
keys stay exact names (older hubs look these up); a model-only clause
whose name has both upper- and lowercase letters also gets `(*,
lowercase model)`, and a hub looks the device's model ID up as reported,
in lowercase and in uppercase, so an all-lowercase or all-uppercase name
is found in any case in catalogs built before as well. A zhc fingerprint
of a model ID alone would be a model-only clause too: the generator marks
it `x-fingerprint: true` (8.2), an extension, so it is not folded (hubs
that do not know the key ignore it; they compare every name exactly).
Measured with the vectors of zhc 26.143.0 plus each `zigbeeModel` and
fingerprint model ID lowercased, uppercased and with swapped case (17,949
vectors): 15,384 pick zhc's definition (before: 9,065; 6,326 stayed
generic). Known differences: a fingerprint without a model ID (zhc reaches
it with the definition's model IDs in any case; its clause has them exact:
1 vector), and zhc's raw lookup shadowing the normalized one (a padded
model ID in another case that is some fingerprint's raw model ID gives zhc
only that definition, whose fingerprint then fails; the hub takes the
`zigbeeModel` definition: 6 vectors, Paulmann `RGBW light `). Letters
outside ASCII compare exactly (zhc lowercases them as well; no model ID of
the catalog has one).

### 6.3 Entities

Common fields:

| Field | Meaning |
|---|---|
| `key` | entity key (4.2) |
| `platform` | 4.3 |
| `device_class`, `unit`, `state_class`, `category`, `name`, `enabled` | 4.4 |
| `ep` | endpoint; default: the lowest endpoint whose Simple descriptor has the bound cluster (server for attributes, either for commands) |
| `access` | letters `r` read, `w` write, `p` report/push; defaults per platform: sensor/binary_sensor `rp`, number/select/switch/text `rwp`, button `w` |
| `report` | `[min, max, change]` or `off`. Generic entities get the 5.2 defaults (as edited by the user); definition entities get Configure Reporting only when `report` is given (`p` in `access` only says that the device pushes the value). A user's per-entity override wins over both (5.2) |
| binding | exactly one of `zcl`, `tuya`, `struct`, `gp`, `hub`, or `parts` / `triggers` / `press` (below) |
| transforms | `mul`, `div`, `offset`, `precision`, `invalid`, `map`, `value_on`/`value_off`, `from`, `to`, `codec` (6.4) |
| limits | `min`, `max`, `step`, `mode` (number, text) |
| `reset_after` | expression (seconds); for binary sensors without a "clear" report: set back to `false` after that time (Aqara example) |
| `present_if` | expression over the fingerprint (`gpd.*`, `fp.*`); the entity exists only if true |

Bindings:

| Binding | Fields | Read path | Write path |
|---|---|---|---|
| `zcl` | `cluster`, `attr`, `type` (ZCL type name: `bool`, `u8`…`u48`, `i8`…`i32`, `enum8`, `enum16`, `map8`, `map16`, `f32`, `str`, `ostr`), `mfr` (manufacturer code), `ep` | Read Attributes Response, Report Attributes (any endpoint/direction rules of ZCL), Write Attributes Response status | Write Attributes (0x02) with the given type and mfr code |
| `tuya` | `[dp, type]`; type `raw`, `bool`, `value`, `string`, `enum`, `bitmap` | EF00 dataResponse / dataReport (10) | EF00 dataRequest (or `sendData`, 10.3) |
| `struct` | `cluster`, `attr`, `mfr`, `codec` (named struct codec, 6.6), `tag` | a struct attribute decoded by the codec; value = the tagged field | — |
| `gp` | `{report: {cluster, attr, type, mfr?}}` or `{cmd: 0xNN}` | GPD attribute reports (0xA0–0xA3) or a GPD command payload (13) | — (bidirectional GPD writes are later) |
| `hub` | `{default: value}` | value stored by the hub (device option, e.g. a calibration only the hub applies) | stored by the hub; usable in expressions as `opt.<key>` |
| `parts` | map part name → binding + transforms | per part | per part |
| `triggers` (event) | list of `{cmd \| attr \| gp_cmd \| tuya, when?, event, attrs?}` | received frame → `when` → `event` expression → fire | — |
| `press` (button) | `{cmd: {cluster, id, mfr?, ep?}, payload?: expr}` or `{write: {cluster, attr, type, value, mfr?}}` or `{tuya: [dp, type], value}` | — | sends it |

### 6.4 Value transforms and their order

Decode (device → state), applied in this order; each step is skipped if not
given:

1. `codec` (named codec decodes bytes into a value, 6.6) or the binding's
   native decode (ZCL type, Tuya type);
2. `invalid`: raw value equal to it → state `null`;
3. `map` (raw → label) for select, enum sensors, climate modes; a raw value
   not in the map → `null` and a diagnostic counter;
4. `value_on` / `value_off` for bool platforms (default: non-zero = on);
5. `from` expression (7), with `x` = the value so far;
6. `mul`, `div`, `offset`: `x * mul / div + offset` (exact integer ratio,
   evaluated in f64);
7. `precision`: round to that many decimals (display hint for HA too).

Encode (command → device) runs the inverse: `precision` is ignored;
`(v − offset) * div / mul`, rounded to the attribute type; then `to`
expression if given (required when `from` is not invertible); `map` and
`value_on/off` are inverted automatically; then type checks: the value must be
within `min`/`max` and the ZCL type range, else the command fails with
`INVALID_VALUE` before anything is sent.

### 6.5 Example: one setting

```yaml
- key: temperature_offset
  platform: number
  category: config
  device_class: temperature
  unit: °C
  zcl: {cluster: 0x0402, attr: 0x0410, type: i16}
  div: 10
  min: -50
  max: 50
  step: 0.1
```

Encoded: 56 bytes of CBOR (8.2 key table; 21 of them are the key string). With the attribute report
`0x0402/0x0410 = int16 -15` the state is `-1.5`; a `set_value 2.3` writes
int16 23.

### 6.6 Named codecs and built-in behaviours

Some formats are too irregular for a bounded expression but common enough to
implement once in the hub. They are selected by name and parameters and form
a **closed, versioned set**; adding one needs a hub release, and definitions
that use it declare it in `requires` (8.5). v1 set:

| Name | Parameters | What it does | Users |
|---|---|---|---|
| `zcl_tagged` | — | sequence of `(tag u8, ZCL type u8, value)` → map tag → value | Lumi 0xFCC0/0x00F7, genBasic 0xFF01 (`aqara-rtcgq14lm-motion-p1.yaml`) |
| `tuya_schedule_day` | `day`, `transitions`, `variant` (`multi_dp` default, `trv602z`) | Tuya per-day schedule DP with the day number in byte 0 ↔ text `HH:MM/T …` (`trv602z`: `HH:MM/T/P …`, P = 2 eco, 3 comfort) (herdsman `thermostatScheduleDayMultiDPWithDayNumber`, `…_TRV602Z_WithDayNumber`) | Tuya TRVs |
| `tuya_schedule_week` | `variant` (required), `transitions`, `scale`, `min`, `max` | schedule DPs without a day number: `multi_dp` = `thermostatScheduleDayMultiDPWithTransitionCount` (byte 0 = 0, then `hour, minute, temp×scale u16 BE` per transition; defaults 4 transitions, scale 10, 5–35 °C); `single_dp` = `thermostatScheduleDaySingleDP` (day bitmask byte, up to 10 × `10-min segment, temp×10 u16 BE`, padded with `144,0,180`; the text starts with the day selector `monday`…`sunday`, `mon_sun`, `mon_fri`); `trv602z` (6 × `0xC0|min>>8, min, preset<<4, temp×10`); `trv603wz` (`7, count, (hour×10 + min/10, temp×2)*`) | Tuya TRVs |
| `bcd_time`, `hhmm` | — | packed times | timers |
| `ascii`, `utf16be_hex` | — | strings in raw DPs (herdsman `utf8String`, `utf16BEHexString`) | Tuya |
| `bitmap_flags` | `{bit: label}` | bitmap → list of labels (text sensor) | fault codes |

Built-in behaviours (not codecs) that definitions switch on by flags: Tuya
time sync and magic packet (10.3), occupancy auto-reset (`reset_after`),
battery percent from voltage (`device.battery`), IAS enrollment, Poll Control
handling. The herdsman generator maps herdsman's named helpers to these where
semantics match (17.2).

### 6.7 Events and buttons

Event entity (`philips-rwl022-dimmer.yaml`):

```yaml
- key: action
  platform: event
  device_class: button
  event_types: [on_press, on_hold, ..., recall_0, recall_1]
  triggers:
    - cmd: {ep: 1, cluster: 0xFC00, id: 0x00, mfr: 0x100B}
      event: >-
        lookup(payload[0], {1: "on", 2: "up", 3: "down", 4: "off"}) + "_" +
        lookup(payload[4], {0: "press", 1: "hold", 2: "press_release", 3: "hold_release"})
      attrs: {hold_time: "payload[6]"}
```

- `cmd` matches cluster, command ID, manufacturer code (if given, the frame
  must carry it), endpoint (if given), and by default either direction.
- `payload` is the ZCL payload after the ZCL header.
- `attr: {cluster, attr, mfr?, ep?}` (feature `trigger.attr`) listens to an
  attribute in Report Attributes frames instead of a command, for buttons
  that report their presses (SONOFF SNZB-01M):

  ```yaml
  - attr: {ep: 1, cluster: 0xFC12, attr: 0x0000}
    when: "x >= 1 && x <= 4"
    event: 'lookup(x, {1: "single", 2: "double", 3: "long", 4: "triple"}) + "_button_1"'
  ```

  `x` in `when`, `event` and `attrs` is the reported value; there is no
  `payload`. Every report fires, also one with the value of the report
  before. A Zone Status Change Notification counts as a report of ZoneStatus
  (0x0500/0x0002): some buttons are IAS zones (SONOFF SNZB-01-KF). The
  answer to a read and a value restored at a start fire nothing. `mfr` and
  `ep` filter as in `cmd`. One frame fires at most one event of an entity:
  the first trigger that matches. The hub binds nothing for such a trigger;
  a device that reports only to a binding needs a `bind` in `configure`
  (6.8). Hubs without the feature skip the definition.
- `event` must evaluate to one of `event_types`; anything else is dropped and
  counted. `when` (bool) filters before.
- Built-in de-duplication: same source, ZCL sequence number and command
  within 2 s → one event.
- `x-mute: {events, ms}` on a `cmd` trigger drops an event that no button
  press caused and that follows another command. An IKEA STYRBAR opens every
  arrow hold with such an `on`, about half a second after a Scenes command
  0x09 with value 0:

  ```yaml
  - cmd: {cluster: 0x0005, id: 0x0009, mfr: 0x117C}
    when: "u16le(payload, 0) == 0"
    event: "null"        # fires nothing itself
    x-mute: {events: ["on"], ms: 700}
  ```

  When the trigger's `cmd` and `when` match, the next event a command makes
  on the entity is dropped if it is one of `events` and its frame was
  received at most `ms` after the trigger's (however late the hub
  handles them). That next event ends the mute, dropped or not, so at most one
  is lost. No event is delayed. A dropped event reaches nobody: not the API,
  automations, MQTT, Home Assistant or Matter, nor `last`; `devices/diagnostics`
  counts it (`event_muted`). A light the remote is bound to directly still
  gets the command.

  `events` are among the entity's `event_types` (at most 8), `ms` is 1 to
  5000; zdefc and the hub refuse anything else. The mute is kept in RAM,
  one per entity. Hubs released before this key skip it: the
  definition works there and the event fires.

Button with a write (Efekta) or a command (zigbee-rs `reset_settings`):

```yaml
press: {write: {cluster: 0x040D, attr: 0x0202, type: bool, value: true}}
press: {cmd: {cluster: 0xFC6C, id: 0x00, mfr: 0x6D6B}, payload: 'pack("u8", 1)'}
```

### 6.8 Configure ops

```yaml
configure:
  - bind: {ep: 1, clusters: [0x0006, 0x0008, 0xFC00, 0x0001]}
  - write: {ep: 1, cluster: 0x0000, attr: 0x0031, type: map16, value: 0x000B, mfr: 0x100B}
  - read: {ep: 2, cluster: 0x0406, attrs: [0x0030], mfr: 0x100B}
  - report: {ep: 1, cluster: 0x0402, attr: 0x0000, type: i16, report: [10, 600, 10]}
  - cmd: {ep: 1, cluster: 0xEF00, id: 0x03}     # e.g. Tuya dataQuery (prefer tuya.query)
  - cmd: {cluster: 0xFC11, id: 0x01, payload: 'pack("u8", opt.sensitivity ?? 2)'}
  - group: {ep: 1, group: 0x0100}               # hub joins a group the remote sends to
  - checkin: {interval_qs: 14400}               # Poll Control 0x0020/0x0000, quarter-seconds
```

A `cmd` op's optional `payload` (sub-map key 62) is an expression yielding
bytes. It is evaluated when the configure plan is built, with `opt.*` and
`state.*` but without `x`, `payload` or time functions, so the op's
idempotence key (which includes the payload bytes) is stable; a payload that
fails to evaluate records the op as failed. In the canonical expression
order (constant pool) configure payloads come after `generic.patch` and
before `entities` (key order 10, 13, 14).

Ops run in order after the generic configure (5.3). Each op is idempotent;
failures are recorded, never fatal. The set is closed (no loops, no
conditions); the generator produces it by recording herdsman `configure`
functions against a mock device (17.2).

### 6.9 Reserved: WASM hook

`x-wasm: {module: "sha256:<hex>", exports: {decode: "...", encode: "..."},
fuel: n, memory_pages: n}` and the binding kind `wasm: {export: "..."}` are
reserved. A hub without WASM support treats any definition that `requires:
[wasm]` as non-matching (3.3), so later WASM-carrying definitions degrade to
the generic tier on older hubs. Semantics, sandbox limits and signing of
modules are out of scope here.

### 6.10 Tools

Besides `zdefc` and the web UI's definition editor (14.4),
[ZHA Quirk Builder](https://github.com/faronov/zha-quirk-builder#zigbee-rs-hub-export),
a desktop editor for ZHA quirks, exports its projects as definitions:
**Export → zigbee-rs-hub (.yaml)** turns each attribute mapping into an
entity with a `zcl` binding (manufacturer code, scaling, rounding,
limits, enum `map`, reporting), a cluster's skipped Configure Reporting
into `report: off` and `generic.patch`, and replaced ZHA default entities
into `generic.exclude`. What has no equivalent here (adding a cluster to
the descriptor, a bind without reporting, attributes of client clusters)
is listed as a warning and left out. The file is validated against
`schema/zdef-v1.schema.json` and, with `zdefc` installed, compiled; it is
uploaded as a user definition from the builder (`definitions/upload`) or
from the web UI's Catalog page.

---

## 7. Expression language

A small pure language for value transforms (`from`, `to`), event selection
(`event`, `when`), timers (`reset_after`), payload construction (`payload`)
and fingerprint conditions (`present_if`). Design limits: no loops, no
recursion, no user functions, no mutation, no I/O, forward-only jumps;
programs are verified before use and their cost is bounded by their length.

### 7.1 Types and semantics

| Type | Values | Notes |
|---|---|---|
| `int` | i64 | checked arithmetic: overflow → `null` |
| `float` | f64 | software f64 on the S3 is fine at these rates |
| `bool` | true / false | |
| `str` | UTF-8, ≤ 64 bytes at run time | literals, `lookup` results, `+` concatenation, `str()` |
| `bytes` | read-only view of the frame payload or a raw value; ≤ 64 bytes when built by `pack` | |
| `null` | unknown | propagates through arithmetic; `??` and `isnull()` test it |

- `int op int` stays `int`, except `/` which always yields `float` (`//` is
  floor division, `%` floor modulo). Mixed `int`/`float` → `float`.
- Comparisons between `int` and `float` compare numerically; `==` across other
  types is `false`.
- Bit operations need `int`; shifts are 0..63 (else `null`); `>>` is
  arithmetic.
- `&&`, `||`, `!` take `bool` (or `null`, treated as false); expressions are
  pure, so both sides may be evaluated.
- Every run-time error (out-of-range byte access, wrong type, overflow,
  division by zero) makes the whole expression `null`, and increments a
  per-entity error counter shown in diagnostics. It never aborts the hub.
- The compiler type-checks statically (variable types per context, function
  signatures), so most errors are caught when a definition is built or
  uploaded.
- Details fixed by the implementation: `==`/`!=` never yield `null`
  (`null == null` is true); `<`, `<=`, `>`, `>=` with a `null` operand yield
  `null` and also compare strings bytewise; `<<` drops bits shifted out
  (only the shift count is checked); `?:` takes the else branch on `false`
  or `null`; a non-finite float result is a run-time error; `round(x)`,
  `floor`, `ceil` and `int` return `int` (rounding half away from zero),
  `round(x, d)` returns `float`; `str(float)` prints at most 15
  significant digits, rounded, trailing zeros dropped, as a plain decimal
  for 1e-6 ≤ |x| < 1e21 and as `d.ddde±N` otherwise (JavaScript layout;
  `str(0.1 + 0.2)` = `"0.3"`, `str(21.0)` = `"21"`), so the VM links no
  float formatter; `min`/`max` take 2–8 arguments; built-ins return `null` when an
  argument is `null` (except `isnull`).

### 7.2 Grammar

```ebnf
expr      = let_expr | cond ;
let_expr  = "let" ident "=" cond { "," ident "=" cond } "in" expr ;
cond      = coalesce [ "?" expr ":" expr ] ;
coalesce  = or { "??" or } ;
or        = and { "||" and } ;
and       = compare { "&&" compare } ;
compare   = bitor [ ( "==" | "!=" | "<" | "<=" | ">" | ">=" ) bitor ] ;  (* no chaining *)
bitor     = bitxor { "|" bitxor } ;
bitxor    = bitand { "^" bitand } ;
bitand    = shift { "&" shift } ;
shift     = sum { ( "<<" | ">>" ) sum } ;
sum       = term { ( "+" | "-" ) term } ;
term      = unary { ( "*" | "/" | "//" | "%" ) unary } ;
unary     = ( "-" | "!" | "~" ) unary | postfix ;
postfix   = primary { "[" expr "]" } ;               (* byte at index *)
primary   = number | string | "true" | "false" | "null"
          | name | call | "(" expr ")" ;
name      = ident [ "." ident ] ;                     (* x, payload, state.k, opt.k, gpd.f, fp.f *)
call      = ident "(" [ arg { "," arg } ] ")" ;
arg       = expr | map_literal ;                      (* map literal only for lookup() *)
map_literal = "{" [ literal ":" literal { "," literal ":" literal } ] "}" ;
number    = decimal | "0x" hex | float ;
string    = '"' { char } '"' ;
```

Precedence follows Rust, not C: bit operators bind tighter than
comparisons, so `x & 0x10 == 0x10` means `(x & 0x10) == 0x10`; comparisons
do not chain. At most 8 `let` names per expression; a `let` name must not
reuse a context variable name (7.3).

### 7.3 Variables by context

| Name | Type | Available in |
|---|---|---|
| `x` | the binding's decoded value (`int`, `float`, `bool`, `str`, `bytes`) | `from`, `to` (the value being written); `when`/`event`/`attrs` of an `attr` trigger (the reported value) |
| `payload` | `bytes` | event `when`/`event`/`attrs` (not of an `attr` trigger), `gp {cmd}` bindings, `raw` DPs, `press.payload` |
| `state.<key>` | the current state of another entity of the same device; in `from`, `state.<own key>` is the entity's value before this report (`null` if none) | everything except `present_if`; read-only; cycles between different entities are forbidden (zdefc does not check this) |
| `opt.<key>` | value of a `hub` binding entity | everything except `present_if` |
| `last` | `str`/`null`: the entity's previous event type | event `when`/`event` |
| `gpd.device_id`, `gpd.manufacturer_id`, `gpd.model_id`, `gpd.src_id` | `int` | GP definitions, `present_if` |
| `fp.app_version`, `fp.hw_version`, `fp.mfr_code`, `fp.sw_build`, `fp.stack_version`, `fp.zcl_version`, `fp.date_code`, `fp.manufacturer`, `fp.model` | `int`/`str` (names trimmed of trailing spaces and NULs) | `present_if` |

An entity keeps its last value over a report that clears it with its own
state, e.g. the reason a plug gives for a switch-off and takes back at once:

```yaml
from: 'x == 0 ? state.trip ?? "none" : lookup(x, {1: "over_current"}, "other")'
```

- It survives a restart of the hub like every state. States are stored every
  15 minutes (every 6 hours when only diagnostic ones of the device changed)
  and at a clean restart: a power loss can lose the newest.
- The same value again changes nothing: `last_changed` stays.
- `state.<key>` is the first entity with that key: not for a key the device
  has on several endpoints.

### 7.4 Built-in functions

| Group | Functions |
|---|---|
| bytes | `len(b)`, `b[i]` (u8), `u8(b,o)`, `i8(b,o)`, `u16le/u16be/i16le/i16be(b,o)`, `u24le/…/i24be(b,o)`, `u32le/…/i32be(b,o)`, `f32le/f32be(b,o)`, `ascii(b,o,n)`, `hex(b)`, `pack(fmt, args…)` with a literal `fmt` of `u8 i8 u16le u16be i16le i16be u24le u32le u32be i32le i32be` items (result ≤ 64 bytes) |
| bits | `bit(x,n)` → bool, `bits(x,lo,len)` → int, `sext(x,bits)`, `bcd(x)` |
| math | `min`, `max`, `clamp(x,lo,hi)`, `abs`, `round(x[,digits])`, `floor`, `ceil`, `int(x)`, `float(x)`, `pow10(x)`, `log10(x)` |
| lookup | `lookup(x, {k: v, …}[, default])` (`null` if absent and no default) |
| strings | `str(x)` (int/float/bool to string), `+` on two strings |
| misc | `isnull(x)`, `battery_percent(mV)` (uses `device.battery`), `now()` (Unix seconds) and `tz_offset()` (seconds) — only in `to`/`press.payload` |

### 7.5 Bytecode

An expression compiles to a CBOR byte string: a stack-machine program for
one expression. All immediates follow the opcode; integers are LEB128
(zig-zag for signed). The definition carries one **constant pool** (top-level
key 17) shared by its expressions: floats, strings, `lookup` maps, `pack`
formats, state keys.

| Opcode | Mnemonic | Stack effect / immediate |
|---|---|---|
| 0x01 | `X` | push input `x` |
| 0x02 | `I8 v` | push small int −128..127 |
| 0x03 | `INT z` | push zig-zag LEB128 int |
| 0x04 | `CONST i` | push constant `i` |
| 0x05–0x07 | `NULL`, `TRUE`, `FALSE` | |
| 0x08 / 0x09 | `LDL n` / `STL n` | let-locals 0..7 |
| 0x0A | `STATE i` | push state of the entity whose key is constant `i` |
| 0x0B | `OPT i` | push hub option `i` |
| 0x0C | `PAYLOAD` | push payload bytes |
| 0x0D | `LAST` | push previous event type |
| 0x0E | `GPD f` / 0x0F `FP f` | push a GP / fingerprint field |
| 0x10–0x16 | `ADD SUB MUL DIV IDIV MOD NEG` | 2→1 (NEG 1→1) |
| 0x20–0x25 | `AND OR XOR BNOT SHL SHR` | bitwise |
| 0x30–0x38 | `EQ NE LT LE GT GE LNOT LAND LOR` | |
| 0x3C–0x3F | `JMP o`, `JZ o`, `JNN o`, `POP` | forward jumps by `o` bytes (u8); `JZ` pops; `JNN` jumps if top is not null and keeps it (for `??`) |
| 0x40 | `INDEX` | bytes, int → u8 |
| 0x48 | `LOOKUP i` | value → mapped value from constant map `i`, or null |
| 0x70 | `CALL f n` | built-in function `f` (u8) with `n` args |

There is no `END`: the program ends at the end of the byte string, and the
single value left on the stack is the result.

**Verifier** (runs on the hub on every definition load, also for the
compiler's output): opcodes known to this hub; immediates in range; every
jump forward and inside the program, landing on an opcode boundary; stack
depth computed along both branches of every jump, equal at merge points,
never below 0, never above 16, exactly 1 at the end; `CALL` arity matches the
function; constant indices and their types fit the opcode (`LOOKUP` needs a
map, `STATE` a string); program ≤ 255 bytes. Because jumps only go forward,
an expression executes at most `len` instructions; each instruction is
O(1) except `pack`/`+` on strings (≤ 64 bytes). Worst-case run time on the
S3: well under 10 µs.

Interpreter: a 16-slot value stack on the Rust stack (`enum Value {Null,
Bool, Int(i64), Float(f64), Str(&str), Bytes(&[u8])}`), strings and `pack`
results in a 512-byte arena inside the `Vm`; no heap use. The verifier also
tracks a type set per stack slot and rejects operations whose operands can
never have an accepted type (`"a" - 1`), variables and functions not
available at the site (7.3, `now()` outside `to`/`payload`), and reads of
`let` locals not stored on every path.

**Constant pool (canonical).** Pool entries are text strings, floats,
integers or `lookup` maps (`[[key, value], …]` in source order). Floats in
the pool are always encoded as floats or tag-4 fractions, never as
integers, so `x * 2.0` keeps float semantics. `event_types` and `attrs`
names are pool string indices too. The compiler fills the pool in one
canonical traversal, independent of the key order in the source: top-level
keys in key-table order (`generic.patch` entries in encoded-key order, then
`entities`); in an entity `from`, `to`, `reset_after`, `parts` (part-key
order, recursively), `event_types`, `triggers` (per trigger: `attrs` sorted
by name, `when`, `event`), `press.payload`, `present_if`, `attrs` (sorted by
name); inside one expression in code-emission order. Identical constants
share one entry. Code generation does no constant folding (`-5` is `I8 5;
NEG`).

### 7.6 Examples

| Source | Bytecode (hex) | Bytes |
|---|---|---:|
| `x == 1` | `01 02 01 30` | 4 |
| `x > 130536 ? 0 : x - 65536` (Aqara illuminance) | `01 03 d0 f7 0f 34 3d 04 02 00 3c 06 01 03 80 80 08 11` | 18 |
| `(state.detection_interval ?? 30) + 2` | `0a 00 3e 03 3f 02 1e 02 02 10` | 10 |
| `bit(payload[0], 0) && last != "press"` | `0c 02 00 40 02 00 70 00 02 0d 04 00 31 37` | 14 |
| `x == 0 ? 0 : round(pow10((x - 1) / 10000))` (FlowerX illuminance) | `01 02 00 30 3d 04 02 00 3c 0f 01 02 01 11 03 a0 9c 01 13 70 20 01 70 1b 01` | 25 |
| `u16le(payload, 2)` | `0c 02 02 70 07 02` | 6 |

(Output of `zdefc expr`, identical to `tools/zdefc-proto/zdefc.py expr`.
Constant indices depend on the definition's constant pool.)

---

## 8. CBOR encoding, versioning and hashing

### 8.1 Rules

- CBOR (RFC 8949) with **core deterministic encoding** (§4.2.1): preferred
  (shortest) integer and length encodings, definite lengths only, map keys
  sorted by their encoded bytes, no duplicate keys, no indefinite-length
  items, no tags except 4 (decimal fraction) and, in catalog form only,
  shared-string references (8.4). Integral numbers are integers. Other numbers (YAML
  decimals such as `0.1`) use the shorter of the shortest exact IEEE float
  (f16/f32/f64) and a tag-4 decimal fraction `[exponent, mantissa]`
  (exponent −1…−9); on a tie the float. `step: 0.1` is then 4 bytes
  (`c4 82 20 01`) instead of 9. The fraction is derived from the exact
  shortest round-trip decimal of the f64 (`0.30000000000000004` stays a
  float).
- All map keys are small unsigned integers from the key tables (8.2); unknown
  keys are an error for a hub of the same `zdef` major version and are
  ignored only inside the reserved range 64–127 ("optional extensions"),
  which is reserved in every map. Exceptions with other keys: `endpoints`
  and `map`-like integer maps (integer keys), `generic.patch` (entity keys
  as text), `attrs` (constant-pool indices).
- Enumerations (platform, device class, unit, state class, category, ZCL
  type, Tuya type) are integers (8.3).
- Expressions are byte strings (7.5).
- `map` transforms are flat arrays `[raw0, label0, raw1, label1, ...]`.

### 8.2 Key tables (v1)

Top level:

| Key | Field | Key | Field |
|---:|---|---:|---|
| 0 | zdef | 11 | endpoints |
| 1 | id | 12 | tuya |
| 2 | revision | 13 | configure |
| 3 | vendor | 14 | entities |
| 4 | model | 15 | gp |
| 5 | description | 16 | ignore |
| 6 | match | 17 | consts |
| 7 | white_label | 18 | source |
| 8 | requires | 19 | mfr |
| 9 | device | 20 | zdef_fragment |
| 10 | generic | 21 | templates |
| 22 | priority | 23 | self_description |
| 31 | x-wasm (reserved) | 64–127 | optional extensions (64 `x-partial`, 65 `x-join-mfr-code`, 66 `x-join-workarounds`, 67 `x-no-default-response`, 68 `x-configure`) |

Entity:

| Key | Field | Key | Field | Key | Field |
|---:|---|---:|---|---:|---|
| 0 | key | 13 | to | 26 | access |
| 1 | platform | 14 | mul | 27 | report |
| 2 | device_class | 15 | div | 28 | enabled |
| 3 | unit | 16 | offset | 29 | reset_after |
| 4 | state_class | 17 | precision | 30 | parts |
| 5 | category | 18 | invalid | 31 | event_types |
| 6 | name | 19 | map | 32 | triggers |
| 7 | ep | 20 | value_on | 33 | press |
| 8 | zcl | 21 | value_off | 34 | codec |
| 9 | tuya | 22 | min | 35 | present_if |
| 10 | struct | 23 | max | 36 | attrs |
| 11 | gp | 24 | step | 37 | hub |
| 12 | from | 25 | mode | | |

Entity key 38 is `invert` (cover direction, 5.1).

Sub-maps (bindings, match clauses, configure ops, device fields, codec
parameters, part names) share one table: `cluster 0, attr 1, type 2, mfr 3,
ep 4, id 5, attrs 6, clusters 7, value 8, codec 9, tag 10, cmd 11, report 12,
gp_cmd 13, when 14, event 15, write 16, any 17, prefix 18, manufacturer 19,
model 20, device_id 21, manufacturer_id 22, model_id 23, src_id 24, mask 25,
gp 26, bind 27, read 28, power 29, sleepy 30, battery 31,
voltage_to_percent 32, checkin_s 33, exclude 34, patch 35, disable 36,
only_endpoints 37, time_sync 38, magic_packet 39, query 40, security_min 41,
report_interval_s 42, vendor 43, tuya_schedule_day 44, day 45,
transitions 46, hvac_mode 47, hvac_action 48, target_temperature 49,
current_temperature 50, mfr_code 51, app_version 52, stack_version 53,
hw_version 54, sw_build 55, endpoints 56, profile 57, in 58, out 59, min 60,
max 61, payload 62, default 63`; 64–127 are extensions; then `group 128,
checkin 129, interval_qs 130, availability 131, timeout_s 132, ota 133,
ignore_commands 134, ieee 135, commands 136, server 137, client 138,
force_time_sync_s 139, bind_basic 140, gateway_status 141, send 142,
mcu_version 143, optimistic 144, dedup 145, interval_s 146, tuya 147,
zcl_tagged 148, tuya_schedule_week 149, variant 150, bcd_time 151,
hhmm 152, ascii 153, utf16be_hex 154, bitmap_flags 155, logical_type 156,
name 157, params 158, scale 159`, and the part names
`on_off 160, brightness 161, color_temp 162, color_xy 163, color_hs 164,
color_mode 165, effect 166, position 167, tilt 168, state 169, preset 170,
fan_mode 171, percentage 172, direction 173, oscillating 174,
target_temperature_low 175, target_temperature_high 176,
current_humidity 177, target_humidity 178, swing_mode 179, tone 180,
volume 181, duration 182, valve_position 183, running_state 184,
color_x 185, color_y 186, hue 187, saturation 188, command 189`, then
`date_code 190`. Keys
24–255 all take two bytes, so the gap costs nothing.

Named optional extensions (source key `x-<name>`, value any JSON, stored as
canonical CBOR with text keys): top level `64 x-partial` (the generator's
"partially translated" marker), `65 x-join-mfr-code` (a u16: the
coordinator manufacturer code a device of the definition wants while it
joins again) and `66 x-join-workarounds` (`[{match: IEEE prefix, code:
u16}]`, at most 32, in the catalog's record `hub/join-workarounds`; both
[`docs/coordinator-boundary.md` §2.8](coordinator-boundary.md#28-coordinator-manufacturer-code-while-lumi-devices-join)),
`67 x-no-default-response` (the device's frames the hub sends no Default
Response to, 10.2: `true` for all of them, zhc's `skipDefaultResponse()`,
or `[{cluster: u16, cmd?: u8}]`, at most 16, for those cluster-specific
commands of those clusters, every command without `cmd`) and `68 x-configure` (YAML: a list of `cluster/attribute` or `cluster`,
4 hex digits each, the generic configure the definition asks for, 5.3;
CBOR: one text, each entry lowercase and followed by `,`; a bank keeps top-level extension values as they are, without
shared string references), match clause `64 x-priority` (zhc's
definition priority), `65 x-white-label` (`true`: the clause only lists
white-label manufacturer names and scores as if it had none, 3.3) and
`66 x-fingerprint` (`true`: a zhc fingerprint of a model ID alone, compared
case-sensitively, 6.2), event trigger `64 x-mute` (6.7; in CBOR an array of
the time and the events' constant-pool indices) and `65`, an `attr` trigger
(6.7: a map of the attribute and the trigger's expressions; outside it the
trigger is a `cmd` 0x0A of the cluster whose `event` is `null`, so that hubs
before it read a valid definition with a feature they lack). A
white-label entry's `model_id`, `sw_build`, `logical_type`, `hw_version`
and `endpoints` are keys 64–68 of its map (`endpoints` in a clause's form),
in the extension range, so hubs before them skip them (they select the
white label by the constraints they know, from manufacturer names on)
instead of rejecting the definition. Other
keys 64–127 have no source form; the decoder
keeps them (top level, match clause, entity) so a decode/encode round trip
is lossless, and ignores them otherwise.

A decoder reads every sub-map with the one shared table, so a known key that
does not apply to that sub-map (e.g. `group` in a `zcl` binding) is ignored
by `decode` and rejected by the canonical check (`load_canonical`: the
re-encoded bytes differ).

A name matcher (`manufacturer`, `model`, `sw_build`) is a text string
(exact), an array (`any`; key 17 is not used in v1) or `{18: prefix}`.
A configure op, a `press` and a GP binding are one-entry maps keyed by
their kind. The authoritative tables for the hub and the compiler are
`crates/zdef/src/keys.rs` and `crates/zdef/src/enums.rs`; the CDDL for the
definitions repository (`schema/zdef-v1.cddl`) is to be generated from
them.

### 8.3 Enumerations

| Enum | Encoding |
|---|---|
| platform | 0 sensor, 1 binary_sensor, 2 number, 3 select, 4 switch, 5 button, 6 text, 7 light, 8 cover, 9 climate, 10 lock, 11 fan, 12 event, 13 siren, 14 valve, 15 update |
| device_class | index into one table of all HA device-class strings (union over platforms, ~110 entries), append-only |
| unit | index into one table of HA unit strings, append-only |
| state_class | 0 measurement, 1 total, 2 total_increasing, 3 measurement_angle |
| category | 1 config, 2 diagnostic |
| access | bitmask 1 read, 2 write, 4 report |
| ZCL type | the ZCL data type code (0x10 bool, 0x18 map8, 0x20 u8, … 0x29 i16, 0x30 enum8, 0x39 single, 0x41 octet string, 0x42 char string) |
| Tuya DP type | the Tuya code (0 raw, 1 bool, 2 value, 3 string, 4 enum, 5 bitmap) |
| power | 0 mains, 1 battery, 2 energy_harvesting (match clauses: 0, 1) |
| logical_type (match) | 0 coordinator, 1 router, 2 end_device |
| mode (number/text) | 0 auto, 1 box, 2 slider, 3 text, 4 password |
| self_description | 0 ignore, 1 under, 2 over |
| tuya.time_sync | 0 off, 1 1970, 2 2000 (source: `off`, `1970`/`2000` as integers or strings) |
| tuya.send | 0 dataRequest, 1 sendData |
| tuya.query | key 40: bitmask 1 configure, 2 announce; key 146 `interval_s` (source: a list of `configure`, `announce`, `{interval_s: N}`) |
| battery curve | 0 3V_2100, 1 3V_1500_2800, 2 CR2032 (or `{32: [min_mV, max_mV]}`) |
| codec | 0 zcl_tagged, 1 tuya_schedule_day, 2 tuya_schedule_week, 3 bcd_time, 4 hhmm, 5 ascii, 6 utf16be_hex, 7 bitmap_flags; a codec with parameters is `{code: {params}}` (6.6); `struct.codec` is the code |
| schedule variant | 0 multi_dp, 1 single_dp, 2 trv602z, 3 trv603wz |
| template name | 0 hue_light, 1 lumi, 2 tuya, 3 tuya_metering_zero_debounce (feature 20 + code) |
| `map` keys | integers; the source may also write `"true"`/`"false"` (1/0) |

Only `source` (free text) and names stay strings. Closed sets were text in
the draft of v1 and became integers before the v1 freeze.

Tables are append-only within a `zdef` major version; an index unknown to a
hub (newer table) makes the field "unknown" (the entity is still created,
without that device class or unit) and is reported in diagnostics.

### 8.4 Strings: standalone and catalog form

- **Standalone form** (user uploads, fetched definitions, self-descriptions,
  hashing): strings inline.
- **Tuya manufacturer names** of the form `_TZxxxx_` + 8 × `[0-9a-z]` (prefix
  from a fixed table: `_TZE200_`, `_TZE204_`, `_TZE284_`, `_TZ3000_`,
  `_TZ3210_`, `_TZE202_`, `_TYZB01_`, `_TZ3290_`, append-only) are always
  encoded as a 7-byte byte string: prefix index (u8) + the base-36 suffix as a
  48-bit big-endian integer. This is part of the canonical form. It cuts the
  ME167 definition by 171 bytes (19 packable names); together with the
  white-label indices below by 442 bytes (1 461 → 1 019 B in the prototype,
  1 024 B catalog form with `requires`, appendix 20).
- `white_label` manufacturer lists are indices into the definition's own
  `match` name list: the manufacturer names of all clauses in order (exact
  names and `any` lists). Packed names apply to every manufacturer matcher,
  exact or `any` (the prototype packed only `any` lists).
- **Catalog form** (inside a bank, 9.1): selected repeated strings
  are replaced by a reference to entry *n* of the
  bank's string table, encoded like the shared-item references of "Packed
  CBOR" (draft-ietf-cbor-packed): simple value *n* for *n* < 16, tag 6 with
  *n* − 16 otherwise. The bank format version pins this encoding, whatever
  the draft's final numbering. A vendor template's `params` (key 158,
  free-form, 17.4) stay as they are. Catalog form is derived mechanically
  from the standalone form and is never hashed.

### 8.5 Versioning

- `zdef` (key 0) is the schema **major** version. A hub supports a set of
  majors; a definition with an unsupported major is skipped. Additions that
  old hubs can safely ignore go into the optional extension range (keys
  64–127) without a major change.
- `requires` (key 8) lists **feature IDs** (small ints, append-only table,
  ascending in the CBOR): `1 expr-v1`, `2 tuya`, `3 gp`,
  `4 struct.zcl_tagged`, `5 codec.tuya_schedule_day`,
  `6 codec.tuya_schedule_week`, `7 codec.bcd_time`, `8 codec.hhmm`,
  `9 codec.ascii`, `10 codec.utf16be_hex`, `11 codec.bitmap_flags`,
  `12 match.date_code` (a match clause with `date_code`: hubs before it skip
  the definition instead of matching it without the date),
  `13 trigger.attr` (event triggers on a reported attribute, 6.7),
  `20 template.hue_light`, `21 template.lumi`, `22 template.tuya`,
  `23 template.tuya_metering_zero_debounce` (implemented by the hub after
  0.3.0; `21` and `22` after 0.4, each with the helpers 17.4 lists) (vendor
  templates, C tier 17.4: `templates: [{name, params}]`, `params`
  free-form, key 21 at the top level), `60 wasm` (reserved). The compiler computes it from what the definition
  uses and merges names written in the source; the hub rejects a definition
  that uses a feature it does not list. A hub lacking any listed feature
  treats the definition as non-matching (3.3); a code it does not know at
  all (a newer catalog's) is missing as well and named `feature N`.
- `revision` orders versions of one `id`. The catalog index keeps only the
  newest revision per `id` that this hub can run (a catalog may carry an
  older revision for older hubs, selected by `requires`).
- The bytecode version is tied to `expr-v1`; a new opcode or built-in is a new
  feature ID (`expr-v2`).

### 8.6 Hashing

`content_hash = SHA-256(standalone canonical CBOR)`. It identifies a
definition everywhere: resolution records (3.4), the fetch protocol (9.3),
de-duplication of user uploads, golden tests. The first 8 bytes in hex are
the short form shown in the UI. Self-description schemas use the same hash
over their decompressed CBOR (12.3).

---

## 9. Catalog: banks, signatures, on-demand fetch, OTA, user definitions

### 9.1 Bank format

A bank is one file in `hubdata` (`defs/bank-a.zdb`, `defs/bank-b.zdb`;
LittleFS), at most 256 KiB on 4 MB boards (16).

```text
Header (64 B, little-endian):
   0 magic "ZDB1"            4 format u16 (1 or 2)     6 signature length u16
   8 bank generation u32    12 catalog date u32 (YYYYMMDD)
  16 catalog serial u16     18 blocks u16             20 definitions u16
  22 shared strings u16     24 index keys u32         28 string section length u32
  32 SHA-256 of the body (everything after the signature)
Signature:     COSE_Sign1 (RFC 9052), EdDSA/Ed25519 (alg -8), protected {1: -8},
               unprotected {4: kid}, detached payload (nil) = the 64-byte header;
               kid = first 8 bytes of SHA-256 of the public key
String table:  format 2 (written since 2026-11-21): u32 count, (count + 1) × u32
               offsets into the text area (the last = its length), the text
               area (UTF-8, concatenated); read in place from memory-mapped
               flash, no RAM. Format 1: u32 inflated length + raw deflate of a
               CBOR array of text strings, inflated into RAM (~32 KiB for the
               2 289-definition release bank). Catalog form, 8.4
Index:         n × 12 B, sorted by (key hash, block, slot):
                 u64 key hash (SipHash-2-4, key "zdef-index-v1" padded with NULs
                 to 16 bytes, over the canonical CBOR of the index key, below)
                 u16 block number, u8 slot in block, u8 flags (1 recheck,
                 2 fingerprint key, 4 white-label name)
Block table:   (blocks + 1) × u32 offsets into the block area (the last = its length)
Blocks:        raw deflate, ≤ 4 KiB uncompressed each, holding whole definitions
               in catalog form, each prefixed by its uncompressed length (u16)
```

Index keys (canonical CBOR arrays): `[0, manufacturer, model]` for exact
names (one per name of `any` lists), `[1, model]` for model-only and
manufacturer-prefix clauses, `[2, mfr_code or null, profile, device_id]` for
fingerprint-only clauses (from the clause's lowest endpoint that gives both
profile and device ID; a hash over the whole endpoint structure, as the
draft said, cannot be computed from a device whose Simple descriptors are a
superset), `[3, manufacturer_id, model_id]` for GP clauses with an unmasked
model ID, `[4, device_id]` for other GP clauses with a DeviceID (masked model
IDs, SrcID ranges), `[5, manufacturer_id]` for masked GP model IDs without a
DeviceID, `[6, manufacturer]` for manufacturer-only clauses (zhc fingerprints
with a `manufacturerName` and no model, common for Tuya; rechecked). A clause
that yields no key is rejected by the bank builder. The hub computes the same
keys from the fingerprint (trimmed names; the manufacturer alone; every
endpoint with and without its manufacturer code). The catalog form drops
`description` and replaces text items that are not map keys with shared
references where that is shorter. Format 2 counts a string once per
estimated 4 KiB block (before substitution): DEFLATE already handles local
repeats. A shared string enters the table only if the estimated saving
exceeds the cost of its UTF-8 text and one four-byte offset. Format 1
still counts a string once per definition.

- **Compression**: the builder emits the shorter of dynamic and static
  Huffman coding per block. Raw deflate decoded with the ESP32-S3 ROM `tinfl`
  (`esp_rom_miniz`, zero code size) into a 4 KiB PSRAM buffer with
  `TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF`, so no 32 KiB window is
  needed. One definition load = one block inflate (≤ 4 KiB, ~0.5 ms).
- **Lookup**: hash the device's `(manufacturer, model)` (and `(*, model)`
  with the model as reported, in lowercase and in uppercase, 6.2, and the
  fingerprint key), binary-search the index (read in place from the
  memory-mapped bank), inflate the block, decode each candidate's head
  (its match clauses, priority, revision, `requires` and templates),
  re-check the full clause (6.2), score (3.3), and decode the chosen
  definition only (the next best when it is corrupt).
- **RAM without PSRAM** (format 2, measured on the host with a counting
  allocator, `cargo test -p zdefc --test bank_heap -- --nocapture`,
  `ZDEF_BANK=bank-4m.zdb` for the release bank): the bank (index, string
  table, blocks) stays in flash; a lookup allocates the inflater state
  (10.5 KB with `miniz_oxide`; the ROM `tinfl` state is about the same),
  the 4 KiB block buffer and the decoded definition: 7.3 KB median, 33.7 KB
  for the largest of the 2 289 definitions (inflater excluded), all freed
  unless the definition is used. The same bank in format 1 holds 31.9 KB of
  inflated string table for as long as the catalog is open. Format 2 costs
  15 KiB of flash for that release (213.1 KiB instead of 197.8 KiB per bank,
  43 KiB below the 256 KiB 4 MB bank).
- **Atomic switch** (implemented, `hub_app::catalog::store`): the active
  bank is chosen by a 68-byte record in the catalog state area (16.1), two
  4 KiB slots written alternately, the valid one with the higher sequence
  number counts: `"ZCS1"`, u32 sequence, u8 active slot (0, 1, 0xFF none),
  u32 bank size, u32 lowest accepted bank generation, u32 manifest length,
  u64 lowest accepted manifest version, SHA-256 of the bank file, CRC-32C.
  A new bank is written into the inactive slot (sector by sector, one chunk
  in RAM), checked in place (SHA-256 against the manifest, COSE signature of
  the header against the trusted keys, body hash), then the record flips
  and the engine's catalog is swapped; every device re-resolves and the
  per-device changes are reported. The hub does not decode every
  definition at install (the generator validated them before signing; on
  the BR board a full decode took more than 30 s and ran the heap out):
  each lookup decodes and verifies the definitions it loads and skips one
  that fails. At boot the active bank is checked again (signature, body
  hash); a bank that fails is not used and the hub
  runs with "no catalog" (generic, user and fetched definitions still work)
  until the next update. A bank whose generation is below the last accepted
  one is refused (anti-rollback; `force` overrides for uploads).
- **Readers hold what they read** (`hub_app::catalog::data`): every
  in-place read of `hubdata` (the active bank, the installed manifest's
  shard hashes, the fetched definitions, the web tools) is a view that
  holds its region (`hub_devices::held::Held`, a lease in the partition's
  table): until the last holder drops it, a write or an erase overlapping
  it fails (`ResourceBusy`: "the hubdata region is being read"; an upload
  answers `busy`) instead of changing bytes a reader has. A lookup that runs across a bank change finishes on
  the generation it started on; the old slot takes the next bank only once
  its catalog is gone. The same on the ESP hubs (the mapping) and on the
  host (`MemData`, whose writes touch only the bytes they change).

### 9.2 Local definitions

Implemented (2026-11-21):

- user definitions (uploaded, 14.4) stay in the host store journal
  (`udef/<id>`), decoded in RAM (few, small);
- definitions fetched on demand (9.3) go to the local area of `hubdata`
  (`hub_app::catalog::local`): two halves written alternately, each a
  16-byte header (`"ZLD1"`, generation, CRC-32C) and 4-byte aligned records
  (u16 length, u8 key count, u8 kind, CRC-32C, the index-key hashes, the
  standalone CBOR). They are read in place from the mapping (no RAM until a
  fingerprint asks for them), through one view of the live half's used part
  (appends write after it, compactions the other half). A torn record (power lost while appending)
  ends the log and the next append compacts into the other half; the new
  header is written last, so a power cut during compaction keeps the old
  half;
- self-description schemas (12): still in the device registry.

Budget: 64 KiB on 4 MB (two 32 KiB halves; decided, D10; 16.1), 128 KiB on
8 MB. The area is a cache, least recently stored first out (API 1.11):
when a fetched definition does not fit, compaction keeps every definition
a paired device resolves to (pinned) and as many of the others as fit,
newest first; if it still does not fit next to the pinned ones, it is
refused (`no_space` in the `definition_fetched` report's `skipped`).
Pinned definitions and user definitions are never evicted.

### 9.3 On-demand fetch

When a device resolves to "generic only" and the hub has Internet access
(setting, default on, D21), the hub asks the definitions repository:

```text
{base} = https://github.com/faronov/zigbee-rs-definitions/releases/latest/download

GET {base}/manifest.cose          signed; catalog version, shard and bank hashes
GET {base}/shard-{hh}.cbor        everything for key-hash prefix hh (256 shards)
GET {base}/bank-4m.zdb            bank for 4 MB hubs (9.1), for catalog OTA
GET {base}/bank-8m.zdb            bank for 8 MB hubs
```

- **Hosting** (D9): every catalog release of `faronov/zigbee-rs-definitions`
  is a GitHub Release (tag `catalog-YYYY.MM.DD[.n]`). GitHub's
  `releases/latest/download/<asset>` redirect gives stable URLs; a hub can pin
  a tag instead. HTTPS (the redirect goes to
  `release-assets.githubusercontent.com` or `objects.githubusercontent.com`);
  the hub's own download trusts only the pinned roots of
  `hub_update::roots`, not ESP-IDF's certificate bundle
  ([crates/hub-update/certs/README.md](../crates/hub-update/certs/README.md)).
- **Shards hold the definitions themselves**, not pointers: a release may
  carry at most 1 000 assets, so one asset per definition is impossible.
  `shard-{hh}.cbor` is a CBOR array of `[index key hashes, requires
  (array), standalone definition (byte string)]`, one record per definition
  that has index keys in prefix `hh` (the top byte of the 64-bit key hash),
  ordered by definition ID; the key hashes are a uint for one key and an
  ascending array for several (≈ 20–30 definitions, a few KiB deflated).
  Shards hold every definition, partial ones included. 256 shards + 2 banks
  + manifest + 2 reports = 261 assets.
- `manifest.cose`: COSE_Sign1, Ed25519 (alg −8), embedded payload: a CBOR
  map `{0: format 1, 1: catalog date, 2: serial, 3: minimum hub feature set,
  4: [{0: bank asset name, 1: SHA-256 of the published (signed) file,
  2: size, 3: definitions, 4: bank generation}], 5: 256 × (shard SHA-256 or
  null), 6: content digest, 7: source {text: text}}`. The content digest is
  the SHA-256 of the ascending content hashes of all shard definitions (equal
  digests = same definitions); `source` is informational (`zhc` version,
  repository commit). Keys 64–127 are ignored. Shards and banks
  are verified by these hashes and each definition by its content hash, so
  only the manifest is signed. The manifest's version must not go backwards
  (anti-rollback, stored in config).
- **Keys** (D9): the signing key is an Ed25519 private key in the GitHub
  Actions secrets of `faronov/zigbee-rs-definitions` (`ZDEF_SIGNING_KEY`,
  owned by the user; an unencrypted PKCS#8 PEM as `openssl genpkey -algorithm
  ed25519` writes it, `zdefc` also accepts the hex seed); the release
  workflow signs the bank headers and the manifest with `zdefc catalog sign`
  and checks the result with `zdefc catalog verify` against
  `keys/zdef-catalog-ed25519.pub.pem` (key ID `66f64ac1cbfc9e27`). The hub
  firmware carries that public key in slot 0 and one spare slot for a
  rotation key; a rotation ships the new public key in a hub release first,
  then switches the secret. Users can add their own keys (14.4) for private
  catalogs.
- The server learns only the shard (1/256 of the key space), not the exact
  model.
- A fetched definition goes to the local area (9.2), then resolution
  reruns. Automatic fetches of a shard that failed are rate-limited (at
  most hourly, per shard however many devices list it); a definition the
  local area has no room for counts as a failure: the shard is `stale`
  (and unchecked for a device left without a definition) until it is
  stored, the devices keeping what they run. Records a shard stored stay
  while the rest of it is stored: the one that does not fit beside them
  fails, whatever the order, so a full area settles. A shard fetched
  for other devices is fetched again at once for a device it was not
  checked for (the hub keeps only the definitions that matched the devices
  then), and a device whose definition the local area already holds
  resolves from it without a fetch.
- **Implementation** (2026-11-21, `hub_app::catalog::service`): at first
  **the hub downloaded nothing** (no TLS stack in the firmware); since API
  1.11 the images with TLS download it themselves (9.6), and the others
  still work as follows. The release is
  mirrored to GitHub Pages (`https://faronov.github.io/zigbee-rs-definitions/latest/`,
  which, unlike release assets, allows cross-origin reads), and clients
  with Internet access fetch the files and upload them in chunks through
  the API: the web UI, the Home Assistant integration (`zigbee_rs_hub.update_catalog`,
  daily check) and `hubctl catalog-push`. The hub streams each upload into
  flash (manifest and shards into the scratch area, banks into the
  inactive slot, the web tools into their area), one chunk in RAM, and
  checks it in place: the manifest by its signature and version, every
  other file by the SHA-256 the installed manifest lists (a bank also by its
  own signature and body hash). Uploads go in chunks of at most 4 KiB: a
  hub without PSRAM holds the frame, the parsed request and the decoded
  bytes at once, and the hub keeps the installed manifest without its 256
  shard hashes (read in place when needed). `catalog/status` tells clients what to
  fetch: `wants` (the bank for this hub's slot size if newer, the web tools
  if different) and `missing` (devices whose fingerprint is complete — from
  the configure of their interview on, which waits for the definition
  (5.3) — and that resolve to generic only, with the shards holding their
  index keys; also the event `definition_needed`). From an uploaded shard the hub keeps the
  records with those devices' keys that score against their fingerprints
  and need no feature it lacks, appends them to the local area and
  re-resolves the devices. Devices whose definition came from a shard are
  matched as well, against records that outrank it (score, then priority):
  a device's keys span several shards that clients upload in turn, and a
  later shard may hold the better definition (hub 0.3.0 kept the first).
  Records that score but need a feature it lacks
  are decoded anyway (all features) to be named: the device keeps them as
  `refused` (id, white-label vendor and model, missing features, score,
  priority, the shard it was found in) in its registry record (they
  survive a restart), with the catalog version and the device's shards
  checked under it. A shard check replaces that shard's findings only (a
  shard uploaded for another device that shares a key checks that shard
  only); a device with refusals is checked again under a newer catalog —
  and after a restart on a firmware that gained their features, which
  drops those (what it can run now is fetched; a family template's
  `template.<family>.<item>` when the firmware's template code differs,
  `templates::REVISION` saved with the refusal) — until every one of its
  shards is: `missing` lists it with `recheck: true` also while it has a
  definition (the web UI does not count those as "without definition").
  `missing` lists a device's shards not yet checked under the installed
  catalog (a generic device whose shards are all checked stays listed,
  without shards; a new fingerprint, after a re-interview, has none
  checked); `definitions/fetch` lists all of them. The recheck after a
  firmware update is a flag of its own in the record, cleared only once
  every shard of the device is checked. `missing`,
  `definitions/fetch` and `devices/diagnostics` (`catalog_refused`) list
  those that would be chosen over its current definition (all of them
  while it is generic only; none while a definition is pinned); when the
  device runs a catalog definition, the best of them is its record's
  `definition_approximate`. A definition already stored is stored again
  when a shard has keys it was not stored under (a shard record carries
  the definition's keys in that shard only); the new record supersedes the
  older ones whose keys it has (they are not read, and compaction drops
  them). Uploads survive a dropped connection
  (`catalog/status` `upload.written`). Shards are checked against the
  *installed* manifest, so after the mirror moved to a newer release a
  client installs its manifest (and what it then `wants`) first: the web
  UI compares the signed manifest's version (`date << 16 | serial`) with
  `catalog/status` `manifest.version` before fetching shards and, after a
  shard refused with `verification_failed` (SHA-256 differs), installs a
  newer one and retries once; an older or the same manifest is not
  uploaded and nothing loops. With the same release online it completes
  what `wants` still lists (an interrupted bank or web tools upload
  continues from `upload.written`); a newer release's manifest replaces
  such an upload (the hub drops it), and its files start at offset 0. A
  `busy` hub (another target's upload advanced in the last 30 s) gets one
  retry 30 s later; a failed update does not stop the shard fetch.
- Without Internet anywhere: the UI offers "upload a definition" and
  "update the catalog from files" (the same upload API).

### 9.4 Catalog OTA

The catalog is versioned and released independently of the hub app:

1. A client (web UI, Home Assistant, `hubctl`) checks `manifest.cose` on
   the mirror (Home Assistant daily when the hub's `auto_update` setting is
   on; the web UI when its Catalog tab opens with `auto_update` on, before
   the shards of Find definition / Fetch, and before the shards of a
   `definition_needed` with `auto_update` on), uploads
   it, and uploads the bank (`bank-4m.zdb` / `bank-8m.zdb`, the one built
   for the hub's slot size) when `catalog/status` `wants` it, and the web
   tools (`zdefc-web.zwb`).
2. It streams it into the inactive bank file, verifies signature and hash,
   decodes every definition, checks that every definition referenced by a
   paired device's resolution still exists or has a successor `id`.
3. It flips the active bank record (9.1).
4. It re-resolves devices whose referenced definition changed (3.4) and
   reports per device what changed.

A bank built for a newer hub (definitions it cannot run) is still usable:
those definitions are skipped by `requires`.

Since API 1.11 a hub with TLS checks the mirror itself, daily (9.6); on
demand an update refreshes the shards a newer manifest changed that the
device's fetched definitions came from (`stale`), and the devices
re-resolve to the new revisions (definitions are immutable and shared:
a changed one is a new record that supersedes the old).

### 9.5 Precedence of sources (summary)

user definition > self-description (unless the catalog definition says
`self_description: ignore/under`) > catalog bank = fetched cache (higher
score wins; equal score: fetched, because it is newer) > generic.

### 9.6 Catalog modes and the hub's own download

Implemented (API 1.11, `hub_app::catalog::{mode, sync, state}`). Each hub
holds the catalog in one of two modes (`catalog/mode/get`,
`catalog/mode/set`):

- **`full`**: the whole catalog as a bank (9.1), installed and updated as a
  whole; definitions the bank lacks are still fetched on demand.
- **`on_demand`**: no bank; only the definitions of the devices present,
  fetched shard by shard (9.3) into the local area (9.2, a cache that
  never evicts what a paired device runs). Nobody has every device: a
  few KiB instead of the bank's few hundred.

| Hub | `hubdata` | Default | `full` offered | Downloads itself |
|---|---|---|---|---|
| S3, 8 MB (PSRAM) | 2 944 KiB: 2 × 576 KiB banks | `full` | yes | yes (TLS) |
| SONOFF Dongle Max (16 MB, PSRAM) | 1 920 KiB window: 2 × 576 KiB banks | `full` | yes | yes (TLS) |
| Linux hub | `catalog.bin`, 1 MiB: 2 × 256 KiB banks | `full` | yes | yes (HTTPS; not the MIPS builds) |
| SLZB-06 (16 MB, no PSRAM) | 1 920 KiB window | `on_demand` | yes | no |
| SONOFF ZBBridge-PR2 (S3, 16 MB, PSRAM) | 8 MiB: the 1 920 KiB map (2 × 576 KiB banks, mapped alone), the OTA image store after it | `full` | yes | yes (TLS) |
| AVATTO GW90-TI (16 MB, no PSRAM) | 8 MiB: the 1 920 KiB map (2 × 576 KiB banks), the OTA image store after it | `on_demand` | yes | no |
| S3, 4 MB | 256 KiB: no banks | `on_demand` | no | no |
| Lite edition (4 MB, no PSRAM) | 256 KiB: no banks | `on_demand` | no | no |

Without PSRAM the default is `on_demand` (a bank lookup's block buffer and
decoding come out of the heap); `full` is offered wherever bank slots exist
and the manifest's bank fits them. A hub that already holds a bank when it
starts without a chosen mode keeps `full`.

The images whose `hubdata` has no bank slots (the 4 MB S3, the lite
edition's 4 MB images, the Zigbee Bridge Pro's) are built without the full catalog's
code (hub-app feature `catalog-full`, hub-devices `bank`): no bank upload,
download, check, activation or export, no web tools install or `/zdefc/`
route. They keep the signed manifest, the shards checked against it, the
local cache, the user's definitions and the clients' own compilation
(`zdefc`, Home Assistant). On a larger `hubdata` (a 4 MB S3 image on a
table before 0.5.0) such an image is on demand only as well and leaves a
stored bank, its record and the web tools as they are. On every hub
without bank slots (API 1.11) `catalog/mode/set` `full` and an upload of
`bank` or `web` answer `unsupported`; with and without the code the
answers and the `hubdata` bytes are the same (`catalog_noslot_golden`,
`crates/hub-app/tests/golden/baseline/`).

- **Switching** to `on_demand` copies the definitions the devices run from
  the bank into the local area first (standalone CBOR under the index keys
  that lead to them, `BankCatalog::export`), then forgets the bank (the
  record's active slot; the slots are free for a later install), and the
  devices re-resolve to the copies: they keep working, also without
  Internet. If the copies do not fit next to the pinned fetched
  definitions, the switch is refused (`no_space`) and nothing changes.
  The reply has `freed` (the bank's bytes) and `kept` (definition ids).
  Switching to `full` makes the bank wanted again (`wants.bank`; the hub
  downloads it, or clients upload it). A bank upload is refused on demand.
- **The hub's own download** (images with TLS, feature `catalog-fetch`:
  the 8 MB S3 and the Dongle Max through `esp_http_client`, the Linux hub
  through rustls; both trust only the pinned roots of `hub_update::roots`
  — GitHub's hosts and GitHub Pages, no certificate bundle). A run, on a
  thread of its own: the mirror's `manifest.cose` (signature and
  anti-rollback as an upload), in `full` mode the bank and the web tools
  the manifest lists, then the shards of the devices without a definition
  (`missing`, with `auto_fetch`) and the `stale` ones (with
  `auto_update`), each checked against the installed manifest's SHA-256.
  Runs: daily with `auto_update` (the first a minute after the start), at
  once for a device that needs a definition (`auto_fetch`), when there is
  no manifest yet, after a switch to `full`, and on `catalog/update`.
  The configured mirror first, the release downloads
  (`releases/latest/download`) after it. A shard that differs from the
  installed manifest (the mirror moved on) makes the run check the
  mirror's manifest and fetch the shard once more; if it still differs
  (the mirror serves an older release than a client installed, or its
  manifest was refused), that error ends the run. A run keeps its first 8
  errors (the rest are counted).
- **Resumable, power-cut safe.** A bank streams into the inactive slot;
  the active-bank record flips only after the file's SHA-256, its
  signature and body hash check out, so the old bank serves until then.
  Within a run a dropped connection asks for the rest (`Range`); the
  progress (whole sectors, every 64 KiB, and where a run failed) is kept
  in the journal (`cat/state`): after a restart the written part is read
  back for the hash and the download continues there. Shards and the
  manifest come into RAM (at most the scratch and manifest areas).
- **Offline.** A failed run changes nothing the hub has; it is retried
  after 15 min, doubling up to 6 h (a shard whose download failed at most
  hourly; the shards a run that went offline on a shard had left wait an
  hour too, unless a manifest gets through or a device that joined since
  and waits for its definition needs one; other shards are fetched at
  once), and `catalog/status` `sync.last_error` says why.
- **Memory on the ESP hubs.** mbedTLS allocates from PSRAM first
  (`CONFIG_MBEDTLS_CUSTOM_MEM_ALLOC`, the allocator `zrh_espapp::alloc::init`
  sets; internal RAM only without PSRAM): the TLS session and the parsed roots
  leave the DRAM alone. The roots are parsed into esp-tls's global CA store
  when a download thread starts and freed when it ends. That thread's
  12 KiB stack is internal RAM (it writes flash, which a task with its stack
  in PSRAM must not; the classic ESP32 allows no PSRAM task stacks besides)
  and exists only while a run downloads; a run starts only with 36 KiB of
  byte-accessible internal RAM free (and a 12 KiB block), else it fails as
  offline would. mbedTLS carries only what the download and WPA2/WPA3 need
  (the updater's trims). Measured on the Dongle Max downloading the bank
  (218 KB over Wi-Fi in 9 s): internal RAM free 56 KB before, 40.7 KB
  during, lowest 36.3 KB, 55.7 KB after; the thread used 4.8 KB of its
  stack. With malloc's rule instead (blocks up to 1 KiB internal) and a
  16 KiB stack it fell to 21.5 KB, lowest 17 KB.
- **Times.** `last_check` and `last_update` are Unix seconds, kept only
  while the hub knows the time (SNTP, `hub/time/set`; before, its clock
  counts from the boot); `sync.last_check_age_s` and `last_update_age_s`
  are the ages by the hub's own clock (this boot, else from the Unix
  time): clients use those.
- **Hubs without TLS** (the 4 MB S3, the lite edition, the GW90-TI, the SLZB-06):
  the hub asks — the event `definition_needed` and `catalog/missing` —
  and the web UI and the Home Assistant integration fetch and upload (9.3,
  9.4), the integration automatically in the background (its option,
  default on).

---

## 10. Tuya EF00

The hub implements the Tuya protocol once; definitions only carry datapoint
tables and flags.

### 10.1 Frames

Cluster 0xEF00 (`manuSpecificTuya`), cluster-specific commands, no
manufacturer code. Payload (all multi-byte fields big-endian):

```text
u16 seq, then one or more DP records:
  u8 dp, u8 type, u16 len, len bytes data
type: 0 raw (n bytes), 1 bool (1), 2 value (4, signed i32), 3 string (n),
      4 enum (1), 5 bitmap (1, 2 or 4)
```

| Direction | Command | ID |
|---|---|---|
| hub → device | dataRequest (set DPs) | 0x00 |
| hub → device | dataQuery (ask for all DPs) | 0x03 |
| hub → device | sendData (alternative set, some devices) | 0x04 |
| hub → device | mcuVersionRequest | 0x10 |
| both | mcuSyncTime (device asks; hub answers with time) | 0x24 |
| both | mcuGatewayConnectionStatus | 0x25 |
| device → hub | dataResponse | 0x01 |
| device → hub | dataReport | 0x02 |
| device → hub | activeStatusReportAlt | 0x05 |
| device → hub | activeStatusReport | 0x06 |
| device → hub | dataReportAlt | 0x0A |
| device → hub | mcuVersionResponse | 0x11 |

(IDs as in zigbee-herdsman's `manuSpecificTuya` definition.)

### 10.2 Hub behaviour

- **Decode**: every received data command is split into DP records; each
  `(dp, type)` is dispatched to the bindings with `tuya: [dp, type]`. A type
  mismatch is counted; `value` is decoded as i32, `bitmap` as u8/u16/u32 by
  length, `enum` u8, `bool` 0/1, `raw`/`string` as bytes.
- **Encode**: a command for a bound entity builds one DP record (`value`:
  4-byte BE i32; `enum`: 1 byte; …) and sends dataRequest (or `sendData` with
  `tuya.send: sendData`), with a per-device sequence number. Several DPs set
  by one command (climate `set_temperature` + `set_hvac_mode`) go in one
  frame.
- **Default response**: dataRequest is sent with "disable default response";
  the device's dataResponse confirms the state (the entity updates only from
  the device, optimistic state off by default; `tuya.optimistic: true` for
  devices that never echo). The device's frames get a Default Response
  (SUCCESS) as ZCL says, any cluster alike and as zigbee-herdsman sends
  it: only to a unicast that asks for one (the disable bit clear) and has
  no answer of its own. The hub's mcuSyncTime or
  mcuGatewayConnectionStatus answer is that command's answer, so no
  Default Response goes with it; a data frame or a command the hub does not
  know gets one when it asks. One answer per frame: the same frame
  (endpoint, cluster, TSN, command) again within 2 s gets none, a retry
  after that gets another. At most four wait for a device's APS ACK; a
  frame that asks meanwhile gets none (diagnostics counter
  `default_response_skipped`). A model that misbehaves when answered says so
  in its definition (`x-no-default-response`, 8.2): `[{cluster: 0xEF00}]`
  for its EF00 frames, a `cmd` for one command, `true` for every frame of
  the device (earlier hubs answered no EF00 frame).
- **Duplicates**: Tuya devices often send the same report on several
  commands; identical `(seq, dp, data)` within 2 s is dropped
  (`tuya.dedup: false` to turn off).
- **Unknown DPs** are kept as diagnostic data in the device page ("DP 104
  value 37 at …"), which is how users write definitions for new devices.

### 10.3 Flags (`tuya:` block)

| Flag | Values | Behaviour (herdsman equivalent) |
|---|---|---|
| `time_sync` | `off`, `1970`, `2000` | once UTC is known, answer mcuSyncTime (0x24) on the requesting endpoint with `[u32 utc, u32 local]` seconds since that epoch (`tuyaBase timeStart`) |
| `force_time_sync_s` | int | send time at most this often on any message (`forceTimeUpdates`, 3600) |
| `magic_packet` | bool | at configure, read Basic 0x0004, 0x0000, 0x0001, 0x0005, 0x0007, 0xFFFE from the first endpoint (`configureMagicPacket`) |
| `query` | list of `configure`, `announce`; or `{interval_s}` | send dataQuery then (`queryOnConfigure`, `queryOnDeviceAnnounce`, `queryIntervalSeconds`) |
| `bind_basic` | bool | bind Basic at configure (`bindBasicOnConfigure`) |
| `gateway_status` | bool, default true | answer 0x25 with the request's two sequence bytes and "connected" (1) |
| `send` | `dataRequest`, `sendData` | write command |
| `mcu_version` | bool | read MCU version at configure (diagnostic sensor) |
| `optimistic`, `dedup` | bool | 10.2 |

These cover `tuya.modernExtend.tuyaBase`, `tuyaMagicPacket` and the named
`tuya.configure*` helpers; the generator maps them directly (17.2).

### 10.4 Tuya on standard clusters

Many Tuya devices (`TS0001`, `TS011F`, `TS0201` …) are standard ZCL plus Tuya
quirks: manufacturer-specific attributes on standard clusters (e.g.
0x0006/0x8002 power-on behaviour, 0x0006/0x8001 indicator mode, 0xE001
cluster). These are ordinary `zcl` bindings; the magic packet flag is still
needed for some of them to report.

### 10.5 Example

`tuya-ts0601-trv-me167.yaml`: climate from DPs 2/3/4/5 with `map` and `div`,
settings DPs 7/36/39/47, a DP shared by two entities (35: `battery_low` with
`from: x == 1` and the raw `error`), and seven schedule DPs through the
`tuya_schedule_day` codec. 18 entities, 1 054 B CBOR (1 024 B catalog form),
691 B deflated.

---

## 11. Example: an Efekta-style settings device

`efekta-co2-smart-monitor.yaml` models zhc's `EFEKTA_CO2_Smart_Monitor`
(`devices/efekta.ts`): CO2, temperature and humidity from the generic tier,
plus 14 settings that Efekta firmware adds as extra attributes of the
standard measurement clusters, without a manufacturer code:

| Key | Platform | Binding | Notes |
|---|---|---|---|
| `reading_interval` | number s 15–300 | 0x040D/0x0201 u16 | |
| `light_indicator` | switch | 0x040D/0x0211 bool | |
| `light_indicator_level` | number % | 0x040D/0x0209 u8 | |
| `set_altitude` | number m 0–3000 | 0x040D/0x0205 u16 | |
| `temperature_offset` | number °C ±50 step 0.1 | 0x0402/0x0410 i16 `div: 10` | |
| `humidity_offset` | number % ±50 | 0x0405/0x0210 i16 | |
| `automatic_calibrations` | switch | 0x040D/0x0402 bool | |
| `forced_recalibration` | **button** | write 0x040D/0x0202 = true | herdsman exposes it as a switch; it is an action |
| `factory_reset_co2` | button (restart) | write 0x040D/0x0206 = true | idem |
| `manual_forced_recalibration` | number ppm 0–5000 (box) | 0x040D/0x0207 u16 | |
| `enable_gas`, `invert_logic_gas` | switch | 0x040D/0x0220, 0x0225 bool | |
| `high_gas`, `low_gas` | number ppm 400–5000 | 0x040D/0x0221, 0x0222 u16 | |

Plus `generic.patch` for the reporting of co2/temperature/humidity. Every
Efekta definition in zhc (76 of 76) is built from `m.numeric`, `m.binary`,
`m.enumLookup` and the generic measurement extends with literal arguments,
so the generator translates all of them without loss (17.3). Encoded size:
757 B CBOR for 14 settings (≈ 50 B per setting; the key strings dominate),
446 B deflated standalone, less inside a bank block.

---

## 12. Self-description for zigbee-rs devices

zigbee-rs devices publish the schema of their own entities, so the hub needs
no catalog entry for them, and a firmware update that adds a setting shows up
in the UI without a catalog release.

### 12.1 What is described

A **definition fragment** (`zdef_fragment: 1`) in the same CBOR schema as
definitions (8), restricted to: `vendor`, `model`, `mfr`, `device`,
`generic` (patch/exclude), `endpoints`, `entities` with `zcl` bindings
(`struct`/`tuya`/`gp` are not allowed), `configure` ops of kind
`report`/`read`/`checkin`, transforms including expressions (verified like
any definition), `triggers` with `cmd` and `press` with `cmd`/`write`. The
standard clusters need no entries: the generic tier covers them; the schema
adds what the generic tier cannot know (settings, diagnostics, custom
commands, overrides of generic choices). Example:
`zigbee-rs-selfdesc-thermometer.yaml` (6 entities, 393 B CBOR, 286 B
deflated, i.e. 6 chunks on air).

### 12.2 Device Schema cluster (ZRDS)

A manufacturer-specific server cluster on the device's first application
endpoint: cluster **0xFC6B**, manufacturer code **0x6D6B** (D8). All frames
carry the manufacturer code (manufacturer-specific bit set).

zigbee-rs cluster IDs under 0x6D6B:

| Cluster | ID | Purpose |
|---|---|---|
| Device Schema (ZRDS) | 0xFC6B | this section |
| zigbee-rs Settings | 0xFC6C | product settings generated by `#[derive(ZclSettings)]` (12.4) |
| reserved | 0xFC6D–0xFC6F | later zigbee-rs clusters |

Why these IDs:

- they are in the manufacturer-specific range 0xFC00–0xFFFF, where the
  manufacturer code, not the cluster ID, identifies the meaning;
- the low byte repeats the code's low byte (0x6**B**), which makes the IDs
  easy to recognise in captures and keeps the zigbee-rs block contiguous;
- none of 0xFC6B–0xFC6F is defined for any manufacturer in
  zigbee-herdsman's cluster table or zigbee-herdsman-converters' custom
  clusters (zhc 26.134.0), nor in zigpy and zha-device-handlers (GitHub code
  search, 2026-11-19). Stacks that decode manufacturer-specific clusters by ID
  alone (as zigbee-herdsman does for registered custom clusters) therefore
  never mistake these frames for another vendor's, even if the device is
  later paired to Zigbee2MQTT or ZHA.

| Attribute | ID | Type | Access | Meaning |
|---|---|---|---|---|
| SchemaFormat | 0x0000 | uint8 | R | bits 0–3 format version (1), bits 4–5 encoding (0 = CBOR, 1 = raw deflate of CBOR), bits 6–7 reserved |
| SchemaHash | 0x0001 | octet string (8) | R, reportable | first 8 bytes of SHA-256 of the **uncompressed** fragment CBOR |
| SchemaLength | 0x0002 | uint16 | R | length of the stored (possibly compressed) blob |
| ChunkSize | 0x0003 | uint8 | R | bytes per chunk attribute, 48 in format 1 |
| SchemaChunk[i] | 0x0100 + i, i < 256 | octet string (≤ ChunkSize) | R | chunk *i* of the blob; the last one may be shorter |

Why attributes and not a new command: a standard Read Attributes works through
every stack and sniffer, needs no command handler state on the device, and is
idempotent and retryable. Why 48 bytes: the Read Attributes Response must fit
in one unfragmented APS frame on the worst realistic path. Budget: 127 B PHY
frame − 11 B MAC (short addressing, PAN ID compression, FCS) − 8 B NWK header
− 18 B NWK security (14 B auxiliary header with the source IEEE + 4 B MIC) −
8 B APS header − 12 B source-route subframe (5 relays) − 9 B APS security
(5 B auxiliary header + 4 B MIC, if APS-encrypted) = 61 B of ZCL; minus 5 B
ZCL header (with manufacturer code) and 5 B attribute record header (ID,
status, type, length) = 51 B. 48 B leaves margin. Maximum blob: 256 × 48 =
12 KiB.

### 12.3 Hub procedure

1. Interview (3.1) sees cluster 0xFC6B in a Simple descriptor (and usually
   manufacturer code 0x6D6B in the Node descriptor; the cluster plus a valid
   SchemaFormat is what counts, because other DIY firmwares may use 0x6D6B too).
2. Read 0x0000–0x0003. Unknown format version → ignore the schema (use the
   generic and catalog layers only) and report it.
3. If a schema with that hash is in `defs/local/`, use it.
4. Otherwise read the chunks, one attribute per Read Attributes request,
   pipelined up to 4 outstanding on mains devices, 1 on sleepy devices (in
   the post-join awake window, else after a Poll Control check-in with fast
   poll requested). Typical 400–1 500 B → 9–32 reads, ~2–5 s on a router,
   ~10–30 s on a sleepy device.
5. Inflate if encoding = 1 (ROM `tinfl`, ≤ 12 KiB), verify the hash, decode,
   verify (8.1 rules, bytecode verifier, fragment restrictions), store under
   the hash, resolve (3.3, layer 3).
6. On every rejoin/announce and at configure, re-read SchemaHash only (one
   small read); the attribute is reportable, so firmware can also push a
   change. A new hash → steps 3–5 and re-resolution (3.4).

Failure handling: a missing or failed chunk is retried 3 times; a schema
that fails verification is discarded and the device stays on generic +
catalog layers, with the reason in diagnostics.

Memory (hub): the header is checked before anything is read: SchemaLength
and ChunkSize nonzero, at most 12 KiB in at most 256 chunks. The blob is read
into one buffer reserved for SchemaLength when the header is accepted (no
memory for it: the schema is refused, the device stays on generic + catalog
layers). A chunk is appended only if it is the next one and exactly as long
as the header makes it (ChunkSize bytes, the last one the rest); anything
else ends the read the same way, as does a chunk read that times out. The
complete buffer is inflated, or for a plain blob is itself the CBOR decoded:
no copy. Decoded fragments are owned by the devices that announced them; the
hub keeps only a reference by hash, so devices announcing the same schema
share one fragment, a restored device reuses a live one, and a fragment
replaced by a new schema or whose devices were removed is freed.

### 12.4 How zigbee-rs devices declare it (Rust sketch)

One source of truth: the settings struct generates both the ZCL cluster
(storage, read/write handling, persistence through the settings journal) and
the schema blob, at compile time.

```rust
// zigbee-zcl (sketch): derive generates the cluster impl and a const schema.
#[derive(ZclSettings)]
#[zcl(cluster = 0xFC6C, mfr = 0x6D6B)]
pub struct ThermoSettings {
    #[zcl(attr = 0x0000, number, unit = "s", min = 10, max = 3600, step = 10,
          category = "config", default = 300)]
    pub report_interval: u16,
    #[zcl(attr = 0x0001, number, device_class = "temperature", unit = "°C",
          div = 100, min = -5, max = 5, step = 0.1, category = "config")]
    pub temperature_offset: i16,
    #[zcl(attr = 0x0003, select, options(0 = "off", 1 = "on_report", 2 = "on_button"),
          category = "config")]
    pub led_mode: u8,
}

// Product composition:
static SCHEMA: zigbee_zcl::selfdesc::Schema = zigbee_zcl::selfdesc::schema! {
    vendor: "zigbee-rs", model: "zrs-thermo-1", mfr: 0x6D6B,
    settings: ThermoSettings,                          // entities from the derive
    extra: [
        sensor!(key = "tx_failures", cluster = 0xFC6C, attr = 0x0100, ty = u16,
                state_class = "total_increasing", category = "diagnostic", enabled = false),
        button!(key = "reset_settings", cmd(cluster = 0xFC6C, id = 0x00)),
    ],
    generic_patch: { temperature: report(30, 600, 10) },
};

let device = DeviceBuilder::new()
    .manufacturer("zigbee-rs").model("zrs-thermo-1")
    .endpoint(1, profile::HA, device_id::TEMPERATURE_SENSOR, |ep| ep
        .cluster_server(TEMPERATURE).cluster_server(HUMIDITY)
        .settings::<ThermoSettings>()                   // 0xFC6C
        .self_description(&SCHEMA))                     // 0xFC6B, serves the chunks
    .build();
```

- `schema!` runs at compile time (proc macro): it builds the fragment, encodes
  deterministic CBOR, deflates it if that is smaller, computes the SHA-256
  prefix, and emits `static` bytes in flash. The device needs no CBOR
  encoder, no hasher and no RAM for it; the cluster serves slices of a
  `&'static [u8]`.
- A build-time check runs the same verifier as the hub (shared crate
  `zdef`, `no_std`), so a device can never publish a schema the hub
  rejects.
- Cost on the device: the blob (typically 300–1 000 B flash) plus ~1 KB of
  code for the cluster.

### 12.5 Interaction with tiers a and b

- The schema is layer 3 (3.3): above the generic tier and above a catalog
  definition (D11); below user definitions and device overrides.
- Generic entities stay unless the schema excludes or patches them.
- A catalog definition for a zigbee-rs device is only needed to correct a
  firmware (`self_description: ignore` or `under`, matched on `sw_build` or
  `app_version`).
- The hub never writes the schema; it is device firmware data.

---

## 13. Green Power devices

### 13.1 Division of work with the NCP

The NCP runs the zigbee-rs GP combo as the network's only sink in
`NCP_SINK` mode (ZRHP 7.11): it commissions GPDs (also bidirectionally, as
TempMaster), verifies security and frame counters, de-duplicates frames from
several proxies, keeps the Sink Table (16 entries on the H2 NCP) and sends GP
Pairings. `gpsSecurityLevel` stays **0x00** (D14), so unsecured GPDs such as
FlowerX GP are accepted; anyone in range can spoof them (ZRHP 13). The hub
therefore marks every GPD commissioned at security level 0 (or below its
definition's `security_min`) with a persistent **"unsecured" warning**: a
badge in the UI device list, a `security_level` diagnostic sensor, and a
`warnings: ["gp_unsecured"]` field in the device record (14.2), which a later
HA integration can surface as a repair issue.

The hub:

- writes the sink's settings (`GP_SINK_CONFIG`) at every NCP start when the
  user has changed them (`gp/config`, 13.7), and before a window opens; else
  the NCP keeps its defaults (security level 0x00, mode 1);
- keeps the **GP device registry** (identity, commissioning data, resolution,
  entities) in the host store, and mirrors the Sink Table: at every start it
  reads `GP_SINK_TABLE_READ` and reconciles (entries only on the NCP → device
  "commissioned elsewhere", shown for adoption; entries only in the hub →
  pushed back with `GP_SINK_TABLE_PUT` flags 0 after an NCP replacement);
- turns `EVT_GP_FRAME` (only frames the sink accepted) into entity updates and
  events.

**Translation decision.** The NCP has no translation endpoint
(`SinkConfig.endpoint = None`): it does not turn GPD commands into ZCL
commands, and every accepted command reaches the hub as `EVT_GP_FRAME` with
`result` 1 (passed through). The NCP itself never acts on a GPD command:
GPD commands take effect through the hub's entities, events and **GP
bindings** (D23, 13.8), which the hub executes.

**The hub's own sink (EZSP, Z-Stack).** These NCPs have no sink the hub
could use, so the same zigbee-rs sink runs on the hub (`crates/hub-gp`,
feature `host-gp`) behind the same requests and events. Everything above
applies, with these differences:

| | EZSP | Z-Stack |
|---|---|---|
| GPDs in the coordinator's own range | heard, and answered by its radio (`dGpSend`) | **not heard**: a router with a Green Power proxy has to be near them |
| GPDs near a router with a proxy | yes | yes |
| Bidirectional commissioning | the coordinator or a proxy answers | a proxy answers |
| Versions | all the hub supports: EZSP 8 to 19 | measured on build 20250321 only |
| Hubs | the images for 16 MB of flash and the Linux hub; not the ones for 4 MB (ZB-GW03, S3-MG21) | the same; not HMG-01 Plus and Zigbee Bridge Pro |

- `gp/commissioning/status` and the open event say in `warning` when a
  proxy is needed, and whether the network has a router with one.
- **The pairing is a part of the device's record** (`dev/gp:<id>`): the Sink
  Table entry with the GPD's key and frame counter. Both are stored and
  deleted in one write, whatever removes the device. The API, backups and
  logs never show it. A hub up to 0.7.6 does not read such a record: it
  lists it as unreadable and keeps it, and the device works again after the
  update.
- **Stored first.** A pairing or a removal is stored before the routers, the
  API or a binding learn of it, and the settings before they are answered.
  What the store does not take has not happened: `gp/failed` with the reason
  `NotStored`, or an error to the request. A switch whose sign-off could not
  be stored goes on working.
- **A press acts first**, its counter is stored right after it. A store that
  does not take it is tried again; meanwhile the device has the warning
  `not_saved`. Only a power cut in that time matters: presses that somebody
  recorded before could then be repeated once. Without a power cut the hub
  knows the newest counter and never accepts a frame twice.
- **Counters** are written exactly for presses, within a budget, and every 64
  frames for reports; after a start the sink skips ahead by as much.
- **Right after a start** a Z-Stack radio is busy for about 4 s: the hub reads
  its device tables, and the frames wait. A press in that time comes late, or
  is dropped when it waited longer than 3 s.
- **The radio starts again.** A frame that was heard before it does nothing.
  The proxies are told all pairings once in each session, by broadcasts from
  10 s after its start: they may have missed one.
- **Only while it is needed.** The sink takes memory (about 6 KB) and an entry
  of the radio's group table (0x0B84) only while a GPD is paired or the
  window is open. The entry is kept free for it: `groups/create` offers one
  group less.
- **One two-way GPD at a time.** The Commissioning Reply waits for the GPD's
  next frame, at most 30 s from its first one; until then another GPD that
  needs a reply waits. After that the commissioning is over, and the reply is
  taken back. GPDs that send only are not held up.
- **Too little memory.** A new GPD is refused (`gp/failed`, `LowMemory`) when
  the hub has less free memory than joining needs. With a zigbee-rs radio the
  hub cannot refuse a single GPD: the NCP pairs it. There it only does not
  open the window, or closes it.
- **Not offered by it:** mode 1 (a derived group for each GPD), bindings that
  run on the light itself, a window opened by another device, and changes to
  the Sink Table of a light. The hub reads that table before it runs a
  binding to the light. If the light is paired with the switch itself, the
  binding stays `pending` and says so in `error`: unpair the switch at the
  light, then use `gp/bindings/verify`.
- **Proxies that join later.** A router knows no GPD when it joins, and
  after `network/reset` all of them are new. When the hub reads a router's
  endpoint 242 or the router announces itself, the sink sends it a GP
  Pairing for every paired GPD, one every 0.5 s, 10 s after it was seen.
- **Another radio.** Between EZSP and Z-Stack radios the pairings stay. A
  zigbee-rs NCP has a sink of its own: after a change to or from one, a GPD
  that sink does not know has the warning `gp_commission_again` and does
  nothing until it is commissioned again. The hub keeps its own pairing of a
  GPD until a zigbee-rs NCP pairs that GPD itself.
- **Backups** hold no pairings, with any radio. `network/backup` names the
  devices in `metadata.internal.zigbee_rs.green_power_not_included`, and the
  web page says it before a restore: on another hub or radio they have to be
  paired again.
- The NCP's own proxy and sink tables are never written.

**Radios without a sink in the image.** An image that has neither the
zigbee-rs backend nor the hub's own sink (zrh-gw03 and zrh-s3-mg21, whose
flash is too small for it, and the other EZSP and Z-Stack images without
`host-gp`) is built without the feature `green-power`: the `green_power`
capability is not reported, the web page has no Green Power tab, `gp/*`
requests answer `unsupported` and say that this hub cannot run bindings. It
keeps the ones another image stored, puts them into its backups and takes
them from a restored one. An image with the feature runs them again.

### 13.2 Identity and commissioning data

| Field | Source |
|---|---|
| GPD ID | `gpd_id` in every GP event: `app_id` 0 + `u32 src_id`, or `app_id` 2 + IEEE + endpoint (ZRHP 7.11) |
| DeviceID | `EVT_GP_COMMISSIONED.device_id`; also the commissioning payload |
| Commissioning payload | `EVT_GP_FRAME` with `command_id` 0xE0 and `result` 2 (commissioned) or 3 (Commissioning Reply sent): payload exactly as received (ZRHP 7.11) |
| Options | MAC sequence capability, RxOnCapability (bidirectional), fixed location, PAN ID / key requests |
| Extended options | security level capability, key type, key present/encrypted, counter present |
| Application information (when Options bit 2) | Manufacturer ID (u16), Model ID (u16), GPD command list, server/client cluster lists, switch information (contacts, switch type, contact status), "Application Description follows" |
| Security | `R_GP_SINK` record in `EVT_GP_COMMISSIONED` (level, key type; key bytes only if export is unlocked) |

The hub decodes the commissioning payload with the same strict decoder as
zigbee-rs (`zigbee_gp::commissioning::CommissioningPayload::decode`, shared
crate) and stores it. For a bidirectional commissioning the payload comes
with `result` 3 before `EVT_GP_COMMISSIONED`; the hub keeps the last
commissioning payload per `gpd_id` for 30 s and binds it to the following
`EVT_GP_COMMISSIONED`. A GPD commissioned before the hub knew it (imported
Sink Table) has no application information until it re-commissions; it
resolves on DeviceID and SrcID only.

GPD DeviceIDs (as in zigpy `zigpy/zgp/types.py` `DeviceID`, checked
2026-11-19; the zigbee-rs repositories carry no GP specification text):

| DeviceID | Name | DeviceID | Name |
|---|---|---|---|
| 0x00 | Simple generic 1-state switch | 0x10 | Color dimmer switch |
| 0x01 | Simple generic 2-state switch | 0x11 | Light sensor |
| 0x02 | On/Off switch | 0x12 | Occupancy sensor |
| 0x03 | Level control switch | 0x20 | Door lock controller |
| 0x04 | Simple sensor | 0x30 | Temperature sensor |
| 0x05 | Advanced generic 1-state switch | 0x31 | Pressure sensor |
| 0x06 | Advanced generic 2-state switch | 0x32 | Flow sensor |
| 0x07 | Generic switch | 0x33 | Indoor environment sensor |
| | | 0xFE | Manufacturer-specific / undefined |

Note: 0x31 is the *pressure* sensor; a GP temperature + humidity sensor uses
0x33 (or 0x30 for temperature only). 0x50/0x51 are not DeviceIDs; they are
the GPD *commands* Lock door / Unlock door. Manufacturer-specific devices use
DeviceID 0xFE (or a standard DeviceID) plus Manufacturer ID / Model ID and
the manufacturer-defined commands 0xB0–0xBF.

### 13.3 Matching

```yaml
match:
  - gp: {device_id: 0x07, src_id: [0x01500000, 0x015FFFFF]}          # EnOcean PTM 216Z
  - gp: {device_id: 0x02, src_id: [0x00400000, 0x004FFFFF]}          # Hue Tap
  - gp: {manufacturer_id: 0x6D6B, model_id: 0xF300, device_id: 0x33} # zigbee-rs MG22 sensor
  - gp: {device_id: 0x33, manufacturer_id: 0x6D6B, model_id: {value: 0xF100, mask: 0xFF00}}  # FlowerX GP family
```

Fields (all optional, AND-ed): `device_id`, `manufacturer_id`, `model_id`
(int or `{value, mask}`), `src_id` (`[lo, hi]` inclusive), `ieee` (prefix),
`commands` (must all be in the GPD command list), `clusters` (`{server: [...],
client: [...]}` subsets). Scoring: manufacturer + model (masked or not) = 600,
SrcID range or IEEE prefix + DeviceID = 600, DeviceID + command subset = 300,
DeviceID or SrcID/IEEE alone = 200, anything else = 100; GP clauses get no
+10 extras. Index keys: `[3, manufacturer_id, model_id]` (unmasked model),
`[4, device_id]` and `[5, manufacturer_id]` (masked model without DeviceID),
rechecked after the lookup (9.1).

Known identities:

| Device | Match | Notes |
|---|---|---|
| Philips Hue Tap | DeviceID 0x02, SrcID 0x00400000–0x004FFFFF | commands 0x22 (button 1), 0x10, 0x11, 0x12 (buttons 2–4); zha-quirks `philips/hue_tap.py` |
| Friends of Hue switches (EnOcean PTM 215Z based) | DeviceID 0x02, SrcID 0x01700000–0x017FFFFF and 0x01A40000–0x01A4FFFF | Recall/Store scene commands per contact pair; zha-quirks `enocean/ptm215z.py` |
| EnOcean PTM 216Z | DeviceID 0x07, SrcID 0x01500000–0x015FFFFF | 0x69/0x6A contact bit vector; `gp-enocean-ptm216z.yaml` |
| DIYRuZ FlowerX GP | DeviceID 0x33, 0x6D6B / 0xF100 \| bits (mask 0xFF00) | level 0, 0xA2; soil moisture, temperature, illuminance, battery, voltage; bit 0 BME280 → humidity, pressure; bits 0+1 → soil temperature 0x0402/0x5000; `gp-diyruz-flowerx.yaml` |
| EfektaLab BGT1 GP | DeviceID 0x30, 0x6D6B / 0xF200 \| bits (mask 0xFF00) | level 3, 0xA2; temperature, battery, voltage; bit 1 DS18B20 probe; `gp-efektalab-bgt1.yaml` |
| zigbee-rs `efr32mg22-gpd-sensor` | DeviceID 0x33, 0x6D6B / 0xF300 | level 3, 0xA2; temperature, humidity, battery, voltage; `gp-zigbee-rs-sensor.yaml` |
| zigbee-rs `efr32mg22-gpd-switch` | DeviceID 0x02, 0x6D6B / 0xF400 | level 3; Off/On/Toggle (0x20–0x22) → event entity; `gp-zigbee-rs-switch.yaml` |

GP model-ID allocation under Manufacturer ID 0x6D6B (D16). The ID space is
shared with the DIY firmwares that already use 0x6D6B; new IDs are allocated
here (and mirrored in zigbee-rs' GP doc) before a firmware ships:

| Model ID | Owner / device | Low byte |
|---|---|---|
| 0xF100–0xF1FF | DIYRuZ FlowerX GP | sensor bits: bit 0 BME280, bit 1 DS18B20 |
| 0xF200–0xF2FF | EfektaLab BGT1 GP | bit 1 DS18B20 probe |
| 0xF300 | zigbee-rs GP sensor (`efr32mg22-gpd-sensor`) | — |
| 0xF400 | zigbee-rs GP switch (`efr32mg22-gpd-switch`) | — |
| 0xF500–0xFEFF | free; zigbee-rs allocates new GPD models from here (one 0xFn00 block per family when low-byte feature bits are needed) | |
| 0x0000–0xF0FF, 0xFF00–0xFFFF | unused; avoid (0xFFFF reads as "unknown" in some tools) | |

### 13.4 Generic GP tier

Without a definition every commissioned GPD gets entities from its DeviceID,
command list and the frames it sends:

| GPD commands | Entities |
|---|---|
| 0x20 Off, 0x21 On, 0x22 Toggle, 0x23 Release | `action` event: `off`, `on`, `toggle`, `release` |
| 0x10–0x17 Recall scene 0–7, 0x18–0x1F Store scene 0–7 | `action`: `recall_scene_<n>`, `store_scene_<n>` |
| 0x30–0x38 Level move/step/stop (with on/off) | `action`: `brightness_move_up`/`_down`, `brightness_step_up`/`_down`, `brightness_stop` (attributes rate, step size) |
| 0x40–0x4B color move/step | `action`: `hue_move_up` …, `color_move`, `color_step` |
| 0x50 Lock door, 0x51 Unlock door | `action`: `lock`, `unlock` |
| 0x60–0x68 Press/Release/Short press n of m | `action`: `press_<n>_of_<m>`, `release_<n>_of_<m>`, `short_press_<n>_of_<m>` |
| 0x69 / 0x6A Press / Release 8-bit vector | one event entity per contact announced in the switch information (`button_1` … `button_<n>`, n ≤ 8): `press` when its bit sets, `release` when it clears; without switch information one `action` with the raw bitmap |
| 0xA0 Attribute reporting, 0xA2 Multi-cluster reporting | sensor/binary entities created on the first report of each `(cluster, attribute)`, using the **tier-a rules** (5.1) for that cluster/attribute (temperature, humidity, pressure, illuminance, occupancy, battery, …); clusters announced in the commissioning cluster list are created up front |
| 0xA1 / 0xA3 manufacturer-specific reports | no entity without a definition; values shown as diagnostic data |
| 0xA8 Compact attribute reporting | decoded only if an Application Description (0xE4) was received; otherwise diagnostic data (later) |
| 0xB0–0xBF manufacturer-defined | no entity without a definition; payload shown as diagnostic data |
| any | `last_seen`, `rssi`/`lqi` (from `EVT_GP_FRAME`), `security_level`, `frame_counter` diagnostics |

The `action` event entity's `event_types` come from the GPD command list in
the commissioning payload (or the DeviceID's typical commands if absent;
types appear as they are first received when nothing is known).

### 13.5 Declarative GP definitions

A GP definition uses the same entity model with GP bindings:

- `gp: {report: {cluster, attr, type, mfr?}}` binds an attribute of 0xA0–0xA3
  reports (`mfr` selects 0xA1/0xA3 with that manufacturer code);
- `gp: {cmd: 0xNN}` binds a GPD command; `payload` is its payload. For
  0xB0–0xBF the payload starts with the Manufacturer ID (u16 LE) as zigpy
  reads it (`GPManufacturerDefinedPayload`), so vendor data starts at offset 2
  (snippet below);
- event `triggers` use `gp_cmd: 0xNN` (with `when`/`event`/`attrs`);
- `gp:` device block: `report_interval_s` (availability), `security_min`
  (warn when a GPD commissioned below it), `ignore_commands`;
- `device.power: energy_harvesting` → no availability tracking (4.6);
  `device.battery` → `battery_percent()` for vendor voltage fields;
- `present_if` with `gpd.model_id` bits for families that encode features in
  the model ID.

Examples:

- `gp-enocean-ptm216z.yaml`: four contact event entities from the 0x69/0x6A
  bit vector;
- `gp-diyruz-flowerx.yaml`: masked model ID, `present_if` on model bits
  (humidity and pressure only with a BME280, soil temperature 0x0402/0x5000
  only with BME280 + DS18B20), the illuminance formula as an expression;
- `gp-efektalab-bgt1.yaml`: masked model ID, level 3, the "refresh on every
  report" behaviour (13.6);
- `gp-zigbee-rs-sensor.yaml`, `gp-zigbee-rs-switch.yaml`: the zigbee-rs GPDs.

Manufacturer-specific frames (no example device uses them yet; illustrative):

```yaml
- key: battery_voltage           # 0xB0: [mfr u16][battery mV u16 LE][flags u8]
  platform: sensor
  device_class: voltage
  unit: mV
  gp: {cmd: 0xB0}
  from: u16le(payload, 2)
- key: sensor_fault
  platform: binary_sensor
  device_class: problem
  gp: {cmd: 0xB0}
  from: bit(payload[4], 0)
- key: dew_point                 # 0xA3 with manufacturer code 0x6D6B
  platform: sensor
  device_class: temperature
  unit: °C
  gp: {report: {mfr: 0x6D6B, cluster: 0xFC6C, attr: 0x0001, type: i16}}
  div: 100
```

### 13.6 Battery and energy harvesting semantics

- GPDs are never polled and never asked for anything (unidirectional), so
  availability is passive only: 4.6.
- A GP sensor with `report_interval_s` is unavailable after 3 missed
  intervals (25 h without a known interval, D19; both configurable per
  definition, 4.6); its last values stay (HA shows them as unavailable).
- **Every accepted report refreshes** `last_seen` and publishes an
  `entity_state` for each entity in it, even when the value is unchanged
  (D16, the BGT1 GP requirement; 4.5). The NCP already drops duplicates of
  the same GPDF (same frame counter, several proxies), so a refresh means a
  new report, never a repeat.
- Switches have no availability; `last_seen` shows when they were last used.
- The GPD frame counter is shown as a diagnostic; a counter that resets
  (re-flash, new key) appears as commissioning failures (`Stale`) in
  `EVT_GP_COMMISSIONING_FAILED`/DIAG counters; the UI suggests
  re-commissioning.

### 13.7 Commissioning UX (WebSocket)

| API | ZRHP | Notes |
|---|---|---|
| `gp/commissioning/open {duration_s ≤ 600, involve_proxies: true, exit_on_first_pairing: false}` | `GP_SINK_COMMISSIONING{action 1, flags, window_s}` | a `duration_s` of 0 closes the window; `device_limit` when the hub has no room for another device, `store_unavailable` (unless `confirm_unsaved` is true) and `low_memory` as for `network/permit_join`; the window also closes when joining would (event `join_closed`); also offered from the "permit join" dialog, as zigpy does (`NWK_PERMIT_JOIN` + GP window) |
| `gp/commissioning/close` | `GP_SINK_COMMISSIONING{action 0}` | |
| `gp/commissioning/status` (API 1.2) | hub state | `{open, state, remaining_s, involve_proxies, exit_on_first_pairing, exit_reason, pending: [{gpd, command_id, result, since, time}], failed: [{gpd, reason, reason_code, time}]}`; `remaining_s` is `null` for a window without a deadline, 0 when closed; `pending` holds at most 8 GPDs (dropped 60 s after their last commissioning frame, on `gp/commissioned` or `gp/failed`), `failed` the last 8 failures, newest first; times in s like `last_seen`; not persisted |
| event `gp/commissioning` | `EVT_GP_COMMISSIONING`, and the hub's own open/close/expiry | `state` (`open`/`closed`), `remaining_s`, `exit_reason` (`none`, `explicit`, `first_pairing`, `timeout`); API 1.2 adds `open`, `involve_proxies`, `exit_on_first_pairing` (the body of `gp/commissioning/status` without the lists). The hub keeps its own deadline, as for permit join (14.2): an NCP image need not report the window, so the hub reports opening and closing through the API, its expiry and the exit after the first pairing itself |
| event `gp/pending` | `EVT_GP_FRAME` with `command_id` 0xE0/0xE3 (`result` 3 or 5) | a GPD is commissioning (bidirectional steps in progress): `{gpd, command_id, result, time}` (`time` since 1.2) |
| event `gp/commissioned` | `EVT_GP_COMMISSIONED` + the stored payload + the resolution | device appears with its entities |
| event `gp/failed` | `EVT_GP_COMMISSIONING_FAILED{reason}` | `{gpd, reason, reason_code, time}`: reason text from `SinkDrop` (SecurityPolicy, TableFull, NoTempMaster, …); `reason_code` and `time` since 1.2 |
| `gp/devices/list` | hub registry + `GP_SINK_TABLE_READ` | device records plus `security_level`, `frame_counter`, `sink` (the `R_GP_SINK` record without the key; the hub does not keep it, 13.8) and, since 1.2, `device_id` (GPD DeviceID) and `commands` (GPD commands from the commissioning payload and seen since, sorted); "on NCP but unknown to the hub" is not listed yet (14.5) |
| `gp/devices/remove {device, send_remove: true}` | `GP_SINK_REMOVE{gpd_id, flags bit0}` | `send_remove` sends GP Pairing RemoveGPD to proxies. With a zigbee-rs radio the radio removes it first: if it refuses or does not answer, the device and its bindings stay. With the hub's sink the bindings are deleted from the store first, then its record; if one cannot be deleted, the request fails: the device stays paired and works, bindings already deleted are gone, and the request can be repeated |
| `gp/config {security_level?, communication_mode?}` | `GP_SINK_CONFIG` | admin only; stays 0x00 (D14); a level > 0 would reject unsecured GPDs such as FlowerX GP. Since 1.2 an absent field keeps its current value (before: 0 and 2), values above 3 are `invalid_value`, and the result is the `gp/config/get` record |
| `gp/config/get` (API 1.2) | hub state | `{security_level, communication_mode, group, source: "default"\|"api", applied, warning}`: the configuration written through the API (stored since API 1.18, before the answer), else the defaults: level 0x00, and mode 1 (the derived group of each GPD) for a radio with its own sink, mode 2 (the group 0x0B84) for the sink on the hub: mode 1 takes one entry of the radio's small group table per GPD (EmberZNet: 16, with the hub's groups); a configuration set through the API is written to the sink in every session, again until the sink confirms it (`applied`: nothing waits for that), and never while the window is open; the defaults are written only over others and before a window opens, which it does once they are confirmed; `warning` is set for a level > 0 |
| event `gp/config` (API 1.2) | `GP_SINK_CONFIG` written | the `gp/config/get` record |
| `gp/bindings/list {gpd?, target?}` | hub registry | binding records with executor, state and the targets they wait for (13.8) |
| `gp/bindings/create {gpd, trigger, target, action, executor?: auto\|hub}` | `GP_REMOTE_SINK_TABLE_REQUEST`, `GP_PAIRING_CONFIGURATION{remove pairing}` for targets with a sink | admin only; returns the binding: `active`, or `pending` until no target runs the switch itself (`gp/binding` events follow); `executor: device` is `unsupported` (13.8) |
| `gp/bindings/update {binding, executor?, action?, trigger?}` | as create | an on-device one can only be moved to the hub: `executor: "hub"` (13.8) |
| `gp/bindings/delete {binding}` | on-device: `GP_PAIRING_CONFIGURATION{remove pairing}`, or `GP_TRANSLATION_UPDATE{remove}` while others stay | at once; an on-device one is `removing` until the target confirmed |
| `gp/bindings/verify {binding?}` | as create | asks the targets of `pending` and `removing` bindings now, not at the next retry |
| `gp/targets/probe {device}` | ZCL Read Attributes of 0x0021 attrs 0x0000/0x0006 on EP 242, `GP_REMOTE_SINK_TABLE_REQUEST` | `{sink: bool, translation_table: bool, security_levels, max_sink_entries, functionality, probed}` when known, else `{probing: true}` and the event `gp/target` follows |
| `gp/targets/cleanup {device}` (API 1.17) | `GP_REMOTE_SINK_TABLE_REQUEST`, per GPD `GP_PAIRING_CONFIGURATION{remove pairing}` | takes bindings off a target that the hub has no record of (13.8); `gp/cleanup` events tell the result |
| event `gp/cleanup` (API 1.17) | the cleanup above | `{device, gpd, cleaned, error}`; `gpd` null: nothing to remove, or the table could not be read (`error`) |
| event `gp/target` | the probe above | `{device, capabilities}` (the probe result) |
| event `gp/binding` | the steps above | the binding record (`{id, gpd, trigger, target, action, choice, executor, state, targets, …}`, `zcl_status?`); `{id, state: "removed"}` once deleted. `targets[].last_verified` is in ms, unlike the other times |
| device field `warnings: ["gp_unsecured"]` | `EVT_GP_COMMISSIONED` record security level | shown as a badge; set for level 0 or below `security_min` (13.1) |

### 13.8 GP bindings (D23)

zigpy has no way to bind a GP switch to a light: ZHA only exposes GPD
commands as events. The hub binds them.

**Binding record.** A binding maps one trigger to one action on one
target:

- **trigger**: the GPD (`gpd_id`) and a GPD command (`command_id`), for
  example Toggle 0x22, or Press 1 of 1 0x69 with a contact bitmask match
  for generic switches; definitions name the commands per button (13.5),
  so the UI offers "button 2, press";
- **target**: a device endpoint (`device`, `endpoint`) or a group
  (`group`);
- **action**: profile (0x0104), cluster, ZCL command (client → server) and
  a payload that is fixed (≤ 8 bytes), **derived** (the GP default
  derivation, for example Step mode and step size from the GPD's Step
  command) or **copied** from the GPD payload; the same three choices as
  the GP Translation Table (ZRHP 7.11 `translation`);
- **executor**: `hub`. The hub runs the binding while it is up. `device`,
  the target runs it itself, is designed below and not offered yet.

**When a binding takes effect.** A target with its own Green Power sink may
run the same press as well: a hub up to 0.7.4 programmed it, or the switch
was paired at the light. A Toggle would then run twice. The hub therefore
runs a binding only after a positive answer about each device it reaches.
Until then it is `pending`. There are two such answers: the device's
complete interview shows no sink, or its sink was read and does not have the
switch. Anything else is no answer and waits: a device the hub does not know
now, a record it cannot read, an interview that is not complete.

- A device without the GP cluster 0x0021 as a server on endpoint 242 (most
  lamps are proxies only) has no sink: the binding is `active` at once. The
  zigbee-rs ESP32 router images before zigbee-rs#138 can have a sink and not
  list endpoint 242, and they have the same names as those without one: they
  are asked;
- a device that left the network hears no press; nobody waits for it until
  it is back;
- any other is asked with `GP_REMOTE_SINK_TABLE_REQUEST` by GPD ID.
  `NOT_FOUND`, an empty complete answer or "unsupported" means free. If it
  has the GPD, the hub sends `GP_PAIRING_CONFIGURATION{remove pairing}`
  with the mode and group it found, and asks again: only the table decides,
  not the status of the removal. A zigbee-rs sink drops its translations of
  the GPD with the pairing;
- an answer with entries left out (`OMITTED`) proves nothing. The hub tries
  to remove the pairing its own sink uses and asks again;
- a device that does not answer (3 tries), refuses, or keeps the pairing
  after 2 removals leaves the binding `pending`, with the reason in
  `targets[].error`. It is asked again after 15 minutes, when it announces
  itself, at `gp/bindings/verify` and at the next NCP start;
- for a group, the members the hub knows are asked (14.9), or the binding's
  `members` when it knows none. The binding keeps the list. A member the hub
  does not know at its next start is waited for: the light may still hear
  the group. When a device is added to the group, no press runs for the
  group until that device was checked.

At most 4 such requests are under way at once. An answer counts only for the
request it belongs to: one that comes after the binding was deleted changes
nothing. A removal carries neither the GPD's key nor its security data.
"Send GP Pairing" is set for the unicast modes only: in a groupcast mode the
proxies forward to a group that the hub's own sink and other targets need as
well, and would stop. Changing the action or trigger of an active binding
does not interrupt it.

**Cleanup** (`gp/targets/cleanup`, API 1.17): a target may hold pairings of
bindings the hub has no record of: hubs up to 0.7.4 lost theirs at every
restart. The hub reads the target's whole Sink Table, page by page, and
removes the GPDs that it knows and that have no on-device binding on this
target. GPDs it does not know stay: they may have been paired at the device
itself. A `gp/cleanup` event tells how each ended, and one without `gpd`
that there was nothing to do or that the table could not be read completely.

**(a) On-device bindings: not offered yet.** The target would execute the
binding itself, also while the hub, the NCP or the host link is down, and
without an extra radio frame per press. Hubs up to 0.7.4 programmed it
(`GP_PAIRING_CONFIGURATION`, then `GP_TRANSLATION_UPDATE`, ZRHP 7.11), but
not as one transaction: a restart or a lost answer in between could leave
the target and the hub both running a binding, or neither. Until that is
solved, `executor: "device"` is refused with `unsupported`. The conditions
stay the same: gpsFunctionality bits 11 (CT-based commissioning) and 18
(Translation Table), the GPD's security level among those the target accepts
(`gp/targets/probe` shows them), and for a secured GPD its key.

A record with `executor: device` can only come from another hub version or
its backup. It is kept and shown, and the hub does not run it. It can be
deleted, or moved to the hub with `gp/bindings/update {executor: "hub"}`;
the target's pairing (or, while it runs other bindings of the same GPD, only
the one translation) is removed first and the state is `removing` until
then. Its action and trigger cannot be edited. While a target runs one, a
hub binding of the same GPD on it stays `pending`.

**(b) Hub-side virtual bindings.** The hub executes the binding on
`EVT_GP_FRAME` (`result` 1): it sends the ZCL command with
`APS_DATA_REQUEST` (unicast with APS ACK to a device endpoint, groupcast to
a group, source endpoint 1, Default Response disabled for groups). Any
Zigbee light or group qualifies, including lamps that are only GP proxies
or not GP-capable at all.

- *Latency budget* (press to the target's radio, 95th percentile,
  single-hop target): GP tunnelling at the proxy (gpp tunnelling delay
  plus the Notification, ≤ 100 ms; a GPDF heard directly by the NCP: 0),
  NCP sink processing and the host link (≤ 15 ms), hub binding lookup and
  encode (≤ 5 ms), NCP APS queue and transmission (≤ 30 ms): **≤ 150 ms**,
  verified in hardware tests (18.6). A binding over a multi-hop route adds
  the route's delay.
- Frames the NCP drops (duplicates from several proxies, stale counters)
  never trigger a binding: `EVT_GP_FRAME` is emitted only for accepted
  frames (ZRHP 7.11).
- No effect while the hub is down; the UI shows hub-side bindings as
  "needs the hub".
- *Only fresh presses.* A press runs a binding when it was received in the
  present session with the radio and is at most 3 seconds old, counted from
  its reception in the hub's radio thread. An older one is dropped with a
  log line, events included. The command goes out once: it is not kept for
  the next session, and not sent again when the radio is busy or the link
  was lost. The NCP itself may hold a few frames while it has no session. It
  delivers them at the start of the next one, before the hub's session is
  ready, so they run nothing. `EVT_GP_FRAME` does not tell how long a frame
  waited in the NCP: during a session this can be as long as the hub is slow
  to read (its event queue holds 1.5 KB).

**Interaction with entities and Home Assistant automations.**

- GP event entities always fire, bound or not (4.7); a binding never
  swallows an event. The event carries `bindings: [ids]` and
  `executor: device|hub` so HA automations can add a condition. Only
  bindings the press runs are named: active ones, and on a device also
  those under repair or whose removal is not confirmed yet.
- The hub cannot see HA automations. When a binding is created for a
  trigger, the UI warns that HA automations on the same event entity will
  run as well, and the HA integration (15) exposes the `bindings` attribute
  on the event entity. A user who wants HA to own a button simply does not
  bind it.
- On-device bindings report `result` 0 only if the NCP itself translated a
  frame, which it never does (13.1); a target's translation is not visible
  to the hub except through the light's own attribute reports.

**Persistence.** Each binding is a record `gpb/<8 hex ID>` of the host
store in `hubdata` (16.1), at most 64: the record of `gp/bindings/list`
without what only the running hub knows (`last_verified`, `error`). The
records belong to the network, like the groups (14.9), and are read after
the devices. An `active` binding works at once after a restart, for the
devices that were checked before; a `pending` one goes on when the network
is up.

- `gp/bindings/create`, `update` and `delete` are answered after the change
  is stored. A binding that cannot be stored is not made (`failed`).
- The bindings of a GPD are deleted before its device record, however it is
  removed. A binding is never left without its GPD; a power cut in between
  leaves a paired GPD without bindings. Only a restored backup has bindings
  whose GPD is paired later: they wait for it.
- IDs are not used twice: `bnd/gp` holds the last one given out, and the IDs
  of records that cannot be read stay taken. Clearing the network's records
  starts them again.
- `network/backup` puts the bindings, as the hub has them at the moment of
  the request, into `metadata.internal.zigbee_rs.gp_bindings`. Stored
  bindings or groups that the hub cannot read are not in the file; their
  keys are listed in `unreadable` beside it.
- `network/restore` checks all bindings of a file before it changes
  anything: a state that fits its executor, unique IDs, targets that the
  binding names, at most 64. One that is damaged refuses the restore. The file's bindings replace
  the hub's and start as `pending`, because the targets may have changed
  since the backup. Older files without the field leave the hub's bindings.
- *Downgrade.* Hubs up to 0.7.4 do not know these records and do not delete
  them when they clear or replace the network. They do delete `bnd/gp`
  within half a minute. Bindings found without `bnd/gp` are therefore not
  restored, and they are deleted before a new `bnd/gp` is written: after a
  downgrade and a new upgrade they have to be created again.

The GPD's key is not stored with a binding, and since API 1.17 not in
the device record either: the NCP's sink has it, and the hub needs it for
nothing. Records of older hubs that hold a key are written again without it
at the first start.

Up to hub 0.7.4 bindings were not stored: after a restart the hub no longer
knew them. Those executed by the hub stopped working; those on a device
went on in the device, without the hub listing them. Create them again: the
hub takes the old one off the device first.

**Status.** Tested in the simulator only. The real use so far is a GP switch
through commercial proxies with bindings run by the hub.

---

## 14. WebSocket API surface

The device, entity and definition parts of the hub API, and (14.6) network
and hub maintenance; transport and firmware updates are specified elsewhere.
The machine-readable schema of every message (JSON Schema, checked
against the code and against the last release's in CI) and the versioning
rules: [api.md](api.md).

### 14.1 Envelope

JSON text frames, modelled on Home Assistant's WebSocket API so that HA-side
code feels familiar:

```jsonc
{"type": "auth_required", "hub": "…", "api_version": "1.12",    // from the hub first;
 "link": {"press": "hold the hub's button for 3–10 s …", "window_s": 60}}  // `link` (1.12): it has a link button
{"type": "auth", "token": "…"}                                  // first frame
{"type": "auth_ok", "hub": "zrs-hub-7cdfa1", "api_version": "1.0",
 "zdef_versions": [1], "features": ["expr-v1", "tuya", "gp", "struct.zcl_tagged"]}

{"id": 17, "type": "devices/list"}                               // request
{"id": 17, "type": "result", "success": true, "result": [ … ]}   // response
{"id": 17, "type": "result", "success": false,
 "error": {"code": "not_found", "message": "no device zb:00…"}}

{"id": 18, "type": "subscribe", "topics": ["devices", "entities", "events", "gp", "network", "automations"]}
{"id": 18, "type": "event", "seq": 1042, "event": {"topic": "entity_state", …}}
```

- `id` is chosen by the client, unique per connection.
- A request goes where its top-level `type` says, read once with its
  `id` (`hub_devices::api::Head`): any JSON encoding of it is the same
  request (spacing, key order, escapes such as `"groups\/list"`, fields
  the hub does not know), and a method name inside a value routes
  nothing. Bulk uploads (`catalog/upload_chunk`, `ota/block_data`,
  `ota/upload/chunk`) keep their base64 `data` in the frame when it has
  no escapes, their other fields read the same way. A frame that is not
  a request (not JSON, not an object, no `id`, no string `type`) answers
  `invalid_format` with its `id` when it has one, else 0; so does one
  whose objects and arrays nest more than 16 deep
  (`hub_devices::api::MAX_JSON_DEPTH`), with 0, before it is parsed (the
  requests nest 7 deep at most; each level of the parser takes the app
  thread's stack). The MQTT bridge reads a command nesting deeper as a
  string. Before API 1.11
  some families were picked out by text: an escaped `type` could miss
  them.
- `api_version` is `major.minor`; minor versions only add fields and message
  types. Clients ignore unknown fields. 1.1 added `network/info`, the
  `network` topic and the device record's `nwk`; 1.2 added the maintenance
  requests of 14.6, `maintenance` in `hub/info`, the `network_updated`
  and `topology_progress` events, `gp/commissioning/status`,
  `gp/config/get`, the GP fields of 14.5, `network/active_scan` and
  `tx_power_requested` in `network/info`. 1.3 (hub 0.2.0, one bump for
  the whole batch) added `hub/time`, `hub/time/set`, `time_utc` and
  `time_synced` in `network/info` and `hub/system`; restored states
  (`attributes.restored`) and `app.last_values` in `hub/system`; the ZCL
  console (14.7: `zcl/*` requests, topic `frames`); the local
  automations of 14.8 (`automations/*`, the `automations` topic,
  `automations` in `hub/info`); Zigbee groups, scenes and bindings (14.9:
  `groups/*`, `scenes/*`, `bindings/*`, the `groups` topic, group devices
  and the `scene` platform); the MQTT bridge's `mqtt/config/get`,
  `mqtt/config/set` and `mqtt/status` (14.10; 8 MB images, elsewhere
  `unsupported`). Added later within 1.3, in every image: reporting
  configuration (5.2, 14.3): `entities/reporting`,
  `reporting/defaults/get`, `reporting/defaults/set`, the `report` and
  `part` parameters of `entities/update` and the event `entity_reporting`;
  the hub records' ownership: `registry` in `network/info`,
  `network/registry/adopt` and `network/registry/clear`; `tz_name` in
  `hub/time` and `hub/time/set`. 1.4 (the Home Assistant integration's
  events, repairs and health) added the network log (`network/events`,
  the event `device_network`), the device record's `logical_type`,
  `rx_on_when_idle`, `rejoins`, `announces`, `leaves`,
  `unavailable_since`, every `unavailable_reason` (4.6) and the partial
  interview's `interview_since`, `interview_failed`, `interview_quirk`
  (4.1, also in `devices/diagnostics` with `interview_step`); `hub_updated`
  for the NCP session's `hub/info` fields and `ncp_log` in `maintenance`;
  `boot_id` and `crash` in `hub/system`; the events `definition_missing`
  (14.4), `topology_updated` (14.6), `mqtt_status` (14.10); `queued` in
  binding records (14.9); ZRHP leaves and refused joins reach the hub
  (`CoordEvent::DeviceLeft`, `JoinDenied`). 1.5 added `tx_power_min` and
  `tx_power_max` in `network/info` (the TX power range the NCP reports)
  and `network/set_tx_power`'s clamp to them (14.6). 1.6 made
  `devices/remove` wait for the device's confirmation, as Zigbee2MQTT's
  (the answers `removed`, `removing`, the error `remove_failed`; `wait`,
  `cancel`; the event `device_removal`, 14.2), and added the device
  record's `removal` fields (4.1). Added later within 1.6: `watchdog` in
  `network/diagnostics` and the network log's `ncp_reset` (14.6, the NCP
  health watchdog); the `gp` snapshot's Green Power binding records are
  `gp_bindings` (14.5; they were a second `bindings`). 1.7 added crash
  reports (14.6, [`docs/crash-reports.md`](crash-reports.md)):
  `hub/crash`, `hub/crash/coredump`, `hub/crash/ack`, `hub/crash/clear`,
  the event `crash_updated`, `crash` in `maintenance`, and in
  `hub/system` `crash` {`reset`, `reset_reason`, `records`, `unacked`}
  (also in the Dongle Max's); `crash.crashed` counts only boots
  whose panic handler ran; `hub/logs` stamps lines before SNTP and the
  time zone with `+S.mmm` (uptime) instead of a wall time. 1.8 added the
  remote radio over TCP (`docs/remote-radio.md`): `hub/radio` and
  `hub/radio/set` and the maintenance feature `radio` (14.6), and the
  link's status as `radio` in `hub/info`, `network/info`,
  `network/diagnostics` and `hub/system`. 1.9 added the passive network
  map ([`docs/network-map.md`](network-map.md)): `network/paths`, `paths`
  in `maintenance`, and `origin` (with `age_s`, and the hops only the
  traffic shows) in `network/topology`'s nodes and links (14.6). 1.10 added install codes
  ([`docs/install-codes.md`](install-codes.md)):
  `network/install_code/add`, `network/install_code/remove`,
  `network/install_code/list` (14.6), `install_code_only` of
  `network/permit_join` (14.2), the maintenance features `install_codes`
  and `install_code_only`, and the MQTT bridge's
  `bridge/request/install_code/add` (14.10). Added later within 1.10:
  `ncp_fw` in `hub/info` (the NCP's firmware, Z-Stack's `SYS_VERSION`
  details included). 1.11 added the catalog modes and the hub's own
  catalog download (9.6): `catalog/mode/get`, `catalog/mode/set`,
  `catalog/missing`, `catalog/update`, `mode`, `space`, `stale`,
  `last_update` and `sync` in `catalog/status`, and the events
  `catalog_sync` and `catalog_mode`. It also added the network health
  ([`docs/network-health.md`](network-health.md)): `network/health`,
  `network/health/set`, `devices/health` (14.6; the counters, tables,
  energy scans, light scan and a device's hours not in the 4 MB S3
  image), the event `health` (topic `network`) and `health` in
  `maintenance`; `hub/system`
  `store.state` is the state the `store` events announced (back to `ok`
  only below 75 %), not the fill's alone; and `app.knowledge` in
  `hub/system` (without PSRAM: the devices' interview knowledge read from
  their records, [`docs/no-psram.md`](no-psram.md#cold-device-data)); the
  maintenance features `active_scan` and `green_power` (14.6), `hub/system`
  `wifi.setup_ap`, `network/info` `ncp.backend` and, on the lite edition
  without its updater, `hub/system` `firmware` {`method`: `usb`}; and the
  event `join_closed` (topic `network`: without PSRAM, joining closed
  below `join_min_free`).
  1.11 also takes install codes on the zigbee-rs NCP
  (ZRHP), from the NCP image with capability bit 27 (`INSTALL_KEYS`):
  its `hub/info` `maintenance` lists `install_codes` and
  `install_code_only`, and `network/install_code/*` and `network/permit_join`
  `install_code_only` work there as on EZSP and ZNP (before 1.11 ZRHP
  always answered `unsupported`). No field or message type changed; a
  ZRHP NCP without the capability still answers `unsupported`. Also
  within 1.11, the flow control below: the clients' requests bounded in
  bytes (`hub/system` `app.inbound`; the ESP hubs close with 1013 `too
  many requests waiting`, 1003 for binary or fragmented messages), at
  most 8 subscriptions a connection (`no_space` beyond), and snapshots in
  fragments on Linux too. Added later within 1.11: `catalog/status`
  `unavailable` (a hub without its catalog store says why; its other
  `catalog/` requests and `definitions/fetch` are `unsupported` with the
  reason), `hub/system` `app.catalog_unavailable` and `storage.warning`
  (the hub's data in RAM only). 1.12 added the link button: `hub/link/start`,
  the one request a client may send before `auth` (14.6: the API token
  once someone at the hub holds its button), and `link` in
  `auth_required`. Added later within 1.12: `network/adopt`,
  `network/info` `held` and `hub/system` `ncp.network_held` and
  `ncp.held_network` (EZSP: a radio's stored network the hub does not own
  is held down until the operator decides). 1.13 added the device
  record's `support` and `support_gaps` (5.6). 1.14 added the updater's
  own install on the safeboot layouts: `firmware/updater/begin|chunk|end|abort`
  and `firmware/status` `updater` (14.12). 1.15 added `network/info`
  `fault` (a radio that runs no Zigbee stack: `ncp_layout_mismatch`), the
  errors' `reason` and `hint`, and the error codes `network_not_up` and
  `ncp_layout_mismatch` (`network/permit_join` with no network up,
  instead of `busy` with the NCP's raw status). 1.16 added the alarm panel
  (`alarm/*`, 5.4), 1.17 `gp/targets/cleanup` (13.8) and `device_removed`
  `reason` (a device that left by itself is removed, 4.6), 1.18 the
  `warning` of `gp/commissioning/status`, stored `gp/config` settings, the
  guards of joining for the Green Power window (13.7) and `length` of frames
  that are not shown in full (14.7).
- Subscriptions first deliver a **snapshot** (all devices/entities/states with
  the current `seq`), then deltas with increasing `seq`, so a client never
  misses a change between "list" and "subscribe".
- **Flow control** (API 1.11). What waits for a client and what a client
  sends that the hub has not handled yet are bounded in bytes, per
  connection and for all connections (`hub_core::resources`, the table
  below). The hub never waits for a client:
  - Frames to a client that falls behind its budget close it: 1013 `too
    far behind` on Linux, the socket on the ESP hubs. The client connects
    again and subscribes; its new snapshot has what it missed. A frame
    costs the block it takes, not just its text. A single message to a
    client with nothing queued may be longer than the client's budget,
    but only one such message at a time on the whole hub; it is counted
    apart while it is on its way, so it never makes another client (or a
    frame behind it to the same client) look behind. A client with
    nothing else queued always takes a frame within its budget.
    A snapshot, and the result of `devices/list`, `entities/list`,
    `entities/states`, `groups/list`, `groups/endpoints`, `bindings/list`,
    `gp/bindings/list`, `devices/get`, `devices/diagnostics`,
    `network/events` and `reporting/defaults/get`, goes as the fragments of one WebSocket message, each
    made once the earlier ones are sent and none longer than the profile's
    piece (`snapshot_chunk_bytes`); the hub holds one record at a time,
    never the whole list. The frames that follow it wait behind it within
    the same budget (so do the device lists of snapshots and list results
    asked again meanwhile). The text is the same as one unfragmented
    message's; clients must take fragmented messages.
    When many devices are loaded at once (a registry adopted, an import),
    clients are told as fast as they read; one that keeps the hub waiting
    for more than 4 s in all is closed. A subscription made meanwhile has
    its answer at once and its snapshot when that is done, with no events
    before. On a hub without PSRAM a snapshot also waits, for up to 8 s,
    while another client's is sent or memory is short. Give a snapshot 15 s.
    While a client takes less than comes (also behind its own snapshot), an
    ESP hub does not send it every `entity_state`, `device_updated`,
    `group_updated` and `bindings_updated`: once it has caught up it gets one
    for each entity, device, group and device's bindings that changed, as
    they are then. What happened in between is not told; `entity_event` and
    all other events are sent each.
  - A request is read only with room for it next to the client's requests
    the hub has not handled yet (`hub/system` `app.inbound`: `queued`
    bytes, `high_water`, `refused` frames). The ESP hubs close a client
    whose frame does not fit (1013 `too many requests waiting`, or `out
    of memory` when its buffer cannot be had) before reading it; the
    Linux daemon reads it once there is room (TCP holds the client back
    meanwhile). A frame over the largest taken closes the client (1009
    `message too long`: 16 KiB on the ESP hubs, 64 KiB on Linux); binary
    and fragmented messages close it on the ESP hubs (1003). Uploads wait
    for each chunk's result, as the web UI and Home Assistant do.
  - A connection holds at most 8 subscriptions: another one answers
    `no_space`; a `subscribe` with the ID of one it holds replaces that
    one.
  - Messages from the hub have no fixed size: a snapshot of 200 catalog
    devices with 17 entities each takes 1.95 MB (about 10 KB a device;
    `entities/list` 1.3 MB, `devices/list` 138 KB; measured by
    `hub-devices` `scenarios::sizes`, which fails above 16 KiB a device).
    Clients take messages of at least 16 KiB a device they expect; the
    Home Assistant integration takes 32 MiB.

  | Profile (`Resources`) | to a client | to all | snapshot pieces | requests of a client | requests of all |
  |---|---:|---:|---:|---:|---:|
  | PSRAM (S3 boards, Dongle Max) | 128 KiB | 384 KiB | 8 KiB | 64 KiB | 160 KiB |
  | no-PSRAM (SLZB-06) | 16 KiB | 32 KiB | 4 KiB | 20 KiB | 36 KiB |
  | lite edition | 12 KiB | 24 KiB | 3 KiB | 20 KiB | 24 KiB |
  | Linux daemon (`HOST`) | 16 MiB | 64 MiB | 64 KiB | 256 KiB | 4 MiB |

  Each queued frame counts 64 bytes more than its text. The MQTT bridge's
  in-process session has the same request budget: a request it has no
  room for makes it resynchronise a second later.
- Errors: `unauthorized`, `not_found`, `invalid_format`, `invalid_value`,
  `unsupported`, `busy`, `timeout`, `device_unavailable`, `no_space`,
  `verification_failed`, `not_delivered`, `registry_read_only` (the hub's
  network records are not its own: `network/registry/adopt` or `clear`), plus the ZCL/ZRHP status for device commands
  (`{"code": "zcl_status", "zcl_status": "UNSUPPORTED_ATTRIBUTE"}`). API
  1.15: `network_not_up` and `ncp_layout_mismatch` (`network/permit_join`
  below), and on any error optionally `reason` (a word) and `hint` (what
  to do, for people); an NCP status in a message is in words with its
  number ("the radio refused: the network is not up (ZRHP status 0x05)").
  A request to a device that does not fit into one radio message (82 bytes
  of ZCL with most radios, `capacity.asdu` in `network/info`) fails with
  `invalid_value`, its length and the limit; it is not sent. Ask for fewer
  attributes at once, or send less data.
- Delivery: every `APS_DATA_REQUEST` waits for its `EVT_APS_DATA_CONFIRM`
  (up to 60 s). A confirmed failure retries once at once (a sleepy device's
  request waits for its next frame), then fails the request with
  `not_delivered` and the Zigbee status in the message (or, when the radio
  refused to send it, why: "not sent: ..."), instead of the
  3 × 8 s response timeout. Statuses as in host protocol 7.3 (R22 Table
  2-27 plus NWK pass-through): 0xA7 "no APS ACK", 0xD0 "no route to the
  device", 0xD1 "route error", 0xA8/0xA9/0xAD/0xAE/0xA0 by name; zigbee-rs
  NCP images up to 0.1.1 (by `fw` version) numbered them off by one:
  0xA6/0xA7 no APS ACK, 0xA8 no route, 0xA9 table full. The network map's
  "not delivered" notes use the same texts;
  `timeout` remains for delivered requests without a response (the
  response timeout, 8 s, 20 s for a sleepy device, runs from the
  delivery; a request still waiting for it, at the NCP or behind an
  earlier one to the device, has none, so it is not sent twice). On ZRHP
  the NCP takes the requests to one device one at a time, in the order
  they were made: the hub sends the next one once the previous one's
  outcome is in (its confirm, or a refusal or timeout), and sends one the
  NCP refused as busy again in its place; requests to other devices go on.
  `hub/system` `app.aps` counts `delivered`, `not_delivered`,
  `unconfirmed` next to `accepted`, `busy`, `failed` (refused).

### 14.2 Devices and network

| Type | Parameters | Result |
|---|---|---|
| `hub/info` | — | `name`, `version` (API 1.20: the hub's firmware version, e.g. `0.7.8`; the name need not hold it), `api_version`, `features`, `seq`, `devices`, `entities`, `edition` (`standard`, or `devtools`: the developer edition, 14.6 `hub/developer/set`); `maintenance` (14.6; before the NCP session is first up only what works without the NCP); once the NCP session is up also `coordinator_ieee` (16 hex), `ncp_board`, `ncp_product` (the HA config entry's unique ID) and `ncp_fw` (API 1.8: the NCP's firmware as its backend names it, as `network/info` `ncp.fw`; Z-Stack: `SYS_VERSION`'s product, build, MT version and transport, e.g. `Z-Stack 3.x.0 20250321 (MT 2.7.1, transport 2)`), and `maintenance` with the NCP's features. API 1.4: when these change (the first session, an NCP restart with other capabilities, a restore with another coordinator IEEE) the changed ones come as `hub_updated` (topic `network`). API 1.8, on a remote radio (`docs/remote-radio.md`): `radio` {`url` (`tcp://host:port`), `backend` (`zrhp`, `ezsp`, `znp`), `state` (`connecting`, `connected`, `disconnected`), `warning` (protocol errors on the stream: another client on the bridge?, else null)}, announced as `hub_updated` when it changes; absent on the board's own radio |
| `network/info` | — | `state` (`up`, `formed_down`, `none`), `session`, `ownership` (`owned`, `no_network`, `lost`, `mismatch`, `observed`, `unknown`), `token` (API 1.17: the network token `network/reset` confirms; absent while the session is not ready), `permit_join_s` (seconds left), `pan_id`, `ext_pan_id` (hex), `channel`, `nwk_update_id`, `tx_power` (applied), `tx_power_requested` (set with `network/set_tx_power`; absent: the NCP's default), `tx_power_min` and `tx_power_max` (API 1.5: the range the NCP reports, zigbee-rs NCP images after 0.1.3; absent otherwise), `form_pan_id` (`false` when the radio picks the PAN ID itself, the ZiGate: `network/reset` and `network/form` refuse a `pan_id`; absent otherwise), `ncp`: {`fw`, `protocol`, `chip`, `ieee`, `flash_kib`, `board`, `product`, `baud`, `flow_control`; API 1.11 `backend` (`zrhp`, `ezsp`, `znp`): whose version `protocol` is, ZRHP's, EZSP's or Z-Stack's MT}, `time` (the hub's clock in s, the time base of `last_seen` and state timestamps; clients use it for relative times while the hub's clock is not yet synchronised; Unix time once it is), `time_utc` (the same once synchronised, else null), `time_synced`, API 1.15 `fault` while the radio runs no Zigbee stack: {`code` `ncp_layout_mismatch` (its firmware is built for a larger flash than it has, e.g. a 4 MB zigbee-rs NCP image on a 2 MB ESP32-H2: `EVT_FATAL` kind 1), `message`, `hint`, `flash_kib`}, absent otherwise, API 1.19 `stack` once the radio's Zigbee stack kept failing (zigbee-rs NCPs after 0.1.14: `EVT_STACK_FAILING` after 10 s, `EVT_FATAL` kind 2 and a restart after 60 s; the network stays): {`restarts` (how often the radio restarted itself for it since the hub's start), `last_restart_s` and `previous_restart_s` (seconds since the last and the one before, or null), `failing` while it fails now: {`for_s`, `failures` (failed steps), `restart_in_s`, `message`}; it goes at the radio's next start, or when the announced restart is 5 s late: the stack recovered, or a firmware update or a restore holds the restart back}, absent otherwise, `registry` (whose the hub's network records are, below: {`state`: `owned`, `untagged` (nothing stored yet), `unverified` (an NCP-held network not compared yet), `foreign` with `backend` and `why`}), added within 1.12 on EZSP: `held` while the radio stores a network the hub's records do not own and the session left it down (no `networkInit`; `state` `none`, `ownership` `unknown`): {`reason`, `stored` (`network`, or `unknown` when the radio did not answer the read), `channel`, `pan_id`, `children` (its child table's used entries, EZSP 13+; null: unknown)}, no key; `network/adopt`, `network/reset` or `network/restore` decides, API 1.8 on a remote radio: `radio` (the link: `url`, `state`, `since_s`, `peer`, `connects`, `drops`, `failed_connects`, `rx_bytes`, `tx_bytes`, `tx_discarded` (written while not connected), `last_error`, `protocol_errors` (the backend's bad frames since the connection), `short_connections` (connections in a row the bridge ended within 30 s or without valid data: each is followed by the growing retry delay), `warning`; `ncp.baud` is the bridge's UART rate when set, else 0) (fields the host core does not know are absent; `unsupported` without a host core); `restore_pending` (API 1.17): an interrupted restore or import, see `network/restore` |
| `network/permit_join` | `duration_s` (0–254), `target` (device id or all), `include_gp` (bool, opens the GP window too, and closes it with `duration_s` 0, 13.7), `confirm_unsaved` (bool), API 1.10: `install_code_only` (bool: only devices with an install code waiting may join while it is open, `docs/install-codes.md`; maintenance feature `install_code_only`, else `unsupported`; `invalid_value` when no code waits) | —. Opening is refused with `store_unavailable` while the host store could not be opened (`hub/system` `store.state` `unavailable`: a device paired then is lost at the next restart) unless `confirm_unsaved`; without PSRAM, with `low_memory` below `join_min_free` ([`docs/no-psram.md`](no-psram.md)); API 1.11: a device added while it is open with less free closes it (event `join_closed`). API 1.15: opening while the network is not up is refused before anything goes to the NCP: `ncp_layout_mismatch` (`network/info` `fault`), else `network_not_up` with `reason` `no_network` (none formed: `network/form`), `lost`, `mismatch`, `held` (`network/adopt`) or `not_up`, and a `hint` (a network still starting is not refused: the request waits for the first session's decision as before, and an NCP refusal then names `starting`); an NCP that refuses because its network is down answers `network_not_up` too (before: `busy` with the raw status). Closing always goes |
| `network/events` | — | API 1.4: the network log, oldest first: the last 32 `device_network` event bodies (below), this run |
| `devices/list` | — | device records (4.1) |
| `devices/get` | `device` | device record + endpoints + resolution summary |
| `devices/update` | `device`, `name`, `disabled` | device record |
| `devices/remove` | `device`; `force` (forget it at once; a device stored but not loaded, 16.1: its stored record goes; for one that left by itself, 4.6, not needed: what is kept of it goes); API 1.6: `wait` (default true), `cancel` | As Zigbee2MQTT's (`device.removeFromNetwork()`), since API 1.6: the device is asked to leave, ZDO Mgmt_Leave_req (rejoin false, children kept) to its address (an end device's parent holds it for its next poll), and stays until it confirms. A sleepy device's request waits in its queue (first in line) until it is next heard from: any frame, its rejoin, and on a zigbee-rs NCP since 0.1.4 its data poll (3.1). It is removed when it answers SUCCESS, when the coordinator reports that it left (a leave or Update-Device "device left") or when the NCP drops it from its child table (ZRHP reason 4); then the coordinator purges it (below). Meanwhile its record says `removal: "removing"` with `removal_deadline` (4.1): 15 s for a mains device, for a sleepy one 1 h or twice its check-in interval, whichever is longer (at most 24 h). Without an answer by then, a refusal (`status`) or a request that cannot be delivered, it stays with `removal: "remove_failed"`, `removal_reason` and `removal_message`. The answer is one of `{"status": "removed"}` (it confirmed, or left), `{"status": "removing", "deadline"}` (still waiting for the device, until `deadline`, the hub's clock) or the error `remove_failed` with the message (`cancelled` when it was cancelled). By default (`wait` absent, as older clients send it) it waits only while the leave request is on its way, at most 15 s (clients time out): a mains device's outcome, an awake sleepy device's outcome or `removing` after 15 s; a request queued for a sleeping device answers `removing` at once. `wait: true` waits for the outcome however long, `wait: false` answers at once. The outcome is always the event `device_removal` (topic `devices`: `device`, `status` `removed`, `remove_failed` with `reason` and `message`, or `cancelled`), besides `device_removed` or `device_updated`. Another `devices/remove` while it waits joins the waiting removal; after a failure it asks again. `cancel: true` ends a waiting or failed removal (a leave request still queued is dropped), the device stays: `{"status": "cancelled"}` (`invalid_value` if there is none). Pairing the device again (a new join, not a rejoin) ends it the same way. `force: true` forgets the device at once, `{"status": "removed"}`, also while its removal waits (a sleepy device that does not wake up; the waiting removal and the requests that wait for it are answered `removed` too, its queued leave request is dropped): one Mgmt_Leave_req and the coordinator's removal are still sent, nothing waits for them (an end device's parent holds the leave request for its next poll; later, a removed device heard again is asked again, below). The web UI's device page offers **Force remove** while a removal waits or after it failed, and beside **Remove** for a sleepy device (it confirms first); the boards' consoles send it with `api <json>` (`api {"type":"devices/remove","device":"<id>","force":true}`). The coordinator's removal: ZRHP `NWK_REMOVE_DEVICE` (flags bit2: the Trust Center's removal through its parent; a zigbee-rs NCP since zigbee-rs #113 asks its child to leave and drops it from its durable child table, older ones answer `UNSUPPORTED_COMMAND`) and `TBL_INVALIDATE` of its `DEVICE` entry, the host store's device record; EZSP an APS Remove-Device to a router of the neighbor table, else its key table entry is erased. The hub remembers the device as removed (network record `removed`, the last 64): the import of the NCP's devices skips it while the NCP still lists it (a child until it ages out, a router that ignored the leave). A device that still holds the network key is admitted again on its next secured rejoin (EmberZNet; the zigbee-rs NCP since its 0.1.3): heard again while joining is closed (a secured or trust center rejoin, its Device_annce, a frame with its IEEE) it is asked to leave again, Mgmt_Leave_req and the coordinator's removal, at most once a minute, stays removed and its frames go no further (`removed_device_back` event, topic `network`). Paired again it is back as any device, as when a migration import or the registry creates it: a new join the trust center admitted (an association needs joining open on the network; the hub does not count joining opened on one router only), or a rejoin or announcement while joining is open or closed less than 10 s ago. Only a new network key keeps out for good a device that holds the current one and ignores the leave: `network/reset`, then pair the other devices again (the hub has no key rotation yet). Forming, resetting or restoring the network forgets the list. A group device (`grp:`): the group is deleted (14.9). GP: 13.7 |
| `devices/reinterview` | `device` | progress events `interview_progress` |
| `devices/reconfigure` | `device` | per-step results (binds, reporting, reads) |
| `devices/diagnostics` | `device` | fingerprint, layers and their hashes, `catalog_refused` (catalog definitions it matches that need features this firmware lacks, 9.3), configure results, unknown attributes and Tuya DPs seen, expression error counters, `counters` (also `rejoins`, `announces`, `leaves`), last 50 frames (hex), GP commissioning payload, `interview_partial`, `interview_resumes` (partial interviews resumed on a rejoin this run, 3.1), `interview_quirk` (`lumi`: completed from the model this run, 3.1); API 1.4: `interview_step` (the current or last step, `done`), `interview_since` (while partial), `interview_failed` (4.1) |
| `devices/pin_definition` | `device`, `definition` (id or null) | new resolution |

Events (topic `devices`): `device_added`, `device_updated` (any registry field,
availability, `last_seen` at most once per minute), `device_removed` (`id`;
API 1.17 `reason` `left`: it left by itself, 4.6; no `reason`: removed on
request; other values may follow),
`interview_progress`, `resolution_changed` (layers, added/removed/orphaned entities; removed ones also get `entity_removed`);
API 1.6: `device_removal` (`device`, `status`: how a removal ended, see
`devices/remove`).

Events (topic `network`, API 1.1): `permit_join` (`remaining_s`, when joining
opens, is re-opened, closes or expires — whoever changed it: the API, the
console, the NCP — not every second; the hub derives it from its own
deadline, as an NCP image need not report `EVT_PERMIT_JOIN_STATE`) and `network_state` (`state`: `down`, `forming`, `up`,
`leaving`); the snapshot carries `network` (the `network/info` result).
`store` (`state`: `ok`, `almost_full`, `full`, `unavailable` and, API
1.11, `error` with their `error`; `fill_pct`; the bytes in `hub/system`
`store`): the host store's records reached 80 % of their room, filled it,
or went back below 75 %, it could not be opened, or its compactions are
stuck at a flash error (when it changes, and at the start if not `ok`; a
client can raise a repair issue). Full, the hub refuses
records that would take more (device records, last values, rules,
settings: `storage full`) and keeps writing frame counters, the network
and deletes; `full` also while a record as large as the largest one refused
would still be (the fill stays a little below 100 %: the room kept for
compacting and for what must be written). `store_refused` (`device`): a
device's record was refused (`storage full`), once per device; the device
has the warning `not_saved` until it is taken.
`removed_device_back` (`device`, `nwk`, `via`: `rejoin`, `announce`,
`frame`): a device `devices/remove` removed was heard again while joining
was closed (a rejoin with the network key it kept, not a new join) and
was asked to leave again (see `devices/remove`).
API 1.11: `join_closed` (`reason`: `low_memory`; `free`, `min`: bytes of
internal heap): without PSRAM, a device was added while joining was open
and left less than `join_min_free` free: the hub closed joining (a
`permit_join` event follows).

Event `device_network` (topic `network`, API 1.4; also kept in
`network/events`): what the coordinator reports of a device's membership,
one per join, refusal, rejoin, announcement and leave, for every IEEE (a
device the hub does not know too) — `{"topic": "device_network", "event":
"rejoined", "device": "zb:…", "nwk": 23057, "prev_nwk": 23041, "decision":
"admitted", "how": "secured", "time": 1764324000.5}`:

| `event` | Fields besides `device`, `nwk`, `time` |
|---|---|
| `joined` | `decision` (`admitted`, `denied`), `how` (`association`, `direct`), `reason` when denied: `permit_closed` (joining was closed on the hub then) or `refused` (the trust center's own decision) |
| `rejoined` | as `joined`, `how` `secured` (with the network key) or `tc` (through the trust center); `prev_nwk` when the address changed |
| `announced` | a Device_annce; `prev_nwk` when the address changed |
| `left` | `reason` `self` or `removed` (after `devices/remove`); `rejoin` when the backend knows (4.6: the device's own Leave on ZRHP and ZNP; not a parent's report, nor EZSP's trust center). A leave of an address the device no longer has is logged with that address; the device stays available (4.6) |
| `aged_out` | ZRHP only (`EVT_DEVICE_LEFT` reason 4): the NCP dropped it from its child table after a timeout; not a leave (4.6), not counted in `leaves`, the host store keeps its record |
| `ncp_reset` | Not a device's: the NCP health watchdog (14.6) reset the coordinator; `device` is the coordinator (`hub/info` `coordinator_ieee`), `nwk` 0, `reason` `timeouts`, `keepalive` or `not_ready` |

ZRHP: `EVT_DEVICE_JOINED` `join_type` (0 association, 1 secured rejoin,
2 trust center rejoin, 3 direct) and `decision`, `EVT_DEVICE_LEFT`; EZSP:
`trustCenterJoinHandler` status and policy decision. Times are the hub's
clock (Unix s once synchronised). The web UI lists them on the Network
card ("Network log").

### 14.3 Entities

| Type | Parameters | Result |
|---|---|---|
| `entities/list` | `device` (optional) | entity records (4.2) |
| `entities/states` | `uids` (optional) | states (4.5) |
| `entities/command` | `uid`, `command` (HA service name), `params` | `{"status": "ok"}` after the device confirmed (write/command response, Tuya dataResponse), `"queued"` for sleepy devices |
| `entities/refresh` | `uid` | reads the bound attribute(s) now (mains devices) |
| `entities/update` | `uid`, `name`, `enabled`, `value` for `hub` bindings, `report` (5.2: `[min, max, change]`, `"off"`, `"default"` or null; `"default"` after a setting the device never confirmed drops it and sends nothing, and again after a failed return to the device's default gives that up) with `part` (the part of a composite entity; `""` or absent for the entity's own value) | entity record. `report` is checked first (an invalid one changes nothing) and sets the override of the attribute the value is bound to, shared by every entity bound to it; `entities/reporting` shows it |
| `entities/delete` | `uid` | only orphaned entities (3.4) |
| `entities/reporting` | `uid` (one entity) or `device` (all its entities), `read` (bool, default false) | `{status, records}`; one record per ZCL-bound value: `uid`, `part` (null: the own value), `endpoint`, `cluster`, `attribute`, `type` (ZCL type code), `manufacturer` (when set), `report` (the record the configure sends for the attribute — the last one, after overrides, definition ops and the battery cap: `[min, max, change]`, `"off"`, or null for none or a revert to the device's default; `change`, here, in `default`, `applied` and in `entities/update`, is in raw attribute units), `scale` and `unit` (analog types whose value decodes linearly — no codec, map, on/off values or `from` expression: `scale` the entity units per raw unit of a change, `|mul / div|` of the value or of the generic multiplier/divisor scaling, absent when 1; `unit` the entity's unit, own value only; so a change shows as `change × scale` in `unit`, and one entered so is sent as `change / scale`, rounded to a whole raw unit unless the type is a float — the web page does that; additive in API 1.3: clients that ignore them keep raw units), `source` (`override`, `definition`, `default`: where that record comes from), `default` (with an override: what the attribute inherits without it), `shared` (the other entities bound to the same attribute, which share its setting), `class` (5.2), `applied` (the last readback: `{status, report, time}`, absent before one). `status`: `cached` without `read`; with `read`, `ok` once the device answered (the result waits for it; `timeout` / `not_delivered` errors as for commands) or, for a sleeping device, `queued` at once (the read goes out at its next contact, and its answer comes as the event `entity_reporting`). `unsupported` for GP devices |
| `reporting/defaults/get` | — | `classes`: [{`key`, `attributes` ([[cluster, attribute]]), `builtin`, `report` (effective), `edited`}] |
| `reporting/defaults/set` | `defaults`: `{class: setting}` (a setting, `"default"` or null) | as `reporting/defaults/get`. All entries are checked first (`invalid_value` for an unknown class or setting; nothing applied); a setting equal to the built-in one removes the edit. Devices re-resolve and reconfigure what changed (5.3) |
| `alarm/get` (API 1.16) | — | the alarm panel (5.4): `enabled`, `state` (`disarmed`, `armed_home`, `armed_night`, `armed_away`, `arming`, `pending`, `triggered`), `alarm` (`none`, `burglar`, `fire`, `emergency`, `police_panic`, `fire_panic`, `emergency_panic`), `seconds_remaining`, `code_set`, `arm_requires_code`, `exit_delay_s`, `entry_delay_s`; never the code. Event `alarm_panel` (topic `network`) with the same fields when it changes |
| `alarm/set` (API 1.16) | `state` (`disarmed`, `armed_home`, `armed_night`, `armed_away`, `pending`, `triggered`), `code` (optional: when given, the panel's) | as `alarm/get`; `invalid_state` while the panel is off and for an armed state while it is `pending` or `triggered` (not ready: disarm first), `invalid_code` for a wrong code |
| `alarm/config` (API 1.16) | `enabled`, `code` (1–16 characters; null removes it and disables the panel), `arm_requires_code`, `exit_delay_s`, `entry_delay_s` (0–255); what is missing stays | as `alarm/get`; enabling needs a code (`invalid_state`) |

Events (topic `entities`): `entity_added`, `entity_updated`,
`entity_removed`, `entity_state` (4.5), `entity_reporting` (5.3: a sleeping
device answered a queued `entities/reporting` read; the result's body —
`status` `ok` and `records`, or `failed` and `error` — plus `device` and
`uid`, null for a whole-device read; nothing is written to flash). Topic `events`: `entity_event`
`{uid, event_type, attributes, time}` for event entities.

### 14.4 Definitions and catalog

The hub stores, accepts and returns **CBOR only** (D15). YAML (or JSON,
JSONC, JSON5 — D22) is compiled by `zdefc` on the client: the CLI, or its
WebAssembly build inside the web UI.
The UI decompiles CBOR back to YAML for editing (lossless except comments,
which the UI keeps with the user's own copy). The hub never parses YAML,
which keeps a YAML parser and the compiler out of the hub app.
The WebAssembly build (`crates/zdefc-wasm`, 638 KB, 231 KB gzipped) exports
`compile(source, format)` → CBOR bytes (throws the diagnostics as JSON),
`check(source, format)` → `{ok, errors: [{path, line?, col?, message}],
size, content_hash, requires}`, `decompile(cbor, format)`,
`content_hash(cbor)`, `expr(source)` and `schema()`; formats are `yaml`,
`json`, `jsonc`, `json5`.

| Type | Parameters | Result |
|---|---|---|
| `definitions/validate` | `cbor` (base64) | `{ok, errors: [{path, line?, message}], warnings, requires, content_hash, size, matches: [device ids]}` — nothing stored |
| `definitions/upload` | same + `replace` (id), optional `source` (≤ 8 KiB, kept for editing) and `source_format` | stored in `defs/local/`, user source; devices it matches re-resolve; returns their resolution diffs |
| `definitions/delete` | `id` | user definitions only; affected devices re-resolve |
| `definitions/list` | `source` (catalog, fetched, user, self_description), `device` (only those matching it) | `{id, revision, vendor, model, source, content_hash, size, requires}` |
| `definitions/get` | `id` or `content_hash`, `format` (`cbor` base64, or `json`: the decoded CBOR with symbolic keys) | the definition |
| `definitions/preview` | `device`, `cbor` | the resolution the device *would* get: entities added/changed/removed, configure diff; nothing applied |
| `definitions/scaffold` | `device` | the material for a starter definition (JSON): identity, a match clause, every attribute and Tuya DP seen with its type and last value, the generic entities; the UI renders it as YAML |
| `definitions/fetch` | `device` | `{device, shards, refused?}`: the shards (numbers) a client fetches from the mirror and uploads (target `shard`) for this device (9.3); `refused`: matching definitions already fetched that this firmware cannot run (`id (vendor model) requires features`) |
| `catalog/status` | — | `installed` (generation, date, serial, definitions, signing kid, size), `active_slot`, `manifest` (version, date, serial, zhc), `wants` {`bank`, `web`: {name, size, sha256} or null}, `missing` [{`device`, `shards`, `refused?`}], `upload` {`target`, `written`}, `web_tools`, `local` (fetched definitions, bytes used/size), `slot_size`, `config`, `warnings`, `engine`; API 1.11: `mode` (as `catalog/mode/get`), `space` {`bank` (bytes of the active bank), `bank_slots`, `cache`, `cache_size` (the local area's live half), `definitions`, `shards` (cached), `used`}, `stale`, `last_update` (Unix s of the last change of the installed catalog, or null while unknown), `last_update_age_s` (its age by the hub's clock, or null), `sync` {`self_fetch`; on a hub that downloads: `state` (`idle`, `checking`, `downloading`, `fetching`, `working`), `file`, `written`, `size`, `queued`, `last_check` (Unix s, or null), `last_check_age_s`, `last_error`, `failures`, `next_check_s`}. Added within 1.11: a hub without its catalog store answers `{definitions, user_definitions, features, unavailable}`: `unavailable` says why (the firmware's data region not in use, its mapping failed, the store did not open; also `hub/system` `app.catalog_unavailable` when the firmware expected one), and the other `catalog/` requests and `definitions/fetch` are `unsupported` with it |
| `catalog/upload_chunk` | `target` (`manifest`, `bank`, `web`, `shard`), `offset`, `data` (base64 of ≤ 4 KiB: without PSRAM the hub holds the frame, the parsed request and the decoded bytes at once); at offset 0 optionally `size`, `sha256` | `{written}`; offset 0 starts a new upload (and drops an unfinished one of the same target; another target's upload that advanced in the last 30 s makes it fail with `busy`). API 1.11: `unsupported` for `bank` without bank slots and `web` without a web tools area (9.6; checked first: an upload of another target goes on); `busy` when the area is still being read (9.1, a view holds it; nothing written), `no_space` when the bytes do not fit it |
| `catalog/commit` | `target`; `shard` (0–255) for shards, `device` (optional) ; `force` (bank anti-rollback) | manifest: `{version, catalog_date, catalog_serial, wants}`; bank: `{sha256, generation, definitions, devices: [{device, from, to, added, removed, orphaned}]}`; web: `{size, files}`; shard: `{definitions, skipped, refused: {device: [...]}, devices}`. `verification_failed` for a wrong signature, hash, version or decode |
| `catalog/abort` | — | drops an upload; API 1.11: also stops the hub's own download |
| `catalog/config` | `base_url` (the mirror), `auto_update`, `auto_fetch` (each optional) | the settings clients follow, and the hub's own download (stored in the journal, `cfg/catalog`, with the chosen `mode`) |
| `catalog/mode/get` | — | API 1.11 (9.6): `{mode, default, explicit, available, self_fetch, slot_size}`: `full` or `on_demand`; `available` lists `full` only where the bank slots exist and the manifest's bank fits them; `self_fetch`: the hub downloads the catalog itself |
| `catalog/mode/set` | `mode` | API 1.11: as `catalog/mode/get`, with `freed` (bytes of the dropped bank), `kept` (definitions copied from it) and, for `full`, `wants`. `invalid_value` (unknown mode, the manifest's bank larger than the slots), `unsupported` (`full` on a hub without bank slots), `no_space` (the devices' definitions do not fit the local area: stays `full`), `busy` (a bank is being installed). Event `catalog_mode` |
| `catalog/missing` | — | API 1.11: `{missing, stale, shards, self_fetch}`: `missing` as in `catalog/status`, `stale` (shards a newer manifest changed that fetched definitions came from), `shards` (all to fetch, ascending) |
| `catalog/update` | — | API 1.11: the hub's own check now (manifest, bank in `full` mode, missing and stale shards): `{started, sync}`; `unsupported` on a hub without TLS (clients fetch and upload) |

Topic `catalog` (subscribe): `catalog_manifest`, `catalog_updated`,
`web_tools_updated`, `definition_fetched` (the commit results, also of the
hub's own download) and
`definition_needed` {`device`, `shards`}; API 1.11: `catalog_sync` (the
status's `sync` when a run starts, a file starts, every 64 KiB of a bank and
when it ends) and `catalog_mode` (the `catalog/mode/set` result); API 1.4: `definition_missing`
{`device`, `status` (`none`: no catalog definition matches it, or
`refused`: those that do need features this firmware lacks), `refused`
(the messages of `catalog/status` `missing`)} once per device and start,
when every shard holding its keys was checked (or none does) and it is
still generic only. `definitions/list` takes
`query` (substring of id, vendor or model), `offset` and `limit` (≤ 500);
with any of them the result is `{total, offset, items}`, without them the
first 200 summaries as before. With `device` it lists the catalog
candidates the index keys reach for that device (a bank is never listed
whole into RAM). `definitions/get` finds a bank definition by `id` (a scan
of the blocks reading only the identity fields).
| `catalog/keys` | `list` / `add {public_key, name}` / `remove {kid}` | admin: trusted signing keys besides the built-in ones |

### 14.5 Green Power

See 13.7 (`gp/commissioning/open|close`, `gp/devices/list|remove`,
`gp/config`, `gp/bindings/list|create|update|delete|verify`,
`gp/targets/probe|cleanup`, events `gp/commissioning`, `gp/pending`,
`gp/commissioned`, `gp/failed`, `gp/binding`) and 13.8 for bindings. GP
devices also appear in `devices/*` and `entities/*` like Zigbee devices;
binding management is admin only.

API 1.2 added, for the web UI's Green Power tab (all additive):

- `gp/commissioning/status`: the window, the pending GPDs and the recent
  failures, which were only events before, so a page reload loses nothing;
  the `gp` snapshot carries the same object as `gp_commissioning` (next to
  `gp_bindings`, the `gp/bindings/list` records; up to hub 0.4.4 they were
  `bindings`, the key of the `groups` snapshot's binding records (14.9),
  so a subscription to both topics got two `bindings` keys, and a client
  kept the GP records where it expected the devices' bindings);
- `gp/config/get` and the event `gp/config`: the sink configuration was
  write-only; `gp/config` keeps absent fields and validates its values;
- the hub's own commissioning deadline: `gp/commissioning` is reported for
  API open/close, expiry and the exit after the first pairing even when the
  NCP image does not send `EVT_GP_COMMISSIONING`;
- fields: `time`/`reason_code` on `gp/pending` and `gp/failed`,
  `open`/`involve_proxies`/`exit_on_first_pairing` on `gp/commissioning`,
  `device_id`/`commands` in `gp/devices/list` (the binding trigger picker);
- documented what existed but was missing here: the event `gp/target`, the
  probe's `{probing: true}`, the `gp/binding` body and `state: "removed"`,
  and the parameter names `device`/`binding`.

Known gaps, left open:

- `gp/devices/list` does not read the NCP's Sink Table
  (`GP_SINK_TABLE_READ`): a GPD the NCP knows but the hub does not appears
  only with its first frame (13.2);
- the sink configuration, the pending GPDs and the failures are not
  persisted: after a hub restart `gp/config/get` reports the defaults
  (`source: "default"`) even if the NCP kept another configuration, which
  the hub cannot read back (ZRHP has no `GP_SINK_CONFIG` read);
- `EVT_GP_COMMISSIONING.involve_proxies` is not passed to the engine, so a
  window opened elsewhere (console, NCP) reports the flags of the last API
  request;
- bindings: the target of a binding cannot be changed with
  `gp/bindings/update` (delete and create), and
  the per-button command names of GP definitions (13.5) are not exposed, so
  the UI offers GPD command IDs;
- `targets[].last_verified` of a binding is in ms while every other API
  time is in s (kept for compatibility);
- no admin role exists yet: "admin only" operations are open to every
  token.

### 14.6 Network and hub maintenance (API 1.2)

Authenticated sessions only, like every request. Requests that talk to the
NCP run as jobs off the application thread, in two lanes with one job each:
**heavy** (radio or network-changing work: scans, map, channel change,
backup, restore, reset) and **light** (`network/diagnostics`,
`network/set_tx_power`, `network/install_code/*`). A second job in a busy lane fails with `busy`
(`"<job> (job N) is running"`). Jobs run on one long-lived worker
thread; a job that starts while another runs needs a thread of its own and
is refused with `busy` while the platform reports less free heap than its
stack plus 16 KiB, or no block for the stack (`"low memory (N KB free)"`,
S3 without PSRAM); a light request does not wait for a scan,
and the rest of the API (devices, entities, `network/info`, permit join, …)
is served meanwhile. `hub/info` gains
`maintenance`: the requests this hub and its NCP support (`diagnostics`,
`topology`, `change_channel`, `reset`, API 1.9 `paths`, API 1.11 `health` always; `energy_scan`, `tx_power`,
`backup`, `restore`, API 1.10 `install_codes` and `install_code_only` (EZSP
and ZNP; API 1.11 ZRHP with capability bit 27), API 1.11 `active_scan` (the
beacon scan: not on ZNP) and
`green_power` (`gp/*`: the zigbee-rs NCP only; EZSP and ZNP refuse them) by
NCP capability bits; `wifi`, `reboot`, `mode`,
`logs`, `token_rotate`, `time`, API 1.7 `crash`, API 1.8 `radio` by platform;
`mqtt`, `firmware`, `storage`, `ncp_update` by the image's parts). Until
the NCP session is first up (no radio, a radio firmware its backend
refuses) the list has only the platform's and the image's parts'
features, none of the NCP's (`diagnostics` and the rest above): the radio's
firmware update is listed when the radio is not usable; the NCP's follow
in a `hub_updated` once the session is up. Since API
1.11 the web UI shows only what is listed (the MQTT card, the Green Power
tab, the beacon scan, the firmware upload) and gates again when
`hub_updated` brings a new list. An NCP image that lacks a command
answers it `UNSUPPORTED_COMMAND`, reported as `unsupported`. Further error
codes: `failed` (anything else), `device_unavailable` (NCP link lost),
`no_space` (the result does not fit the hub's free memory; large results are
written as text with fallible allocation, never as a JSON tree).

**NCP health watchdog** (every backend, `hub_coord::watchdog`). An NCP
whose link still answers but whose Zigbee stack is stuck is reset through
the backend's recovery path: the board's reset line (the S3's EN line to
the H2, the Dongle Max's GPIO15 to the MG24, a TI board's NCP reset line),
else ZRHP `SYS_RESET`, on EZSP a new session (its ASH reset restarts the
NCP), on ZNP the stick's reset line (RTS) or `SYS_RESET_REQ`, then a new
session once Z-Stack booted (about 4 s). It judges objective signals
only, once a second:

| Signal | Threshold (default) |
|---|---|
| Requests the NCP did not answer at all (no response within the backend's command timeout; a device that does not answer is not one), in a row | 5 within 2 min |
| Keepalives (ZRHP `SYS_GET_STATUS`, EZSP `networkState`, ZNP `UTIL_GET_DEVICE_INFO`), sent after 1 min without any answer while the session is ready, unanswered in a row (10 s each) | 3 (about 3 min) |
| The session down or not ready, or the hub's network formed but not up (ZRHP: the stored network, EZSP and ZNP: `formed_down`) | 5 min |

A quiet network (no devices, no traffic) answers the keepalives and is
never reset. Nothing is judged in the 2 min after the start, a reset or
the end of a hold, nor while: a ZRHP NCP image is staged or activated
(`FW_*`, e.g. through `hubctl`), a trial image runs unconfirmed (a reset
would roll it back), a backup, restore, network reset, formation, scan or
channel change runs, the Dongle Max's NCP updater has the MG24's UART
(`ncp/update`, the Gecko bootloader), the Thread BR board's H2 updater
runs (`ncp/update/start` until the hub restarts on the new firmware, and
while a failed flash keeps the H2 in its ROM loader: `held: ncp update`)
or the network kept before an update goes onto the new firmware (the new
image's first session), a remote radio's connection is down
(`docs/remote-radio.md`), the NCP is
incompatible, the host core stopped or observes read-only (`hubctl
--read-only`); bridge mode (and `hub rom`, which reboots into it) runs no
hub. Resets back off: the first at once, the next at least 5 min later,
doubling up to 1 h (the highest rate); healthy for 1 h after its last
reset, it starts from 5 min again. On the
Thread BR board and the ZBBridge-PR2 an H2 that has not answered at all
since the hub's start is reset twice (the start's own reset after 10 s
counts, a reset that failed does not), then left alone: it probably has no
firmware, and a reset would cut its flashing over its own USB port. The backoff survives hub restarts: the
host store keeps its streak, the reset count and the last reset's reason
and time (`zrhp/watchdog`, `ezsp/watchdog`, `znp/watchdog`; written at each reset and once
when a stable NCP ends the streak), and a hub that starts in a streak
waits the next backoff before its first reset, so a hub that keeps
restarting (a crash loop) does not reset the NCP at every start. Each reset
is logged (warning), counted in `network/diagnostics` `watchdog` and logged
in the network log as `ncp_reset` (`network/events`, event
`device_network`).

For the [Black Box](network-health.md#api), pass `incidents: true` to
`network/health` on the first page. This also includes delivery failures
and link changes that are not part of `network/events`.

| Type | Parameters | Result |
|---|---|---|
| `network/energy_scan` | `channels` (list, default 11–26), `duration_exp` (0–8, default 3: ≈ 0.14 s per channel), `passes` (1–10, default 1; `count` is the old name) | **background job** (below). Result: `passes` (done), `passes_requested`, `cancelled`, `channels`: [{`channel`, `energy` (average over the passes, 0–255), `energy_max` (peak), `max_rssi_dbm` (peak), `wifi_overlap`, `score`}], `current`, `wifi_channel` (the hub's own Wi-Fi channel, when known), `recommended`, `duration_ms`; a partial result after every pass but the last. `score` (lower is better) = 4 × energy, +1000 under the hub's 20 MHz Wi-Fi channel (Wi-Fi 1 → 11–14, 6 → 16–19, 11 → 21–24), +120 next to it, +160 for 26, +30 off the Light Link primaries 11/15/20/25 |
| `network/active_scan` | `channels` (list, default 11–26), `duration_exp` (0–6, default 3) | **background job**. Result: `networks`: [{`channel`, `pan_id`, `ext_pan_id` (big-endian hex), `src` (the beacon's sender), `lqi`, `rssi`, `permit_join`, `stack_profile`, `update_id`, `beacons` (how many were heard), `own` (this hub's network)}] — one entry per network and channel, from its best beacon (every router beacons; ZRHP `NWK_ACTIVE_SCAN` 0x010A); `duration_ms`. `unsupported` on NCP images without it |
| `network/change_channel` | `channel` (11–26) | `channel`, `nwk_update_id` once the NCP tuned (ZRHP `NWK_CHANGE_CHANNEL`: `Mgmt_NWK_Update_req` broadcast, switch ≈ 9 s later); the store follows. Sleepy devices find the network by their rejoin scan |
| `network/set_tx_power` | `dbm` (antenna-referred) | `requested_dbm`, `applied_dbm` (the NCP clamps and rounds down to its radio's steps: ESP32-H2 −24…+20, ESP32-C6 −15…+20 dBm, 3 dB; EFR32MG24 −24…+20 dBm with the 20 dBm PA, −30…+10 dBm with the 10 dBm PA); persisted in the host store and re-applied after every NCP restart. API 1.5: when the NCP reports its range (`tx_power_min`, `tx_power_max`) the hub clamps `dbm` to it first and keeps the clamped value. `network/info` reports `tx_power` (applied, absent while the NCP reports 0x7F, unknown) and `tx_power_requested`. Until it is set a ZRHP NCP keeps its own default (the hub forms with `NWK_FORM.tx_power` 0, "keep"); the Dongle Max's zigbee-rs NCP starts at +8 dBm (images after NCP 0.1.3) |
| `network/diagnostics` | `reset` (bool), `groups` (`DIAG` group mask, default all) | `ncp` (`SYS_GET_STATUS`: `uptime_s` (null: the radio does not tell; only ZRHP does), `free_aps_slots` (null on Z-Stack and ZiGate, which do not tell their table's size; EmberZNet: its APS unicast table less the hub's own frames on it), `pta_coex`, `key_export_locked`, `permit_join`, …), `counters` [{`id`, `group`, `name`, `value`}] (`DIAG_GET_COUNTERS`), `frame_counters`, `host_link` (the hub's link counters), `pta` {`capable`, `enabled`}, `tx_power_set`, `ezsp_hashed_tclk` (ZRHP: the NCP keeps an EZSP backup's hashed link key root and derives the devices' keys from it, capability bit 14), `ncp_log` (as `network/ncp_log`, ZRHP), `watchdog` (the NCP health watchdog, below: `resets` (in all runs), `last_reason` (`timeouts`, `keepalive`, `not_ready`, or null), `last_reset_s` (seconds since the last reset; one of an earlier run when the clock was set then and is now; else null), `backoff_s` (seconds until it may reset again, 0: now), `held` (why it judges nothing now: `ncp update`, `trial image`, `backup`, `restore`, `network reset`, `form`, `scan`, `channel change`, `radio link down` (a remote radio's connection, API 1.8); or null), `timeouts` (requests in a row the NCP did not answer), `probe_misses` (keepalives in a row without an answer), `probes` (keepalives sent), `not_ready_s` (seconds the session or the hub's network has not been ready, or null), `deferred` (stuck episodes the backoff held back), `failed` (resets whose line or request failed), `reset_line` (the board resets the NCP through a line; else the backend's soft reset)), `stack` (API 1.19, as in `network/info`), `radio` (API 1.8, on a remote radio: the link as in `network/info`), `unsupported` (commands the NCP lacks), `errors` (on a remote radio also the link's state when it is not connected, and its warning) |
| `network/ncp_log` | `level` (0 off, 1 error … 5 trace; absent: read) | `level`, `forwarded` (records written to the hub's log), `suppressed` (over the rate limit: 16 at once, then 2 a second), `dropped` (by the NCP, its log full). ZRHP only: the hub grants the NCP's LOG endpoint credit, and its log records (first the ones it kept since its reset: crystal tuning, IEEE source, NV state) go into the hub's log under the target `ncp` up to `level` (default 3, info, the NCP's own default); debug and trace records (levels 4 and 5) at info, `D:` or `T:` before their text, as the firmware logs nothing below info; a level set is kept in the host store and sent to the NCP in every session (`SYS_SET_CONFIG` `log_level`). Only records the hub's logger writes count and take a turn of the rate limit; an image whose log stops at warnings (tbr-hub `log-warn`) answers and asks the NCP for at most 2 (also with no level set), keeping the level set in the store. Console (Dongle Max): `ncp log [on|off|level <n>]` |
| `network/topology` | `refresh` (default true: a **background job**; false answers at once with the last map the hub kept, null before the first scan: maps up to 96 KiB with PSRAM, 8 KiB without (`Resources::kept_map_bytes`); a larger one goes only to the session that scanned, in its `job_result`, and the previous map stays), `routes` (default true) | `nodes` [{`nwk`, `ieee`, `type` (`coordinator`/`router`/`end_device`/`unknown`), `device`, `name`, `scanned`, `error`}], `links` [{`source`, `target` (NWK), `lqi`, `relationship`, `depth`}] as reported by `source`, `routes` [{`source`, `dst`, `next_hop`, `status`}], `notes`, `time`, `duration_ms`. The coordinator's rows come from `DIAG_GET_NEIGHBORS`/`ROUTES`/`CHILDREN` (ZRHP has no ZDO loopback), the routers' from Mgmt_Lqi_req/Mgmt_Rtg_req over the air, breadth first (48 routers, 4 s per answer, 150 s at most); cancelling stops before the next router. At most 16 links and 16 routes per known device, and 256 more; the rest are counted in `notes` (`N links left out (at most M)`). API 1.9: the passive map (`network/paths`) as it is when the scan ends is merged in: nodes and links get `origin` (`active`: the scan only; `both`: also a hop of a device's current path, with that path's `age_s`; `passive`: a hop only the traffic shows, with the fields of a `network/paths` link, `relationship` and `depth` null; its nodes `scanned: false`) ([`docs/network-map.md`](network-map.md)) |
| `network/paths` | — | API 1.9, answers at once (no job, no airtime): the passive network map, each device's path to the coordinator from the traffic: Route Records (EZSP, ZNP; ZRHP's `EVT_ROUTE_RECORD`, which no zigbee-rs NCP sends yet) and the last hop of each unicast frame (ZNP, ZRHP), [`docs/network-map.md`](network-map.md); fields without a value are left out. `time`, `capacity` (devices it keeps, `Resources::passive_paths`: 256 with PSRAM, 24 without; RAM only, the least recently heard goes, a device not heard for `age_out_s` (24 h) too), `evicted`, `omitted` (devices left out of this reply: it is kept within `Resources::paths_reply_bytes`, 96 KiB with PSRAM, 12 KiB without, below a client's send budget; the devices heard longest ago go first), `nodes` [{`nwk`, `type`, `ieee`, `device`, `name`}], `links` [{`source` (the receiver), `target` (the sender), `origin` (`passive`), `lqi` and `rssi` (hops into the coordinator: averages of its measure), `exact` (false: the device and its last hop, routers between unknown), `count` (frames and Route Records of the devices whose path takes it), `devices`, `age_s`}], `paths` [{`nwk`, `path` (`[device, …relays, 0]`), `exact`, `path_age_s`, `relays` (its last Route Record, the first relay nearest the device), `relays_cut` (when longer than 6), `route_age_s`, `last_hop` (MAC source of its last unicast; absent where the NCP does not say: EZSP), `lqi`, `rssi`, `frames`, `records`, `age_s`}], `notes` |
| `network/health` | `offset`, `limit` (a page of the devices, by IEEE), `refresh` (default false: answers at once; true reads the NCP's counters and the coordinator's tables first, a light job; without the extras answered at once) | API 1.11, [`docs/network-health.md`](network-health.md): `score` (100 down), `grade` (`good`, `fair`, `poor`), `reasons` [{`code`, `penalty`, `value`}], `network` {`devices`, `routers`, `end_devices`, `sleepy`, `unavailable`, `weak_links`, `tables` {`neighbors`, `routers`, `children`, `routes` and their `_max`, `age_s`}}, `counters` {`age_s`, `window_s`, `items` [{`key`, `value`, `delta`}]} (the NCP's counters under backend-neutral keys, sampled hourly), `energy` {`channel`, `light_scan_h`, `scans` [{`age_s`, `light`, `channels`, `max`}]} (`tables`, `counters` and `energy`: the extras, not in the 4 MB S3 image), `devices` [{`device` (its name, address and last seen: the device list's), `tracked`, `frames`, `lqi`/`rssi` with `_min`/`_max` over the ring's hours (24 with PSRAM, 6 without), `via`, `lqi_h` (hourly averages), `route` {`path`, `exact`, `hops`, `parent`, `age_s`}, `route_changes`, `route_changes_per_day`, `rejoins`, `rejoins_total`, `last_rejoin` {`age_s`, `how`, `cause`}, `sent`, `failed`, `weak_link`, `reasons`}], `total`, `offset`, `next` (null: the last page; a page stays within `Resources::health_reply_bytes`, 96 KiB with PSRAM, 12 KiB without), `hours`, `capacity`, `tracked`, `evicted`, `ram_bytes`, `notes`. RAM only, nothing over the air. Event `health` (topic `network`): a device's `weak_link` and `reasons` changed (with `lqi`, `rssi`), or the network's `grade` (or `score` by 5 or more, with `reasons`) |
| `devices/health` | `device` | API 1.11: the device as in `network/health` plus `time`, `totals` {`route_changes`, `sent`, `failed`} (this run), with the extras `hours` [{`frames`, `lqi` [min, avg, max], `rssi` [min, avg, max], `routes`, `rejoins`, `sent`, `failed`} or null], oldest first, and `hour_age_s`; `not_found` for a device the hub does not know |
| `network/health/set` | `light_scan_h` (0 off, the default; 1–24) | API 1.11: the periodic light energy scan's interval, kept in the host store: each channel alone for 46 ms while nothing waits on the radio (no device OTA transfer, no firmware update); `{light_scan_h}`; `unsupported` without the extras (the 4 MB S3 image) |
| `network/jobs` | — | `running` [{`job`, `kind`, `progress`, `pass`, `passes`, `elapsed_ms`, `eta_ms`, `cancelling`}] (every job, request/response ones included), `results` [{`job`, `kind`}]: the kept results |
| `network/job/result` | `job` or `kind` (or neither: the newest) | `{job, kind, partial: false, result}` of a kept result: the last one of each kind, the network map on its own (up to 96 KiB with PSRAM, 8 KiB without), the other kinds 8 KB together (the oldest go first); a result too large to keep leaves the kind's previous one; `not_found` otherwise |
| `network/job/cancel` | `job` | `cancelling`: an energy scan stops after the current pass (its result is then marked `cancelled`), the map before the next router; an active scan runs to its end (one NCP command). `not_found` for a job that is not running |
| `network/backup` | `keys` (default true), `keep` (default false: also kept as `network/backup/replaced`, hub-scoped, so that it survives a backend change, e.g. before the NCP's firmware is replaced; needs `keys`) | the backup file, Open ZigBee Coordinator Backup v1 (`zigpy/open-coordinator-backup`; ZRHP 9.1/9.2): the NCP's export (ZRHP `BKP_EXPORT_*`; EZSP: the network, `exportKey`, `getNetworkKeyInfo`, the child and key tables, `docs/ezsp-backend.md`) plus the hub's devices without keys (and their short addresses where the NCP exported none; where the coordinator is the only parent they can have, no router or device of unknown type in the registry or the export, the registry's sleepy end devices (node descriptor RxOnWhenIdle clear) the NCP did not list as children are written as children, so that the next NCP serves their polls: issue #376; an end device whose receiver stays on, or not known to sleep, is not, since a restored child is rx-off), `metadata.internal.zigbee_rs` (its `provisioned_link_keys`: the devices whose link key is not known to be negotiated, [`docs/install-codes.md`](install-codes.md#how-it-works)), `stack_specific.zigbee_rs` with the durable counter limits (ZRHP); `is_child` marks end device children only: a router that joined through a zigbee-rs NCP (listed there as a child) is written as a plain device, because OCB has no capability and a restored child is an rx-off end device that would get its frames only by polling; EZSP backups are written as bellows (ZHA) and Z2M's ember adapter write them: TCLK `ZigBeeAlliance09`, `stack_specific.ezsp.hashed_tclk`, `metadata.internal.ezspVersion`. With keys it is kept as the last backup in the host store; without keys (or when the NCP's key export is locked) it is marked `metadata.internal.incomplete` and cannot be restored. Keys need a non-empty API token |
| `network/backup/last` | `fuller` (bool, API 1.19) | `backup`: the last complete backup (taken by `network/backup`, `network/reset` or `network/restore`), or null. With `fuller`: an older backup of the same network with the link key of a device the hub has and the last one lacks, as after a restore onto a radio that took only a part of the keys; it is kept until the last one has them (null: none). It holds keys: `unauthorized` without an API token, as `network/backup` with keys |
| `network/backup/replaced` | `ext_pan_id` (optional, big-endian hex) | `backup`: the automatic backup of the network `ext_pan_id` names (`not_found` when none is kept), else of the last network a `network/reset` or `network/restore` replaced, or null; `replaced`: the extended PAN IDs of the kept ones, newest first. One per network, the last 3 networks (the oldest goes first), host store `bkp/replaced/<ext_pan_id>` (hub-scoped: kept whatever the records' gate and through a registry clear; written before the network is left). `unauthorized` without an API token |
| `network/restore` | `backup` (the OCB object; its `devices` may be left out or partial), then any number of requests with `devices` (a batch of `devices[]` entries; since API 1.17 also `groups` and `gp_bindings`, batches of the lists in `metadata.internal.zigbee_rs`), each with `more` (bool) while more follow; the first request also takes `allow_ieee_change` (default true), `force`, `confirm`, `skip_backup`, `confirm_ieee_write_once`, `confirm_fewer_keys` (API 1.19). A request with `more` is answered `staged_devices`; the last one starts the restore. Every request is a small JSON value, so a large backup never has to be in the hub's RAM at once (the web UI sends at most 12 KB per request; the ESP hubs take 16 KB) | `pan_id`, `channel`, `coordinator_ieee`, `devices`, `nwk_fc_start`, `aps_fc_start`, `link_keys_on_ncp`, `link_keys_host_backed`, `devices_without_key` {`count`, `devices` [{`id`, `name`}], at most 100} (API 1.19: the radio did not take their link key; [what that means](migration.md#moving-to-another-radio)), `children`, `notes` [{`index`, `note`: `host_backed`, `child_demoted`, `ignored`, `floor_raised`, `ieee_kept`, `ieee_written_once`, `ieee_rewritten`, `tclk_root_generated`, `update_id_not_restored`, `counters_unknown`}], `previous_network_backed_up` (kept as `network/backup/replaced`; only when the NCP runs the backup's own network, the same extended PAN ID and key, already kept as the last backup, as after a restore that failed late, is it not kept again as a replaced network), `previous_backup` (the replaced network's automatic backup summarised, as `network/reset` answers it, or null). ZRHP `BKP_RESTORE_*` / EZSP (`docs/ezsp-backend.md`) with margins 10 000 / 10 000 (zigpy's `counter_increment`; a `devices[]` entry with `is_child` (or none) is restored as an rx-off end-device child, except a device the registry knows as a router (node descriptor), which gets no child entry: zigbee-rs-hub 0.4.0 and earlier backups list routers that joined through a zigbee-rs NCP as children; APS 2²⁰ when the file has no TCLK counter, Z2M); the restored network is adopted (store, counters as floors) and its devices imported. An NCP that runs (or stores) a network needs `force` (refusal: "set force"); on EZSP, records of another network than the backup's need `confirm` (`registry_read_only`, "set confirm": they are re-tagged as the restored network's); a running network is backed up first unless `skip_backup` and that backup is kept (`network/backup/replaced`) before the network is left, or nothing is changed; an automatic backup without the network key (key export locked) is refused (`backup_incomplete`, "set skip_backup"), so it never takes a kept backup's place. A restore that fails after the leave answers an error frame with `previous_backup` next to `error` (the web UI then fetches the file named there and offers it), and the backup stays kept: neither the failure nor a lost session (the answer goes to the requesting session only) loses its keys and frame counters. A radio that cannot keep every link key of the backup needs `confirm_fewer_keys` ([which radio keeps how many](migration.md#moving-to-another-radio)); a file that lists a device twice is refused. When the link to a zigbee-rs NCP is reset while it writes the network, the restore goes on in the next session: with the answer the NCP kept, or when the NCP shows the whole restore (a network it did not have before, both frame counters and every link key); otherwise the outcome is unknown and the restore stays pending. The backend checks first and a refusal changes nothing: an EmberZNet NCP without a rewritable IEEE token takes the backup's coordinator IEEE only with `confirm_ieee_write_once` (its custom EUI-64 token can be written once, never again) and never over another value already written; `allow_ieee_change: false` keeps the NCP's IEEE (`ieee_kept`). TX power: a backup of the hub (`metadata.source` `zigbee-rs-hub …`) carries the one the operator set (`metadata.internal.zigbee_rs.tx_power`, `network/set_tx_power`); the restore applies it and the hub keeps it (unless it has its own, which wins). The backup's `tx_power` (the radio's power then, which may be a default of the hub's: an EmberZNet network it formed without a setting runs at 0 dBm) is not applied, nor that of a hub backup from before this field (an operator's value and a default cannot be told apart): a ZRHP NCP keeps its own power (the NETWORK record says 0x7F), EmberZNet forms at 8 dBm. Other stacks' backups (bellows, zigpy-znp, the ZRHP adapters of Z2M and ZHA, which write `zigbee_rs` too) bring their `tx_power` API 1.17: a restore or an import writes the progress marker `hub/restoring` after its checks, before it changes the radio, and removes it once the backend verified the restored network, the hub stored its ownership and the radio runs that network (up, its extended PAN ID). While it is set (the restore was interrupted: a cut, a lost link, a radio that did not come back), `network/info` and `hub/system` report `restore_pending` {`kind` (`restore`, `import`), `ext_pan_id`, `attempts`, `since`}: the radio's network may be incomplete (its identity and key without its counters, children or link keys). A retry restores the radio again (`network/import` too, even when the radio seems to run the imported network), its first NWK and APS frame counters at least the margin above the highest the interrupted attempts may have used (absolute minimums every backend enforces; EmberZNet's one APS counter also starts above every device's link key counter in the backup). The erase and the restore are bound to the session the request was checked in (`invalid_state` otherwise); only the backend's own reset of the same radio carries that binding on. The request is admitted on the network token of the status that decided `force` and `confirm`: a radio whose network is another one when the job reads it (it came up, changed, another radio) refuses with `network_changed`, nothing changed. The records become the network's the job made only while the radio is exactly what the backend reports its mutation made (the session, the coordinator, the network up with its identity), and the restore finds the radio it was admitted on, or the blank one its own leave left (else `network_changed`, nothing changed): another network or radio by then is not bound to them, and the request answers `in_doubt` with `previous_backup`. A hub without the marker (from 0.7.x) behaves as before. When the restored network is another one than the records' before, the devices take the short addresses of the backup; those it does not name stay with their names and settings, but without an address (`nwk` null): nothing is sent to them until the hub has their address again (they join, announce themselves or send a frame that names their IEEE; one that does not is dropped), and a backup lists them only if the radio itself names them, for example with a link key. The same after `network/reset`, `form`, `adopt`, `import` and `network/registry/adopt`. A restore of the same network only fills in missing addresses. The radio's own list of devices never fills one in, so after `network/adopt` a device the hub knew from another network has no address until the hub hears it |
| `network/import/preview` | the import document (`zigbee-rs-hub/import` v1: an OCB network part, the devices and groups of a Zigbee2MQTT or ZHA network) in requests of a few kilobytes: `document`, then `network_devices`, `devices`, `groups` batches with `more`; options as `network/import` ([`docs/migration.md`](migration.md#api)) | per request the rows of its devices (`status` `new`/`replace`/`keep`/`skip`, the resolved `definition`, `entities`); the first the `network` summary (`action` `restore`/`same`, `coordinator` `same`/`differs`, `needs`); the last `summary`, `groups`, `not_imported`, `restore_check` (the backend's check, as a job). Changes nothing. An API token is needed |
| `network/import` | as the preview; `force`, `confirm`, `confirm_ieee_write_once`, `confirm_fewer_keys`, `allow_ieee_change`, `skip_backup`, `remove_missing`, `reconfigure` (`auto`, `always`, `never`) | a migration without pairing again ([`docs/migration.md`](migration.md)): the restore check, the running network kept as `network/backup/replaced` before the leave, the restore (NWK margin 2²⁰, APS 2¹⁶, 2²⁰ without a TCLK counter), then the devices (`interview: imported`, verified when they are next heard from, configured again only when the coordinator IEEE changed) and groups; over the network the hub runs already the restore is skipped (its registry must be this network's: `owned` or `untagged`). Result: `network`, `coordinator_changed`, `reconfigure`, `devices` {`new`, `replace`, `keep`, `skip`}, `failed`, `removed`, `groups`, `stored` (`false`: not written, the clients report an error), `pending_verification`, `previous_network_backed_up`, `previous_backup` (as `network/reset`'s). Errors `unauthorized`, `network_required`, `registry_read_only`, `too_large`, `backup_incomplete`, `busy`, `timeout`, the restore's |
| `network/reset` | `confirm` = `"RESET"`, `channel` or `channels` (default 11–26), `pan_id` (refused, before anything is erased, where `network/info` `form_pan_id` is `false`), `ext_pan_id` (big-endian hex), `tx_power`, `skip_backup`, `token` (API 1.17: `network/info` `token`, the network confirmed; required when the reset erases one), `leave` (default false) | `network` {`pan_id`, `ext_pan_id`, `channel`}, `previous_backup`: the automatic backup of the previous network summarised, or null: {`ext_pan_id`, `pan_id`, `channel`, `devices`, `link_keys`, `nwk_frame_counter`, `aps_frame_counter`, `kept`: the request that returns the file, `network/backup/replaced` (with this `ext_pan_id`) or `network/backup/last`}. No key is in the answer, nor in those of `network/restore` and `network/import`: keys leave the hub only through the backup requests, with an API token (the web UI fetches the kept file and offers it). Backup first, kept as `network/backup/replaced` before the leave (a failed or incomplete backup, `backup_incomplete`, changes nothing unless `skip_backup`; a forming failure after the leave answers the error with `previous_backup`, as `network/restore`), `NWK_LEAVE_RESET` (IEEE override and host endpoints kept; a local wipe, nothing on air, unless `leave`: flags bit2, the coordinator broadcasts a NWK Leave first and its routers drop it, for an explicit "leave network" only; the replaced network stays restorable from its kept backup without; zigbee-rs NCPs before 0.1.3 always broadcast it, EmberZNet's `leaveNetwork` always does), then forming with hub-chosen key and the given parameters. A network the radio stores that is not the records' (`ownership` `mismatch` or `unknown`) is left first too, also while it is down. Also forms a network on an empty NCP. Devices stay in the registry and must join again (also `foreign` ones: the new network takes them); devices known only from the replaced network's NCP tables (imported, never stored, e.g. while the records were another backend's) are dropped with it, not interviewed on the new network API 1.15: `network/reset`, `network/form`, `network/adopt`, `network/restore` and `network/import` are refused with `ncp_layout_mismatch` (nothing changed, no backup taken) while `network/info` has `fault`; a formation the NCP refuses leaves the hub's stored network as it was (a stored network the NCP never confirmed is dropped at the next session). `network/reset`, `network/form` and `network/adopt` need a ready session (`invalid_state` while the radio's session negotiates) and are bound to it: the backend sends the leave, the formation on a radio without a network, and the adoption only in that session (a restart or a reconnect since: `invalid_state`, nothing changed; ask again); `network/restore` and `network/import` bind their leave the same way. API 1.17, the network token: `network/info` `token` names the network the client was shown (this start of the hub, the backend, the radio's session, the coordinator's IEEE, the network's state and identity, the ownership, a held network in full, and the network revision, which every network-state indication the backend receives raises: up, down, left, formed, restored). A `network/reset` that erases a network (one that runs, or one the radio stores) confirms it with `token`: without one it answers `token_required`, with another network's (it came up, went down, changed, also and back again; another radio or session; a restart of the hub) `network_changed`, nothing changed and nothing backed up: look again and decide anew. The token is compared when the job starts, again right before the erase (the backup took time), and its network once more by the code that sends the leave: EZSP and ZNP after their preparatory reads, with every indication that came meanwhile applied; ZRHP reads the NCP's network first, and its driver compares the network revision when it takes the leave for the wire (a leave queued without transmit credit when an `EVT_NETWORK_STATE` comes is dropped, nothing sent; a request that timed out unsent never goes out later; the host raises the revision itself for the changes it makes: a formation, a channel change, a restore's commit). A reconnect of the radio's TCP link while the job reads refuses the erase too. EmberZNet: a command an XOFF held past its timeout is not sent later. A stored network that is not up (`formed_down`, `held`, `mismatch`, `unknown`) cannot be backed up: `network/reset` answers `stored_network_not_up`; the same request with `skip_backup` and the same token replaces it. A leave or formation the radio received but did not answer before its link reset answers `in_doubt` (it may have been done; `previous_backup` is kept, nothing is retried): check `network/info` before anything else. ZRHP: a formation in doubt stays stored until the NCP shows it. ZNP: admin jobs held for the check after a reconnect end when it is not verified within 30 s, also when its answer comes later (a new session). `skip_backup` alone still skips the backup of a running network (`backup_incomplete` when its backup has no key). The web UI sends the token of the network it shows when the RESET is confirmed, and asks to type ERASE before it sends `skip_backup` for a stored network that is not up |
| `network/adopt` | `confirm` = `"ADOPT"` | `network` {`pan_id`, `ext_pan_id`, `channel`}, `previous_backup` (null), as `network/reset`'s. EZSP: brings up the network the radio stores and the session held down because the hub's records do not own it (`network/info` `held`: a stick moved from another coordinator, which must not run that network any more), and makes it the hub's: the records are tagged with it and this radio as its coordinator (records of unknown origin or another backend's become the hub's, as `network/reset` would take them), the radio's devices are imported, the next starts bring it up (while the radio stores that network: another one stored later is held). Nothing on the radio is changed. An adopt that fails (no NETWORK_UP: `timeout`; the hub's record of it not saved: `failed`) answers an error and the network stays held: the radio's session restarts with it down, and `network/adopt` may be sent again. `invalid_state` when nothing is held; `invalid_value` without the confirmation. `network/reset` replaces a held network instead (not backed up: it is not up; only with its `waiver`, API 1.17), `network/restore` too |
| `network/registry/adopt` | `confirm` = `true` | `restored` (devices loaded), `registry`. The hub's network records (below) become this hub's, of the network it runs, and are loaded. Nothing is deleted. ZRHP refuses it (`registry_read_only`) while the NCP is not the store's (`ownership` `mismatch`: a swapped or remote radio with another network): the host store holds the network a zigbee-rs NCP runs (keys, frame counters), so only `network/restore` or `network/reset` replaces it |
| `network/registry/clear` | `confirm` = `true` | `deleted` (records), `forgotten` (devices), `registry`. Deletes the network records and drops the devices, groups, bindings and automations from the hub without network traffic (no leave, no removal on the NCP); the NCP's devices are imported again. User definitions and the hub's settings stay. Refused, deleting nothing, as `network/registry/adopt` while a ZRHP NCP is not the store's |
| `network/install_code/add` | API 1.10, [`docs/install-codes.md`](install-codes.md): `code` (the install code as hex with its CRC, or the text of its QR code or label: CSA `Z:<ieee>$I:<code>`, Aqara, Hue, Bosch, `<ieee>,<code>` pairs) or `key` (the derived link key, 32 hex digits); `ieee` or `device` (the device's IEEE address, `00:17:88:…`, `0x…`, `zb:…`; needed when the text has none, must agree when it has); `ttl_s` (60–86400, default 3600) | `device`, `expires_in_s`, `format` (`hex`, `pair`, `csa_qr`, `aqara_qr`, `hue_qr`, `bosch_qr`, `key`), `code_bytes` (6, 8, 12, 16; null for a key). The trust center accepts the device's install-code link key when it joins (joining is opened with `network/permit_join`); the code waits until its device announces itself (its Device_annce: the trust center's admission alone does not use it up, the key transport may fail and the device try again), it is removed or it expires; a new code of the same device replaces it. Errors: `invalid_value` (the CRC does not match, a length that is no install code's, not hex, no or another IEEE address; no network), `invalid_format` (no code or key), `no_space` (8 codes wait already, or the NCP's table is full), `unsupported` (a zigbee-rs NCP without capability bit 27; before API 1.11 every ZRHP NCP), the NCP's refusal. Neither the code nor the key is ever answered or logged. Light lane |
| `network/install_code/remove` | `ieee` or `device` | `device`, `removed` (false: no code waited for it). A device that joined with it keeps its link key. Light lane |
| `network/install_code/list` | — | `codes` [{`device`, `expires_in_s`, `admitted` (the trust center admitted the device, its Device_annce has not come yet: a failed join is tried again with the code)}] (no keys), `max` (8). Light lane |
| `network/manufacturer_code` (added within 1.12) | — | The join workarounds ([`docs/coordinator-boundary.md` §2.8](coordinator-boundary.md#28-coordinator-manufacturer-code-while-lumi-devices-join)): the coordinator's manufacturer code while devices join, by rules mapping an IEEE prefix (OUI, longer prefix or address) to a code: built-in (zigbee-herdsman's `54:EF:44`, `04:CF:8C` → `0x115F`, and `18:C2:3C`), the catalog's (`hub/join-workarounds`), the operator's (at most 16), merged per prefix in that order, the longest prefix deciding; without a rule a known device's definition (`x-join-mfr-code`). While joining is open each join sets the joiner's code or the normal one; after it closed a device still interviewed holds its code. Answer: `enabled`, `fixed`, `supported` (null until asked; never on ZNP), `code` (what the NCP answers `Node_Desc_req` with now, null until set in this NCP session), `desired`, `normal` (ZRHP `0x0000`, EZSP `0x1049`), `active` {`reason` (`join`, `join_unmatched`, `interview`, `fixed`, `disabled`, `default`), `device`, `rule`}, `held_by` [{`device`, `code`, `source`, `interviewed`, `remaining_s`}], `rules` [{`match`, `code`, `enabled`, `source` (`builtin`, `catalog`, `user`, `definition`)}], `switches`, `last_error`; also `hub/system` `app.manufacturer_code`, and `hub/info` `maintenance` `manufacturer_code` where the backend can set it (Settings › Join workarounds) |
| `network/manufacturer_code/set` (added within 1.12) | `enabled` (bool), `fixed` (a code, number or `"0x115F"`, or null), `rules` (the operator's rules, replacing them: [{`match` (IEEE prefix, 3–8 bytes: `54:ef:44`, or an address), `code`, `enabled` (default true)}], one a prefix: the last wins, at most 16), each where given | The state; kept in the host store and applied at once (`fixed`: that code always; `enabled: false`: the normal code, holds dropped). A user rule with a built-in or catalog rule's prefix replaces it (`enabled: false` disables it). `invalid_value`, `no_space` (more than 16 rules) |
| `hub/system` | — | platform facts (`version`, `uptime_s`, `heap` {`free`, `min_free`, `largest_block`; on the classic ESP32 with PSRAM (the Dongle Max) `free` counts IRAM that only 32-bit accesses reach, and API 1.10 `dram` {`free`, `min_free`, `largest_block`} is the byte-accessible part that thread stacks, FreeRTOS objects and C buffers need, the one that runs out first and the one admission checks use (below the table); API 1.11, with PSRAM: `psram_fallback` {`count`, `bytes`}: Rust allocations PSRAM could not take since boot, and the bytes internal RAM took for them instead; added within 1.17, on an image with the IRAM heap (`zrh-gw03`, `zrh-lite`, `zrh-lite-znp`, [iram-heap.md](iram-heap.md)): `iram` {`total`, `free`, `min_free`, `largest_block`, `to_dram` {`count`, `bytes`}: what it had no room for and DRAM took}, not part of the other figures}, `mode`, `wifi` {`ssid`, `state`, `ip`, `rssi`, `channel`; API 1.11 `setup_ap` {`ssid`, `ip`} while the setup access point is open; added within 1.16, on ESP images: `timer_skips`, the Wi-Fi driver's arms of a timer not set up that were skipped since boot instead of ESP-IDF's assert, present once there is one ([crash-reports.md](crash-reports.md#the-wi-fi-drivers-timer-assert))}, `reset_reason` (ESP-IDF `esp_reset_reason_t`: 4 panic, 5–7 watchdogs)), `app` (devices, sessions, registry and APS counters; `registry_unreadable`: stored records the registry could not read or decode and keeps as they are; `registry_unreadable_keys`: the first 16 of them, `[key, why]` each; API 1.11: `inbound` {`queued`, `high_water`, `refused`} (the clients' request bytes waiting for the application, the most there were, the frames refused: 14.1 "Flow control"); API 1.11 `registry_pending`: records whose last write or delete failed, tried again (the reporting defaults after 2 s, then twice as long each time up to 5 min, at once before a reboot; the others by the 30 s sweep); API 1.11, without PSRAM: `knowledge` {`in_ram` (devices whose interview knowledge is in RAM), `cache` (how many it keeps: `Resources::cold_cache`), `loads` (records read back into RAM for a change), `reads` (records read for one use), `failed` (records that could not be read or decoded then), `evictions`}, [no-psram.md](no-psram.md#cold-device-data)), `store` (journal: `journal_sectors`, `journal_live_sectors`, `journal_generation` (sectors compacted), `journal_extended` (the journal uses `hubdata` beyond its first 128 KiB: 0.4.4 and earlier read only those), `used_bytes`, `capacity_bytes` (what the records may take), `fill_pct`, `refused` (records refused since the start), `state`: `ok`, `almost_full` (from 80 %; API 1.11: until the fill is below 75 % again, as the `store` events say), `full` (a record that would take more is refused, `storage full`; also while one as large as the largest refused would be), `unavailable` (the journal could not be opened: the hub runs on a RAM store this boot, lost at the next restart; `error` says why), API 1.11 `error` (its compactions are stuck at a flash error, `error` and `compaction_error` say what could not be read or written: a compaction that stops writes nothing and is tried again as records are written; meanwhile records that would take the room kept for compacting are refused, `storage full`, and frame counters, the network and deletes are still written; back to its fill's state once a compaction succeeds); `error` also when the store takes no more writes for good: a hub before 0.5.0 left it full in the middle of a compaction and the frame counter limit cannot be stored. `error` then says what to do: download a backup, install the hub again with its flash erased, restore the backup; until then the hub works, changes are lost at its restart, and `network/restore` and `network/import` are refused with nothing changed; API 1.11, counted since the start in RAM: `quarantined` (values dropped while their sector was compacted, logged with the key: found damaged for good, their bytes not matching their hash on two reads or their parts not adding up, so that one bad record does not stop the compactions and fill the journal; or still unreadable (after three more reads) when the room left, less a record that must be written, would no longer take the sector's copies, so that the frame counters and the network can still be written (logged as an error); such a value read before reads as an error, after as absent), `compactions_deferred` (compactions stopped by a read or write error, or for want of room: the sector is kept as it is and the compaction tried again as records are written; a sector whose record headers stay unreadable still stops them, and the next open fails on it, as before API 1.11), `compaction_error` (null, or what the compactions are stuck at), `programmed_bytes` (written to flash: records, commit bytes, sector headers), `copied_bytes` (of them, records in force that compactions copied), `erased_sectors`: the store's write amplification), `ncp` (firmware, resumes, restarts, last error, slots; added within 1.12 on EZSP: `network_held`, why the radio's stored network is held down, and `held_network`, as `network/info` `held`), `time`, `time_synced`. API 1.4: `boot_id` (8 hex, random per boot of the hub: a client sees a restart when it changes; the firmware's, kept in the boot's crash record) and, in the S3 images, `crash` {`crashed` (the previous boot crashed: its panic handler ran, API 1.7; a watchdog reset without a panic record, from a debugger or flash tool, is none), `streak` (crashed boots in a row; 0 again after 10 min up; at 3 the next crash boots the safe mode), `panic` (the previous boot's Rust panic message with its thread, this boot only, else null), `exception` (the last ESP-IDF panic record: boots since, firmware, core, kind, reason or abort text, task, PC, backtrace, kept until a power-on, else null)}. API 1.7, also on the Dongle Max (no `streak`): `crash.reset` (how this boot's reset came about: `panic`, `interrupt_watchdog`, `task_watchdog`, `watchdog` (crashes); `external` (EN/reset line, JTAG, USB, or a watchdog reset without a panic record), `brownout`, `software`, `power_on`, `deep_sleep`, `other`), `reset_reason` (the raw value), `records` and `unacked`: how many crash records are kept and not seen yet (`hub/crash`). API 1.8, on a remote radio: `radio` (the link as in `network/info`). API 1.11, on the lite edition without its updater (0.5.0's interim table): `firmware` {`method`: `usb`, `board` (the release manifest's board id), `version`, `layout`: `lite-interim`, `reserved_kib` (the region before the app kept free for the updater, 896); API 1.14 `note`: the one USB install that moves the board to the updater layout, in words}: the web UI's Firmware card shows it. Added within 1.11: `app.catalog_unavailable` (why the catalog store the firmware expected is missing: `catalog/status` `unavailable`); `storage.warning` while the hub's data are in RAM only, lost at every restart (the web UI's banner; its data region not in use, as on another partition table after only the app was installed): in the lite edition's images (`storage` {`partition`: `hubdata`, `size`, `in_use`, `ram_only` (why), `warning`}) and in the S3 images (`storage` {`partition`, `in_use`: false, `ram_only`, `warning`}, present only then); `restore_pending` (API 1.17), as in `network/info` |
| `hub/logs` | `lines` (default 100, at most 500) | `lines`: the hub's recent log lines (a small RAM ring; keys are never logged), stamped `MM-DD HH:MM:SS` local time once SNTP has set the clock in this boot and the hub's time zone is applied, else (API 1.7) `+S.mmm`, seconds since boot (before 1.7: without the `+` before the clock was set, then the kept clock's time, in UTC until the time zone was applied) |
| `hub/crash` | `record` (optional) | API 1.7, [`docs/crash-reports.md`](crash-reports.md): `records`, the kept crash records, newest first (the last 3; kept until cleared): {`acked`, `running` (the image that crashed runs now; null without a platform), `coredump_available` (the dump this crash wrote is still in flash), `id` (grows, never reused), `recorded` (when the hub kept it), `reset` (as `hub/system` `crash.reset`), `kind` (`abort`, `fault`, `interrupt watchdog`, `task watchdog`, `debug`), `reason` (the exception, abort or assert text), `panic` (the Rust panic message with its thread, or null), `firmware` {`version`, `commit` (`-dirty`: built with uncommitted changes), `elf_sha256`, `release` (built by the release workflow: the release's `*-elf.tar.zst` has its ELF)} of the image that crashed, `boot_id`, `uptime_s`, `time` (Unix s, null until SNTP set the clock that boot) of the crashed boot, `core`, `task`, `registers` {`pc`, `a0`, `sp`, `excvaddr`, `exccause`}, `backtrace` (PCs as ESP-IDF's panic output prints them), `backtrace_corrupted`, `alloc_failures` {`count`, `last_size`, `last_caps`, `last_ms`} or null, `coredump` (the dump this crash wrote: `size` of its ELF, the image's `checksum`) or null}; with `record`, only that record, with `log` (the crashed boot's last log lines, kept across the reset; `not_found` for an unknown one); `coredump`: the core dump in flash (S3 images) {`size`, `checksum`, `record` (the kept record whose crash wrote it, or null), `mismatch` (no kept record's: an older crash's, or its record was cleared)} or null; `firmware`: the running image's {`version`, `commit`, `elf_sha256`, `release`}. Clients write the Markdown report from these fields (the web UI's Copy report, Home Assistant's repair issue). Written as text: `no_space` when the hub has not the memory for it |
| `hub/crash/coredump` | `offset` (default 0), `length` (default 4096, at most 8192) | `offset`, `size` (bytes of the ELF core file), `done`, `record`, `mismatch`, `data` (base64): a piece of the core dump's ELF (`espcoredump.py info_corefile -c dump.elf app.elf`); `not_found` without a dump, `unsupported` without a platform |
| `hub/crash/ack` | `record` (default: all) | `acked`: how many records were marked seen (Home Assistant's repair issue is fixed so); `not_found` for an unknown `record` |
| `hub/crash/clear` | `record` (default: all), `coredump` (default false) | `cleared`, `coredump_erased`: the records are removed; the core dump is erased with the record that owns it, with all records, or with `coredump: true` |
| `hub/time` | — | `time_utc` (Unix s, null before the clock is set), `time_synced`, `source` (`sntp`, `rtc`: kept over a restart, `system`: a desktop), `local` (`YYYY-MM-DD HH:MM:SS`), `tz` (POSIX TZ string, default `UTC0`), `tz_name` (the IANA name the client gave with `tz`, or null), `tz_offset_s` (now, with daylight saving), `dst` {`start`, `end` (Unix s, this year), `shift_s`, `active`} or null, `servers`, `last_set` |
| `hub/time/set` | `tz` (POSIX TZ: `EET-2EEST,M3.5.0/3,M10.5.0/4`; `Mm.w.d`, `Jn` and `n` rules; times may be negative or past 24 h: `M3.5.0/-1`, `M3.4.4/26`), `tz_name` (optional, only with `tz`: the IANA zone it was made from, such as `Europe/Kyiv`; 1–64 of `A–Z a–z 0–9 / _ + -`, starting with a letter; display only, never interpreted; a `tz` without it removes the old name), `servers` (1–3 host names) | the `hub/time` record; all kept in the host store (`cfg/tz`, `cfg/tz_name`, `cfg/ntp`, hub-scoped). The web page turns an IANA zone into the POSIX string in the browser (Intl offsets of this and next year, hour by hour; rules that hold for 28 years; else today's offset, fixed, and it says so); the Home Assistant integration sends HA's zone with its TZif footer. The time zone drives the Time cluster server (0x000A) on the hub endpoint and the Tuya time sync (EF00 0x24); clients show times in their own zone |
| `hub/developer/set` | `enabled` (bool) | `developer_mode`: kept in the host store (`cfg/dev`) and in `hub/info` (`developer_mode`), announced as `hub_updated` {`developer_mode`} (topic `network`), in images with the ZCL console (14.7) only; the others answer `unsupported` and have no field. While it is on the web UI shows its developer tools (the ZCL console tab) and the HTTP server serves their modules (`/ui/<build>/zcl.js`, else 403); the developer edition (devtools, `edition` in `hub/info`) has them always. It only controls the UI: the console's API (`zcl/*`, `tuya/send`, topic `frames`) follows the image's feature, not this switch — the API token already grants full control, and Home Assistant services may use it |
| `hub/wifi/set` | `ssid` (1–32 bytes), `password` (empty or 8–63) | `stored`, `reconnecting`: kept in NVS, the station reconnects with them (the connection to the hub drops) |
| `hub/token/rotate` | — | `token`: the new API token (persisted); sessions already authenticated stay, new ones need it |
| `hub/link/start` | — (sent **before** `auth`, on a connection the hub accepted from the LAN; the ESP hubs close any connection through their open setup access point before `auth_required`) | API 1.12, the link button: first `{"type": "link_waiting", "id", "left_s"}` when this request is the one waiting (a page says to hold the button only then), then, once someone at the hub holds its button for 3–10 s (the S3's BOOT button; `link confirm` on the USB console) within `window_s` (60), the result `token`, the API token (the client then sends `auth` with it). One request waits at a time and one hold answers it. **Who may ask** (`hub_core::link::may_link`): the ESP hubs take the request only from a client on a subnet of one of the hub's interfaces, whatever its headers (a routed client could send any `Origin`), and, as WebSockets are not subject to CORS, from a browser there only when its handshake's `Origin` is the hub itself (`http://` + the address the connection came to, `<host>` or `<host>.local`, port 80: the hub's own page; not a page of another site, nor a name rebound to the hub's address); a client without `Origin` (Home Assistant, scripts) on the hub's subnet may ask. The cost: a client routed from another subnet, Home Assistant **or a browser** on another VLAN, gets `forbidden` and reads the token on the console or in the web UI. Errors: `forbidden` (not such a client), `unsupported` (no button: the Linux hub; `auth_required` has no `link` then), `timeout` (nobody held the button in time), `busy` (this connection waits already), `conflict` (another connection asked while one waited, or one was voided: none counts for a window; a request made during the hold, or with a setup page's change waiting at the same hold, is voided too). `auth_required` announces the button: `link` {`press` (how, as the client shows it), `window_s`}. Each request and grant is logged. After `auth` the request is not the link's (an unknown request) |
| `hub/reboot` | — | `rebooting` |
| `hub/identify` (added within 1.12) | `duration_s` (1–30, default 5) | "find my hub": `identifying`, `duration_s`; the hub beeps (the SONOFF ZBBridge-PR2's buzzer: short beeps until the time is up) and answers at once. `unsupported` on a hub with nothing to do it with (every other board); a hub that can has `identify` in `hub/system` (`buzzer`). The hook for a Home Assistant *identify* button (or siren) entity |
| `hub/mode/set` | `mode` (`hub`, `bridge`) | `mode`, `rebooting`: persisted boot mode, then a reboot |
| `hub/radio` | — | API 1.8 (`docs/remote-radio.md`; images with the feature `remote-radio`: the Thread BR and Dongle Max images, not the SLZB-06's, where it and `hub/radio/set` answer `unsupported` and `maintenance` has no `radio`): `running` {`radio` (`local` or `tcp://host:port`), `backend`, on a remote radio also the link as in `network/info`}, `configured` (the setting for the next boot: {`radio`, `backend` (`auto`, `ezsp`, `zrhp`), `baud` (the bridge's UART rate or null), `detected` (for `auto`: what answered when it was set)}; null where the hub has only its own radio), `restart_required`, `backends` (what this image runs on a remote radio: `zrhp`; also `ezsp` in the Dongle Max image; `znp` in builds with the ZNP backend, in no image yet), `default_port` (6638) |
| `hub/radio/set` | `radio` (`local`, `tcp://host[:port]`: a host name, an IPv4 address or an IPv6 address in brackets; port 6638 when omitted; nothing else), `backend` (`auto` (default), `ezsp`, `zrhp`, `znp` where built in), `baud` (optional: the bridge's UART rate, 1200–4 000 000; ZRHP paces its link by it) | maintenance feature `radio` (`unsupported` otherwise). `configured`, `found`, `applies`: stored for the next boot (`hub/reboot`); nothing changes before. `auto` asks the radio now, on a connection of its own (ZRHP, then EZSP, then Z-Stack where built in; nothing is written to the radio) and stores what answered: a remote radio always boots with a definite backend; on the radio running now it takes the running backend without asking (a second client on a bridge mixes both streams). `failed` when nothing answers (the radio, its bridge, another client on it), `unsupported` for a backend this image lacks. The hub's records are not touched: a radio with another network meets the ownership checks of a radio swap (14.2 `registry`) |

`hub/system` `heap` and admission: what starts a thread or holds internal
buffers is admitted by the byte-accessible internal RAM, its free bytes
and largest block (`heap.dram` where `hub/system` lists it, else `heap`):
a maintenance job's thread (`busy`, "low memory … of byte-accessible
internal RAM"), the Zigbee OTA streams (paused), joining without PSRAM
(`low_memory`), the gateway's Wi-Fi start. On the classic ESP32 with
PSRAM (the Dongle Max) `heap.free` also counts IRAM that only 32-bit
accesses reach: a figure for diagnostics only (before API 1.11 that
board admitted jobs and streams by it). A staged import
(`network/import/*`) is admitted by the heap its data come from, PSRAM
included. API 1.11, with PSRAM: `heap.psram_fallback` {`count`, `bytes`}:
the Rust allocations PSRAM could not take since boot, and the bytes
internal RAM took for them instead.

Events (topic `network`, API 1.2): `network_updated` {`reason`:
`channel_changed` (with `channel`, `nwk_update_id`), `tx_power`, `restored`,
`imported`, `formed`, `registry_adopted`, `registry_cleared`, API 1.19
`stack_health` (`stack` changed)} — clients read
`network/info` again; `job_progress`, `job_done`, `job_failed` (below);
`hub_updated` {the `hub/info` fields that changed: `developer_mode`; API
1.4 also `coordinator_ieee`, `ncp_board`, `ncp_product`, `maintenance`
(which now has `ncp_log` when the NCP is a ZRHP one); API 1.8 also
`ncp_fw` and `radio`};
`crash_updated` {`records`, `unacked`} after `hub/crash/ack` or
`hub/crash/clear` (API 1.7; a new record appears at the hub's start, which
clients see as a new `boot_id`);
`topology_updated` {`job`} after a map scan, once the new map is kept
(API 1.4): clients fetch it with `network/job/result` {`job`} (or
`network/topology` with `refresh: false`); the event does not carry it, as
a map of tens of KB to every subscriber, next to the requester's
`job_result`, would overrun a session's send budget (14.6). A map larger
than the hub keeps (96 KiB with PSRAM, about 30 routers and 50 end devices
take 77 KB; 8 KiB without) goes only to the session that scanned: no
`topology_updated` then, and the previous map stays the kept one. The
session that started the scan already has the map in its `job_result`
and should not fetch it again on `topology_updated`: a second copy of a
64–96 KiB map queued behind the first can exceed its send budget and
close its session.

**Network records and their owner.** The device registry, last values,
groups, bindings (`gpb/`: Green Power, 13.8), automations, per-device OTA
state, the last backup and the removed devices (`dev/`, `st/`, `grp/`,
`bnd/`, `gpb/`, `auto/`, `ota/d/`, `bkp/last`, `removed`) belong to one
network; user definitions and the hub's settings do not. The host store
tags them with the coordinator backend and network they belong to
(`hub/owner`: extended PAN ID and a key ID, a hash of the network key;
PAN ID, channel, key sequence and coordinator are informative and follow
the network). An image that finds another backend's records (an EZSP image
ran on this flash), or a network whose extended PAN ID, or known key, is
not the tag's, does not load them and cannot change or delete them
(a backup taken meanwhile is returned but not kept as the last one;
requests that change automations, `automations/create`, `update`,
`delete`, `enable` and `disable`, rules' own `enable`/`disable`
actions, and, with Zigbee OTA, `ota/start` and `ota/devices/policy` fail
with `registry_read_only`):
`network/info.registry.state` is `foreign`. The operator then adopts or
clears them; `network/reset` and `network/restore` take them for the new
network too. Adopting keeps devices the hub met meanwhile (an NCP import,
a join): the stored record replaces each in place (`device_updated`, no
removal; its last values stay). Everything is loaded before clients are
told of it, a few events at a time: what is new or changed, then the
groups with a `group_updated` each; states filled from the kept last values
send `entity_state`. Records written before the tag existed are tagged for the
stored network at the first start. Each kind of network record (devices
with their groups and bindings, last values, automations, OTA device
states) is loaded once, on its own: when the records turn foreign between
these loads at the start, adopting them (or their becoming readable
again) loads the kinds that were hidden, and the last values and OTA
states load only after their devices.

**How device records are stored.** `dev/<device id>` holds the device's
registry record (identity, fingerprint, node descriptor, endpoints, the
attribute knowledge resolution reads, configure results, user settings)
as a compact binary record (`hub_devices::record`, since 0.5.0): about
250 B where its JSON took about 2 KB, so the journal holds several times
more devices and reading one back costs one short flash read. It starts
with `0xB7` and a format byte; fields the record gives otherwise are not
stored. Records in the JSON of earlier releases are read (hub-app feature
`json-migration`, in the gateway, Linux and 8 MB S3 builds; not in the
lite edition nor, after 0.5.0, the 4 MB S3 images: a 0.4.x board's
devices kept with `tools/flow/s3_relayout.py` start 0.5.0's app first) and stored
compact by the first registry sweep, 30 s after the start (each write a
journal record of its own: a power cut leaves every record readable).
A record that cannot be read or decoded (damaged, or of a later format)
is kept as it is, never deleted by the hub itself, and listed in
`hub/system` (`app.registry_unreadable`, `registry_unreadable_keys`).
In the images without PSRAM (feature `cold-data`) the engine reads a
device's interview knowledge (fingerprint, descriptors, Basic and other
attribute values, configure results) back from this record when it
needs it, and keeps only a few devices' in RAM
([no-psram.md](no-psram.md#cold-device-data)). A
device whose stored record is not loaded (such a record, or one beyond
the hub's device limit) is not imported from the NCP's tables, and a
device the hub makes otherwise (a rejoin while joining is closed) does
not replace the record: only the device paired again (a new join, or a
rejoin or announcement while joining is open) does. `devices/remove` of
such a device answers `not_found` saying so; with `force` it deletes the
stored record and the device's last values, and the device is asked to
leave when it is heard. `hubctl store export STORE` gives the records as
portable JSON (device records as their JSON snapshots) and `hubctl store
import STORE FILE` stores such a document again. The last values (`st/<device id>`) are
compact too (`hub_devices::record::last`: times as differences from
`seen`, common entity keys as one byte; ~70 B where their JSON took
~360 B); JSON ones of earlier releases are read and stored compact by the
next save. The last backup (`bkp/last`) and the replaced networks'
(`bkp/replaced/<ext_pan_id>`) keep their devices packed (`ocb::pack`:
~30 B per device with a link key, where the file's text takes ~160 B;
`network/backup/last` returns the same text) and, when that is larger
than 3.5 KB, in parts (`<key>/<generation>/<i>`, the index under the key
written last): no value of the journal is larger than a sector, so the
room it keeps free to compact its largest value (twice that value) no
longer grows with the network. A full store still takes a backup no
larger than the one it replaces (whose parts are deleted once the new
one is written) while both fit outside that room; a backup it cannot
take is still answered (`network/backup`), the last one stays.
`hubctl store export` puts a backup's parts together (a damaged one, as
stored: `{"hex", "error"}`), and import stores only backups in parts.

**Background jobs.** `network/energy_scan`, `network/active_scan` and
`network/topology` (with `refresh`) answer at once with `{job, kind,
passes}` and run on their own thread. Then:

- `job_progress` events (topic `network`) once a second and after every
  pass: `{job, kind, progress (0–1), pass (passes done), passes,
  elapsed_ms, eta_ms, cancelling}`. Within a pass the progress is estimated
  from the radio time (channels × 15.36 ms × (2^`duration_exp` + 1), × 1.5
  for the NCP interleaving the scan with the stack), from the measured time
  of the previous pass, or, for the map, from the routers asked vs queued.
  When the NCP sends the optional `EVT_SCAN_PROGRESS` (proposed ZRHP 0x018B,
  NETWORK event: `u16 req_tid, u8 scan (0 energy, 1 active), u8 channel,
  u8 channels_done, u8 channels_total, u8 networks_found`, after each
  channel) the pass fraction is `channels_done / channels_total`; images
  without it are estimated by time;
- a `job_result` frame `{"type": "job_result", job, kind, partial, result}`
  (or `error` {`code`, `message`} instead of `result`) to the session that
  started the job, subscribed or not: `partial: true` after each energy-scan
  pass, `false` at the end;
- `job_done` {`job`, `kind`, `cancelled`} or `job_failed` {`job`, `kind`,
  `error`} to every `network` subscriber; other clients fetch the result
  with `network/job/result`.

A client that connects while a job runs finds it in `network/jobs` and
follows its `job_progress` events; the job does not depend on the session
that started it. The application thread never waits for the NCP here: it
only reads the job board once a second.

### 14.7 ZCL console (API 1.3)

Selected by the `advanced` firmware feature. The standard 4 MB BR image
omits it; the standard 8 MB image and desktop `hubctl` include it. A 4 MB
advanced image is also buildable. `hub/info.advanced` advertises support;
without it, `zcl/*`, `tuya/send` and subscription to `frames` answer
`unsupported`. Normal device commands, Tuya definitions and interview
remain available. The web UI's tab is a developer tool: shown, and its
module served, with the hub's developer mode on (`hub/developer/set`,
14.6), always in the developer edition (devtools: cargo feature `dev`, the
`tbr-hub-<ver>-8mb-devtools[-opi]` and Dongle-M devtools images). The
switch does not gate these requests: the API token already grants full
control.

**Device Lab** (devtools edition only): select a device, press **Record**,
operate the device and press **Stop**. Scrub up to 256 live frames to
compare scalar ZCL reports, read responses and Tuya datapoints without
transmitting. This is the hub's `frames` stream, not a radio capture.
The recording stays in this tab until replaced, discarded or reloaded.
**Save JSON** includes raw payloads; check them before sharing.

Raw requests to one device endpoint, for writing and debugging
definitions (web UI tab **ZCL**). They take the normal send path (queued
for a sleeping device, APS confirm, retries, `timeout` / `not_delivered`),
and the device's answer is also processed as usual (a read updates entity
states). Like `entities/command`, the result follows when the device
answers; a sleeping device first gets `{status: "queued", ticket}`, then the
final result with the same `id`.

Common parameters: `device`, `endpoint` (default 1), `cluster`,
`manufacturer` (optional code). `data_type` is a ZCL type code (a number
or `"0x21"`; the web UI also takes definition type names such as `u16`);
`type` is the request type.

| Type | Parameters | Result (decoded answer) |
|---|---|---|
| `zcl/read` | `attributes` | `records: [{attribute, status, type, value}]` |
| `zcl/write` | `attribute`, `value`, `data_type` (optional when the resolved definition binds the attribute) | `records: [{status, attribute?}]` |
| `zcl/configure_reporting` | `attribute`, `data_type` (as for write), `min`, `max`, `change` (analog types) | `records: [{status, attribute?}]` |
| `zcl/read_reporting` | `attributes` | `records: [{status, attribute, direction, type, min, max, change \| timeout}]` |
| `zcl/discover` | `what`: `attributes` (default), `commands_received`, `commands_generated`; `start`, `max_results` | `complete`, `records: [{attribute, type}]` or `[command]` |
| `zcl/command` | `command`, `payload` (hex), `global` (foundation frame), `to_client`, `disable_default_response` | the answer frame: a Default Response (`for_command`, `status`) or the cluster response with the same TSN |
| `tuya/send` | `dps: [{dp, type, value}]` (type `raw`, `bool`, `value`, `string`, `enum`, `bitmap`; hex string for raw) | `{status: "ok"}` once the device reported every DP (15 s, 10 min for a sleeping device) |

Every result also has `tsn`, `frame` (`global`/`cluster`), `command`,
`manufacturer` and `payload` (hex) of the answer. `zcl/configure_reporting`
stays a one-off: the hub neither remembers it nor notices it, so the device
keeps it only until the next reconfigure of that attribute
(`devices/reconfigure`, or any change of the hub's own setting for it,
5.2), which restores the hub's setting. Persistent settings are
`entities/update` `report` and the global defaults (5.2), whose readback
(`entities/reporting`) works in every image. Argument errors
(`invalid_value`) answer at once, e.g. a write of an attribute whose type
is not known.

Topic **`frames`** (subscribe to it explicitly; the hub taps frames only
while a session is subscribed): `frame` {`device`, `dir` (`rx`/`tx`),
`endpoint` (the device's), `profile`, `cluster`, `hex`, `lqi` (rx), `time`,
`zcl` {`frame`, `command`, `manufacturer`, `tsn`, `to_client`}, `tuya`
{`seq`, `dps: [{dp, type, value, data}]`} for EF00 data frames}. The
snapshot of the topic is empty; `devices/diagnostics` keeps the last 50
received frames. Retransmissions after a response timeout are not tapped. Of a cluster-specific
Green Power command only the ZCL header is in `hex`, with the length of the
whole payload in `length`, here and in the frame history of a device
(`frames` of its diagnostics): it can carry a GPD's key.

### 14.8 Local automations (API 1.3)

Rules that run on the hub itself, without Home Assistant or the internet:
**triggers → conditions → actions**, schedules included. The evaluator
(`hub-app` `automations`) runs on the application thread, sans-IO like the
engine: it sees the engine's events, the 1 s tick and the requests below,
and never blocks (a `delay` suspends the run until a monotonic deadline;
the thread wakes for it). Rules are evaluated in ID order, deterministically.

**Rule** (the JSON of `automations/create` and of every result; unknown
top-level fields are dropped, `v` is the format version: 2 for a rule that
uses what format 1 lacks (a `reported` trigger, `changed` with a `value`),
else 1, so firmware that reads format 1 only refuses just those rules
(`unsupported`; the stored record stays). A rule without `v` is read as
the newest format; a stored format 1 rule keeps its meaning):

```json
{"v": 1, "id": "stairs", "name": "Stairs light", "enabled": true,
 "mode": "single", "max_per_min": 20,
 "triggers": [{"type": "state", "uid": "zb:00158d0001a2b3c4:1:occupancy", "op": "equals", "value": true}],
 "conditions": [{"type": "time", "after": "18:00", "before": "07:00"}],
 "actions": [{"type": "command", "uid": "zb:0017880100aabbcc:11:light", "command": "turn_on", "params": {"brightness": 120}},
             {"type": "delay", "s": 90},
             {"type": "command", "uid": "zb:0017880100aabbcc:11:light", "command": "turn_off"}]}
```

| Field | Values |
|---|---|
| `id` | `[a-z0-9_-]`, 1–32; `r<N>` when `create` has none |
| `name` | ≤ 64 bytes (default: the ID) |
| `mode` | `single` (a trigger while a run waits in a delay is dropped: trace `already_running`), `restart` (the waiting run is cancelled, a new one starts). A trigger (manual runs too) that comes while a run of the rule waits for the result of a `request` action (a few milliseconds, until the coordinator has done it) starts after that run goes on; beyond 16 such triggers per rule (64 for all rules) it is dropped (trace `deferred_overflow`) |
| `max_per_min` | 1–60 runs per rule per minute (default 20); more are dropped (trace `rate_limited`) |

Triggers (any of them starts a run):

| `type` | Fields | Fires |
|---|---|---|
| `state` | `uid`, `attribute` (optional: an attribute of the state message instead of `state`), `op` (`equals`, `not_equals`, `above`, `below`, `changed`, `reported`), `value` (optional for `changed` and `reported`) | `changed`: on a change between two known values (unknown → value is not a change; a repeated report is not either), to `value` when one is given (a format 1 rule ignores it); `reported`: at every value the device sends on its own, the same value again too, of `value` when one is given: an attribute report, a command (an `event` entity's event type is the attribute `event_type`), a Tuya data frame, a dataResponse too (many TS0601 send their state changes as one), unless it answers the hub: its dataQuery (any DP) or its write of that DP, sent less than 10 s before (a write: as long as a command waits for the DP too; a sleeping device's queued request from when it goes out, not for the frame that wakes it), a GP frame; not a read response (the hub's refresh after a restart, a poll, configure), a value the hub set (a command's completion, an auto-reset), a state published again (availability, a pending command) or restored. An IAS Zone bit (`alarm`, `tamper`, `battery_low`: one zone status) counts a notification or report when it is set in it and either was just set or no other bit changed: a repeated alarm is a new press, a battery-low or tamper change or the alarm clearing is not one; a notification sent again (the same TSN within 2 s) counts once; the comparisons when they start to hold (from not holding or unknown). A reported unknown (an invalid or unmapped value) is the previous value like any other, so a comparison can start to hold again after it; the state of an entity never reported (restored or made again, its value not known yet) is not: the previous value stays the last known one. A rule loaded with the network records compares with the devices' restored last values. Numbers compare by value (`"21.5"` = 21.5), `true` = `"on"`, `false` = `"off"` |
| `event` | `uid`, `event_type` (optional) | an `entity_event` (buttons, remotes, GP commands, 4.7), each one |
| `availability` | `device`, `to` (`available`/`unavailable`, optional) | the device's availability changed |
| `time` | `cron`: `minute hour day month weekday` (numbers, `*`, `a-b`, lists, `/step`; weekday 0–7 or `sun`…`sat`, months `jan`…`dec`; day and weekday both restricted = either) | once per local minute (the hub's fixed UTC offset); nothing is caught up after a clock step |
| `start` | — | once, when the hub's NCP session is first up |

**Momentary states.** Some buttons are states, not `event` entities: an
`action` sensor that reads `emergency` or `single` at every press, an SOS
button's IAS Zone `alarm` that reads on at every press. The value repeats,
so `changed` fires once at most: use `reported` (with the value to react
to). The web UI's trigger editor offers it as “received” and picks it for
sensors and binary sensors (not configuration) whose key is `action`,
`alarm` or `sos` (or `alarm_2`, …).

Conditions (all must hold; evaluated in order up to the first that
fails): `state` (`uid`, `attribute`, `op` without `changed` and `reported`, `value`),
`time` (`after`/`before` `HH:MM`, local; wraps midnight when
`after` > `before`), `weekday` (`days`: `mon`…`sun` or 1–7), `and`, `or`,
`not` (`conditions`: a list; `not` = none holds), nested at most 3 deep.

Actions (in order; a failing action is recorded and the run goes on):

| `type` | Fields | Does |
|---|---|---|
| `command` | `uid`, `command` (HA service name), `params` | `entities/command` (4.5): on/off/toggle, brightness and colour, numbers, selects, covers, … |
| `request` | `request`: an API request object | group commands, scene recalls and other device control through the API: types starting with `entities/command`, `entities/refresh`, `groups/`, `scenes/`, `network/permit_join`, `gp/commissioning/` (never maintenance or `automations/`); `network/permit_join` is refused as from a session (`store_unavailable` unless `confirm_unsaved`, `low_memory`) |
| `delay` | `s` (0–86 400, fractions allowed) | waits (monotonic clock) |
| `notify` | `message`, `data`, `webhook` | an `automation_notify` event; `webhook` is accepted and reported as not sent yet (a placeholder) |
| `enable`, `disable` | `automation` | enables or disables a rule (disabling cancels its waiting runs; the run that disables its own rule finishes) |

**Bounds.** 64 rules, 8 triggers, 16 condition nodes and 16 actions per
rule, 4 KiB of JSON per rule and 16 KiB for all together, 16 runs waiting
at once on the hub (more: trace `busy`), the last 20 traces, 64 pending
command results. RAM (measured on the host, `hub-app`
`tests/automations_heap.rs`): about 1.2 KB per rule (the rule is kept as
its JSON plus its triggers; conditions and actions are parsed when it
fires) and as much per trace with its waiting run. A new or changed rule
is refused with `no_space` (`low memory (N KB free)`) while the hub's data
heap has less than 48 KiB free (an S3 without PSRAM); rules already stored
still run. **Loops:** a
command action marks its entity as caused by the rule (and the rules that
led to it) for 10 s; a state change or event of that entity triggers
further rules with that chain, and a rule already in the chain is not run
(trace `loop`, a warning in the log); a chain of more than 4 rules stops
too (`too_deep`). With `max_per_min` this bounds every cycle, also the
ones through devices that answer late.

**Time.** Delays and rate limits use the monotonic clock. Schedules
(`time` triggers) and `time`/`weekday` conditions use the wall clock and
wait for it: until the hub's clock is synchronised (SNTP; before that the
clock counts from power-on), `time` triggers do not fire, the conditions
do not hold (trace note `time not synchronised`), and `automations/list`
reports `time_synced: false` with a `suspended` reason on every scheduled
rule. Run times (trace `time`, `last_run`, the events' `time`) are API
times like `last_seen`: Unix time once the clock is set, before that on the
time base of `network/info` `time`; the hub keeps them on its monotonic
clock, so a run from before the clock was set reads as Unix time after it.

**Storage.** Each rule is a host store journal record `auto/<id>` (16.1)
holding its compact JSON, written when it changes (create, update,
enable/disable, delete); they are restored at start. Runs in progress (a
pending delay) and traces are not persisted.

| Type | Parameters | Result |
|---|---|---|
| `automations/list` | — | `time_synced`, `local_time` (`YYYY-MM-DD HH:MM` or null), `rules`: [rule + `running`, `runs`, `last_run` (s), `last_result`, `suspended`] |
| `automations/get` | `automation` | the rule with the same runtime fields |
| `automations/validate` | `rule` | `{ok, errors: [message]}`, nothing stored |
| `automations/create` | `rule` | the rule; `invalid_value` (with the path, e.g. `rule.triggers[0]: …`), `no_space` (64 rules, 4 KiB, 16 KiB together, low memory), `unsupported` (a newer `v`) |
| `automations/update` | `automation`, `rule` (the whole rule) | the rule; its waiting runs are cancelled |
| `automations/delete` | `automation` | — |
| `automations/enable`, `automations/disable` | `automation` | the rule |
| `automations/run` | `automation`, `conditions` (bool, default false: skip them) | `{run, trace}`: a test run of the actions now (also of a disabled rule; no rate limit), `run` null when a guard stopped it; answered once the run no longer waits for the result of a `request` action |
| `automations/traces` | `automation` (optional), `limit` | traces, newest first: `run`, `automation`, `time`, `trigger` (`type` and what fired: `uid`, `from`, `to`; `event_type`; `device`, `available`; `local`), `chain`, `conditions` [{`i`, `result`, `value` or `local`, `note`}], `actions` [{`i`, `type`, `result` (`ok`, `pending`, `queued`, `error` with `error`), `note`}], `result` (`running`, `done`, `error`, `cancelled`, `conditions_failed`, `already_running`, `rate_limited`, `loop`, `too_deep`, `busy`, `deferred_overflow`), `count` (repeats of the same outcome counted on one trace) |

Events (topic `automations`): `automation_added`, `automation_updated`
(`automation`: the rule), `automation_removed` (`automation`: the ID),
`automation_run` {`run`, `automation`, `result`, `trigger`, `time`} when a
run ends or is stopped by a guard, `automation_notify` {`automation`,
`run`, `message`, `data`, `time`}. The topic has no snapshot fields:
subscribers call `automations/list`. `hub/info` carries `automations`
{`format`, `max_rules`} on hubs that have them (clients test for it before
subscribing). Command results that arrive later (a device's confirmation,
a timeout) update the action's entry in the trace.

Groups and scenes (14.9): a `command` action on a group's entity (group
device `grp:<id>`, one groupcast), or a `request` action with `scenes/recall`,
`groups/identify` and the other `groups/*` and `scenes/*` requests.

Not yet: sunrise/sunset triggers, `for` durations on state triggers,
templates, webhooks.

### 14.9 Groups, scenes and bindings (API 1.3)

Zigbee groups the hub manages, scenes per group, and device-to-device or
device-to-group bindings. All additive: older clients see group devices and
entities like any other (below) and ignore the new topic; a hub without
this answers the requests `invalid_format`.

**Groups.** IDs 0x0001–0xFFF7 (the lowest free one unless given; never the
GP group 0x0B84). Members are device endpoints with the Groups cluster
(0x0004, server): the hub sends ZCL Add Group (empty name; names are the
hub's), Remove Group, View Group, Get Group Membership. With `hub_member`
(default true) the hub's own endpoint joins too (ZRHP `NWK_GROUP_MEMBERSHIP`,
replayed at the start of every NCP session), so the hub hears what a remote
bound to the group sends. A member is `pending` until the device confirms,
`ok`, `removing`, or `failed` (with `error`: the ZCL status or `timeout`;
`INSUFFICIENT_SPACE` when its group table is full); pending and removing
members are sent again until answered, also after a restart. A request to a
sleepy device waits in its send queue until the device is next heard from
(`queued: true`; press a button on a remote, or wait for its check-in).
Deleting a group asks every member to leave (Remove Group also removes the
group's scenes on the device, ZCL 3.6.2.3.5); the group stays `deleting`
until they did (`force` drops it at once). Members of removed devices are
dropped.

**Group devices and entities.** A group with confirmed On/Off members gets a
device `grp:<4 hex>` (record: `id`, `group`, `name` = the group's,
`manufacturer` `zigbee-rs`, `model` `Zigbee group`, `model_id` `0x<id>`,
`available` = any confirmed member available) in `devices/list`,
`devices/get` and the `devices` topic, with entities in `entities/*` and the
`entities` topic:

- `grp:<id>:0:light` when a member endpoint has a light (else
  `grp:<id>:0:switch` for On/Off switches): the capabilities of the member
  light with the most parts (colour modes, colour temperature range); the
  state is aggregated: on when any member is on, `brightness` the mean over
  the lit members, colour from the first lit member. A command
  (`entities/command`, HA's service names) is encoded as for that member and
  sent as one APS groupcast (`dst_mode` 0x01, no APS ACK, Default Response
  disabled), answered `{"status": "ok"}` at once; the members' states follow
  optimistically, then with their reports.
- `grp:<id>:0:scene_<n>` (platform `scene`, `name` = the scene's) per scene:
  command `activate` (optional `transition`, s) recalls it.

`devices/remove` of a group device deletes the group (HA's "delete device").

**Scenes** (Scenes cluster 0x0005, per group). `scenes/store` makes the
members' current state a scene: Store Scene to every confirmed member with
the Scenes cluster (unicast, so each answer is seen: `results` per
`<device>/<ep>`: `pending`, `ok` or the status); a new ID (1–255) unless
given, the name is kept by the hub. `scenes/recall` is one Recall Scene
groupcast (with the transition time when given); the members without
reporting are read again 1.5 s (plus the transition) later. `scenes/remove`
removes it from every member.

**Bindings** (ZDO, on the source device). `bindings/create` sends a Bind_req
per cluster (source endpoint, cluster, destination: a device endpoint by
IEEE, a group, or the hub), `bindings/delete` an Unbind_req; `bindings/read`
reads the table with Mgmt_Bind_req pages. Every cluster must be on the
source endpoint (client clusters for a remote's commands, server clusters
for reports). Requests stay `pending` (`queued` for a sleeping device) until
the device answers, then the table follows; a failed one keeps its `error`
and is not resent. Bindings to the hub appear with target `{"hub": true}`:
those read from the device, and configure's client-cluster and group binds
(5.3) once the device confirmed them. Typical presets (web UI): remote →
light On/Off 0x0006, Level Control 0x0008, Color Control 0x0300.

| Type | Parameters | Result |
|---|---|---|
| `groups/list` | — | group records (below) |
| `groups/endpoints` | — | `[{device, endpoint, in, out}]`: every Zigbee endpoint's server and client clusters (the pickers) |
| `groups/create` | `name`, `group` (ID, optional; number or `"0x…"`), `hub_member` (default true) | group record |
| `groups/update` | `group`, `name`, `hub_member` (each optional) | group record |
| `groups/delete` | `group`, `force` | — |
| `groups/add_member` | `group`, `device`, `endpoint` | group record (`unsupported` without the Groups cluster) |
| `groups/remove_member` | `group`, `device`, `endpoint`, `force` | group record |
| `groups/membership` | `device`, `endpoint` (optional: every Groups endpoint) | `{endpoints}`; Get Group Membership, answers as `group_membership` events; pending members it lists are confirmed, confirmed ones it lacks are sent again |
| `groups/view` | `group`, `device`, `endpoint` | — ; `group_view` event |
| `groups/identify` | `group`, `time_s` (default 10) | — ; Identify groupcast |
| `scenes/store` | `group`, `scene` (optional), `name` (optional) | group record |
| `scenes/recall` | `group`, `scene`, `transition` (s, optional) | — |
| `scenes/remove` | `group`, `scene` | — |
| `scenes/update` | `group`, `scene`, `name` | group record |
| `scenes/view` | `group`, `scene`, `device`, `endpoint` | — ; `scene_view` event |
| `bindings/list` | `device` (optional) | binding records |
| `bindings/read` | `device` | binding record (`reading: true`; API 1.4: `queued: true` while the read waits for a sleeping device to wake up) |
| `bindings/create` | `device`, `endpoint`, `clusters` (list, or `cluster`), `target`: `{device, endpoint}`, `{group}` or `{hub: true}` | binding record |
| `bindings/delete` | same as create | binding record |

Group record: `{id, name, device, hub_member, hub_error, deleting, entity,
members: [{device, endpoint, state, queued, error}], scenes: [{id, name, uid,
results}]}`. Binding record: `{device, read_at, total, reading, error,
table: [{endpoint, cluster, target}], pending: [{endpoint, cluster, target,
op (bind/unbind), state (pending/queued/failed), error}]}`; a target is
`{device, endpoint}`, `{group}` or `{hub: true, endpoint}`.

Topic `groups` (subscribe; the snapshot carries `groups` and `bindings`):
`group_updated` `{group}`, `group_removed` `{group: id}`,
`bindings_updated` (a binding record; one follows every change of a
device's bindings: a read's table, a request's outcome, a queued request
sent — clients need not poll `bindings/list`), `group_membership` `{device,
endpoint, capacity, groups}`, `group_view` `{device, endpoint, group, name,
status}`, `scene_view` `{device, endpoint, group, scene, status,
transition_s, name, extension_fields: [{cluster, data}]}`, `group_error`
`{device, error}`.

**Persistence and backup.** Groups are stored in the host store as
`grp/<4 hex>` (the record without runtime fields), binding records as
`bnd/<device id>` (the last read table and the unconfirmed requests).
`network/backup` puts the groups into `metadata.internal.zigbee_rs.groups`;
`network/restore` of a file that has them replaces the hub's groups and
replays the hub endpoint's memberships (zigpy and Z2M ignore the field). It
answers once they are stored; if they cannot be, it fails (`failed`) with
the network restored.

**NCP (ZRHP) support** used: `APS_DATA_REQUEST` group addressing (7.3),
`NWK_GROUP_MEMBERSHIP` (7.2, capability bit 17), ZDO responses (Bind_rsp,
Unbind_rsp, Mgmt_Bind_rsp) forwarded unchanged (7.4), group-addressed
indications (`dst_mode` 0x01) for the hub endpoint's groups. Known gaps of
the NCP side: no read-back of its APS group table and no group record in
`BKP_EXPORT_*` (9.2), so the hub replays the memberships at every session
start; `SYS_NEGOTIATE` does not report capacities 9/10 (`group_table`,
`binding_table`; 16 groups × 8 endpoints on the ESP32 NCP), so a full table
is only seen as `NO_SPACE` (`hub_error`).

Known limits: one group entity per group (a group of lights and plain
switches gets a light); group entities carry no `last_seen`; the
coordinator's own binding table (bindings with the hub as source) is not
managed; scene names are not written to the devices.

### 14.10 MQTT bridge (Zigbee2MQTT-compatible; API 1.3)

`crates/hub-mqtt` publishes the hub's devices on an MQTT broker with
Zigbee2MQTT's topics and payloads, so tools written for Zigbee2MQTT
(Node-RED, ioBroker, openHAB, Home Assistant's MQTT discovery) work with
the hub. It is a client of this API (an in-process session the app
authenticates itself, `App::connect_trusted`), so it sees exactly what the
web UI and the HA integration see. **Plain MQTT 3.1.1 over TCP**: the hub
does no TLS (the esp-mqtt SSL and WebSocket transports are compiled out),
so the broker belongs on the LAN; user name and password are optional
(empty: an anonymous CONNECT, which Home Assistant's Mosquitto add-on and
Mosquitto 2.x without `allow_anonymous true` refuse).
Firmware feature `mqtt`, selected by standard 4 MB and 8 MB BR images.
A build without it answers `mqtt/*` with `unsupported`. The bridge runs
only when enabled in its settings. Release 0.2.0 predates the 4 MB MQTT profile.

Requests (authenticated sessions; `hub/info` `maintenance` lists `mqtt`):

| Type | Parameters | Result |
|---|---|---|
| `mqtt/config/get` | — | `enabled`, `host`, `port` (1883), `client_id` (empty: `zigbee-rs-hub-<last 6 hex of the coordinator IEEE>`), `username`, `password_set` (the password is never returned), `base_topic` (`zigbee2mqtt`), `keepalive_s` (60), `discovery` (false), `discovery_prefix` (`homeassistant`), `retain_state` (false), `retain_availability` (true), `qos` (0) |
| `mqtt/config/set` | any of the fields above, and `password` (`""` removes it; another `host` or `username` without a `password` in the same request removes the stored one, which is never sent to another broker or user) | the new settings; validated (`invalid_value`: no wildcards or empty levels in topics, host without a scheme), stored (NVS `hub/mqtt` on the S3; `hubctl serve --mqtt-settings FILE`), applied at once (the bridge restarts) |
| `mqtt/status` | — | `state` (`disabled`, `low_memory`, `waiting_for_hub`, `connecting`, `connected`, `retrying`), `last_error` (e.g. `connection refused: not authorized` for CONNACK 5, `connection refused: bad user name or password` for 4, `the broker closed the connection after CONNECT` without a CONNACK, with `(it may require a user name and password)` for an anonymous client), `retry_in_s`, `connects`, `published`, `received`, `dropped`, `errors`, `devices`, `queued_bytes`, `api_resyncs`, `stack_min_free`, `tls: false` |

Event `mqtt_status` (topic `network`, API 1.4): `{state, last_error,
connects}` when the state or the error changed (looked at once a second,
so a state shorter than that may not show; the first one after the start
too).

Topics (`<base>` = `base_topic`):

| Topic | Direction | Payload |
|---|---|---|
| `<base>/bridge/state` | out, retained, QoS 1 | `{"state":"online"}`; the LWT and a clean stop publish `{"state":"offline"}` |
| `<base>/bridge/info` | out, retained | `version`, `coordinator` {`ieee_address`, `type`, `meta`}, `network` {`channel`, `pan_id`, `extended_pan_id`}, `permit_join`, `permit_join_end` (ms), `permit_join_timeout`, `config` (subset), `log_level`, `restart_required` |
| `<base>/bridge/devices` | out, retained | the coordinator, then every device: `ieee_address`, `type` (`Router` for mains, `EndDevice`, `GreenPower`), `network_address`, `friendly_name`, `supported` (a catalog/user definition resolved), `definition` {`model`, `vendor`, `description`, `exposes`, `source` (`native` / `generated` for the generic tier)}, `power_source`, `model_id`, `manufacturer`, `software_build_id`, `interview_completed`, `disabled`; republished 1 s after a change. Larger than the limit (16 KB without PSRAM, 256 KB with): published without `exposes`, then at most the limit or 1 KiB a device, whichever is more; larger still, not published (the retained list stays; `mqtt/status` `dropped`) |
| `<base>/bridge/groups` | out, retained | `[]` (groups: later) |
| `<base>/bridge/event` | out | `device_joined`, `device_interview` (`started`, `successful` with `definition`), `device_leave` (also on removal) |
| `<base>/bridge/logging` | out | `{"level":"error","message":…}` for failed `/set`/`/get` (unknown device or property, a refused command) |
| `<base>/bridge/request/permit_join` | in | `{"time": 0–254, "device": name?}` (2.x), `{"value": bool, "time"?}` (1.x), `true`/`false`; `"confirm_unsaved": true` opens joining although the hub's store could not be opened (`network/permit_join`) |
| `<base>/bridge/request/device/rename` | in | `{"from": name or 0xIEEE, "to": name}` or `{"last": true, "to": name}`: `devices/update`; refused when the name is taken or not a valid friendly name |
| `<base>/bridge/request/device/remove` | in | `{"id": name or 0xIEEE, "force": bool}` (or the name alone): `devices/remove`, `block` is ignored; since API 1.6 the response is `ok` once the device confirmed its leave and the error (with the hub's reason, also in `bridge/logging`) when it did not answer or refused, as Zigbee2MQTT's; a sleeping device's removal is accepted at once with `"removal": "removing"` in `data` (and a `bridge/logging` info), the device leaves the bridge (`device_leave`) when it confirms; `force: true` removes at once |
| `<base>/bridge/request/install_code/add` | in | API 1.10: `{"value": "<install code or QR text>"}` or the text alone: `network/install_code/add` with it as `code` (14.6); the response's `data` is `{"device": "zb:…"}` (Zigbee2MQTT echoes `value`: the hub never answers a code) |
| `<base>/bridge/request/health_check` | in | `{"healthy": true}` |
| `<base>/bridge/response/<request>` | out | `{"data": …, "status": "ok"}` or `{"data": {}, "status": "error", "error": …}`, with the request's `transaction` |
| `<base>/<name>` | out | the device state: every entity's properties plus `linkquality`; unknown values left out; after every report (whole state, Zigbee2MQTT's `cache_state`) |
| `<base>/<name>/availability` | out, QoS 1, retained by default | `{"state":"online"}` / `offline` from the hub's availability (4.6) |
| `<base>/<name>/action` | out | the `action` value of an event (also in the state message that carries it, not kept afterwards) |
| `<base>/<name>[/<endpoint>]/set[/<property>]` | in | `{"state":"ON","brightness":128,…}`, or a plain value on `/set/<property>` (`ON`, `128`), or `ON`/`OFF`/`TOGGLE` on `/set` |
| `<base>/<name>[/<endpoint>]/get[/<property>]` | in | `{"state":""}`: `entities/refresh` of the entities behind the properties |
| `<prefix>/<component>/<0xIEEE>/<object_id>/config` | out, retained, opt-in | Home Assistant discovery (below) |
| `<prefix>/status` | in | `online` (Home Assistant restarted): configs and states again |

Names and properties:

- **Friendly name** = the hub device name (user name, else the model;
  the IEEE address while the interview has not read it), with `+`, `#`,
  empty levels, a second `/` and endpoint-like endings (`…/1`, `…/set`)
  replaced. A name already in use gets `_<last 4 hex of the IEEE>`; a
  device keeps its name while it stays unique. `0x<ieee>` addresses work
  in every topic too. A rename (any client: MQTT, web UI, HA) clears the
  old name's retained topics and publishes on the new one, as Zigbee2MQTT
  does.
- **Properties** are entity keys, which for catalog definitions are
  Zigbee2MQTT's expose names (the catalog is generated from
  zigbee-herdsman-converters). The generic tier maps to Zigbee2MQTT's
  names and units: `switch` → `state` (`ON`/`OFF`), `battery_voltage` (V)
  → `voltage` (mV), lights → `state`, `brightness` (0–254), `color_temp`
  (mired), `color` {`x`,`y`} / {`hue`,`saturation`} (and `h`/`s`),
  `color_mode`; covers → `state` (`OPEN`/`CLOSE`/`STOP`), `position`,
  `tilt`; climate → `local_temperature`, `occupied_heating_setpoint`
  (`current_heating_setpoint` for Tuya EF00 devices), `system_mode`,
  `running_state`, `preset`, `fan_mode`; locks → `state` (`LOCK`/`UNLOCK`)
  and `lock_state`; fans → `fan_state`, `fan_mode`; binary sensors →
  `true`/`false`; events → `action` (`<event>_<endpoint>` when a device
  has several event entities). A property two entities would share (the
  same key on two endpoints) gets the endpoint name as a suffix
  (`state_l1`; the endpoint number without a name), and the expose its
  `endpoint`. `linkquality` and `last_seen` device fields are not entity
  properties (`linkquality` comes from the device record; `last_seen` is
  off, Zigbee2MQTT's default).
- **Exposes** use Zigbee2MQTT's schema (`numeric`/`binary`/`enum`/`text`/
  `composite`, `light`/`switch`/`cover`/`climate`/`lock`/`fan`, `access`
  bits 1 state, 2 set, 4 get — get only for mains devices, `category`
  from the entity category, limits and options from the capabilities).
- `/set` with several light properties is one entity command (`turn_on`
  with `brightness`, `color_temp_kelvin`, `xy_color`/`hs_color`,
  `transition`); `brightness: 0` and `state: OFF` turn off; `hex` and
  `r`/`g`/`b` colours are converted to xy; `brightness_step` and
  `color_temp_step` use the last state.

Home Assistant discovery (off by default): the hub's own HA integration
(section 15) creates the same devices, so **use either the integration or
MQTT discovery, not both**. Configs follow Zigbee2MQTT: `unique_id`
`<0xieee>_<object_id>_<base_topic>`, device `identifiers`
`zigbee2mqtt_<0xieee>`, `via_device` the bridge (`zigbee2mqtt_bridge_<0x
coordinator>`, with a connection-state binary sensor and a permit-join
switch), availability = `bridge/state` and the device's topic (mode
`all`), `origin` zigbee-rs-hub; lights use the JSON schema (endpoint lights
their own `<name>/<endpoint>` state and `…/set` topics), events an `event`
entity on `<name>/action`. Removed devices and entities clear their
configs; configs of devices removed while the bridge was not running stay
until removed by hand.

Robustness and memory: the client reconnects with backoff (1 s doubling to
60 s) and only after the first API snapshot; every (re)connect publishes
`online`, the bridge topics, availability, states and the configs again.
Outgoing messages are rendered lazily (dirty device states, one discovery
device at a time) into a queue bounded in bytes (12 KB without PSRAM,
64 KB with); a full queue drops non-essential messages (counted in
`dropped`). Inputs share one bounded channel: if the bridge falls behind
the API, its session is dropped and a new one's snapshot replaces the
model (`api_resyncs`). The bridge model keeps only the fields it maps;
the snapshot comes in pieces, as a WebSocket client's, and is applied
record by record, without one text, one JSON tree or a second model (3.4 KB per
device measured on a 64-bit host, `tests/heap.rs`). On boards without
PSRAM the bridge starts only with at least 64 KB of free internal heap
(`low_memory` until then, checked every 30 s). Firmware cost: see
[mqtt.md](mqtt.md).

Tests: `crates/hub-mqtt` host tests run the engine with simulated devices
(sensor, colour-temperature light, two-gang relay, Tuya TRV, remote)
through the real API server into the bridge and compare the Zigbee2MQTT
documents with golden files (`tests/golden/`); `tests/service.rs` runs the
app on the simulated NCP, the bridge thread, the TCP client and the test
broker (settings over the API, LWT, reconnect, credentials, disable);
`tools/hubctl/tests/mqtt_e2e.rs` runs `hubctl --sim --sim-z2m-devices serve
--mqtt …` as a process against the test broker or `MQTT_E2E_BROKER`
(`host:port`; run against rumqttd 0.20 as well) like a Zigbee2MQTT tool;
`tests/golden/z2m_reference.json` holds documents as Zigbee2MQTT 2.x
publishes them, which the bridge's must contain.

Not yet: groups (`bridge/groups` is empty; coordinated with the groups
work), OTA topics, `bridge/request/device/options`, `/set` responses
(Zigbee2MQTT 2.x `…/response`), `last_seen`, `elapsed`, legacy attribute
output.

### 14.11 OTA Upgrade

The hub's Zigbee OTA Upgrade server (cluster 0x0019) for the devices; the
behaviour, streaming, the image store and the clients are in
[ota.md](ota.md). A hub with it has `ota` in `hub/info` {`store` (bool:
an image store, the 8 MB layout), `stream` (true), `stream_chunk`,
`max_streams` (streamed images at once: 4 with PSRAM, 1 in the reduced
limits without it), and
with a store `chunk_max`, `capacity`} and accepts the topic `ota`; these
are additions for the next minor API version. Versions are the 32-bit OTA
file versions as numbers. Image IDs: stored images 1–65535, streams
(sessions) from 65536. Without a store, the store's requests answer
`unsupported`. Every image has the server (tbr-hub feature `ota`): the
8 MB S3 images and the gateways with the store (`ota-store`), the 4 MB S3
images (after 0.5.0; up to 0.5.0 they had no server) and the lite edition
for streamed images only (its 16 MB image for the AVATTO GW90-TI has the
store, 6 272 KiB of its `hubdata`). A build without it has no `ota` in `hub/info`,
answers every `ota/*` request with `unsupported`, its web page has no
Updates tab, the hub endpoint does not list 0x0019 (a stored endpoint
that differs is registered again at start), and OTA cluster commands
from devices take the engine's generic path (a Query Next Image gets the
Default Response it asks for, no Query Next Image Response).

| Type | Parameters | Result |
|---|---|---|
| `ota/status` | — | `store`, `area` ({`capacity`, `used`, `free`, `largest_free`, `foreign`, `app_slot`} with a store, else {`capacity`: 0, `store`, `error`?}), `settings`, `block_max` (the block cap in force: setting, NCP `max_asdu` − 17), `asdu_max`, `stream_chunk`, `stream_paused` (the heap guard holds the asks), `streams` [{`session`, `name`, `file_version`, `size`, `received`, `asks`, `waits` (WAIT_FOR_DATA answers), `memory` (bytes held), `client` (bool: a client serves it)}], `tx` {`submitted`, `queued` (for a sleepy device), `in_flight`, `delivered`, `sent` (no delivery report), `not_delivered`, `refused`, `unknown`}: the outcomes of the server's frames since the start; with a store `chunk_max`, `upload` {`upload`, `name`, `size`, `written` (last checkpoint)} or null |
| `ota/settings/set` | any of `policy` (`manual`, `auto`, `off`; default for devices without their own), `window` {`start`, `end`} (`HH:MM` local, may wrap midnight; null = always; `auto` only), `max_concurrent` (1–8, 2), `block_max` (16–223, 48), `min_block_period_ms` (0–60 000, 0), `blocks_per_s` (0 = unlimited, 20), `upgrade_delay_s` (0 = at once), `stall_s` (30–86 400, 300), `index_url` (the OTA image index clients fetch; empty = Koenkk/zigbee-OTA) | the settings (all or nothing; persisted) |
| `ota/images/list` | — | stored images [{`image`, `state` (`ready`, `uploading`), `name`, `size`, `written`, `footprint`, `manufacturer_code`, `image_type`, `file_version`, `stack_version`, `label` (header string), `hw_min`, `hw_max`, `destination`, `min_file_version`, `max_file_version`, `sha256`, `added`, `warnings`, `devices` (devices this is the update for)}] and streams (`state` `streamed`, without the store-only fields) |
| `ota/stream/offer` | `size`, `header` (base64 of the file's first bytes, at least its header, at most 512), `name`, `min_file_version`, `max_file_version` (optional) | `session`, `manufacturer_code`, `image_type`, `file_version`, `chunk` (1 024), `devices`. The same image offered again (any session) keeps its session. From then on the hub sends this session the message `ota/block_needed` with `session`, `offset`, `len` |
| `ota/block_data` | `session`, `offset` (a multiple of 1 024), `data` (base64, 1 024 B, the last chunk shorter) | — (chunk 0 not matching the offered header closes the stream). Taken from the request text: send `data` without JSON escapes (`\/`), or it goes the slower `Value` way |
| `ota/stream/close` | `session` | — (only the session serving it) |
| `ota/images/delete` | `image`, `force` (while a device downloads it) | — (store) |
| `ota/upload/begin` | `size`, `name`, `sha256` (hex, optional), `min_file_version`, `max_file_version` (optional applicability), `replace` (an image of the same identity is replaced at the commit; without it the chunk with the header fails with `exists`) | `upload`, `offset` (0, or where an interrupted upload of the same size and name continues), `chunk_max` (4 096). Another unfinished upload is dropped. `no_space` (with the largest free run), `busy` while a hub update has the slot (store) |
| `ota/upload/chunk` | `upload`, `offset` (must be the bytes stored so far), `data` (base64, ≤ `chunk_max`) | `written`. The first chunk is checked as an OTA header: not one, a size mismatch or an image stored already (`exists`) drop the upload (store) |
| `ota/upload/commit` | `upload` | the image record (as in the list); `verification_failed` (SHA-256), `invalid_value` (format) drop the upload (store) |
| `ota/upload/abort` | `upload` | — (store) |
| `ota/store/format` | `confirm` = `"FORMAT"` | `area`: every image deleted; also takes over a region holding other data (store) |
| `ota/devices/list` | — | per device with an OTA client (0x0019 client cluster) or that queried: {`device`, `ep`, `ota_ep`, `manufacturer_code`, `image_type`, `current_version`, `hw_version` (from its last query or a CurrentFileVersion read), `policy` (own or null), `effective_policy`, `available` {`image`, `file_version`, `size`, `label`, `name`, `streamed`} (the newest stored or streamed image it qualifies for, any policy) or null, `job` {`state` (`waiting`, `queued`, `downloading`, `installing`, `done`, `failed`, `aborted`), `file_version`, `image` (null when that image is gone), `offset`, `size`, `progress` (%), `manual`, `error`, `started`, `stalled`} or null, `last_query`, `name`, `model`, `manufacturer`, `sw_version`, `sleepy`, `available_device`, `tx_failed` (the server's frames to it not delivered or refused since the start)}; `no_space` if the text does not fit the free heap |
| `ota/devices/check` | `device` | `sleepy`: Image Notify (type 0) and a CurrentFileVersion read; the device's query updates its record |
| `ota/devices/policy` | `device`, `policy` (`manual`, `auto`, `off`, null) | — |
| `ota/start` | `device`, `image` (optional: a stored image or a stream session; else the newest it qualifies for; unknown identity: the one its next query qualifies for), `force` (same or older version; restart a running job) | `sleepy`: the job is `waiting`, Image Notify sent (queued for a sleepy device); `invalid_value` under the `off` policy |
| `ota/abort` | `device` | — (its next block request gets ABORT) |

Events (topic `ota`): `ota_device` {`device`: the record above} on every
change (progress at most per percent or 5 s); `ota_images` {`area`,
`devices`, `images` (counts)} when stored or streamed images change —
clients list them again. The snapshot's `ota` is the same summary;
clients read `ota/devices/list` and `ota/images/list` after subscribing
(records are written as text, never as one JSON tree, on a hub without
PSRAM).

### 14.12 Firmware of the hub and of its NCP

Two maintenance features, each with the same requests on every hub that
has it (`hub/info` `maintenance`); a hub without one answers its requests
`unsupported` with the reason. One update at a time: the hub's own and
its NCP's share a lock (`busy`: "an NCP firmware update is running").

| Hub | `firmware` (the hub itself) | `ncp_update` (its NCP) |
|---|---|---|
| Thread BR board (`tbr-hub`) | through its updater, the safeboot layout's `factory` image ([safeboot.md](safeboot.md)) | the H2 through its ROM serial loader |
| SONOFF Dongle Max (`zrh-donglem`; the SLZB-06's `zrh-slzb06` alike, images of its own family) | the other app slot of SONOFF's table, no rollback ([dongle-max.md](dongle-max.md#self-update)) | the MG24 through its Gecko bootloader ([dongle-max.md](dongle-max.md#api-ncp-maintenance-feature-ncp_update)) |

**Release statements and `authenticity`** (API 1.12, additive;
[release-signing.md](release-signing.md)): `firmware/begin` and
`ncp/update/begin` take an optional `release` {`statement`, `signature`}:
the file's signed statement from the release's `image-signatures.json`
(the web flasher's `releases.json` has it per file as `statement`,
`statement_signature`). The hub checks it against the release keys
compiled into its image before anything is written (`verification_failed`:
a bad or untrusted signature, another repository, board, role or size) and
the upload's SHA-256 against it at the end. Answers and stored images say
`authenticity`: `verified` (with `release`, `key_id`), `unchecked` (this
image has no release key) or `unauthenticated` (no statement: a local
upload, still accepted: the offline and recovery path). An H2 set is as
authentic as its weakest part.

**The hub's own firmware** (`firmware/*`, `hub_app::selfupdate`, shared by
the gateway hubs):

| Type | Parameters | Result |
|---|---|---|
| `firmware/status` | — | `running` (slot), `version` (`zrh-donglem-0.4.5`), `target` (the slot an update writes), `target_size`, `target_holds`, `replaces_stock` (Dongle Max), `state` (`idle`, `uploading`, `ready`), `written`, `size`, `ready_version`, `chunk` (4096), `trial` (`off`: no rollback in this firmware; `pending`: the running image waits for its confirmation; `confirmed`; `no_rollback`: selected by an update but the bootloader has no rollback; `failed`: otadata says its trial failed before), `board` (the release manifest's board id of this image, e.g. `sonoff-dongle-max`), `busy` (an NCP update running); also in `hub/system` `firmware` |
| `firmware/begin` | `size`, `sha256` (hex, optional), `replace_stock` (Dongle Max), `release` (optional, above) | `target`, `chunk`, `authenticity` (expected). `busy` while the running image is on trial, while an image written waits for its reboot, or while the NCP is flashed |
| `firmware/chunk` | `offset` (sequential), `data` (base64, ≤ 4096 B) | `written`. The first chunk (at least 176 B) is checked before anything is written: an ESP application image for this chip (header chip id) and this firmware family (`zrh-donglem…`, `zrh-slzb06…`): a Thread BR image or another family is refused (`unsupported`, the upload aborted, the slot untouched) |
| `firmware/end` | — | `version`, `target`, `authenticity`: the image is selected for the next boot (`hub/reboot` starts it); `firmware/status` `ready_authenticity`, `ready_release`, `trust` {`release_keys`}. Checked first: the size, the upload's SHA-256, then the whole image in flash (`esp_ota_end`: header, chip, segments, appended SHA-256) |
| `firmware/abort` | — | — |

**The Thread BR board** (the safeboot layout, [safeboot.md](safeboot.md))
has one app slot: its updater (`zrh-safeboot`, in `factory`) writes it.
Its `firmware/*`:

| Type | Parameters | Result |
|---|---|---|
| `firmware/status` | — | `method` (`safeboot`), `running` (`app`), `version` (`tbr-hub-0.5.0`), `trial` (as above), `board` (`thread-br-s3-hub-4mb-opi` …), `safeboot` (the updater's version), `trust` {`release_keys` (this image's), `updater_keys` (the updater's, from its trust marker), `updater`: `keyed`, `keyless` (installs releases unchecked: reflash it over USB) or `other_keys` (none of this image's keys: a rotation it predates), `reflash`; API 1.14: `updater` `unknown` while the updater is being installed or broken, and `note`, what the state asks for in words, shown by the web UI, none with `keyed`}, `last_good` (the last release that confirmed itself, which the updater reinstalls after one that never does) and `last_good_board` (its board id: its update channel, e.g. `sonoff-zbbridge-pr2-matter`), `last_update` (the outcome of the last request, as the hub found it at its next boot), `upload_url` (`/upload`), `status_url` (`/status`), `offline_s` (90: how long a client should expect the hub away), `updater` (API 1.14: `state` `ok`, `installing` or `broken`, `message`, `install` {`pass`, `done`, `total`, `version`, `release`, `keys`}, `chunk`, `passes`, `factory_size`); also in `hub/system` `firmware` |
| `firmware/safeboot` | `for`: `upload` (default), `online` (with `tag`, a `hub-v…` release; none: the newest) or `idle` | `rebooting`, `safeboot` (what the updater will do), `offline_s`, `upload_url`, `status_url`. The request goes into NVS (`sb/req`), the updater is selected and the hub restarts a second later. `busy` while an NCP update runs; `unsupported` without the updater (the 0.4.x tables); `updater_broken` while the updater is broken or being installed |
| `firmware/updater/begin`, `chunk`, `end`, `abort` (API 1.14) | `begin`: `size`, `sha256`, `release` {`statement`, `signature`} of the board's updater file (role `safeboot`); `chunk`: `offset`, `data` | The updater's own install by the confirmed hub, the file sent twice (checked, then written and read back): [safeboot.md](safeboot.md#updating-the-updater) |
| `firmware/begin`, `chunk`, `end`, `abort` | — | `unsupported`, naming `firmware/safeboot` |

The updater answers on the hub's address (port 80): `GET /status`
(`mode: safeboot`, its plan, progress and network), `POST /upload` (the
image as the body, `Authorization: Bearer <API token>`, optional
`X-Image-Sha256`), `POST /install[?tag=]` and `POST /boot`. The image it
writes boots on trial (`trial: pending`) and confirms itself once it has
run a minute with its API reachable (Wi-Fi up with an address, or an API
session open, and the app's thread answering a request, `hub/time` within
5 s; in bridge mode a minute of uptime); a reset before that
brings the updater back, and an image not healthy within 10 minutes
restarts unconfirmed (`trial: failed` for an image otadata says failed
its trial before: never confirmed). Six resets in a row within 10 s of boot, or a
crash loop, start it too; with a valid hub and no client it boots the hub
again after 10 minutes.

**The NCP's firmware** (`ncp/update/*`): an image is uploaded and checked
(`begin`, `chunk`, `end`), then flashed on a thread (`start`) with the
network backed up first; `status` reports the job and the stored state.
The Dongle Max and the Thread BR board answer the same requests with the
same fields (`job` {`running`, `phase`, `attempt`, `sent`, `total`,
`message`}, `update` {`phase`, `message`, `found`, `verified`,
`backup_epid`, `restore`, `restore_message`, …}, `restoring`,
`restore_offered`, `image` {`kind` `zrhp`/`other`, `fw`, `app_version`,
`size`, `sha256`, …}, `store` {`available`, `size`}, `chunk`), so a client
drives both alike; `chip` names the NCP (`EFR32MG24`, `ESP32-H2`).
Differences of the Thread BR board's H2:

| | Dongle Max (MG24) | Thread BR board (H2) |
|---|---|---|
| File | the release's GBL (`gecko_images`, e.g. `efr32mg24-ncp-sonoff-dongle-m.gbl`) | the release board `thread-br-h2-ncp`'s `files.app` (`zrhp-ncp-h2-br-<ver>-app.bin`, an ESP app image; on the ZBBridge-PR2 the board `sonoff-zbbridge-pr2-h2-ncp`, its 2 MB H2's build; a Thread BR board whose H2 has 2 MB: `thread-br-h2-ncp-2mb`, from zigbee-rs NCP 0.1.11: `ncp/update/status` `release_board` names the one for the flash the NCP reports); optionally `bootloader`, `partition_table`, `otadata` as further parts |
| `ncp/update/begin` | `size`, `sha256`; optional `online` (added within 1.12: a pinned image's `id` from `ncp/update/status` `online`, SONOFF's stock EmberZNet; the size must be its and the upload's SHA-256 the pinned one) | also `part` (`app` default, `bootloader`, `partition_table`, `otadata`; the app first: it starts a new set; a refused part, or `ncp/update/abort`, drops the whole set, so the flash never writes part of one) and optionally `offset` (must be the layout's: 0x0, 0x8000, 0x9000, 0x10000) |
| Kept until the flash | the claimed `files` region (survives a reboot) | RAM (PSRAM): a reboot drops it |
| Checks while it arrives | GBL tags (no bootloader or SE upgrade, the application base, the end tag's CRC) | an ESP32-H2 image (header chip id 16); a zigbee-rs NCP (`esp32-ncp`, `zigbee-rs-ncp`) must be the Thread BR board's build (`esp-thread-br-zigbee-gw`: the H2 DevKit's build talks over USB) else it is refused; any other app is `kind: other` (needs `foreign`); at most the H2's `ota_0` (1 920 KiB with 4 MB flash, 896 KiB with 2 MB); an image whose header names more flash than the H2 reports, or a partition table that ends beyond it, is refused (a 4 MB build on a 2 MB H2 would keep its Zigbee stack off); a partition table must keep `otadata` at 0x9000 and `ota_0` at 0x10000 |
| Flash | a zigbee-rs NCP is told first (`SYS_RESET`, 1 s at most: it writes the counters it holds back, those of Green Power switches), then XMODEM through the Gecko bootloader, 3 attempts | the H2 is told first (as the MG24), then the ROM loader (BOOT low across an EN pulse; `SYNC`, chip check by `GET_SECURITY_INFO`, `SPI_ATTACH`, 460 800 Bd), bootloader and partition table only when uploaded and different from the H2's flash (MD5), then the app at 0x10000 and `otadata` (blank unless uploaded: the H2 boots `ota_0`), each verified by MD5, 3 attempts; the H2's `zbnv` (network, keys, identity) is never written |
| After it | the firmware asked (ZRHP or EZSP), the hub restarts, the kept network restored onto the new NCP | the new firmware's ZRHP session awaited (its version must be the image's: `verified`), the hub restarts; the network stays in `zbnv`, so the restore normally finds it running (`restore: done`, "the NCP runs the kept network already") |
| A failed flash | the MG24 waits in its bootloader | nothing written: the H2 reset into its old application; else the H2 waits in its ROM loader with the hub's link parked: `ncp/update/start` again (the files are still in RAM) or `ncp/update/reset` |
| NCP health watchdog (14.6) | held while the updater has the UART and during the restore | held from `ncp/update/start` until the hub restarts on the new firmware, while the link stays parked (the H2 in its ROM loader) and during the kept network's restore |
| `ncp/backend/set` | `auto`, `ezsp`, `zrhp` | `unsupported` (ZRHP only) |

**An H2 that does not answer** (the Thread BR board, the ZBBridge-PR2; API
1.21, additive): it has no firmware, another vendor's, or it crashed.
`ncp/update/status` `silent` is then an object, else null: no session for 60 s since the
hub's start, or for 8 min since the last one, or the H2 waits in its ROM
loader after a failed flash; never on a remote radio, nor while a job runs:

| `silent` | Meaning |
|---|---|
| `outage` | the outage's number: another one after every session, however short, and after every restart of the hub |
| `busy` | something else uses the radio now: a restore, a scan or another network operation, an update or a trial image that may still come back (for 15 min) |
| `network` | null: the hub has no records of a network; `kept`: the hub knows the flash layout the radio ran with, so where it keeps the network; `unknown`: it does not (before a look), or the radio does not show it (after one): the new firmware may not find the network |
| `ready` | a whole set for this radio is staged and signed: it can be started without another upload |

| Type | Parameters | Result |
|---|---|---|
| `ncp/update/probe` | — | resets the H2 into its ROM loader, checks the chip, reads the flash chip's ID (`RDID`) and looks for the partition table of a zigbee-rs H2 NCP (4 MB or 2 MB layout); then the H2 is reset into its application (one that waited in its ROM loader stays there). Nothing is written to its flash. `state: "started"`; the job's end (`status` `job`: `phase` `done` or `failed`, `message`) comes a few seconds later, and `release_board` then names the image. `invalid_state` for an H2 that answers |
| `ncp/update/start` | `method: "recover"`, `confirm: true`, `outage` (the one its owner saw), optional `lose_network` (he knows that the network may not be found: needed while `network` is `unknown`) | the staged set onto that H2 through its ROM loader, without `force` and without a backup. The hub decides at the request, again once it has the radio's UART, and again with what the ROM loader says: the radio is still in that outage and nothing else uses it; the app, the bootloader and the partition table are staged, each with its own verified statement, all of one release and for the board and the layout of this radio. Otherwise it is refused with the reason and nothing is written |

**Which image.** The radio reports the size of its flash chip, not the
layout it runs, and a 2 MB image runs on a 4 MB chip, with its network in
another place than the 4 MB image's. So the layout decides, when the radio's
partition table shows it or the hub saw it there before; the chip's size
decides only when neither is known.

With the other methods, `force` flashes a radio that does not answer without
these checks, whatever is staged. With `outage` such a start is refused when
the radio has answered since. A refusal that comes after the start is in
`job` (`phase: "failed"`, `message`). The web UI's button uses `recover`
([updating.md](updating.md#a-radio-that-does-not-answer)).

**The lite edition's TI radio** (HMG-01 Plus, Zigbee Bridge Pro, AVATTO GW90-TI: a
CC26x2/CC13x2 through its ROM serial bootloader; API 1.11, additive):
`ncp/update/status` says `mode: "stream"`, the board's bootloader entry
(`backdoor` {`dio`, `level`}) and `chip` (`CC26xx/CC13xx`, with its flash
size once `ncp bsl` or an update has read it). Nothing is staged (a
classic ESP32 without PSRAM): the image goes onto the radio while it is
uploaded.

| Request | Fields | What happens |
|---|---|---|
| `ncp/update/begin` | `confirm: true`, `size` (the radio's whole flash: a multiple of 8 KiB, at most 1 MiB), `sha256` (hex) or `crc32` (number; zlib's, of the whole image), `head` (its first 8 bytes, hex: stack pointer and reset vector), `ccfg` (its last 88 bytes, hex); optional `force` (flash without a backup when none can be made), `restore` (default true) | the plan checked before anything (`unsupported` otherwise): a vector table in RAM and flash, the CCFG's bootloader and its backdoor enabled, the backdoor on the board's pin and level (refusing an image that would lock the hub out of the bootloader), `IMAGE_VALID_CONF` 0, no write or erase protection. Then a job: the network backed up and kept (as for the MG24), the UART borrowed from the backend, the radio reset into its bootloader (sync, chip ID; its flash must be `size`), every sector erased, the CCFG's first; `job.phase` becomes `receiving` |
| `ncp/update/chunk` | `offset` (in order from 0), `data` (base64, at most `chunk`, 4 096 B) | written at once (runs of 0xFF skipped); the last 8 KiB sector waits in RAM. A NACK or a failed write aborts the job |
| `ncp/update/end` | | every byte in and the digest good: the chip's CRC32 of the body compared, the last sector (the CCFG) written and its CRC32 compared, the radio reset into its new firmware, the hub restarted; the kept network restored onto the new firmware once its session is up (`restore`, `restore_message`) |
| `ncp/update/abort` | | the stream given up (the radio waits in its bootloader) |
| `ncp/update/start` | | `unsupported` (stream mode) |
| `ncp/update/restore`, `ncp/update/reset` | `confirm: true` | as on the Dongle Max |

A stream that fails after the erase (a NACK, a CRC that differs, no
chunk for 60 s, `abort`, a power cut) leaves the radio in its ROM
bootloader. Once the CCFG's sector is erased, the ROM writes TI's
default CCFG (the bootloader enabled, no valid image) and starts the
bootloader at every reset. The only exposure is a power cut inside that
sector's erase command. `begin` again
with the same or another image (the kept network stays the one to
restore; `update.phase` `interrupted` after a restart mid-flash). The NCP
health watchdog leaves the radio alone while the job runs and during the
restore. `ncp update` on the console prints the last update.

**A CC13x4/CC26x4 radio** (the SONOFF Dongle-MP10's CC2674P10, `zrh-mp10`;
untested on hardware, docs/sonoff-dongle-mp10.md; additive):
`ncp/update/status` says `family: "cc26x4"` (`"cc26x2"` on the boards
above) and `chip` `CC13x4/CC26x4`. Its CCFG (124 bytes) is in a sector of
its own at 0x50000000, so its image is an Intel HEX file: `begin`'s `size`
is the main flash's bytes from 0 (whole 2 KiB sectors, at most the chip's
1 MiB), `crc32`/`sha256` theirs, `ccfg` the 124 bytes at 0x50000000 (hex;
its length tells the family: an 88-byte CCFG on this board, or a 124-byte
one on a CC2652 board, is refused as an image for another radio). The
checks read that CCFG's own offsets (`BL_CONFIG` 0x28, `IMAGE_VALID_CONF`
0x40, the write protection at 0x44 and `ERASE_CONF_1`); the job checks
the chip (wafer ID 0xBB78, its flash at least `size`, the CCFG sector not
write-protected), erases the main bank (`BANK_ERASE`) instead of the
sectors, writes every chunk at once, and at `end` compares the CRC32 of
the main image, then erases the CCFG's sector, writes the CCFG and
compares its CRC32. Until then the old CCFG keeps the bootloader behind
the board's backdoor: a stream that fails is uploaded again the same way.

**The ZB-GW03's EFR32MG21** (`zrh-gw03`, gateway feature `gecko-stream`;
untested on hardware, docs/zb-gw03.md; additive): `ncp/update/status`
says `mode: "stream"`, `kind: "gecko"`, `chip` (`EFR32MG21`), `sealed`
(its stock Gecko bootloader takes only its vendor's signed and encrypted
images), `takes` and `takes_rule` (what this radio's bootloader takes, by
the version the last update's menu printed: `sealed`, a keyed 1.x;
`sealed_or_plain`, an open bootloader of 2.0 or newer after an SWD
reflash, which takes plain EFR32MG21 images too; `unknown`, no menu seen
yet; `hub_core::gecko::Takes`), `checked` (the file the first pass checked: `size`, `crc32`)
and `online` (added within 1.12, as on the Dongle Max: the
pinned images the web UI downloads and installs, `hub_core::gecko::pinned`:
`id`, `label`, `version`, `url`, `size`, `fits` (whether the radio's Gecko
bootloader takes it; null while its version is unknown), `needs` (the
board revision or bootloader it needs), `online` (false: a GitHub release
asset the browser cannot fetch, no CORS; the owner downloads it and uploads
the file); the SHA-256 stays in the hub).
`update.bootloader` is the Gecko bootloader's version as the last update's
menu printed it (`1.3.1`).
Nothing is staged: the file goes up **twice** (`hub_core::gecko::stream`).

| Request | Fields | What happens |
|---|---|---|
| `ncp/update/begin` | `verify: true`, `size` (at most 768 KiB), `crc32` (number; zlib's, of the whole file); optional `online` (a pinned image's `id`: the size must be its; `unsupported` when the radio's known bootloader does not take it) | the first pass: nothing reaches the radio |
| `ncp/update/chunk` | `offset` (in order from 0), `data` (base64, at most `chunk`, 4 096 B) | first pass: through the GBL validator (`gbl::Policy::sm011`: a sealed image, header encrypted and signed, encryption init, encrypted data adding up to it, signature, end with its CRC-32 and nothing after it, any other tag or order refused, `not_sealed`; or a plain image for the MG21: a Zigbee application programming only 0x4000–0xB0000, its vector table at 0x4000 an MG21's (`wrong_chip`), the end tag's CRC-32; a bootloader upgrade is always refused, `bootloader_upgrade`), each 4 KiB block's CRC-32 kept. Second pass: each block sent to the bootloader once complete and equal to the checked one (else `verification_failed`, the transfer cancelled) |
| `ncp/update/end` | | first pass: the file's verdict (`checked`, `size`, `crc32`, `sealed`, `signed`, `encrypted_bytes`, `known`: the pinned image's label when the file is one, `refused`: why the bootloader the last update saw would not take a plain image, null otherwise; the second pass asks the menu again); with `online` another SHA-256 is refused (`verification_failed`); second pass: the whole file's length and CRC-32 |
| `ncp/update/begin` | `confirm: true`, the checked file's `size` and `crc32`; optional `force`, `restore` (as for the TI radio) | the second pass: a job backs up and keeps the network, borrows the UART, resets the radio into its Gecko bootloader (`ncp bootloader`'s entry), takes its menu (a failure here resets the radio into its old firmware: nothing written); a plain image only to an open bootloader (2.0 or newer) and a pinned one only to a bootloader its entry fits, else `2` (run) and the hub restarted on the old firmware, nothing written; `1`, the file up to its end tag; `job.phase` becomes `receiving`. After the last block the bootloader's verdict (its own signature check), `2` (run), the hub restarted; the kept network restored only onto a firmware without one |
| `ncp/update/abort` | | either pass given up; during the second the radio waits in its bootloader |
| `ncp/update/start` | | `unsupported` (stream mode) |
| `ncp/update/restore`, `ncp/update/reset` | `confirm: true` | as on the Dongle Max |

A second pass that fails once the transfer began (a block that differs, no
chunk for 25 s, `abort`, an image the bootloader refuses, a power cut)
leaves the radio in its Gecko bootloader without an application: `begin`
again (both passes). The web UI's radio card does both passes from the
chosen file. Uploads are `unauthenticated` (no release statement: the
bootloader checks the vendor's signature).

A Home Assistant client that knows the Dongle Max's flow drives the H2 the
same way once it picks the H2's file (`boards[id=<release_board>]
.files.app` of a zigbee-rs `ncp-v*` release instead of the Dongle-M's
`gecko_images` entry); the hub's own image is the release board named by
`firmware/status` `board`. The web UI downloads it from the web flasher's
site (GitHub's release assets have no CORS headers): the file entry's
`site` in the site's `releases.json`, which zigbee-rs's site tool fills for
boards whose release manifest says `host_install: "zigbee-rs-hub"` (the
Thread BR board's H2 and the PR2's; without `site`, an older site, the
same path `releases/<tag>/<name>` of a web-installed board's copy).

### 14.13 Matter bridge (development)

The hub's devices as bridged endpoints of a Matter Aggregator over its
Wi-Fi or the Linux host's network ([matter-bridge.md](matter-bridge.md)). Firmware feature
`matter-bridge`, in the ZBBridge-PR2's development image only
(`tools/build-hub-firmware.sh --layout pr2-matter`), and the Linux
daemon's feature `matter` (on unless `matter = false`,
[linux.md](linux.md#matter-bridge)); a build without it, or a Linux hub
with `matter = false`, answers `matter/*` with `unsupported`. Test attestation (VID 0xFFF1, PID
0x8001): controllers warn about an uncertified device.

Requests (authenticated sessions; `hub/info` `maintenance` lists `matter`;
the `network` topic carries `matter_status` {`state`, `fabrics`} when
either changes):

| Type | Parameters | Result |
|---|---|---|
| `matter/status` | — | `enabled`, `state` (`disabled`, `starting`, `commissionable`, `commissioned`, `failed`), `fabrics` (controllers), `devices`, `endpoints` (bridged), `commands`, `command_errors`, `reports`, `api_resyncs`, `last_error`, `stack_min_free` (the Matter thread's), `vendor_id`, `product_id`, `test_attestation`, `manual_code`, `qr_code` (`MT:…`), `discriminator` |
| `matter/pairing` | — | `manual_code` (`1234-567-8901`), `qr_code`, `qr_svg` (the QR code as an SVG image), `discriminator`, `passcode` |
| `matter/commissioning/open` | — | opens the basic commissioning window with the setup code for 15 min (another controller; the first one again after `matter/reset`): `window_s`, `manual_code`. `unavailable` when the bridge is off |
| `matter/reset` | `confirm: true` | the Matter side's factory reset: fabrics, ACLs and the endpoint map are erased, the commissioning window opens again; Zigbee, devices and the hub's settings stay. With the bridge off (or its stack failed) the stored state is erased at once and the next start is uncommissioned. Without `confirm`: `invalid_value` |
| `matter/config/set` | `enabled` (bool) | stored (NVS `matter/enabled`; Linux: `matter/enabled` in the data directory); `restart_required` when it differs from the running state |

## 15. Boundary to a Home Assistant integration

The Home Assistant custom integration
([faronov/ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub))
is this thin bridge: no Zigbee logic, no device knowledge, only mapping.
The API above was designed so that it can be, and the table is the
contract between the two:

| HA concept | Comes from | Integration does |
|---|---|---|
| Config entry | hub address, token (or the link button, `hub/link/start`, 14.6); the ESP hubs answer mDNS as `<host>.local` and `<host>._http._tcp.local`, and offer the API as `<host>._zigbee-rs-hub._tcp.local` (hub-core `dns`; discovery below) | discovered by zeroconf or added by address; connect, `auth`, `subscribe` |
| Hub device | `auth_ok` + `hub/info` | one device, parent of all others (`via_device`) |
| Device registry | device records (4.1) | `identifiers`, `connections`, manufacturer, model, `model_id`, versions, name |
| Entities | entity records (4.2, 4.3): `uid` → `unique_id`, platform, device class, unit, state class, entity category, `enabled_default`, `translation_key`/`name`, capabilities | instantiate one generic entity class per platform; no per-device code |
| State | `entity_state` events | `async_write_ha_state` |
| Availability | device `available` | entity `available` |
| Commands | HA service calls | `entities/command` with the same service and parameter names |
| Config entities | `category: config` entities (number, select, switch, button, text) | ordinary entities with `EntityCategory.CONFIG` |
| Events / device triggers | `event` entities + `event_types` | event entities; device triggers generated from `event_types` |
| Orphaned entities | `orphaned: true` | mark unavailable; HA's own "remove entity" UI deletes them via `entities/delete` |
| Diagnostics | `devices/diagnostics` | HA diagnostics download |
| Hub automations (14.8) | `automations/list`, topic `automations` | a `switch` per rule (enabled; `automations/enable`/`disable`) and a `button` (`automations/run`) on the hub device |
| Zigbee groups (14.9) | group devices `grp:<id>` with a `light`/`switch` and `scene` entities | ordinary devices and entities (HA `scene` platform); deleting the device deletes the group |
| Repairs | `resolution_changed` with orphaned entities, catalog update failures, devices with `support: generic_partial` (5.6) | optional repair issues |

Requirements this places on the hub API (all covered above): stable `uid`s;
HA's own strings for device classes, units, state classes and categories;
complete capabilities in the entity record (HA needs `options`,
`event_types`, color modes, hvac modes … at entity creation); snapshot + `seq`
on subscribe; HA service and parameter names for commands; a minor-versioned
API.

**Discovery (zeroconf).** The ESP hubs offer the WebSocket API by DNS-SD
(RFC 6763) as `<host>._zigbee-rs-hub._tcp.local`, next to the web UI's
`<host>._http._tcp.local`: the same port (80), its SRV naming
`<host>.local`, once the API runs and the coordinator's IEEE address is
known (announced then, and again when it changes). Its TXT record:

| Key | Value |
|---|---|
| `id` | the coordinator's IEEE address, 16 lower-case hex digits: `hub/info` `coordinator_ieee`, the Home Assistant config entry's unique ID (a discovered hub and one added by address are the same entry) |
| `api` | the API version (`hub/info` `api_version`) |
| `fw` | the firmware image and version (`zrh-gw90-0.7.1`) |
| `board` | the board id (`setup` page, `hub/info` platform) |
| `path` | `/api` |

The coordinator's IEEE address is in the clear on the LAN (any host there
may read it, as every device of the Zigbee network does); the API token is
never in it. A hub moved to another address updates its entry; the token
comes from the link button (14.6) or is typed in. The responder leaves out
the answers a query lists as known (RFC 6762 7.1) and announces in three
messages of at most 400 bytes. zrh-gw03 does not offer the service (its
128 KiB of free app slot; hub-core feature `mdns-api`, espapp `api-mdns`):
it is added by address. The Linux hub and its add-on do not advertise
(the add-on uses the Supervisor's discovery; a standalone Linux hub can
have Avahi advertise it: [docs/linux.md](linux.md#home-assistant-discovery-avahi)).

## 16. Storage and RAM budgets

### 16.1 Flash: 4 MB S3 (the safeboot layout, D25)

The 4 MB safeboot layout (docs/safeboot.md) gives `hubdata` 256 KiB:
journal 128 KiB, catalog state 8, manifest 24, local definitions 64,
scratch 32 KiB; no converter banks (the catalog is on demand only), no web
tools, no journal extension. `hubdata` holds raw areas (no file system),
defined by `hub_core::layout::HubdataMap::for_size` (every area is whole
4 KiB sectors, the journal always at the start). The map below is the
1 MiB one, of the 4 MB development layout before 0.5.0 (D24) and of the
Linux hub (`hubctl`):

| Area | Offset | Size | Content |
|---|---:|---:|---|
| Host store journal | 0x000000 | 128 KiB | ZRHP host tables, device registry, user definitions (`udef/`), catalog settings (`cfg/catalog`), time settings (`cfg/tz`, `cfg/tz_name`, `cfg/ntp`), reporting defaults (`cfg/report`, 5.2), last known values (`st/`, about 0.2–0.5 KB per device), GP registry and bindings (13.8), automations (`auto/`, 14.8) |
| Catalog state | 0x020000 | 8 KiB | active-bank record, two 4 KiB slots (9.1) |
| Manifest | 0x022000 | 24 KiB | the installed, verified `manifest.cose` (9.3; 9 KB today) |
| Converter bank A | 0x028000 | 256 KiB | catalog bank (9.1) |
| Converter bank B | 0x068000 | 256 KiB | the other bank (staging, previous) |
| Local definitions | 0x0A8000 | 64 KiB | fetched definitions, two 32 KiB halves (9.2) |
| Scratch | 0x0B8000 | 32 KiB | one downloaded shard or manifest, checked in place (largest shard 19.8 KiB) |
| Web tools | 0x0C0000 | 256 KiB | the definition compiler for the web UI (reserved) |

The map fills the 1 MiB exactly.

### 16.2 Flash: 8 MB S3 (`hubdata` 2 944 KiB), approved (D20, D24, D25)

The 8 MB safeboot layout (D25): the updater, one 4 MiB app slot,
`hubdata` 2 944 KiB: this 1 920 KiB map (also the gateways' `files`
window), the journal's extension in the 192 KiB after it, then the
devices' OTA image store (1 MiB at 0x1E0000). Same order as 16.1; the
journal keeps its 128 KiB at the start (a larger one would move every
later area of a board that already holds data):

| Area | Offset | Size |
|---|---:|---:|
| Host store journal | 0x000000 | 128 KiB |
| Catalog state, manifest | 0x020000 | 8 + 24 KiB |
| Converter banks A, B | 0x028000, 0x0B8000 | 2 × 576 KiB |
| Local definitions | 0x148000 | 128 KiB |
| Scratch | 0x168000 | 32 KiB |
| Web tools | 0x170000 | 256 KiB |
| Journal extension (`journal_more`) | 0x1B0000 | 192 KiB |
| Device OTA store (8 MB layout only) | 0x1E0000 | 1 MiB |

**16 MB (Dongle-M class, later):** `HubdataMap::for_size` gives every
`hubdata` of at least 1 920 KiB the 8 MB map; a larger partition only adds
free space until a 16 MB map is specified (larger banks for vendor
templates, 17.4).

**Catalog on 4 MB vs 8 MB.** The release's `bank-4m.zdb` (format 2,
213.1 KiB, 2 289 definitions) fits the 256 KiB slot with 43 KiB to spare;
`bank-8m.zdb` is the same today and may grow to 576 KiB (vendor templates).
A device whose definition is not in the bank (partial translations,
definitions larger than a 4 KiB block, a 4 MB bank that ran out of room)
gets it on demand from the shards (9.3) into the local area (64 KiB on
4 MB, 128 KiB on 8 MB; the largest definition is 8.4 KB).

### 16.3 What fits in a bank

From the measurement in 17.3 (catalog-scale proxy encoding of zhc's
definitions, 4 KiB deflate blocks) and the examples (appendix 20):

| Content | Definitions | Index keys | Definitions, deflated | String table | Index (12 B/key) | Total |
|---|---:|---:|---:|---:|---:|---:|
| Fully declarative zhc (tiers A+B) | 2 569 | 4 084 | 209 KiB | 26 KiB | 47 KiB | **284 KiB** |
| **Curated 4 MB catalog** (D12) | **2 000** | ~3 200 | ~163 KiB | ~26 KiB | ~37 KiB | **~226 KiB** |
| A+B+C (with vendor templates) | 3 788 | 6 088 | 267 KiB | 26 KiB | 71 KiB | **365 KiB** |
| Everything incl. partial D | 4 664 | 7 571 | 457 KiB | 26 KiB | 88 KiB | **572 KiB** |

- **4 MB:** about **2 000** curated definitions per 256 KiB bank (~30 KiB
  spare), which meets the 1 600–2 000 target. All A+B definitions (284 KiB)
  do not quite fit; the less popular ones are fetched on demand (D12).
- **8 MB:** a 576 KiB bank holds all definitions the generator can translate
  with vendor templates (A+B+C, 365 KiB) with ~58 % headroom. Everything
  including partial D-tier translations (572 KiB) would only just fit, and
  partial definitions are not banked anyway (D12).
- Per definition: the measured average for zhc A+B definitions is 216 B of
  CBOR (A mean 169 B, median 75 B; B mean 361 B, median 254 B) and **~83 B
  deflated in a bank block**. Our own richer examples (appendix 20) are 123–
  1 024 B in catalog form and 228 B deflated on average inside one block; the
  simple ones (plain ZCL override, the GP switch and sensors, Philips motion
  with two manufacturer attributes) are 123–278 B, inside the 150–300 B target.

### 16.4 RAM (PSRAM unless noted)

| Item | Size |
|---|---:|
| Bank index (2 000 defs, ~3 200 keys × 12 B) | ~37 KiB in flash (memory-mapped, no RAM) |
| String table | format 2: in flash, no RAM; format 1: 31.9 KB inflated (release bank, 1 524 strings) |
| Inflate buffer for one block + one standalone definition | 8 KiB |
| Per device: entity table (~48 B/entity: binding, transform refs, flags, last state), bytecode and constants (~100–300 B), dispatch entries (16 B/binding) | ~0.5–1.5 KiB |
| 200 devices | ~100–300 KiB |
| Expression interpreter | 16-slot stack, < 1 KiB of internal SRAM, no heap |

Definitions are loaded lazily: at boot only resolution records are read; a
device's definition is inflated, verified and compiled into its tables on its
first frame or API access, then the CBOR is freed.

### 16.5 App code (estimate)

The app slot is 4 MiB on 8 MB boards and 2 944 KiB on 4 MB boards (the
safeboot layouts, docs/safeboot.md; D24); the measured application build (engine, ZRHP host core, Wi-Fi,
WebSocket API: 2.1 MiB) is in [architecture.md](architecture.md) ("Stage 2"). The estimate below
covers the definition engine only.

CBOR decoder ~15 KB, expression VM + verifier ~12 KB, generic ZCL rules and
codecs ~40–60 KB, Tuya ~8 KB, GP decoding (shared `zigbee-gp` codecs) ~10 KB,
named codecs ~10 KB, Ed25519 verify ~15 KB; SHA-256 and inflate come from
mbedTLS/ROM. Roughly 110–130 KB in total, before vendor templates (17.4).
Measured for the implemented part (2026-11-20, `tools/zdef-size`,
xtensa-esp32s3, `opt-level = "s"`, LTO, hub configuration with the SHA
accelerator and ROM `tinfl` behind `zdef`'s traits): decoder + validator +
verifier 84 KB (was 98), VM 26 KB (37), matching 10 KB (19), resolution
43 KB (54), bank reader with Ed25519 101 KB (114); all together 158 KB (200),
still above the estimate; details and next steps in `zdef.md`.

## 17. herdsman generator and measured coverage

### 17.1 Method (how the numbers were measured)

zhc 26.130.0 from npm, loaded in Node 22 with instrumentation by
`tools/herdsman-coverage/measure.cjs` (how to run it:
`tools/herdsman-coverage/README.md`; one run takes ~10 s):

1. Every exported function of `lib/modernExtend` (`m.*`) and of the vendor
   libraries (`tuya.modernExtend.*`, `philips.m.*`, `lumi.lumiModernExtend.*`,
   `ikea.*`, …) is wrapped before the device files load. The wrapper tags the
   returned extend's `fromZigbee`, `toZigbee`, `configure` and `onEvent` items
   with the function name, records the call arguments, and marks the call
   "has function argument" if any argument (or a field of one) is a function
   (`fzConvert`, a `scale` function, an inline value converter).
2. Every exported converter object of `converters/fromZigbee`,
   `converters/toZigbee`, `lib/tuya` (`fz`, `tz`), `lib/legacy` and the vendor
   libraries is indexed by identity ("named converter").
   `tuya.valueConverter.*` objects and the results of
   `tuya.valueConverterBasic.*` and parametrised `tuya.valueConverter.*`
   functions are tagged likewise.
3. All 409 device files are required; every definition (`DefinitionWithExtend`)
   is classified by its items: from a generic extend (`m.*`), a Tuya extend or
   named Tuya converter, a vendor extend or named vendor converter, a named
   standard converter, or **custom** (an inline object or function).
4. Inline `configure` functions are executed against a **recording mock
   device** (endpoints created on demand; `bind`, `configureReporting`,
   `read`, `write`, `command` recorded; `utils.sleep` stubbed; 300 ms limit).
   If one completes it counts as recordable (6.8), else custom.
5. Tiers: **A** generic declarative (only `m.*` without function arguments,
   named standard converters, recordable configure), **B** Tuya declarative
   (A plus Tuya extends, named Tuya converters, DP tables whose converters are
   named or built by `valueConverterBasic`/parametrised named functions),
   **C** vendor template (uses vendor-library extends or converters, nothing
   custom), **D** custom JS (anything inline).

Limits: identity tagging cannot see inside named converters (a named standard
converter counts as translatable only if the hub implements it, see the
top-N figures); the mock run does not detect `configure` code that branches on
device fields it did not set; `exposes` given as a function (106 definitions)
are dynamic but were not counted against A/B on their own.

### 17.2 Generator design (`zhc-gen`)

A Node tool in the definitions repository, pinned to a zhc version:

```text
load zhc (instrumented as in 17.1)
for each definition:
  identity:   zigbeeModel / fingerprint -> match clauses; whiteLabel -> white_label
  extends:    m.<fn>(args)          -> translator table (48 m.* functions used)
              tuya.modernExtend.*   -> tuya flags + entities (dpNumeric, dpBinary, dpEnumLookup, …)
              vendor extends        -> template reference (C tier, 17.4) or "untranslated"
  converters: named fz/tz           -> generic-tier behaviour (no data) or a named codec
  DP tables:  [dp, key, converter]  -> tuya binding + transform:
              raw -> none, divideByN -> div, onOff/trueFalse*/lockUnlock -> bool map,
              valueConverterBasic.lookup -> map, scale/multiplyBy -> mul/div,
              thermostatScheduleDay* -> codec tuya_schedule_day, …
  exposes:    expose type/unit/category/min/max/values -> entity platform, unit, limits
              (z2m expose -> HA platform mapping as in Z2M's HA discovery)
  configure:  recorded ops -> configure: [...]
  meta:       battery.voltageToPercentage -> device.battery; tuyaSendCommand -> tuya.send
emit YAML + coverage record {definition, tier, untranslated items with source file:line (from the .js.map)}
compile YAML with zdefc; run golden tests (18.1); build banks
```

- Entity keys reuse zhc's expose `property` names (`temperature`,
  `local_temperature_calibration`, `child_lock`, …): users moving from
  Zigbee2MQTT recognise them, and HA unique IDs stay meaningful.
- The z2m expose → HA mapping follows Zigbee2MQTT's own HA discovery rules
  (binary → binary_sensor or switch by access, numeric → sensor or number,
  enum → sensor or select, composite climate/light/cover/lock/fan → the HA
  platform), so generated entities behave like Z2M's in HA.
- Partial translation: a C/D definition whose untranslated items only affect
  some exposes is emitted with those entities dropped and `x-partial: true`
  (extension key), and listed in the coverage report. Partial definitions are
  never put into a bank (D12); they are only served on demand.
- **Curation of the 4 MB bank** (D12): fully translated definitions only
  (tiers A and B, and C once its vendor template exists), ordered by
  popularity until the bank is full (~2 000, 16.3); definitions that the
  generic tier already handles identically (most of the 1 282 "naming only"
  ones) rank last, because without them the device still works, only its
  display name is generic.
- **Popularity** (D18, `tools/herdsman-coverage/popularity.py`): zhc has no
  public usage statistics, so popularity is the number of distinct GitHub
  issues and pull requests in `Koenkk/zigbee2mqtt`,
  `Koenkk/zigbee-herdsman-converters`, `zigpy/zha-device-handlers` and
  `zigpy/zha` whose title or body (first 20 000 characters) mentions one of
  the definition's identifiers as a whole word, case-insensitively.
  Identifiers: the model, every `zigbeeModel` string, every fingerprint model
  ID and manufacturer name; only those with ≥ 4 characters and a digit, `.`
  or `_` (zhc has `zigbeeModel` strings such as "Switch" or "motion"), and
  only those that belong to exactly one definition (TS0601 and other shared
  IDs cannot tell definitions apart, so a Tuya device is counted through its
  `_TZE…` names). Issue texts are cached as JSONL and refreshed
  incrementally; the release workflow of the definitions repository reruns
  it for every catalog. Bias to keep in mind: devices with many problems get
  many issues; the score ranks what people own and talk about, which is the
  point, but it is not a market share.
  First run (2026-11-19, ~13 min): 46 758 issues and pull requests (Z2M
  26 313, zhc 13 830, zha-device-handlers 5 594, zha 1 021); 4 266 of the
  4 664 definitions are mentioned at least once, 2 340 of the 2 569 fully
  translated ones. Top of the list: Xiaomi WSDCGQ01LM (208), Tuya
  TS011F_plug_1 (202), Aqara WSDCGQ11LM (189), RTCGQ11LM (183); the two Tuya
  examples of this spec rank 12 (TS0601 T/H sensor, 134) and 14 (ME167 TRV,
  127). Among the fully translated definitions the 1 600th has 2 mentions and
  the 2 000th has 1, so the bank's tail is ordered by small numbers and the
  tie-break (tier A before B, then fewer bytes) matters. Noise: coordinator
  and adapter definitions (SMLIGHT SLZB-06M, 1 083; "Silabs series 2
  router", 186) top the raw list because Z2M's issue template asks for the
  adapter; the catalog builder excludes definitions of coordinator/NCP
  hardware from the ranking.
- **Coverage report** (Markdown + JSON per generator run): per vendor file and
  overall counts per tier, the list of untranslated items ranked by how many
  definitions they block (this ranks the next named codec or vendor template to
  implement), and per definition the reasons.
- **License**: zhc is MIT. Generated definitions record their origin
  (`x-source: zhc@26.130.0 devices/efekta.ts`), and the definitions repository
  carries zhc's MIT notice.

### 17.3 Measured results (zhc 26.130.0)

4 664 definitions (+1 270 white labels; 4 808 `zigbeeModel` strings and 2 763
fingerprint entries):

| Tier | Definitions | Share |
|---|---:|---:|
| A generic declarative | 1 944 | 41.7 % |
| B Tuya declarative | 625 | 13.4 % |
| **A + B: fully declarative** | **2 569** | **55.1 %** |
| C vendor template needed | 1 219 | 26.1 % |
| D custom JavaScript | 876 | 18.8 % |

Details:

- **Needs nothing but naming in tier a**: 1 282 definitions (27.5 %) use only
  generic extends with standard semantics (`m.light`, `m.onOff`,
  `m.temperature`, `m.battery`, `m.iasZoneAlarm`, …) and no recorded configure.
- **Recordable configure**: 1 144 of 1 215 inline `configure` functions
  (94.2 %) completed against the mock device using only bind/report/read/
  write/command.
- **Standard named converters**: 217 distinct are used. A+B definitions fully
  covered when the hub implements the most-used N: top 50 → 2 062 (44.2 % of
  all), top 100 → 2 345 (50.3 %), top 150 → 2 502 (53.6 %).
- **Tuya**: 527 definitions have DP tables; **418 (79.3 %) are fully
  declarative**. Of the 561 `TS0601` definitions, 380 (67.7 %) are B, 77 C,
  103 D. The 5 899 DP-converter uses involve 115 distinct converters; the
  top 5 (`raw`, `onOff`, `lookup`, `divideBy10`, `divideBy100`) cover 74.4 %
  of uses, the top 20 91.1 %, the top 40 95.9 %. A DP table has 12 DPs on
  average (median 9).
- **Efekta**: 76 of 76 definitions are A.
- **C tier**: 624 distinct vendor items; the top 10 alone unblock 644 of the
  1 219 C definitions (53 %), the top 40 unblock 856 (70 %). `philips.m.light`
  (583 definitions) dominates: one "Hue light" template (Hue effects, power-on
  behaviour, gradient flag as parameters) makes 595 of the 608 Philips
  definitions declarative. Next: Lumi cluster helpers and OTA (~130 each),
  Ledvance light (105), IKEA (89 + 66).
- **D tier** reasons (a definition can have several): inline `fromZigbee` 554,
  inline `toZigbee` 495, custom Tuya value converter 98, `m.*` with function
  arguments 86, `onEvent` 50, non-replayable configure 40. 292 D definitions
  have ≤ 800 characters of custom JS in total (candidates for hand-written
  YAML with expressions).
- **Size proxy** (`tools/herdsman-coverage/proxy_size.py`): the
  per-definition generator input (identity strings, extend calls with
  arguments, named converter references, exposes, DP tables), encoded as CBOR
  with integer keys and a shared string table (3 949 strings, 26 KiB
  deflated): A mean 169 B, B mean 361 B; A+B 541 KiB raw, 209 KiB with 4 KiB
  block deflate (×2.6); all tiers 1 159 KiB raw, 457 KiB deflated. Used for
  16.3.

**Expected coverage** of the hub with the generator: ~55 % of zhc definitions
fully declarative from day one (A+B, given the top ~100 standard converters
as generic behaviour and ~40 Tuya converters/codecs), rising to ~70–75 % with
the ten most valuable vendor templates, plus the generic tier for any
standard device zhc does not list at all.

### 17.4 Vendor templates (C tier)

A template is hub code (like a named codec) parametrised by definition data
(`templates: [{name: hue_light, params: {gradient: true}}]`, top-level key
21, reserved in v1). Each costs app flash. Order (D13):

1. **Hue light** (`philips.m.light`, 583 definitions; parameters: gradient,
   effects, power-on behaviour on the Hue cluster 0xFC03/0xFC01);
2. **Lumi** (manufacturer cluster 0xFCC0 helpers, `lumi_specific` struct
   decoding beyond `zcl_tagged`, Lumi OTA and power-outage helpers; ~130
   definitions each);
3. **Tuya specifics**: the remaining schedule codecs
   (`tuya_schedule_week` variants, `thermostatScheduleDayMultiDP*`), time-sync
   variants and the other Tuya named converters the coverage report ranks
   highest.

After that, the coverage report's ranking decides (Ledvance light 105,
IKEA 89 + 66 are next).

Implemented: **`tuya_metering_zero_debounce`** (`hub-devices`
`templates/mod.rs`; zhc `tuya.fz.TS011F_electrical_measurement`, used by
`TS011F_plug_1` — zhc's choice for any TS011F without a more specific
fingerprint — and `TS011F_with_threshold`; no parameters). A zero power,
current or voltage reading (Electrical Measurement 0x050B, 0x0508, 0x0505
on the entity's endpoint) is held for twice the attribute's minimum
reporting interval plus one second (5 s without a reporting record, so
11 s) and published only if no other reading of that attribute came
meanwhile (from the hub's 1 s tick, or before the device's next frame
when that comes first); a held zero current also sets the power to 0 when it is
published; while the endpoint's On/Off is off, every Electrical
Measurement report sets the power to 0 at once.

Implemented: the family templates **`tuya`** and **`lumi`** (`hub-devices`
`templates/`). The generator turns a zhc helper it cannot express in v1
into a feature of its family's template, `params: {features: {<helper>:
<its literal arguments>}, keys: [<exposes they give>]}` (a helper used
twice with different arguments: `{instances: [...]}`). The hub expands
them at resolution into ordinary entities, configure ops and triggers,
from tables (one entity builder, one expression type), so a helper costs
the firmware a table row more often than code; the firmware keeps the
hashes (FNV-1a) of the helper, argument and model names it matches, not
the names. What a definition's template needs beyond that — a helper, an
argument, an expose (`keys`) no implemented helper gives — is a required
feature it lacks, `template.<family>.<item>` (3.3, 9.3: refused and
named, the device runs generic or approximate). Partial definitions (no
`keys`) get the helpers' entities and, for the struct values, battery and
voltage (with a battery curve), device temperature and power outage
count.

- `tuya`: `tuya_on_off` (TS011F plugs, switch modules, DIN relays: zhc's
  settings on On/Off 0x8000 child lock, 0x8001 indicator or backlight
  mode, 0x8002 power-on behaviour or outage memory, 0x5000 backlight
  switch, Tuya 0xE001 0xD010 per-endpoint power-on behaviour, 0xD020 switch
  mode, 0xD030 switch type, 0xEF00 0x4002; the generic ZCL power-on
  behaviour 0x4003 gives way; `onOffCountdown`: `countdown` per endpoint,
  On/Off 0x4001 in s, set with On With Timed Off 0x42; not
  `inchingSwitch`), `operation_mode` (TS004F: On/Off 0x8004 command or
  event; in command mode the generic remote events stay on the `action`
  entity), `multi_action` (0xFD single, double, hold; 0xFC rotate right,
  left), `switch_scene` (0xFD with the scene), `tuya_led_indicator`,
  `relay_din_led_indicator` (0x8001), `electricity_measurement_poll`
  (Electrical Measurement voltage, current, power and/or Metering
  summation read on endpoint 1 every 60 s, less the attributes the device
  reported within those 60 s, not while it is unavailable or has left).
  `multi_action` and `switch_scene` keep the generic remote events (Lidl
  FB21-001: its on/off and dimming commands).
- `lumi`: struct values of `lumi_basic` (Basic 0xFF01; the old 0xFF02
  structure is read as the 0xFF01 it stands for: element 1 voltage,
  element 4 outage count) and `lumi_specific`/`lumi_electricity_meter`/
  modern `lumi_on_off` (0xFCC0 0x00F7, manufacturer 0x115F; with both
  `lumi_basic` and one of these, as in zhc, both structs give the values):
  zhc's
  `numericAttributes2Payload` tags for the listed exposes — voltage (tag 1
  mV with a battery curve, else tag 150 V), battery (`battery_percent` of
  tag 1), device temperature 3, power outage count 5 (less one), trigger
  count 6, temperature/humidity/pressure 100–102 (/100), contact 100,
  energy 149, current 151, power 152, consumer connected (0x0207); 0xFCC0
  settings (operation mode 0x0009 of Opple remotes, 0x0200 of switch
  buttons per endpoint, power outage memory 0x0201, auto off 0x0202, LED
  off at night 0x0203, flip indicator 0x00F0, click mode 0x0125/0x0286,
  switch type 0x000A, mode switch 0x0004, overload protection 0x020B,
  button lock 0x0200, relay lock 0x0285, power-on behaviour 0x0517, button
  switch mode 0x0226, detection interval 0x0102, motion sensitivity
  0x010C, trigger indicator 0x0152), old switches' operation mode (Basic
  0xFF22/0xFF23); motion occupancy (0xFCC0 0x0112 or Occupancy Sensing, off
  after the detection interval — default 60 s, RTCGQ14LM 30 s — plus 2 s)
  and illuminance; power (Analog Input), contact (On/Off), illuminance
  (lx); actions: Multistate Input presentValue clicks by model
  (`lumi_action_multistate`: buttons by endpoint as zhc's lookups; Opple
  remotes `button_<n>_<click>` by the frame's endpoint, 1 to the model's
  button count — WXKG04LM 3, WXCJKG11LM 2, WXCJKG12LM 4, WXCJKG13LM 6 —
  whatever endpoints the interview got, released 5 s after a hold without
  a report), On/Off reports (`lumi_action`; with arguments zhc's modern
  `lumiAction`: presentValue lookups, `<click>_<button>` by endpoint
  name), the WXKG01LM (press 0, release 1:
  `single`, or `hold` after 1 s and `release` with its `duration` within
  4 s; click count 0x8000: `double` … `quadruple`, `many`); Opple remotes'
  commands in command mode (`lumi_action_on` … `_move_color_temp`) make no
  action (their definitions write event mode at configure);
  `lumi_set_event_mode` (configure writes 0xFCC0 0x0009 = 1),
  `lumi_prevent_reset` (a Basic 0xFFF0 reset announcement is answered),
  `lumi_prevent_leave` (0x00FC false is written true);
  the vibration sensor DJT11LM (`lumi_vibration_analog`: Door Lock 0x0055
  `action` `vibration`/`tilt`/`drop`, `vibration` on and off 90 s after
  the last vibration, `strength` from 0x0505 — its bytes 1 and 2 swapped —,
  `x_axis`/`y_axis`/`z_axis` from 0x0508 and `angle_x`/`_y`/`_z`, zhc's
  `round(atan(a / sqrt(b² + c²)))` in whole degrees computed in integers
  (squares compared with a table of tan², no float trigonometry);
  `lumi_vibration_sensitivity`: `sensitivity` 1–21 written to Basic
  0xFF0D with the manufacturer code, queued for the sleepy sensor until
  it is next heard from), the T1 vibration sensor DJT12LM
  (`lumi_vibration`: `shake`/`triple_strike` from IAS Zone 0x002D,
  `triple_strike` from presentValue 1, `movement` from 0xFCC0 0x0118;
  `lumi_battery`: battery and voltage from the 0x00F7 struct on the
  `voltageToPercentage` curve), the cubes MFKZQ01LM and CTP-R01
  (`lumi_action_multistate`: zhc's presentValue actions — `shake`,
  `throw`, `wakeup`/`1_min_inactivity`, `fall`/`hold`, `tap`, `slide`,
  `flip180`, `flip90`, `flip_to_side` — with `side`, `action_from_side`,
  `action_to_side`, `action_side` as event attributes and the side up as
  the `side` sensor (endpoint 2, kept by actions without a side);
  `lumi_action_analog`: `rotate_left`/`rotate_right` with `action_angle`
  floored to 0.01; `lumi_cube_operation_mode`: 0xFCC0 0x0148
  `action_mode`/`scene_mode`, sent when the cube is next heard from — zhc
  waits for its hourly 0x00F7 report, so throw it or press LINK). A value
  a report does not carry (a tilt for `vibration`, a zero strength, a
  shake for `side`) leaves the state as it was, as in zhc. These
  (`templates/lumi/motion.rs`, 4.2 KB of the `zrh-gw03` image) are left out of
  `zrh-gw03` (hub-devices `no-lumi-motion`, for its 128 KiB of free slot):
  there their definitions are refused and the devices run generic. Not
  implemented: lights, curtains, locks, alarms, the settings old models
  write as Basic 0xFFF0 frames, the old wall switches' hold and release
  (QBKG03/04/11/21/22LM).

Event triggers of these templates may listen to an attribute of Report
Attributes frames, as `attr` triggers of definitions do (6.7): they are
matched with the command triggers, so such an event fires once per frame (a
repeated TSN within 2 s is dropped), and a timed one (the WXKG01LM hold, the Opple
release) is kept with the entity and fires from the hub's tick, stamped
with its due time, or before the device's next frame if that comes
first (a WXKG01LM released 1.5 s after its press between two ticks gives
`hold` and `release`, not `single`). Struct
values are scaled by exact divisors (tag 150 voltage /10, 151 current
/1000, 100–102 /100).

Coverage of zhc 26.143.0's generated definitions (hub-devices test
`template_coverage`): of the 224 using `tuya`, 50 fully translated and 8
partial run (166 refused: Tuya lights `tuya_light` 44, the legacy EF00
helpers, covers, breakers' value converters, thermostats); of the 181
using `lumi`, 98 and 6 run (77 refused: lights, curtains, TRVs, presence
sensors, locks, alarms; 94 before the vibration and cube helpers). App image cost (8 MB S3 image):
`tuya` with the template machinery ~14 KiB, `lumi` ~16 KiB more. A
refusal of `template.tuya.<item>` or `template.lumi.<item>` saved by a hub
whose templates had another revision (helper, argument and model names, by
hash) is checked again on restore (9.3).

**Catalog banks and older hubs.** Every hub of a slot size gets the same
bank, so template definitions are gated per definition, with what the
format has, not by a minimum hub version (no manifest `requires`, no bank
per hub release):

- `requires` (8.5) carries the template's feature (`21 template.lumi`,
  `22 template.tuya`, `23 template.tuya_metering_zero_debounce`). A hub
  without it — before 0.4.3 for `tuya` and `lumi`, before 0.4.0 for
  `tuya_metering_zero_debounce` — treats the definition as non-matching
  (3.3): the device gets the next candidate or the generic tier, as it did
  while the definition was in the shards only (9.4).
- A hub with the family refuses at load what the definition's template
  needs beyond its helpers (`template.<family>.<item>`), with the same
  outcome. Hubs 0.4.3 to 0.7.1 implement the same helpers
  (`templates/lumi.rs` and `tuya.rs` did not change in between). The
  next release adds `lumi_vibration_analog`, `lumi_vibration_sensitivity`,
  `lumi_vibration`, `lumi_battery`, `lumi_action_analog`,
  `lumi_cube_operation_mode` and the cubes' `lumi_action_multistate`
  (DJT11LM, DJT12LM, MFKZQ01LM, CTP-R01): 0.4.3–0.7.1 refuse these four
  definitions this way (`template.lumi.lumi_vibration_analog`, …, the
  cubes' `template.lumi.lumi_action_multistate`) and keep their devices
  where they were. No per-helper `requires` bit is needed for a new
  helper: the family's bit gates hubs without the family, the load-time
  check every hub with it.
- The catalog build (faronov/zigbee-rs-definitions,
  `tools/catalog/build.py`) puts a fully translated template definition
  into the banks only if every helper it uses is in `catalog.yaml`
  `templates_available` (`<family>.<helper>`, added when the hub release
  that implements the helper is out) and the hub's template check runs it
  (`cargo run -p hub-devices --example template_check -- <sources>`, the
  hub at the catalog's zdefc commit): helper arguments, exposes and model
  variants a list of helpers cannot express. An older hub that refuses a
  bank definition loses only the bank bytes it takes.
- `hub-devices` test `bank_compat` (`ZDEF_BANK=<bank>`; the file also
  builds on hub-v0.7.1) loads every definition of a bank and resolves each
  template definition's own name. The 4 MB bank of zhc 26.143.0 with the
  implemented helpers (2 480 definitions, 143 with `lumi` 93 / `tuya` 50,
  241.3 KiB of 256 KiB; 222.0 KiB without them): on hub-v0.7.1 and
  hub-v0.4.3 every definition loads and the 143 run and are chosen; on
  hub-v0.4.2 every definition loads, the 143 are refused by `requires`
  and their devices fall back as before (8 to another bank definition,
  135 to the generic tier).

### 17.5 Generator results (herdsman-gen, zhc 26.130.0)

The generator is implemented in `faronov/zigbee-rs-definitions` (`generator/`,
TypeScript), next to the catalog CI, as 17.2 proposed. It records the zhc
calls like `measure.cjs`, translates extends, named converters, Tuya DP tables
and replayed `configure` functions, and counts a definition as fully
translated only if **every zhc expose** is claimed by a translated item
(stricter than 17.3, which classified by item kind). Results on 26.130.0
(2026-11-20), from its `coverage/COVERAGE.md`:

| Tier (achieved) | Definitions | Share |
|---|---:|---:|
| A generic declarative | 1 861 | 39.9 % |
| B Tuya declarative | 421 | 9.0 % |
| C with a vendor template (`hue_light` 582, `lumi`, `tuya` families) | 917 | 19.7 % |
| **Fully translated** | **3 199** | **68.6 %** |
| Partial (served on demand only) | 1 465 | 31.4 % |

Catalog built from it with the Python compiler (Rust `zdefc` pending): with
no vendor template in the hub yet, the 4 MB bank holds all 2 284 eligible
A+B and hand-written definitions in 231.6 KiB (index 41.8 KiB, string table
8.2 KiB, blocks 181.2 KiB); with all templates (projection) the 4 MB bank
holds the 2 344 most popular of 3 199 (cut at 2 issue mentions) in 255.9 KiB
and the 8 MB bank all 3 199 in 320.2 KiB. 256 shards total 3.0 MiB (largest
24.6 KiB). Formats fixed there: `docs/catalog-format.md`. The origin of a
generated definition is the v1 key `source` (`zhc devices/<file>.ts`, without
the zhc version and line, so a zhc bump does not change an unchanged
definition's revision or hash); version and line are in the YAML header
comment. Popularity excludes the 13 adapter definitions (`is_adapter` in
`popularity.py`).

## 18. Testing strategy

### 18.1 Golden tests from herdsman

For every generated definition the generator also emits test vectors:

- **Decode**: synthetic frames for every bound attribute / DP / command
  (boundary values: min, max, zero, invalid, negative) plus captured frames
  (18.2); run through zhc's `fromZigbee` converters in Node → expected
  `{property: value}`; run through the hub core (`hub-core` host build, the
  same Rust as on the S3) → entity states; compare after the key mapping.
- **Encode**: for every writable expose, values across its range; zhc's
  `convertSet` against the recording mock (17.1) → expected ZCL writes /
  EF00 frames; the hub's command path → frames; compare byte for byte.
- A definition only enters a bank if its vectors pass; failures appear in the
  coverage report as "translated but divergent".

### 18.2 Frame replay

- Corpus `tests/frames/<definition id>/*.jsonl`: one ZRHP indication per line
  (`EVT_APS_DATA_INDICATION` fields or `EVT_GP_FRAME` fields, hex payload) and
  the expected entity states/events after it.
- Sources: the hub's own capture mode (`devices/diagnostics` keeps the last 50
  frames; a debug setting logs all frames of one device), sniffer captures
  converted from pcap (802.15.4 + Zigbee decryption with the network key), and
  the user's existing devices.
- Replayed in host tests against the full device manager with a mock ZRHP
  link; also used as regression tests for interview and resolution (a captured
  interview reproduces the same resolution).

### 18.3 Format and language

- `zdefc` and the hub share one `zdef` crate (`no_std`): CBOR schema,
  verifier, interpreter. Round trip YAML → CBOR → YAML → CBOR is byte
  identical; hashes are stable across platforms (CI on x86_64 and on the
  Xtensa target through the host-tested crate).
- Expression property tests: random well-typed programs from the grammar,
  compiled, verified, executed against a reference interpreter (Python) with
  random inputs; results equal.
- Fuzzing (`cargo fuzz`): the CBOR decoder, the definition verifier and the
  bytecode verifier/interpreter with arbitrary bytes. Invariants: no panic, no
  allocation above the limits, the step bound holds. Implemented as the
  targets `zdef_bank`, `zcl_frame` and `zcl_engine` of `fuzz/`
  ([fuzz/README.md](../fuzz/README.md)), next to `zdef`'s deterministic
  fuzz-style tests in CI.
- Tuya EF00 codec vectors from zhc's `LIST_TUYA_DATAPOINT_VALUES` encoding;
  GP decoders reuse zigbee-rs' zigpy golden vectors.

### 18.4 Self-description and GP

- zigbee-rs side: host tests reading every chunk through the ZCL dispatcher;
  the build-time check that the hub verifier accepts the schema; a hash change
  after a settings change.
- Hub side: chunk loss and retry, a wrong hash, an oversize schema, a format
  version from the future.
- GP: `EVT_GP_*` sequences for unidirectional and bidirectional commissioning
  (result 3 then 2), decommissioning, Sink Table reconciliation after an NCP
  swap, the generic tier on the PTM 216Z and zigbee-rs MG22 switch/sensor
  frames; FlowerX GP with every combination of model bits (entity sets);
  BGT1 GP identical reports producing a state refresh each time; the
  `gp_unsecured` warning for level-0 commissioning.
- GP bindings (13.8): duplicate frames from two proxies give one command;
  no command before the target gave up the switch (no answer, an incomplete
  one, a late one, a refusal, a pairing it keeps); restart, restore,
  damaged and too large backups, a downgrade in between; cleanup over
  several pages.

### 18.5 Budgets in CI

The bank builder fails if a bank exceeds its partition size, a definition
exceeds 4 KiB, or an expression exceeds the verifier limits; it prints the
size table (definitions, strings, index) per run. The hub CI checks the app
against its slots: 4 MiB (8 MB) and 2 944 KiB (4 MB), and the updater
against the 4 MB table's 832 KiB (the safeboot layouts, docs/safeboot.md;
D24). The web page (`hub-web`, gzip as embedded) must stay within
48 KiB (49 152 B, `hub_web::PAGE_BUDGET`) in every image variant, each of
the tab modules it loads on demand (Catalog with the device definitions, the ZCL console,
Updates, the migration wizard, diagnostics) within its
`hub_web::MODULE_BUDGETS` entry, and the page with all of a variant's
modules within `hub_web::TOTAL_BUDGET` (77 KiB; 79 KiB,
`DEV_TOTAL_BUDGET`, in the developer edition, devtools; 81 and 83 KiB,
`REPORT_TOTAL_BUDGET` and `REPORT_DEV_TOTAL_BUDGET`, with the problem
reports, feature `report`, not in the 4 MB images); its tests build each variant
and fail above them. The budgets keep headroom above the largest variant
(about 6 KiB on the page, 7 KiB in all, 1 KiB per module; the policy is
in `crates/hub-web/src/lib.rs`): the image's slot is the hard limit.

### 18.6 Hardware

The plan (what has run is recorded in [compatibility.md](compatibility.md)
and the CHANGELOG). On the Thread BR board with the H2 NCP: one device per class (plug with
metering, bulb with color, Aqara sensor, Tuya TRV, Philips remote, IKEA
remote, IAS contact sensor, a zigbee-rs self-describing device, EnOcean or
Hue GP switch, zigbee-rs MG22 GPD sensor), interview to entities to commands,
catalog OTA with a forced failure and rollback. GP bindings: an MG22 GP
switch bound to a zigbee-rs combo light that ran it itself before, and to a
non-GP bulb, with the press-to-light latency
measured against the 150 ms budget (13.8).

## 19. Open questions

None. The questions of the drafts were decided on 2026-11-19 (D8–D21,
section 1). New questions will come from implementation and are tracked as
issues of `faronov/zigbee-rs-hub` and `faronov/zigbee-rs-definitions`.

## 20. Appendix: measured sizes of the examples

Measured with `zdefc measure definitions/examples` (Rust compiler,
2026-11-20; the first draft used the Python prototype, which produced the
same bytes without `requires`, see `zdef.md`). "CBOR" is the standalone form
with the description and the computed `requires`; "catalog form" is without
the description (and without shared-string references); "deflate" is the
catalog form deflated alone. Inside one bank block, the 13 examples take
2 971 B deflated together (228 B each on average); a signed bank of the 12
non-fragment examples is 3 898 B.

| File | Entities | YAML (no comments) | CBOR | Catalog form | Deflate | Longest expression |
|---|---:|---:|---:|---:|---:|---:|
| `innr-sp120.yaml` (plain ZCL, overrides only) | 0 | 466 | 156 | 123 | 114 | — |
| `gp-zigbee-rs-switch.yaml` | 1 | 559 | 181 | 181 | 160 | 2 |
| `philips-sml001-motion.yaml` (2 mfr attributes) | 2 | 724 | 257 | 238 | 211 | — |
| `gp-efektalab-bgt1.yaml` | 3 | 1 002 | 277 | 219 | 187 | — |
| `gp-zigbee-rs-sensor.yaml` | 4 | 1 361 | 320 | 278 | 224 | — |
| `zigbee-rs-selfdesc-thermometer.yaml` | 6 | 1 435 | 393 | 393 | 286 | — |
| `gp-enocean-ptm216z.yaml` | 4 | 1 637 | 480 | 437 | 229 | 15 |
| `gp-diyruz-flowerx.yaml` (3 conditional entities) | 8 | 2 313 | 529 | 494 | 329 | 25 |
| `tuya-ts0601-th-sensor.yaml` (24 mfr names) | 4 | 1 627 | 557 | 523 | 393 | — |
| `philips-rwl022-dimmer.yaml` (18 event types) | 1 | 1 218 | 570 | 545 | 351 | 16 |
| `aqara-rtcgq14lm-motion-p1.yaml` | 9 | 2 586 | 702 | 684 | 455 | 18 |
| `efekta-co2-smart-monitor.yaml` (14 settings) | 14 | 2 578 | 808 | 757 | 446 | — |
| `tuya-ts0601-trv-me167.yaml` (20 mfr names, 7 white labels) | 18 | 3 686 | 1 054 | 1 024 | 691 | 4 |

Observations:

- Simple devices land at 120–320 B, as targeted; settings-heavy and Tuya
  definitions grow with entities (~35–50 B per entity, mostly the key string)
  and manufacturer-name lists (7 B per packed Tuya name).
- Bank blocks compress well because keys, units and binding patterns repeat;
  the catalog-scale average (~83 B per definition, 17.3) is far below the
  examples' average because most real definitions are small (median A
  definition: 75 B of CBOR).
