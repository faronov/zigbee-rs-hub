**English** | [Русский](README.ru.md)

# boardc: RFC 0001 proof of concept

Research code for [RFC 0001: declarative board definitions](../../docs/rfc/0001-declarative-board-definitions.md).
**Not production code, and frozen:** `tools/boardc` and `boards/` are the maintained board compiler and registry (RFC 0001, PR 2 onwards). The PoC links hub-core as it was when the RFC was written (git rev `99fde27d`), so it keeps building as hub-core's types change. Its tests also read today's tree (build script, partition CSVs, release tables), so they may fail once those change. This is its own Cargo workspace (`[workspace]` in its
`Cargo.toml`), not a member of the repository's workspace. No firmware build and
no CI job uses it, and it does not change any firmware image.

```sh
cd research/boardc
cargo test                          # the claims below, as tests
cargo run -- list                   # boards, layouts, images
cargo run -- validate               # findings (errors / warnings / info)
cargo run -- inspect avatto-gw90    # the lowered BoardProfile and its pins
cargo run -- gen-rust               # golden/profiles.rs
cargo run -- gen-csv safeboot-16mb  # a partition table from its definition
cargo run -- plan sonoff-zbbridge-pr2-matter
cargo run -- schema                 # defs/schema/*.schema.json (generated)
```

The workspace requires Rust 1.97 (hub-core's `rust-version`). This PoC was tested with 1.98.

## What it shows

| Claim | Test (`tests/equivalence.rs`) |
|---|---|
| Lowering each of the 7 board files (`defs/boards`) gives exactly the shipped `hub_core::profile` constant, and every shipped profile has a file | `every_board_lowers_to_the_shipped_profile` |
| `golden/profiles.rs` is deterministic, committed and up to date. It compiles against hub-core, and its constants equal the shipped ones | `generated_source_is_committed_deterministic_and_equal` |
| The chip files hold the same pin facts as hub-core for every GPIO 0–63: `HostChip` capabilities, strapping, reserved and UART0 pins; octal-PSRAM pins as `is_reserved` has them; USB pins as `check()` refuses them; RMII data pins. Their Rust targets are the build script's | `chip_files_hold_the_host_chip_facts` |
| The layout files hold exactly the partition rows of the tree's CSVs: 7 of the 8 files, all but 0.5.0's interim lite table. Two of the 7 share one table. The layouts agree with hub-core's `layout::{safeboot16, lite}` constants, and the generated CSV parses back to the same table | `layout_files_hold_the_partition_tables` |
| The image files reproduce today's build inputs: for tbr-hub images, `tools/build-hub-firmware.sh`'s whole command (sdkconfig layering, target dir, full feature list); for gateway images, the crate's esp-idf-sys metadata and `hub-release.yml`'s build in the target dir; the updater's target dir and features; release id, firmware name and manifest features from `tools/release-images.py`; the app family from the sdkconfig | `images_reproduce_todays_build_inputs` |
| The ZBBridge-P PSRAM pins equal its image's sdkconfig | `the_zigbee_bridge_pro_psram_pins_are_its_sdkconfigs` |
| Validation catches pin conflicts, outputs on input-only pins, the GW90-TI PSRAM declared usable, one-sided flow control, PTA lines on driven pins, octal PSRAM on an ESP32, a layout that does not fit, octal PSRAM in a variant, LED sets without a driver, editions a board cannot run (PSRAM, chip, minimum flash), PSRAM resource profiles without PSRAM, and misaligned or overlapping partitions | `validation_catches_*`, `layout_checks` |
| Unknown keys, missing fields and bad enum values are refused | `malformed_files_are_refused` |
| The committed JSON Schemas are the generated ones (Taplo/VS Code read them through `#:schema`) | `committed_schemas_are_generated` |

## What it does not do

- It generates no sdkconfig fragment, no `release-manifest.json`, no CI matrix and no web flasher metadata.
- It touches no firmware crate. `golden/profiles.rs` is compared with hub-core but not used by it.
- It has not been run on hardware. The board files carry the profiles' own provenance (`sources`, `status`).
