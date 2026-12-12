**English** | [Русский](0001-declarative-board-definitions.ru.md)

# RFC 0001: Declarative board definitions and data-driven firmware builds

| | |
|---|---|
| Status | **Accepted** (2026-12-09; decisions in §0), **being implemented**: PRs 2–8 merged (2026-12-09 to 2026-12-10), PR 9 in draft; see [Implementation status](#implementation-status-2026-12-12). This document: research and architecture; its citations stay at the baselines below. |
| Date | 2026-12-09 |
| Scope | `faronov/zigbee-rs-hub` (primary), `faronov/zigbee-rs`, `faronov/zigbee-rs-definitions` |
| Baselines | hub `99fde27db0c7d1afd0376ecba0a6d27f9c5ea563` (main, after #220); zigbee-rs `1700f4dc6ccc07bf893bab49594bd732c7a2f0b7` (master, after #78); zigbee-rs-definitions `c8650976211c4cd08234d9be0523f6568ad2c65a` |
| Appendices | [A: dependency map](0001/dependency-map.md); proof of concept: [`research/boardc/`](../../research/boardc/README.md) (definitions of all 7 shipped boards, 6 layouts and 4 images, plus 12 equivalence tests) |

**Labels.** Each statement about code carries one of these labels:
- **[I] Implemented**: current code, with a citation.
- **[P] Proposed**: this RFC's design.
- **[U] Unverified**: an assumption or a claim nobody has measured or run.
- **[PoC]**: implemented only in `research/boardc`, outside production.

**Citations.** A bare `path:line` points to zigbee-rs-hub at the baseline above. A `zigbee-rs:` prefix points to zigbee-rs and a `zrs-defs:` prefix to zigbee-rs-definitions, each at its baseline.

**Contents.** [Implementation status](#implementation-status-2026-12-12) ·
[0. Decisions](#0-decisions-2026-12-09) ·
[1. Executive summary](#1-executive-summary) ·
[2. Existing architecture](#2-existing-architecture-and-dependency-map) ·
[3. Duplication](#3-duplication-and-maintenance-problems) ·
[4. Alternatives](#4-alternatives) ·
[5. Recommended architecture](#5-recommended-architecture) ·
[6. Schema](#6-schema) · [7. Board examples](#7-concrete-board-examples) ·
[8. Repository structure](#8-repository-and-crate-structure) ·
[9. Board compiler](#9-board-compiler-and-build-pipeline) ·
[10. Host/NCP sharing](#10-hostncp-sharing-strategy) ·
[11. Compile-time vs runtime](#11-compile-time-vs-runtime-configuration) ·
[12. Backward compatibility](#12-backward-compatibility) ·
[13. Security and safety](#13-security-and-hardware-safety) ·
[14. Roadmap](#14-incremental-roadmap) ·
[15. Testing and HIL](#15-testing-and-hil-qualification) ·
[16. Open questions](#16-open-questions-and-non-goals) ·
[17. PR sequence](#17-sequence-of-small-independently-reviewable-prs) ·
[Final acceptance criterion](#final-acceptance-criterion-achievable)

---

## Implementation status (2026-12-12)

The registry and its compiler are in the tree: `boards/` (chips, boards,
layouts, images, generated `images.json` and `resources.json`; how to add
a board: [`boards/README.md`](../../boards/README.md)) and `tools/boardc`.
`research/boardc` is the frozen proof of concept. Progress against §17:

| PR (§17) | State | Pull requests |
|---|---|---|
| 1 RFC + PoC | merged | #222 |
| 2 `tools/boardc`, schema, validator, `boards/` | merged | #223 |
| 3 Equivalence gate | merged | #226 |
| 4 Profiles generated (`crates/hub-core/src/generated/profiles.rs`) | merged | #230 |
| 4a `pta` → `Pta { lines, enabled }` (decision Q5) | merged | #233 |
| 4b SLZB-06 split per radio (decision Q3): `slzb-06m`, `slzb-06mg24`, `slzb-06p7`, `slzb-06-cc2652p` | merged | #234 |
| — Link rates per radio firmware in the board file (decision Q4) | merged | #235 |
| 5 Image layer: GW90-TI end to end, then the gateway family and the S3 images | merged | #236, #239, #240 |
| 6 `release-images.py` reads `images.json` behind `--tables` | merged | #241 |
| 7 Release tables and the passport's board list from the registry | merged | #242, #243 |
| 7a Manifest field `hardware_tested` | merged | #245 |
| 7b (zigbee-rs) Flasher confirmation for `hardware_tested: false` | merged | faronov/zigbee-rs#93 |
| 8 Stack-gate inputs from `boardc` | merged | #247 |
| 9 sdkconfig board fragments | draft | #249 |
| 10a (zigbee-rs) `boards.json` UART wiring | merged | faronov/zigbee-rs#94, faronov/zigbee-rs#98 |
| 10, 11, 12, 13, 14 | not started | — |

§15.1 (the DIY lite proxy) was revised in #228. Its board file
(`boards/boards/diy/lite-proxy-h2.toml`) does not exist yet. The eWeLink
ZB-GW03 (#225, image `zrh-gw03`) came after the RFC's baseline; its board
file is `boards/boards/eachen/zb-gw03.toml`.

---

## 0. Decisions (2026-12-09)

The maintainer accepted the direction of this RFC and answered the open questions of §16 as follows. Where a decision changes a later section, that section is amended below.

| Q | Decision | Consequence |
|---|---|---|
| Q1 | The registry lives at **top-level `boards/`** in zigbee-rs-hub. | §8.1 as written. |
| Q2 | **Untested boards are gated as experimental in the web flasher.** This applies to GW90-TI, ZBBridge-P and HMG-01 Plus. | Today the flasher only shows a badge for `experimental` and `hardware_status` (`zigbee-rs:docs/flasher/index.html:644-649`); the hub manifest already sets `experimental: true` for these images (`tools/release-images.py:1009,1184,1340`). The new gate is an explicit "I understand this board is untested" confirmation before any install of an image whose board has `status = "untested"`. The gate is driven by a new manifest field `hardware_tested: false`, which comes from the registry. Delivery: one hub PR (the field) and one zigbee-rs PR (the gate), after PR 7 (§17). |
| Q3 | **Split SLZB-06 per radio now.** | The family becomes three board files, one per radio, e.g. `slzb-06m` (EFR32MG21, EZSP), `slzb-06mg24` (EFR32MG24, EZSP) and `slzb-06p7` (CC2652P7, ZNP). `firmware/slzb06` (EZSP) keeps building for the MG21 board. The hardware id changes from `slzb-06`, which changes the host name and setup SSID of an SLZB-06 running the hub. That is acceptable because the image has no release asset and the board is untested; the PR notes it. Delivery: PR 4b (§17). |
| Q4 | **Link rates stay in the board file** (`[link] line/fallback/boost`). | §5.3: no NCP-firmware policy layer. A board whose NCP firmware changes its defaults changes its board file. |
| Q5 | **`pta: bool` becomes `{wired, enabled}`** before draft PRs #21 and #54 land. | `BoardProfile::pta` becomes a small struct: `wired` is the hardware fact and `enabled` is the policy. The Thread BR board is `{wired: true, enabled: false}`, and so is the PR2, because no firmware enables PTA yet. The PoC's `state = declared/untried` is replaced by these two fields. Delivery: PR 4a (§17), right after the profiles are generated. |
| Q6 | **Merge the thin gateway crates later**, in phase 13. | PR 13 as written: `ZRH_IMAGE` selection first, then the merge. |
| Q7 | **No lite-class unit is in the lab.** The maintainer has an ESP32-DevKitC and a Waveshare ESP32-H2-Zero. | Plan in §15.1: the released `zrh-lite` on the DevKitC with the HMG-01 Plus's host pins, and the zigbee-rs ESP32-H2 NCP on the H2-Zero over UART at 460 800. Runtime board overrides adapt the rate and the reset drive. The proxy gets its own board file; its evidence is proxy evidence for the lite class (ZRHP), never `hil-qualified` for the HMG-01 Plus or the GW90-TI. ZNP, the TI loader and Ethernet stay uncovered. |
| Q8 | **zigbee-rs exports UART wiring in `tools/ncp-release/boards.json`.** | A zigbee-rs PR adds `wiring` (NCP UART, TX/RX, RTS/CTS pins, reset/boot lines where the NCP knows them). A test generates the field from the BSP constants so it cannot drift. Hub PR 11 then cross-checks `link.ncp.*` against the pinned snapshot. |
| Q9 | **Generated code is committed**, with a CI drift check (`cargo board check`). | §9.3 as written. |

---

## 1. Executive summary

1. **The structured core already exists.** [I] `hub_core::profile::BoardProfile` is plain `no_std` data with a host-side wiring check, plus `apply()` overrides at runtime (`crates/hub-core/src/profile.rs:481-516,1089-1216`). Seven shipped boards are `const` values (`profile.rs:519-889`). Resource limits are measured constants (`crates/hub-core/src/resources.rs:128-300`).
2. **Everything around that core is duplicated by hand.** [I] The image catalog, flash sizes, PSRAM modes, partition tables, feature sets, release board ids and firmware names are written again in:
   - `tools/build-hub-firmware.sh`
   - `tools/release-images.py`
   - `tools/passport.py` and `tools/release-notes.py`
   - 7 CI jobs and `hub-release.yml`
   - ~13 sdkconfig files
   - 8 partition CSVs, two of them with identical partition rows
   - `hub_core::layout`
   - two layout enums
   - the updater's board modules
   - per-image Rust `match`es that map boards to release ids (Appendix A).
3. Adding the GW90-TI touched **47 files** and the ZBBridge-PR2 **50**. Adding the PR2's Matter edition, with no new hardware, touched **23** (`git show --stat cb6d5425 ace8b318 e2b49b9c`).
4. **The hub has five identity namespaces.** [I] They are the hardware id, the release board id (which is the update channel), the firmware name, the NCP release board and the NCP `SYS_GET_INFO` board. They are mapped to each other by hand in at least 7 places. Some are user-visible: the hardware id becomes the mDNS name and the setup SSID (`crates/hub-core/src/dns.rs:148-156`).
5. **Recommendation** [P]: keep the typed Rust model and add a **declarative registry** in the hub repo (`boards/`, TOML validated by JSON Schema) with six layers: chips, boards, layouts, resource profiles, editions and images.
6. [P] A host-side **board compiler** (`tools/boardc`, run as `cargo board …`) validates the registry. It *generates committed artifacts*: Rust `const`s, partition CSVs, sdkconfig fragments, `images.json` for the Python release tools, and the CI matrices. CI checks that the generated files match the definitions.
7. [P] Firmware stays compile-time specialised (hybrid model C). It has no parser, reflection or extra RAM: the generated `const`s are the same values as today's.
8. [PoC] `research/boardc` reproduces **all 7 shipped `BoardProfile`s exactly**: the generated Rust compiles against hub-core and compares equal. It also reproduces the partition tables of the tree (7 of its 8 CSVs, all but 0.5.0's interim lite table), the chip pin facts of `HostChip` and today's build inputs for 4 images (the build script's full command or the release workflow's build, sdkconfig layering, updater target dir/features, release id, firmware name and manifest features). Its negative tests cover 18 classes of wiring, layout, image and file errors.
9. [P] **Backward compatibility is a hard rule.** Every identity string, partition offset, NVS key, signed-statement field and manifest field is preserved byte for byte. A migration PR that changes a generated artifact is rejected unless that is its explicit purpose.
10. [P] **Host/NCP sharing.** The hub owns gateway board files, including the NCP side of the link. zigbee-rs keeps its `no_std` BSP crates and remains the source of NCP release ids. A pinned snapshot of zigbee-rs's `boards.json` plus a consistency check replaces copying by hand. No new repository.
11. [P] Migration is **12 phases delivered as 14 small, independently revertible PRs** (§14, §17). The first PRs are designed to change no firmware byte; this is proved per PR by ELF/manifest comparisons [U until those PRs run them].
12. [P] **Realistic intermediate target:** for a board that reuses an existing *image family* (classic ESP32 gateway, S3 + H2), adding it takes one board file, one image file and one passport-evidence entry, plus docs, with no Rust, script or workflow edits.
13. **What the full target still needs.** It needs data-driven board selection in place of the `board-pr2` cfgs, board-specific UI strings and LED behaviour as data, and an updater module per chip family. Hardware with a new kind of driver (RTC, W5500, addressable LED) or a new chip always needs code. So does HIL evidence.
14. **Runtime "universal" firmware** [P] is feasible only *within* one chip × flash × PSRAM × layout family. It would build on the existing `run(&BoardProfile)` gateway entry. It is not recommended for commercial boards before phase 11.
15. **Main risks:** silent identity drift, generated sdkconfig changes, and the stale prose these tables would replace. The mitigations are byte-equivalence gates, ELF/size comparisons, and a representative HIL matrix instead of every combination.

## 2. Existing architecture and dependency map

### 2.1 Layers as implemented

| Layer | Where | What | Label |
|---|---|---|---|
| Chip facts | `profile.rs:78-150` `HostChip` (strapping, reserved, UART0, output/input capability, pulls, IDF target); `NcpChip` `:153-164` | Rust `match` arms; consumed by `check()` | [I] |
| Raw board pins | `crates/hub-core/src/board.rs:13-145` (Thread BR, `pr2`) | `i32` constants used **directly** by `firmware/bridge/src/lib.rs:15-20`, `uart.rs:35-45`, `h2.rs` and `firmware/hub/src/buzzer.rs:42` | [I] |
| Board profile | `profile.rs:481-516` `BoardProfile` with `NcpUart`, `NcpControl`/`NcpLoader`, `Ethernet`, `Led`, `Input`, `Console`, `Memory`/`FlashLayout`, `pta`, `uart_mux`, `buzzer`, `untested` | Seven `const`s (`:519-886`), `ALL`/`by_id` (`:889-895`) | [I] |
| Validation | `BoardProfile::check` `:1089-1142` (pins used twice, reserved pins, output/input capability, flow control without pins, console UART, loader without a reset line, missing pull-ups, PHY reset on the PSRAM CS); `straps` `:1148`; `is_reserved` `:1075`; `psram_cs_line` `:1065` | Unit tests per board (`:1218-1540`), including a cross-check against the ZBBridge-P sdkconfig (`:1292-1300`) | [I] |
| Runtime overrides | `BoardProfile::apply` `:1170-1216` (keys `tx rx rts cts reset reset_od baud flow fallback boost`); stored by the console `board set` (`firmware/gateway/src/console.rs:299-308`) under the settings key `board`, applied at boot with a button-held escape hatch (`firmware/gateway/src/lib.rs:198-215`) | Gateways only; the S3 hub has no equivalent | [I] |
| Resource profiles | `resources.rs:128-300` (`PSRAM`, `NO_PSRAM`, `LITE`, `LITE_ZNP`, `HOST`), device caps `:357-387` (measured) | Selected at boot by `firmware/espapp/src/resources.rs:12-21`: the `lite`/`lite-znp` features plus the PSRAM detected | [I] |
| Flash layouts | `crates/hub-core/src/layout.rs:40-58,304-349` (constants), `Layout` enum `:77-88`, boot check `:386-436`; separately `profile::FlashLayout` `profile.rs:431-458` | Two enums for one concept | [I] |
| Edition | Cargo features per crate (`firmware/hub/Cargo.toml:56-163`, `firmware/gateway/Cargo.toml:48-142`, `firmware/espapp/Cargo.toml:47-69`) | No edition entity: a feature set plus sdkconfig fragments plus a crate | [I] |
| Image | Thin crates `firmware/{donglem,slzb06,lite,lite-znp,gw90,zbbp}` each call `zrh_gateway::run(&PROFILE)` (`firmware/gw90/src/main.rs:10`, `donglem/src/main.rs:7`, `slzb06/src/main.rs:8`, `zbbp/src/main.rs:14`, `lite/src/main.rs:10-13`). `firmware/hub` selects with the `board-pr2` feature (`firmware/hub/src/board.rs:29-86`) | sdkconfig layering in each crate's `[package.metadata.esp-idf-sys]` (e.g. `firmware/gw90/Cargo.toml:29-32`), or by `ESP_IDF_SDKCONFIG_DEFAULTS` in `tools/build-hub-firmware.sh:82-137` | [I] |
| Updater (safeboot) | `firmware/safeboot/src/board/mod.rs:23-45`: the module is chosen by target cfg plus the features `board-pr2`, `board-gw90` and `board-zbbp`, with `compile_error!` combinations. Board id and `Rules` are in `s3.rs:48-86` and `lite.rs:35-79` | One ELF per board family | [I] |
| Release | `tools/release-images.py:99-350`: hand-written tables `LAYOUTS`, `PSRAM_VARIANTS`, `BOARDS`, `DONGLE`, `LITE`, `ZBBP`, `GW90`, `PR2` and `PR2_MATTER`, each with its own builder function | Writes `release-manifest.json` (schema 1), signed (`tools/sign-manifest.py`, `crates/hub-update/src/statement.rs:55-81`) | [I] |
| Passport | `tools/passport.py:153-185` re-projects every table of `release-images.py`; `tools/passport-evidence.json` holds evidence per board by hand | | [I] |
| CI | `.github/workflows/ci.yml`: one job per image family (`firmware` :432, `donglem` :585, `slzb06` :698, `lite` :775, `zbbp` :932, `gw90` :1038, `pr2` :1140) with hard-coded `CHIP`/`FLASH_SIZE`/`MAX_APP_BYTES` (e.g. `:741,1243`) and `jq` assertions on manifest fields (`:1252-1258`); `hub-release.yml:330-411` | | [I] |
| Stack gates | `tools/check-gateway-stacks.sh:60-80` reads `app_stack`/`http_stack` from `resources.rs` and stack constants from `firmware/gateway/src/*.rs` **with regular expressions** | | [I] |
| NCP side | `zigbee-rs:boards/esp-thread-br-h2` (`no_std` BSP; physical wiring only, `src/lib.rs:1-8`; features `rtscts-reserved-lines`, `zbbridge-pr2`), `zigbee-rs:products/esp32-zigbee-ncp` (UART defaults `src/transport.rs:46-59`), `zigbee-rs:tools/ncp-release/boards.json:1-46` (release boards), `esp_release.py:75-93` (layout/feature check) | | [I] |
| Web flasher | `zigbee-rs:tools/flasher_site.py` builds ESP Web Tools manifests from the hub's and the NCP's `release-manifest.json`, with a special Dongle Max flow (`:103,:324`) and `HOST_INSTALL_PARTS` (`:108`); `zigbee-rs:tools/check-esp-image-layout.py` checks image MMU layout against partition CSVs (`:41-58`) | | [I] |
| zigbee-rs-definitions | Zigbee *device* definitions as YAML plus JSON Schema (`zrs-defs:schema/zdef-v1.schema.json`, `zrs-defs:tools/validate.py`) | No gateway or NCP hardware; a precedent for "data + schema + generator" | [I] |

Appendix A lists the full parameter → origin → consumer map.

### 2.2 Reusable abstractions (keep them)

- [I] `BoardProfile` and its sub-types are `Copy` plain data: a good *target* type for generated code.
- [I] `check()`, `straps()`, `is_reserved()` and `psram_cs_line()` encode hard-won hardware knowledge: the D0WDR2-V3 PSRAM chip select, MTDI and strapping pins, input-only pads without pulls.
- [I] `NcpLoader` already models three NCP serial loaders, and `tibsl` checks the CCFG backdoor against the profile (`profile.rs:300-310`, `crates/hub-core/src/tibsl`).
- [I] `zrh_gateway::run(&'static BoardProfile)` (`firmware/gateway/src/lib.rs:164`) already accepts the board **as a runtime value**. The gateway firmware is profile-driven apart from its crate wrapper.
- [I] `layout::check` (`layout.rs:423`) refuses a table that does not belong to the detected flash size at boot.
- [I] `release-images.py` already imports `tomllib` (`tools/release-images.py:86`), so TOML input costs the Python tooling nothing.

### 2.3 Hardware code that genuinely needs dedicated drivers

[I] Examples:
- the Gecko XMODEM (`hub_core::gecko`), ESP ROM (`esprom`) and TI ROM (`tibsl`) loaders;
- RMII Ethernet with its two clock modes (`firmware/gateway/src/eth.rs`);
- the GPIO16 flash-bus-idle drive (`firmware/gateway/src/lines.rs:12-41`);
- the ZBBridge-P PSRAM reset wrapper (`firmware/zbbp/build.rs`, `firmware/safeboot/src/board/zbbp.rs:1-12`);
- the S3 USB PHY hand-back (`firmware/safeboot/src/board/s3_usb.rs`);
- the PR2's LED patterns and LEDC buzzer (`firmware/hub/src/board.rs:143-…`, `buzzer.rs`).

No declarative file replaces these. A board file can only *select* them.

## 3. Duplication and maintenance problems

| # | Problem | Evidence | Label |
|---|---|---|---|
| D1 | **The image catalog has at least 6 hand-written copies**: the build script, release tables, passport projection, release notes, CI jobs plus `jq` assertions, and the release workflow. The firmware and updater also map back to it. | `tools/build-hub-firmware.sh:40-64,79-142`; `release-images.py:99-350`; `passport.py:153-185`; `release-notes.py:75-79`; `ci.yml:432-1265`; `hub-release.yml:330-411`; `firmware/hub/src/resources.rs:58-76`; `firmware/gateway/src/safeboot.rs:32-38`, `update.rs:27-30`; `firmware/safeboot/src/board/s3.rs:52-64` | [I] |
| D2 | **Board selection by Cargo feature**: `board-pr2` in three crates, `board-gw90` and `board-zbbp` in safeboot, `proxy-dongle-m`, with `compile_error!` matrices. A new S3 board means a new feature in hub, bridge and safeboot plus new `cfg!` arms. | `firmware/hub/src/board.rs:29-86`; `firmware/bridge/src/uart.rs:35-45`; `firmware/safeboot/src/board/mod.rs:23-45`; `firmware/lite/src/main.rs:8-14` | [I] |
| D3 | **Identity namespaces mapped by hand**: the hardware id and the release id are the same string for 4 boards (`hmg01-plus`, `zbbridge-pro`, `avatto-gw90`, `sonoff-zbbridge-pr2`) and differ for 2 (`thread-br` → `thread-br-s3-hub-{4,8}mb[-devtools][-opi]`, `dongle-m` → `sonoff-dongle-max[-devtools]`). `slzb-06` has no release asset. The HMG-01 Plus has a second id, `hmg01-plus-znp`. Each mapping is hand-written code. | Appendix A.3 | [I] |
| D4 | **Partition data in three forms**: CSV (8 files; `firmware/hub/partitions-16mb.csv` and `firmware/gw90/partitions.csv` have identical rows and different comment headers), Rust constants, and Python/CI sizes. Two enums (`FlashLayout`, `layout::Layout`) and string ids name the same thing. | `layout.rs:40-58,304-349`; `profile.rs:431-458`; `release-images.py:107,124,250,PR2_CSV`; `ci.yml:741,1243` | [I] |
| D5 | **Pins outside the profile**: the bridge uses raw `board.rs` constants. The hub's button is a hard-coded `GPIO0` (the Thread BR profile has no button). The PR2 buzzer is read from `board::pr2`, not the profile. | `firmware/bridge/src/lib.rs:15-20`; `firmware/hub/src/net.rs:64-66`; `firmware/hub/src/buzzer.rs:42` | [I] |
| D6 | **Chip facts only in Rust `match` arms**: the Python release tools and CI cannot check pins, flash or PSRAM. | `profile.rs:78-150` | [I] |
| D7 | **Stack gates parse Rust source with regexes**: they depend on the source formatting (`N * 1024,`). They follow `..Self::X` and fail loudly when a value is missing, but they know only three profile names (`psram`, `no-psram`, `lite`; no `LITE_ZNP`). | `tools/check-gateway-stacks.sh:60-110` | [I] |
| D8 | **Version strings in 9 sdkconfig files** (`CONFIG_APP_PROJECT_VER="<firmware>-0.6.0"`) are bumped by hand each release. | `firmware/*/sdkconfig*` (grep `APP_PROJECT_VER`) | [I] |
| D9 | **Prose drifts from code**: the PR2 `radio` text in `release-images.py:327` still says "no flow control". The profile has RTS/CTS plus a 2 Mbaud boost since #206 (`profile.rs:853-861`). `hub-core/src/lib.rs:12-15` lists 4 of the 7 profiles. | as cited | [I] |
| D10 | **`pta` has inconsistent meaning and no consumer**: `true` on the Thread BR board ("wired"), `false` on the PR2 although wired the same way ("not tried"). No firmware reads it; draft PRs #21 and #54 would be its first users. | `profile.rs:504-505,556,878-880`; `grep '\.pta'` in `firmware/` finds nothing | [I] |
| D11 | **Board variants are implicit**: one Thread BR profile (8 MB / 2 MB nominal). The 4/8 MB × quad/octal variants exist only as `LAYOUTS × PSRAM_VARIANTS` in Python and as runtime detection. N16R8 runs the 8 MB layout. | `profile.rs:519-561`; `release-images.py:172-187`; `layout.rs:11` | [I] |
| D12 | **Cross-repo copies**: each side of the S3 ↔ H2 link is defined in a different repo. NCP release ids and `SYS_GET_INFO` board names are copied into `espncp.rs`. One TI image list serves three different TI boards, and only the runtime chip-ID check protects a CC2652P from a P7 image. | `zigbee-rs:boards/esp-thread-br-h2/src/lib.rs:10-41`; `crates/hub-app/src/espncp.rs:68-97`; `firmware/gateway/src/tiflash.rs:185`; `crates/hub-core/src/tibsl/mod.rs:262-290` | [I] |
| D13 | **Board-specific logic in the web flasher** of the other repo (Dongle Max flow). | `zigbee-rs:tools/flasher_site.py:103,324` | [I] |
| D14 | **Display and UI strings per board are `cfg!` branches** (setup page, link button, NCP names). | `firmware/hub/src/board.rs:61-86` | [I] |

**Assumptions preventing generic board support** [I]:
- Cargo features and `[package.metadata.esp-idf-sys]` are static per crate.
- The updater identifies its board by cfg.
- Release ids are computed from `(layout, dev, octal)` in Rust.
- CI jobs are written per family.

## 4. Alternatives

| | Alternative | Pros | Cons | Verdict |
|---|---|---|---|---|
| A0 | Status quo + more cross-check tests | Zero migration risk | Every new board still touches ~45 files. Tests only detect drift, they do not prevent it. | Baseline |
| A1 | **Rust-native only**: board crates or `const`s (embassy/esp-hal BSP style), `build.rs` emitting tables | Strong types; no new format | The Python release, passport, CI and flasher tooling still cannot read the data. It has to be re-exported anyway (`esp-hal` itself generates chip data from `esp-metadata` descriptions). Contributors must write Rust. | Rejected as the sole source |
| A2 | **TOML registry + host compiler generating committed artifacts** (Zephyr's "describe hardware, generate at build", ESPHome-like pin validation) | One source. Python reads it natively (`tomllib`). Rust reads it via serde. JSON Schema gives editor support (Taplo `#:schema`). Diffable and deterministic. No firmware runtime cost. | One new host tool. Generated files to keep in sync (a CI check). | **Recommended** |
| A3 | YAML with ESPHome-style `packages`/`!include`/`substitutions` | Familiar to ESPHome users, compact composition | Needs PyYAML (not in the stdlib), implicit merging, YAML typing pitfalls. Deep composition hides what a board really is. | Rejected (§6.1) |
| A4 | Zephyr-style devicetree (`.dts` + YAML bindings) | Mature model, overlays, revisions | Needs a DT toolchain (dtc, python-devicetree) for 7 boards. Overkill and alien to the codebase. | Borrow ideas (SoC/board split, bindings = schema, `board@rev`) only |
| A5 | **Universal runtime firmware** with Tasmota-style templates | One binary for many DIY boards | Every driver must be linked. Pin safety is checked only at runtime. Flash geometry, PSRAM mode and layout cannot change at runtime. Recovery from a wrong template is weak. | Only as a later, bounded option (§11) |
| A6 | Parse definitions in each firmware's `build.rs` | No committed generated code | Every ESP build depends on the parser. Build-time failures are harder to review. Reproducibility depends on build-script inputs. Cargo features still cannot be chosen from `build.rs`. | Rejected for phase 1. Possible later for board selection (§8.3) |

External references (verified to exist; summarised by the research step):
- ESPHome: per-variant pin specs `esphome/components/esp32/gpio_esp32*.py`, which warn on strapping pins and error on flash pins. The S3 octal-PSRAM pin warning depends on the `psram:` config. `add_idf_sdkconfig_option` collects sdkconfig options. Packages and substitutions provide composition. Docs: https://esphome.io/components/esp32/, https://esphome.io/components/psram/, https://esphome.io/components/packages/. Source: https://github.com/esphome/esphome/tree/dev/esphome/components/esp32.
- PlatformIO: one board JSON per variant (`build.mcu`, `upload.flash_size`, `arduino.memory_type`, `partitions`), overridden by `board_build.*`. Combinations are enumerated rather than composed: https://docs.platformio.org/en/latest/platforms/creating_board.html, https://github.com/platformio/platform-espressif32/tree/develop/boards.
- Zephyr: SoC `.dtsi` versus board `.dts`, with bindings as the schema. Devicetree is compiled to macros, with no runtime parsing. "Devicetree describes hardware, Kconfig configures software". Board revisions use `board@rev` in HWMv2: https://docs.zephyrproject.org/latest/build/dts/intro-input-output.html, https://docs.zephyrproject.org/latest/build/dts/dt-vs-kconfig.html, https://docs.zephyrproject.org/latest/hardware/porting/board_porting.html.
- Embedded Rust: esp-hal has no board crates; chip data comes from `esp-metadata` (https://github.com/esp-rs/esp-hal/tree/main/esp-metadata). probe-rs uses YAML chip targets (https://github.com/probe-rs/probe-rs/tree/master/target-gen). esp-idf-sys reads layered `ESP_IDF_SDKCONFIG_DEFAULTS` (https://github.com/esp-rs/esp-idf-sys/blob/master/BUILD-OPTIONS.md).
- ESP-IDF: partition CSV and `gen_esp32part.py`; sdkconfig defaults layering where later files win (https://docs.espressif.com/projects/esp-idf/en/stable/esp32/api-guides/build-system.html). ESP Web Tools manifest: https://esphome.github.io/esp-web-tools/.
- Tasmota templates: a runtime GPIO map on a universal binary. Pin safety is checked only at runtime and every driver is linked in (https://tasmota.github.io/docs/Templates/).

## 5. Recommended architecture

### 5.1 Principles [P]

1. **Separate facts from policy.** Chips and boards describe hardware. Layouts, resource profiles and editions are policy. *Images* bind them and own every identity.
2. **Compose, do not inherit.** A board refers to chips and a layout by id. An image refers to board, variant, edition, layout and resources by id. Revisions and variants are explicit lists. There are no `extends:` chains and no merge keys.
3. **Generate, commit, check.** `boardc gen` writes Rust/CSV/sdkconfig/JSON into the tree. CI runs `boardc check` (regenerate, then `git diff --exit-code`). Firmware builds never need `boardc`.
4. **The Rust types stay authoritative for semantics.** Generated code constructs today's `BoardProfile`, `Resources` stays measured Rust, and `check()` stays the hub's own check. The compiler calls it (the PoC links `hub-core` and calls `check()` directly).
5. **Fail closed.** Unknown keys, unknown ids, unknown revisions and unsupported hardware are errors. "Present but not driven" hardware must be *declared* as such (`[[present]]`).
6. **Byte equivalence before behaviour change.** Every migration step first reproduces today's artifacts exactly.

### 5.2 Layers and identities [P]

```
chips/       silicon facts (pins, strapping, flash/PSRAM pins, packages)   → validation
boards/      one physical board: host, NCP, link, Ethernet, LEDs, button,  → BoardProfile const
             buzzer, UART mux, PTA, present-but-undriven, variants, sources
layouts/     partition tables                                               → CSV, layout.rs consts, max_app
profiles/resources/  names for measured Resources consts (+ stack gate key) → selection, stack gates
profiles/editions/   feature sets + sdkconfig fragments + requirements      → feature lists, checks
images/      board × variant × edition × layout × resources                 → build plan, release-images
             + release board id, firmware name, updater, NCP targets,         tables, CI matrix, passport
             flasher behaviour, hardware status                               keys, flasher fields
```

| Identity | Owned by | Rule |
|---|---|---|
| Hardware id (`board.id`) | board file | Never renamed: it is the mDNS name and the setup SSID (`dns.rs:148-156`). Revalidated by `by_id` (`console.rs:302`). |
| Release board id = update channel key | image file | Never renamed: signed statements (`statement.rs:78`), the hub's update check, Home Assistant, passport. One image, one id. Editions that must not cross-update (Matter) get their own image, as `zrh-pr2-matter` does today. |
| Firmware name (app family) | image file | Prefix of `CONFIG_APP_PROJECT_VER`, used in safeboot `Rules.image`. Generated into the sdkconfig fragment; the version comes from `Cargo.toml`. |
| Release channel (`stable`/`prerelease`/`dev`) | release tag | Unchanged (`release-images.py:503`). |
| NCP release board / image ids | zigbee-rs | Referenced by the board's `ncp.firmware_targets` and checked against a pinned snapshot (§10). |

### 5.3 Where the link rates belong [P]

The UART line, fallback and boost settings depend on the **NCP firmware**, not only on the wiring. zigbee-rs's BSP already says so ("baud-rate policy … product decisions", `zigbee-rs:boards/esp-thread-br-h2/src/lib.rs:5-8`). To keep `BoardProfile` unchanged, phase 1 keeps them in the board's `[link]` table, as the PoC does. Once the image layer exists, they can move to an `ncp-firmware` policy referenced by the image (open question Q4).

### 5.4 Rationale

- The design keeps everything that encodes hardware knowledge (§2.2) and removes the copying (§3).
- It follows the pattern of Zephyr and ESPHome: hardware description generated at build time, policy separate, schema-validated. It avoids PlatformIO's variant-per-file explosion and Tasmota's runtime-only safety.
- It is achievable in small steps. The PoC already proves the representation of all current boards, so the risk is in plumbing, not modelling.

## 6. Schema

### 6.1 Format choice

| Criterion | TOML | YAML | JSON | Rust |
|---|---|---|---|---|
| Readability and comments | good, comments | good, comments | no comments | good for developers |
| Validation | JSON Schema (generated from the Rust types with `schemars`) + serde `deny_unknown_fields` | JSON Schema | JSON Schema | compiler |
| Editor support | Taplo / Even Better TOML via `#:schema` | yaml-language-server | native | rust-analyzer |
| Python stdlib | `tomllib` (3.11+, already used) | **no** (PyYAML) | `json` | no |
| Implicit typing pitfalls | few | `on`/`no`/octal surprises | few | none |
| Composition | explicit ids only | anchors / merge keys | none | modules |
| Cross-repo consumption | file or JSON export | file | file | crate dependency |
| Firmware memory | **none** (host only) | none | none | none |

**Choice** [P]: TOML for authoring, JSON Schema (generated) for editors and CI, and a JSON export (`images.json`) for the Python tools and GitHub Actions `fromJSON` matrices. [PoC] All 30 PoC files validate against the generated schemas with Python `jsonschema`. An extra key is refused by both serde and the schema.

### 6.2 Versioning [P]

- Every file has `schema = 1`. Additive optional fields keep the version.
- A breaking change bumps the version. The compiler then reads N and N−1 for one release, and `boardc migrate` rewrites files.
- The schema files are generated, never edited (`committed_schemas_are_generated` [PoC]).

### 6.3 Board file (summary of fields; full schema in `research/boardc/defs/schema/board.schema.json` [PoC])

| Field | Meaning |
|---|---|
| `id`, `name`, `vendor`, `model`, `revisions[]` | Identity. `id` is permanent. `revisions` lists the PCB markings the file describes. |
| `status` | `hil-qualified` \| `field-tested` \| `bring-up` \| `untested`. Lowers to `untested` and the ` (untested)` display suffix. |
| `sources[]` | Required: where each pin comes from (schematic, register reads, vendor firmware). |
| `host` | `chip`, `package`, `console`, `flash{size_mb,mode,freq_mhz}`, `psram{size_mb,mode,in_package,pins{cs,clk},usable,note}`, `layout` |
| `ncp` | `chip`, `part`, `flash_mb`, `firmware_targets[]`, `reset{gpio,active,drive,pulse_ms}`, `loader{kind=esp-rom\|gecko-uart\|ti-rom,…}` |
| `link` | `host_uart`, `host{tx,rx,rts,cts}`, `ncp{uart,tx,rx,rts,cts}` (NCP pin names), `line`, `fallback`, `boost` |
| `ethernet` | `kind=rmii{phy,mdc,mdio,clock,power,reset,phy_addr}` \| `w5500-spi{…}` |
| `leds[]` | `{role=status\|network\|zigbee\|red\|green\|blue, gpio, active, colour}`; the role combination must have a hub driver |
| `button`, `buzzer`, `uart_mux` | GPIO, active level, drive/pull |
| `pta` | host and NCP lines; `state = declared \| untried` (fixes D10) |
| `present[]` | Hardware that exists but is not driven (RTC, extra LEDs, test pads); its pins are checked against driven pins |
| `variants[]` | Module variants (`n4r2`, `n16r8`, …) with their own flash, PSRAM and layout |

### 6.4 Chip file

`gpio{output,input_only,strapping,flash,in_package_psram_cs,octal_psram,uart0,usb,rmii_data}`, plus `idf_target`, `rust_target` and `roles`. [PoC] The tests compare them with hub-core for every GPIO 0–63:
- output/input capability, pulls, strapping, reserved (flash + in-package CS), UART0, the IDF target and the RMII data pins against `HostChip`;
- `octal_psram` against `BoardProfile::is_reserved` on the 8 MB PR2 and the 2 MB Thread BR profile;
- `usb` against what `check()` refuses with a USB console.

The tests also check that `rust_target` appears in the build script. `roles` is checked only by the validator.

### 6.5 Layout, resource profile, edition and image files

[PoC] See `research/boardc/defs/{layouts,profiles,images}`. A resource-profile file deliberately holds **no numbers**: only `rust = "LITE"`, `stack_gate = "lite"` and `no_psram_build`. Capacities stay measured in Rust (`resources.rs:352-387`). They are never derived from nominal SRAM or PSRAM.

### 6.6 Revisions and variants [P]

- **Variants** (flash and PSRAM options of one PCB) are listed in one file. Each image names its variant. The Thread BR board's `n4r2 … n16r8` are an example [PoC].
- **Revisions** that change wiring get a separate board file with a new id (e.g. `slzb-06-mg24`, or `…-v2`). This makes the hardware id unique per wiring. Two revisions with the same wiring list both markings in `revisions`.
- Unknown revisions get no fuzzy matching (unlike Zephyr's closest-earlier revision rule). Runtime cannot know the PCB revision, so the build-time choice must be exact.
- The SLZB-06 family is the first candidate. One profile stands for MG21/MG24/CC2652 radios today (`profile.rs:617-620`), and the declarative form splits it.

## 7. Concrete board examples

All five required examples (and the other two shipped boards) are real files in the PoC. Lowered, each one is **identical** to the shipped `hub_core::profile` constant (`every_board_lowers_to_the_shipped_profile`, `generated_source_is_committed_deterministic_and_equal` [PoC]).

| Board | File | Notes |
|---|---|---|
| SONOFF ZBBridge-PR2 | [`defs/boards/sonoff/zbbridge-pr2.toml`](../../research/boardc/defs/boards/sonoff/zbbridge-pr2.toml) | Both sides of the link, PTA `untried`, the BL8563 as `present` |
| SONOFF Dongle Max | [`defs/boards/sonoff/dongle-max.toml`](../../research/boardc/defs/boards/sonoff/dongle-max.toml) | Stock layout, Gecko loader on the MTDI strap (a validation warning), RGB LED |
| HamGeek HMG-01 Plus | [`defs/boards/hamgeek/hmg01-plus.toml`](../../research/boardc/defs/boards/hamgeek/hmg01-plus.toml) | RX on input-only GPIO36 with a board pull, TI ROM backdoor DIO15 |
| AVATTO GW90-TI | [`defs/boards/avatto/gw90-ti.toml`](../../research/boardc/defs/boards/avatto/gw90-ti.toml) | PSRAM present but `usable = false`. Declaring it usable is an error, because GPIO16 then belongs to the PSRAM. |
| Espressif Thread BR | [`defs/boards/espressif/thread-br.toml`](../../research/boardc/defs/boards/espressif/thread-br.toml) | Five module variants; the W5500 checked but not driven |
| SONOFF ZBBridge-P, SMLIGHT SLZB-06 | `defs/boards/sonoff/zbbridge-pro.toml`, `defs/boards/smlight/slzb-06.toml` | External PSRAM pins (tested against `firmware/zbbp/sdkconfig.defaults:17-18`) |

**ZBBridge-PR2** (abridged; full file linked above):

```toml
#:schema ../../schema/board.schema.json
schema = 1
id = "sonoff-zbbridge-pr2"
name = "SONOFF Zigbee Bridge Pro Gen2 (ZBBridge-PR2)"
vendor = "sonoff"
model = "ZBBridge-PR2"
status = "field-tested"
sources = ["GPIO matrix and IO_MUX registers of a unit running the stock firmware …"]

[host]
chip = "esp32s3"
console = "tinyusb-cdc"
flash = { size_mb = 16, mode = "dio", freq_mhz = 80 }
psram = { size_mb = 8, mode = "octal", usable = true }
layout = "safeboot-16mb"

[ncp]
chip = "esp32h2"
part = "ESP32-H2 v1.2"
flash_mb = 2
firmware_targets = ["sonoff-zbbridge-pr2-h2-ncp"]
reset = { gpio = 7, active = "low", drive = "open-drain", pulse_ms = 20 }
loader = { kind = "esp-rom", boot = { gpio = 8, active = "low", drive = "open-drain" }, hold_ms = 100 }

[link]
host_uart = 1
host = { tx = 17, rx = 18, rts = 15, cts = 16 }
ncp = { uart = 0, tx = "GPIO24", rx = "GPIO23", rts = "GPIO11", cts = "GPIO12" }
line = { baud = 921600, flow = true }
fallback = { baud = 460800, flow = false }
boost = { baud = 2000000, flow = true }

[[leds]]
role = "network"
gpio = 5
active = "high"
colour = "blue"

[[leds]]
role = "zigbee"
gpio = 6
active = "high"
colour = "green"

[button]
gpio = 0
active = "low"
pull = "internal-up"

[buzzer]
gpio = 14
active = "high"

[pta]
host = { request = 12, grant = 13, priority = 10, tx_line = 11 }
ncp = ["GPIO0", "GPIO1", "GPIO2", "GPIO3"]
state = "untried"

[[present]]
kind = "rtc"
part = "BL8563"
bus = "i2c"
address = 0x51
pins = [2, 3]
```

**AVATTO GW90-TI**: the PSRAM case:

```toml
[host]
chip = "esp32"
package = "ESP32-D0WDR2-V3"
console = "uart0"
flash = { size_mb = 16, mode = "dio", freq_mhz = 40 }
psram = { size_mb = 2, mode = "quad", in_package = true, usable = false,
          note = "chip select GPIO16 is the CC2652's reset line: images are built without PSRAM and drive GPIO16 low only with the flash bus idle" }
layout = "safeboot-16mb"

[ncp]
chip = "cc2652"
part = "CC2652P"
reset = { gpio = 16, active = "low", pulse_ms = 100 }
loader = { kind = "ti-rom", boot = { gpio = 32, active = "low" }, dio = 15, hold_ms = 200 }
```

`boardc validate` [PoC] reports this as a *warning*: "unusable in-package PSRAM: GPIO16 (its chip select) is a driven line; images must be built without PSRAM and drive GPIO16 low only with the flash bus idle". Changing to `usable = true` is an *error* ("GPIO16 belongs to flash/PSRAM or the console").

**Image example** (`defs/images/zrh-pr2-matter.toml` [PoC]): the edition is the only difference from `zrh-pr2`, and the image has its own release id:

```toml
id = "sonoff-zbbridge-pr2-matter"
firmware = "zrh-pr2-matter"
board = "sonoff-zbbridge-pr2"
edition = "matter"
resources = "psram"
layout = "safeboot-16mb"
crate = "firmware/hub"
cargo_features = ["board-pr2", "mqtt", "advanced", "ota-store", "catalog-fetch", "matter-bridge"]
features = ["advanced", "board-pr2", "catalog-fetch", "matter-bridge", "mqtt", "ota", "ota-store"]
sdkconfig = ["firmware/bridge/sdkconfig.defaults", "firmware/hub/sdkconfig.defaults",
             "firmware/hub/sdkconfig.octal", "firmware/hub/sdkconfig.pr2", "firmware/hub/sdkconfig.matter"]
target_dir = "target-pr2-matter"
updater = { crate = "firmware/safeboot", features = ["board-pr2"], target_dir = "target-safeboot-pr2" }
```

In phase 7, `cargo_features` and `sdkconfig` become *derived* (edition + board + chip); they stay explicit in phase 1 to prove equivalence. `board-pr2` disappears from features in phase 9.

## 8. Repository and crate structure

### 8.1 Target layout [P]

```
boards/                          # data (hub repo, top level)
  README.md                      # how to add a board
  schema/*.schema.json           # generated
  chips/{esp32,esp32s3,esp32h2,efr32mg24,efr32mg21,cc2652}.toml
  boards/{espressif,sonoff,smlight,hamgeek,avatto}/*.toml
  layouts/*.toml
  profiles/resources/*.toml  profiles/editions/*.toml
  images/*.toml
  external/zigbee-rs-ncp-boards.json   # pinned snapshot (§10)
  generated/images.json          # for tools/*.py and CI (generated)
tools/boardc/                    # host crate, workspace member + default-member (like tools/hubctl)
crates/hub-core/src/profile.rs   # types, check(), apply() stay
crates/hub-core/src/generated/profiles.rs  # @generated consts, `include!`d by profile.rs
crates/hub-core/src/generated/layouts.rs   # @generated offsets/sizes
firmware/<crate>/sdkconfig.board.<image>   # @generated fragments (flash, PSRAM, app version)
firmware/<crate>/partitions*.csv           # @generated (same rows; the .bin byte-identical)
```

### 8.2 Wrapper crates [P]

They cannot be removed in the first phases. Cargo features and `[package.metadata.esp-idf-sys]` are static per crate, and CI/release reference crate paths and target dirs. They do become **empty shells** generated by `boardc`, until phase 9 replaces them with one bin per firmware family:
- `firmware/gateway` as a bin with `ZRH_IMAGE=<id>` read by its `build.rs`, which writes `const BOARD: &BoardProfile = &…` from the generated table;
- `firmware/hub` for S3 + H2.

### 8.3 Board selection without features [P, phase 9]

- `boardc plan` exports `ZRH_IMAGE` and `ESP_IDF_SDKCONFIG_DEFAULTS`. The latter is already how `build-hub-firmware.sh` overrides the crate metadata (`:82-137`). It also exports `--features` from the image's edition.
- `build.rs` (`cargo:rerun-if-env-changed=ZRH_IMAGE`) picks the generated `const`.
- `cfg!(feature = "board-pr2")` UI strings move to board-file fields such as `ui.setup_press = "the pinhole button"`. [P] The LED driver chooses its patterns by `Led` variant. Today `start_led` and its patterns are compiled only with `board-pr2` (`firmware/hub/src/board.rs:143-218`): it matches `Led::Pair`, but only inside that cfg.
- [U] Whether esp-idf-sys correctly rebuilds when only `ZRH_IMAGE` changes in a shared target dir is not measured. The plan keeps one target dir per image, as today.

## 9. Board compiler and build pipeline

### 9.1 Interface [P]

The recommended interface is a workspace host binary `tools/boardc` with a Cargo alias, the same model as `hubctl`. It is not an `xtask`, which would add a second convention. Root `.cargo/config.toml`: `[alias] board = "run -q -p hub-boardc --"`.

```
cargo board list                               # boards, images, layouts, status
cargo board validate [--strict]                # errors / warnings / info; --strict fails on warnings
cargo board inspect <board> [--variant v]      # lowered BoardProfile, pin map, straps
cargo board plan <image> [--json]              # crate, target, features, sdkconfig list, target dir, updater
cargo board gen                                # write every generated artifact
cargo board check                              # gen into a temp tree; fail on any diff (CI)
cargo board build <image> [--component app|safeboot|ncp]   # runs the plan (local convenience only)
cargo board matrix --json                      # CI matrix (images × checks)
```

`tools/build-hub-firmware.sh` stays as a thin wrapper (`--layout` names map to image ids) until phase 9, so CI and contributors keep their commands.

### 9.2 What it generates, and when

| Artifact | Phase | Replaces | Verification |
|---|---|---|---|
| `BoardProfile` `const`s | 3 | `profile.rs:519-886` literals | [PoC] value equality; [P] ELF `.rodata` + size-report equality |
| Layout constants + CSVs | 8 | `layout.rs:40-58,304-349`, 8 CSVs (7 tables) | [PoC] table equality; [P] `make-partition-table.sh` `.bin` byte equality |
| sdkconfig board fragments (flash size/mode/freq, PSRAM mode/pins, rev min, app version) | 7 | keys in ~13 files | [P] *effective* `sdkconfig` equality (ESP-IDF's generated `sdkconfig` in each target dir, diffed) |
| `images.json` (id, firmware, board, layout, flash, PSRAM, features, CSV, max_app, target dir, updater, web_install/usb_erase/connect, hardware status, NCP targets) | 5–6 | the tables in `release-images.py:99-350`, `passport.py:153-185`, `release-notes.py:75-79` | [P] `release-manifest.json` byte equality in the CI dry runs (`ci.yml:1250-1258` and the lite/gw90/zbbp/donglem equivalents) |
| CI matrix | 6 | per-family job duplication (only the image list and constants; jobs with unique steps stay) | [P] same jobs run, same gates |
| Safeboot board table (`board id`, `Rules`, NVS namespace, wired net) | 9 | `firmware/safeboot/src/board/{s3,lite}.rs` id/Rules code | [P] ELF equality per updater |
| Release-id mapping in firmware | 9 | `firmware/hub/src/resources.rs:58-76`, `firmware/gateway/src/safeboot.rs:32-38`, `update.rs:27-30` | [P] unit tests: every image's generated id equals the old function's output |
| Passport entries | 6 | the projection in `passport.py` (evidence stays hand-written: it is a record of what ran) | [P] `test_passport.py` |
| Docs board table | 6 | tables in `README.md`, `profile.rs:7-15`, `hub-core/src/lib.rs:12-15` | [P] generated section markers |
| Stack-gate inputs | 6 | the regex in `check-gateway-stacks.sh:60-80` | [P] `boardc` prints the profile's stacks as JSON |
| Web flasher metadata | 10 | nothing new: the manifest fields come from `images.json` | [P] `zigbee-rs:tools/test_flasher_site.py` against a dry-run manifest |
| NCP build targets | 10 | — (zigbee-rs keeps `boards.json`) | [P] consistency check (§10) |

### 9.3 Pipeline [P]

```
boards/**/*.toml ──boardc validate──▶ findings (CI: errors fail; warnings listed in the job summary)
        │
        └─boardc gen──▶ committed: hub-core/src/generated/*, firmware/*/sdkconfig.board.*, partitions CSV,
                         boards/generated/images.json, schema/*.json
                         CI: boardc check (regenerate + git diff --exit-code)
images.json ──▶ tools/build-hub-firmware.sh / boardc plan ──▶ cargo build (unchanged toolchain, caches)
            ──▶ tools/release-images.py (tables read from images.json; build logic unchanged)
            ──▶ release-manifest.json ──sign-manifest.py──▶ signed release (unchanged)
            ──▶ passport.py, release-notes.py, CI matrix (fromJSON)
```

### 9.4 What is retained [I → P]

`BoardProfile`, `check`, `straps`, `apply`, `is_reserved` and `psram_cs_line` are kept. So are the `Resources` constants and their tests, `layout::check`, and the image-building code of `release-images.py`, which only loses its tables. Also kept: `sign-manifest.py` and the statement format, the passport evidence file, every stack gate, size report and fuzz job, and the web flasher. **No YAML or TOML parser, reflection or allocation reaches firmware.** Generated code is the same `const` initialisers as today.

## 10. Host/NCP sharing strategy

| Option | Ownership | Cycles | Pinning / reproducibility | Verdict |
|---|---|---|---|---|
| (a) Definitions only in the hub | hub | none (hub → zigbee-rs already) | hub pins zigbee-rs `rev` (`Cargo.toml` `zigbee-zrhp`/`zigbee-gp` at `c8bda31f…`) | **Recommended for gateway boards** |
| (b) Shared definitions in zigbee-rs | zigbee-rs | hub reads zigbee-rs data: fine. zigbee-rs must never read hub data. | via the same pin | Good for NCP-only facts (already: `boards.json`) |
| (c) Shared Rust crate (`zigbee-rs-boards`) | unclear | risk: zigbee-rs NCP products depend on it while hub-core also does → version skew between two pins | crate versions | Rejected now: the shared surface is a few pins and ids |
| (d) Separate repo | new owner | none | third pin | Rejected: not justified for ~7 gateways (task constraint) |
| (e) Versioned generated artifacts | producer repo | none | artifact = release asset | Already used: NCP `release-manifest.json`, `boards.json` |

**Recommendation [P]:**
1. The hub's board file describes **both** ends of the host ↔ NCP link: pin names on the NCP side, `ncp.flash_mb`, `ncp.firmware_targets` and the loader.
2. zigbee-rs keeps its typed `no_std` BSPs (`zigbee-rs:boards/*`) and `tools/ncp-release/boards.json`. Its BSPs state the physical wiring in Rust because the NCP *firmware* needs it at compile time, as typed esp-hal pins, not data.
3. The hub keeps `boards/external/zigbee-rs-ncp-boards.json`, a verbatim copy of `zigbee-rs:tools/ncp-release/boards.json` at the pinned rev. It is updated by the same PR that bumps the zigbee-rs pin. `boardc validate` checks that:
   - every `ncp.firmware_targets` entry exists in the snapshot;
   - its `chip` matches the board's NCP chip;
   - flow control in the board's link implies an `rtscts…`/board feature in the target's `features`;
   - a `flash-2mb` layout implies `ncp.flash_mb == 2`.

   This is the check whose absence let D9 happen.
4. **Optional, later:** zigbee-rs adds `wiring` fields to `boards.json` (UART pins, RTS/CTS pins), generated from its BSP constants by a small test. The hub then cross-checks `link.ncp.*` against it. Both repos keep their own source; the check closes the loop.
5. **No dependency cycle.** No coordinated release is needed: a zigbee-rs change becomes visible to the hub only through the pin bump, as today.
6. Runtime compatibility stays where it belongs [I]. The checks are ZRHP `SYS_GET_INFO` capability bits (`zigbee-rs:zigbee-zrhp/src/msg/system.rs:11-54`), `espncp::Target.boards` names, release statements naming the NCP board (`crates/hub-app/src/espncp.rs:100-107`), the TI chip ID and flash size (`tibsl/mod.rs:262-290`) and Gecko GBL validation. A board file declares expectations; the device verifies them.

Constraints [I]:
- zigbee-rs BSPs are `no_std` with typed esp-hal peripherals (`zigbee-rs:boards/esp-thread-br-h2/Cargo.toml`), and Cargo features select wiring (`compile_error!` on conflicting features, `src/lib.rs:45-46`). A data file cannot replace these without a codegen step in zigbee-rs. That is possible but out of scope.

## 11. Compile-time vs runtime configuration

| Criterion | A. Board-specific images (today) | B. Universal runtime board selection | C. Hybrid (recommended) |
|---|---|---|---|
| Flash footprint | minimal (only the backend and drivers used) | all backends and drivers linked. [U] EZSP + ZNP + ZRHP together is not measured on the lite 2 880 KiB slot. | as A per image family |
| Internal RAM | minimal | larger tables, generic paths | as A |
| PSRAM | fixed at build (sdkconfig) | **cannot** be switched at runtime (ESP-IDF fixes SPIRAM mode at build; `release-images.py:167-171`) | build-time |
| Boot safety | pins correct from the first instruction (buzzer silent, UART mux, GPIO16 guard need the board before anything runs) | unknown board until NVS is read; strapping and pin defaults are a risk | build-time pins; runtime overrides only for NCP wiring (`apply`) |
| Driver init | static | dynamic | static |
| OTA compatibility | image ↔ release id 1:1 | one id for many boards: update targeting by board needs a runtime id | 1:1 |
| Safeboot compatibility | updater per family, fixed rules | updater must learn the board from NVS | as A |
| Recovery from invalid config | n/a; overrides have a button escape hatch (`firmware/gateway/src/lib.rs:198-208`) | needs a safe "no board" mode | as A + escape hatch |
| Commercial gateways | best | worse (no guaranteed pin state at boot) | best |
| DIY hardware | needs a build | best | **phase 11 option**: a generic image *per family* |
| Maintenance/testing | many images (made cheap by the registry) | one image, combinatorial runtime | images generated; tests per family |

**What must stay build-time** [P]:
- MCU architecture and Rust target;
- flash size, mode and frequency (bootloader header);
- PSRAM enabled/mode/pins (`CONFIG_SPIRAM*`, `CONFIG_D0WD_PSRAM_*`);
- the partition table;
- the edition's features (MQTT, Matter, lite);
- the backend set;
- the release id;
- the updater.

**What can be runtime** [I/P]:
- [I] the resource profile from the PSRAM detected;
- [I] NCP UART pins, rates, flow, reset line and open-drain (`apply` keys);
- [P] LED/button/buzzer pins and Ethernet PHY parameters within a family, if `apply` is extended *and* validated by the same `check()`.

**Can `apply()` be the foundation of a generic mode?** [P] Partly. It is already safe by construction:
- it validates the whole result with `check()`;
- it is all-or-nothing (`profile.rs:1170-1216`: the result is checked, then `*self = p` at `:1214`);
- it is stored only from the local console (`console.rs:299-308`);
- holding the button at boot ignores it (`lib.rs:198-208`).

A generic image (phase 11) would add three things:
- a profile *selection* (`board use <id>`) among the compiled-in profiles of the same family (the `ALL` table: no parsing);
- an extended override set;
- a boot mode that drives **no** pin until a profile is chosen.

Unsafe today, and therefore excluded:
- runtime flash geometry, PSRAM mode or partition layout;
- an S3 ↔ ESP32 switch;
- pins arriving over the network without the local button confirmation the API token flow already uses (`hub_core::link`).

## 12. Backward compatibility

**Rule [P]:** phases 1–8 must produce byte-identical firmware images and manifests for every existing image, or document each difference and qualify it. The following are preserved explicitly:

| Must not change | Where it lives [I] | Guard [P] |
|---|---|---|
| Release board ids (update channels), incl. `sonoff-zbbridge-pr2-matter` as its own channel | `release-images.py` ids; `firmware/hub/src/resources.rs:58-76`; `firmware/safeboot/src/board/s3.rs:52-64` | `images.json` golden test; generated mapping equals the old functions for every (layout, dev, PSRAM) |
| Firmware names / app families | sdkconfig `APP_PROJECT_VER`; safeboot `Rules.image` | effective-sdkconfig diff; `esptool image-info` app version checks already in CI (`ci.yml:743`) |
| Hardware ids → host names, setup SSIDs | `profile.rs` ids; `dns.rs:148-156` | `every_board_lowers_to_the_shipped_profile` (id equality) [PoC] |
| Partition offsets and sizes, bootloaders | CSVs, `layout.rs`, bootloader headers | `.bin` byte equality; the boot check `layout::check` unchanged |
| Safeboot recovery and handoff (NVS namespaces `hub`, `zrh`; keys) | `crates/hub-update/src/handoff.rs:23-48`; `firmware/safeboot/src/board/s3.rs:15`, `lite.rs:41`, `zbbp.rs:29` | untouched code |
| Signed manifests, Ed25519 keys, trust marker | `tools/sign-manifest.py`; `statement.rs:55-81`; `release-images.py:419-465`; `keys/` | untouched code; manifest byte equality in dry runs |
| NCP compatibility checks | `espncp.rs:68-107`, `tiflash.rs:185`, `ncp.rs:455`, `tibsl` | untouched; phase 10 adds data, not behaviour |
| Compatibility Passport evidence | `tools/passport-evidence.json` | evidence stays hand-written; only the board list is generated |
| Zigbee network data, frame counters, device registry, catalog, Wi-Fi settings, API tokens | `hubdata`, `files`, NVS (`docs/safeboot.md`) | layouts byte-identical; no storage format touched |
| Matter fabrics and endpoint mappings | NVS blobs via `firmware/hub/src/matter.rs:21-72` | NVS partition and keys unchanged; `zrh-pr2-matter` keeps its id |
| Web flasher installs | manifest format (`zigbee-rs:tools/flasher_site.py`) | manifest byte equality |
| Home Assistant integration | release id lookup (`release-images.py:337-338` prose) | id equality |

**Separate physical hardware identity from edition and channel identity.** The PR2 has one *board* (`sonoff-zbbridge-pr2`) and two *images* (`sonoff-zbbridge-pr2`, `sonoff-zbbridge-pr2-matter`). The string `sonoff-zbbridge-pr2` is both a hardware id and a release id; that coincidence is preserved, never relied on. Nothing in the architecture change forces a flash erase, re-pairing or Matter re-commissioning, because no stored byte changes.

## 13. Security and hardware safety

### 13.1 Validation rules [PoC = in `research/boardc`; I = in `check()` today; P = proposed]

| Rule | Severity | Status |
|---|---|---|
| Pin used twice (all driven and read lines, incl. RMII data, W5500) | error | I (`check`), PoC |
| Invalid GPIO number / input-only used as output / input on a missing pin | error | I, PoC |
| Flash, in-package PSRAM, octal PSRAM, console (UART0 or USB D-/D+) pins | error | I, PoC |
| Internal pull-up asked for on a pad without one | error | I, PoC |
| Flow control enabled without RTS and CTS | error | I, PoC |
| Flow lines described on one side of the link only | error | PoC |
| NCP UART on the console UART | error | I |
| Loader without a reset line | error | I |
| PHY reset on the D0WDR2-V3 PSRAM chip select | error | I |
| Driven line on the chip select of unusable in-package PSRAM (needs the flash-bus-idle drive) | warning | PoC (runtime guard I: `lines.rs`) |
| Flash-voltage strap (MTDI) driven | warning | I (`straps`), PoC |
| Download-mode / other strapping pins used | info | I, PoC |
| PTA lines or `present` hardware on driven pins | error | PoC |
| Octal PSRAM on a chip without it; in-package PSRAM with its own pins | error | PoC |
| Layout larger than the flash; misaligned (app 64 KiB, data 4 KiB) or overlapping partitions | error | PoC |
| Edition / resource profile incompatible with the board (PSRAM, chip, minimum flash) | error | PoC |
| LED role set without a hub driver | error | PoC |
| Unknown keys, ids, enum values; missing `sources` | error | PoC |
| `untested` board | warning; the release is marked experimental, never "stable" without passport evidence | PoC (warning) / P (gate) |
| Image larger than its slot (`max_app`) | error | I (`release-images.py`, `make-app-image.sh MAX_APP_BYTES`); P from `layouts/` |
| NCP firmware target unknown, wrong chip, flow/flash mismatch | error | P (§10) |
| NCP bootloader entry: TI backdoor `dio` and level match the radio image's CCFG | error at install | I (`tibsl::Plan::check`, `profile.rs:300-310`) |
| Ethernet RMII clock: `in-gpio0` conflicts with the download strap at reset (board must keep the oscillator off during reset) | warning | P (Dongle-M and SLZB-06 use it; [U] whether their oscillators are gated) |
| Reset polarity/drive: open drain only with active-low lines | error | P |
| Driver for a declared function not implemented | error (not silently ignored) | P (`present` is the only way to declare undriven hardware) |

### 13.2 Unknown revisions and user-provided pins

- **Unknown PCB revision** [P]: there is no fuzzy matching. A unit whose behaviour differs is a new board file with its own id and evidence. At runtime the hub cannot see the PCB revision. The existing escape hatches stay the safety net: the button-held boot ignores overrides, and the updater drives none of the S3 boards' pins (`firmware/safeboot/src/board/s3.rs:1-5`).
- **User-provided pins** [I]: these go only through `apply()` (console, validated, all-or-nothing). [P] A contributed board file is data reviewed in a PR and validated in CI, never fetched by a device. Releases are signed exactly as today. The registry adds no network-reachable input.
- **Supply chain** [P]: `boardc` uses `serde`, `toml`, `serde_json` and `schemars`, host only and locked by `Cargo.lock`. No new firmware dependency.

## 14. Incremental roadmap

| Phase | Files / crates | Benefit | Depends | Complexity | Regression risk | Automated tests | HIL | Rollback | Acceptance |
|---|---|---|---|---|---|---|---|---|---|
| 0 Inventory | this RFC, Appendix A | shared map | — | S | none | — | no | revert docs | RFC reviewed |
| 1 Schema + validator | `boards/` (copy of the PoC defs), `tools/boardc` (validate, inspect, schema), CI step `cargo board validate` | catches wiring errors before review | 0 | S | none (no output used) | PoC's 12 tests | no | drop the CI step | 7 boards valid; schemas generated |
| 2 Equivalence gate | `tools/boardc` test: lowered profiles == `hub_core::profile` | locks the data to today's values | 1 | S | none | value equality | no | revert | CI green |
| 3 Generate profiles | `crates/hub-core/src/generated/profiles.rs`, `profile.rs` `include!` | single source for pins | 2 | M | low (same values) | value equality + `boardc check` + ELF/size report unchanged for every image | no if ELF unchanged | revert the include | images byte-identical [U until measured] |
| 4 One board end-to-end | GW90-TI image file, generated release-id mapping for it | proves the image layer | 3 | M | low | manifest dry-run equality (`ci.yml` gw90 job) | no | revert | `release-manifest.json` identical |
| 5 Compare generated vs original | `images.json` for all images; `release-images.py` reads it behind a flag, compares, uses its tables | removes D1 for Python | 4 | M | medium (release path) | manifest equality per family in CI dry runs | no | flag off | all dry runs identical |
| 6 Remaining boards + projections | passport, release-notes, CI matrix, docs tables, stack-gate inputs from `images.json` | removes D1/D7/D9 | 5 | M | medium (CI) | `test_passport.py`, `test_release_images.py`, same CI gates | no | revert per tool | identical outputs |
| 7 sdkconfig fragments | `firmware/*/sdkconfig.board.*` generated (flash, PSRAM, pins, app version) | removes D8 and flash/PSRAM duplication | 6 | M | **medium-high** (ESP-IDF config) | effective `sdkconfig` diff per target dir = empty; image header checks | only if the effective sdkconfig differs | revert fragments | effective sdkconfig identical |
| 8 Partition consolidation | CSVs and `layout.rs` constants generated; `FlashLayout` and `layout::Layout` unified (one enum, alias kept) | removes D4 | 6 | M | medium (layout check) | `.bin` byte equality; `layout::check` tests | no if bytes equal | revert | `.bin` identical |
| 9 Safeboot + selection | generated board table for safeboot and the firmware release-id mapping; `ZRH_IMAGE`-driven board choice; `board-*` features become aliases, then removed; UI strings from board files | removes D2/D3/D14 | 8 | **L** | **high** (updater) | ELF diff explained; updater unit tests; rules table equality | **yes**: updater install + rollback on PR2, GW90 (or HMG-01 Plus) and Thread BR | keep the features as aliases for one release | updater behaviour identical on HIL |
| 10 Host/NCP shared definitions | `boards/external/zigbee-rs-ncp-boards.json`, consistency check; optional `wiring` export in zigbee-rs | removes D12 | 6 | S–M | low | check fails on a seeded mismatch | no | drop the check | the check passes at the current pin |
| 11 Generic runtime mode (optional) | gateway `board use <id>`, safe no-pin boot, extended `apply` | DIY boards without builds | 9 | L | high | override fuzzing (`fuzz/`), check tests | **yes** | feature-gated image only | separate image id; never replaces a vendor image |
| 12 Remove obsolete config | hand tables, duplicate CSV, `board-*` features, regex gates | less code | 9 | S | low | all of the above | no | revert | no hand-written duplicate left (Appendix A rows → 1 copy) |

## 15. Testing and HIL qualification

**Equivalence tests (per migration PR)** [P, partly PoC]:
1. Schema validation (serde + JSON Schema) and negative cases (PoC: 18 classes).
2. Deterministic codegen: run twice, compare; `boardc check` diff-free.
3. Existing vs generated profiles: value equality (PoC) and ELF `.rodata` / `size-report.py` equality per image.
4. Effective sdkconfig equivalence: diff ESP-IDF's resolved `sdkconfig` in each target dir before/after.
5. Partition table byte equivalence: `tools/make-partition-table.sh` output.
6. Firmware identity and build markers: `esptool image-info` app version (`ci.yml:743`), build marker (`release-images.py:612-656`).
7. Update channel compatibility: generated id == old mapping for every image and every (layout, dev, PSRAM) input.
8. Image size against the slot; static RAM (`size-report.py`); thread stacks (`check-hub-stacks.sh`, `check-gateway-stacks.sh`, `zrhp-stacks.sh`, unchanged gates).
9. Manifest generation and signing: dry-run `release-manifest.json` byte equality; `test_sign_manifest.py`.
10. Runtime heap: no change expected (same consts). The existing HIL heap checks (`Platform::heap`, #194) are rerun only when an ELF changes.

**Behavioural (HIL) checks**, only when an ELF or a generated artifact changes:
- GPIO safety: `pins` console at boot, buzzer silent, UART mux;
- NCP communication and reset/loader entry;
- joining and network restore;
- safeboot update and rollback;
- Matter commissioning and fabric persistence across an update (PR2 Matter image only).

**Representative HIL matrix** [P]: one unit per *class*, not per image.

| Class | Unit | Covers |
|---|---|---|
| S3 + H2 (ZRHP, USB console, octal PSRAM, 16 MB safeboot) | ZBBridge-PR2 (`field-tested`) | zrh-pr2, zrh-pr2-matter, tbr-hub logic |
| S3 + H2, 4/8 MB, quad PSRAM | Thread BR board (lab) | tbr-hub variants, bridge |
| ESP32 + MG24 EZSP, stock table | Dongle Max (`bring-up`) | zrh-donglem, the Gecko loader |
| ESP32 classic lite (ZRHP, no PSRAM) | **DIY lite proxy**: ESP32-DevKitC + ESP32-H2-Zero (§15.1; decision Q7). No HMG-01 Plus or GW90-TI is in the lab. | zrh-lite (the released image, with runtime overrides); not the ZNP images, the TI loader or Ethernet |

Config-only changes with byte-identical outputs need **no** HIL. A changed effective sdkconfig or ELF needs the HIL of its class. Compatibility Passport levels (`built`, `simulated`, `field-reported`, `hil-qualified`; `tools/passport-evidence.json:4-9`) stay the release gate and are never set by the generator.

### 15.1 DIY lite proxy for HIL (decision Q7, revised 2026-12-09)

**Hardware at hand.** An **ESP32-DevKitC** (classic ESP32) and a **Waveshare ESP32-H2-Zero**. No CC2652P7 module. The proxy therefore pairs the lite edition's host with **an ESP32-H2 running the zigbee-rs ZRHP NCP over UART**, instead of the HMG-01 Plus's CC2652P7.

**What it covers.**
- `zrh-lite`, the released image, unmodified: a classic ESP32 with 4 MB of flash and no PSRAM, the ZRHP backend over a UART, the lite resource profile with its device cap, heap and joining guard, Wi-Fi, the setup access point, the web UI and the API.
- The lite updater (`zrh-safeboot` for the classic ESP32): install and rollback.
- The NCP reset line, driven by the hub.
- The runtime board overrides (`board set …`, `BoardProfile::apply`) as the mechanism that adapts a released image to a proxy's wiring.

**What it does not cover.**
- The ZNP backend (`zrh-lite-znp`, `zrh-gw90`), which needs a TI radio running Z-Stack.
- The TI ROM loader path. The hub's radio-firmware update cannot be tested; the proxy's NCP is flashed through the H2-Zero's own USB.
- RMII Ethernet, unless a LAN8720 board is added (see §15.1 of the first revision: oscillator off, REF_CLK from GPIO17).
- The GW90-TI's GPIO16 PSRAM chip-select path.
- The 16 MB layout.

**Host firmware.** The released `zrh-lite` with the HMG-01 Plus profile. Wiring the proxy on the profile's host pins leaves one setting to override: the rate. The commands go to the hub's console on UART0, the DevKitC's USB:
```
board set baud=460800 reset_od=1
restart
```
- `baud=460800`: the H2 NCP's rate without RTS/CTS; the profile's is the CC2652P7 NCP's 115 200.
- `reset_od=1`: the H2-Zero's EN has its own pull-up and capacitor, so the ESP32 only pulls it low.

`apply()` checks the result against the ESP32's pins and refuses a bad one. Holding the button (GPIO35) at boot ignores the overrides, and `board clear` removes them. The firmware logs the board as the HMG-01 Plus, so evidence from the proxy is recorded as proxy evidence (below).

**NCP firmware.** The zigbee-rs ESP32-H2 NCP with UART transport on the H2's UART0 (TX GPIO24, RX GPIO23) and no RTS/CTS:
```
cargo build --release --no-default-features --features esp32h2,transport-uart,thread-br-h2
```
Run it in `examples/esp32-ncp` of zigbee-rs, without `rtscts-reserved-lines`. The image then starts at 460 800 with no flow control (`zigbee-rs:products/esp32-zigbee-ncp/src/transport.rs:46-59`). It reports the Thread BR board's name. The lite image does not check that name: `crates/hub-ncp/src/coord/status.rs:65` only reports it. Flash it through the H2-Zero's USB-C port. The released `thread-br-h2-ncp` image is the wrong one, because it expects RTS/CTS on H2 GPIO4/5.

**Wiring** (DevKitC ↔ H2-Zero, 3.3 V logic, common GND):

| ESP32 (DevKitC) | ESP32-H2-Zero | Function | Notes |
|---|---|---|---|
| GPIO4 | GPIO23 (U0RXD) | UART host TX → NCP RX | the HMG-01 Plus profile's TX |
| GPIO36 (SENSOR_VP) | GPIO24 (U0TXD) | UART host RX ← NCP TX | input only, no internal pull: add **10 kΩ to 3.3 V** so the line idles high while the H2 is in reset |
| GPIO16 | EN (CHIP_PU) | NCP reset, active low | driven open-drain (`reset_od=1`) |
| GPIO32 | — | the profile's TI bootloader line | **leave unconnected**. Wired to the H2's GPIO9 it would start the ESP ROM loader, which the hub's TI loader cannot talk to. |
| GPIO33 | — | the profile's UART-switch output | leave unconnected |
| GPIO35 | button → GND, 10 kΩ to 3.3 V | user button (setup page, link, override escape) | input only, no internal pull |
| GPIO14 | LED → 330 Ω → GND | status LED, active high | optional |
| GND | GND | | |
| (USB) | (USB-C) | power and flashing | power each board from its own USB. Alternatively feed the H2-Zero from the DevKitC's 3V3 pin; [U] whether that regulator also carries the H2's TX peaks is not measured. |

**Pins to avoid.** On the ESP32, the strapping pins 0, 2, 5, 12 and 15, and the flash pins 6–11. On the H2, the strapping pins GPIO8, GPIO9 and GPIO25, and the USB pins GPIO26/27.

If the DevKitC carries a **WROVER** (PSRAM), GPIO16 and GPIO17 belong to its PSRAM, and `zrh-lite` (a no-PSRAM build) must not drive them. Use other free pins and override them too, for example `board set reset=27 baud=460800 reset_od=1`; `apply()` refuses PSRAM and flash pins it knows. [U] Which module this DevKitC carries is not known; check the module's marking (WROOM-32/32E: no PSRAM).

[U] The H2-Zero's header must expose GPIO23, GPIO24 and EN. If EN is not broken out, the NCP reset cannot be wired. `apply()` refuses `reset=none` (the loader needs a reset line), so the proxy then runs the profile's GPIO16 into nothing. ZRHP still recovers an NCP by resync without a hardware reset, but reset tests are skipped.

**Registry.** The proxy gets a board file, `boards/boards/diy/lite-proxy-h2.toml`: `status = "bring-up"`, `ncp.chip = "esp32h2"`, the wiring above and a link at 460 800. It also gets a test: `HMG01_PLUS` with the documented overrides applied equals the proxy's lowered host side (UART pins, rate, reset line), so the instructions above cannot drift from the file. Evidence from the proxy is recorded in the passport as proxy evidence for the lite class with the ZRHP backend. It never makes the HMG-01 Plus or the GW90-TI `hil-qualified`.

**Checklist.**
1. Boot, and pins at reset (`pins`).
2. Overrides applied, and the escape hatch.
3. ZRHP session at 460 800.
4. NCP reset by the hub (`ncp reset`) and session recovery.
5. Form, join, interview, rejoin, network backup and restore.
6. Updater install and rollback.
7. Heap at the device cap (`Platform::heap`, #194) and the joining guard.
8. Setup access point and link button.

## 16. Open questions and non-goals

**Open questions for the maintainer.** All nine are decided; see §0 Decisions.
- **Q1.** Registry location: top-level `boards/` in the hub (recommended), or `crates/hub-core/boards/`?
- **Q2.** Should `untested` boards keep shipping as release assets (as GW90-TI, ZBBridge-P and HMG-01 Plus do), or should the registry gate them behind an "experimental" flag in the flasher?
- **Q3.** Should the SLZB-06 family be split per radio (`slzb-06m`, `slzb-06mg24`, `slzb-06p7`) now? It has no release asset, so ids are free.
- **Q4.** Should the link rates stay in the board file (phase 1) or move to an NCP-firmware policy referenced by the image?
- **Q5.** Should `pta` become `{wired, enabled}` before draft PRs #21/#54 land?
- **Q6.** Should phase 9 merge the thin gateway crates into one `firmware/gateway` bin selected by `ZRH_IMAGE`? This saves ~6 crates but changes CI paths and target dirs.
- **Q7.** Is a lite-class unit (HMG-01 Plus or GW90-TI) available for HIL? Phase 9 needs one.
- **Q8.** Should zigbee-rs export `wiring` in `boards.json` (§10, item 4)?
- **Q9.** Is the generated code committed (recommended) or produced in `build.rs`?

**Non-goals:**
- New boards.
- New drivers (BL8563, W5500, addressable LEDs).
- Runtime parsing on devices.
- Changing any identity, layout, NVS key or manifest field.
- Replacing zigbee-rs BSP crates.
- A new repository.
- Certifying Matter.
- Changing resource-profile values or measuring new caps.
- Tasmota-style universal firmware as the default.

## 17. Sequence of small, independently reviewable PRs

| PR | Phase (§14) | Title (proposed) | Content | Changes firmware bytes? |
|---|---|---|---|---|
| 1 | 0 | RFC 0001 + PoC (this PR, draft) | docs, `research/boardc` | no |
| 2 | 1 | `tools/boardc`: schema, validator, `boards/` for the 7 boards, CI `cargo board validate` | host crate + data + one CI step | no |
| 3 | 2 | Equivalence gate: definitions == `hub_core::profile` | test only | no |
| 4 | 3 | hub-core: profiles generated (`include!`), `boardc check` in CI | replaces literals with identical generated ones | **no** expected; the PR must show ELF/size equality [U until measured] |
| 4a | 3 | `pta` → `{wired, enabled}` in hub-core and the registry (decision Q5), before #21/#54 | hub-core type + data | no (no firmware reads `pta`) [U until ELF compared] |
| 4b | 3 | SLZB-06 split per radio (decision Q3): three board files; `firmware/slzb06` on the MG21 one | data + hub-core consts + firmware/slzb06 | yes for zrh-slzb06 only (its board id, hence host name and SSID); no release asset |
| 5 | 4 | Image layer: the GW90-TI end to end (`images/zrh-gw90.toml`, `boardc plan`, its generated release-id mapping), then all images; `build-hub-firmware.sh` cross-checked against plans | data + test | no |
| 6 | 5 | `release-images.py` reads `images.json` (flagged, compares with its tables) | tooling | no (manifest equality) |
| 7 | 6 | Tables removed from `release-images.py`, `passport.py`, `release-notes.py`; CI matrix and docs tables generated | tooling/CI | no |
| 7a | 6 | Manifest field `hardware_tested` from the registry (decision Q2) | tooling | no firmware change; the manifest gains a field |
| 7b (zigbee-rs) | 6 | Web flasher: confirmation gate for `hardware_tested: false` (decision Q2) | zigbee-rs `docs/flasher` | n/a |
| 8 | 6 | Stack-gate inputs from `boardc` (no regex) | tooling | no |
| 9 | 7 | sdkconfig board fragments generated (flash, PSRAM, pins, app version) | firmware config | **no** if the effective sdkconfig is identical, otherwise HIL |
| 10 | 8 | Layouts generated (CSV + `layout.rs` consts), one layout enum | hub-core + CSVs | no (`.bin` equality) |
| 10a (zigbee-rs) | 10 | `boards.json` exports UART wiring, generated from the BSP constants by a test (decision Q8) | zigbee-rs tooling | no |
| 11 | 10 | NCP consistency check against the zigbee-rs `boards.json` snapshot | data + check | no |
| 12 | 9 | Safeboot board table + firmware release-id mapping generated | firmware | possibly (HIL on 3 classes) |
| 13 | 9 | `ZRH_IMAGE` board selection; `board-pr2`/`board-gw90`/`board-zbbp` become aliases; UI strings from board files | firmware | yes (HIL) |
| 14 | 12 | Remove aliases, duplicate CSV and obsolete tables | cleanup | no |

Phase 11 (the optional generic runtime mode) is not in this sequence. It would get its own RFC once PR 13 has landed.

## Final acceptance criterion: achievable?

**Fully, today: no.** These constraints prevent it:
1. **Static Cargo/esp-idf-sys metadata.** A new image needs either a crate or env-driven selection (phase 9). Until then, every new image adds a 3-file wrapper crate. `boardc` could generate it once the image layer exists (PR 5), but the files remain.
2. **Board-specific code paths behind `cfg!`.** Examples are the PR2 LED patterns, the setup/link UI strings (`firmware/hub/src/board.rs:61-86`) and the updater's per-family modules (`firmware/safeboot/src/board/mod.rs`). They must become data or per-`Led`-variant code first.
3. **New hardware kinds need drivers.** A board needing an RTC, W5500, addressable LED, a new Ethernet PHY, a new NCP loader or a new chip (ESP32-C6/P4/S31, integrated 802.15.4) needs code by definition.
4. **The NCP firmware for new wiring is a zigbee-rs build** (cross-repo).
5. **HIL evidence and docs** are manual by nature.

**Realistic intermediate target (after PR 11, before the safeboot work):** for a board in an existing image family whose hardware is already supported, the following hand-written files suffice:
- one board file;
- one image file (or a reuse of an existing image with a `variant`);
- one passport-evidence entry;
- docs.

Everything else is generated: the Rust profile, release tables, CI matrix, layouts and sdkconfig fragments. One thin wrapper crate (generated) remains, as does one `cfg` line in the updater for a new *updater family* only. **After PR 13** the wrapper crate and the `cfg` line go away for the two existing families. That meets the criterion for "already supported components", except for board-specific UI wording, which becomes a board-file field.

---

*Method:* this RFC rests on two kinds of evidence:
- reads of the cited files at the baselines above, with line numbers verified for the central claims (profile, resources, layout, build script, release tables, safeboot, gateway selection) and spot-checked in the others;
- `git show --stat` of the board commits, and the PoC's tests (`cd research/boardc && cargo test`, 12 passed with Rust 1.98).

No hardware was used. Statements about binary identity in later phases are **[U]** until those PRs measure them.
