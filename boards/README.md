**English** | [Русский](README.ru.md)

# Board registry

This directory holds declarative definitions of the hardware the hub runs on ([RFC 0001](../docs/rfc/0001-declarative-board-definitions.md)). It is plain TOML, read on the host by the board compiler (`tools/boardc`). No firmware reads it at runtime.

```
boards/
  schema/       JSON Schemas of the files below (generated: `cargo run -q --bin boardc -- schema`; never edit)
  chips/        silicon facts: GPIO capabilities, strapping pins, flash/PSRAM pins
  boards/<vendor>/<board>.toml   one physical board: host, NCP, the link between them,
                Ethernet, LEDs, button, buzzer, UART switch, PTA, hardware present but not
                driven, module variants, and where every pin comes from
  layouts/      partition tables
  images/       release images: one firmware build for one board (release id = update channel,
                firmware name, edition, manifest texts, crate, target dir, sdkconfig list, updater)
  generated/    images.json: every image resolved against its board, chip and layout, for the
                release tools and CI; resources.json: hub-core's resource profiles' task stacks, for
                the stack gates; sdkconfig/*.defaults: each image's board fragment, the flash, PSRAM
                and chip revision settings, last in its sdkconfig list (generated:
                `cargo run -q --bin boardc -- gen`; never edit)
```

## Commands

Run these from the repository root (`boardc` is a host crate of the workspace, `tools/boardc`):

```sh
cargo run -q --bin boardc -- list                 # boards, layouts and images
cargo run -q --bin boardc -- validate             # findings; exit 1 on an error (--strict: also on a warning)
cargo run -q --bin boardc -- inspect thread-br    # the BoardProfile a board lowers to, its pins, its check
cargo run -q --bin boardc -- plan avatto-gw90     # how an image is built and released (--json: its images.json entry)
cargo run -q --bin boardc -- schema               # regenerate boards/schema after changing tools/boardc/src/model.rs
cargo run -q --bin boardc -- gen                  # regenerate hub-core's profile constants and boards/generated/images.json
```

CI runs `validate`, `schema --check`, `gen --check` and the compiler's tests.

## Rules

- **Ids are permanent.** A board's `id` is its hardware id. The hub derives its host name and setup access point from it (`zrh-<id>-xxxx`), so a released board's id is never renamed. A board whose wiring changes in a new PCB revision gets a new file with a new id.
- **Every pin has a source** (`sources`): a schematic, register reads of a unit, or the vendor's firmware. `status` says how far that is proven: `hil-qualified`, `field-tested`, `bring-up` or `untested`.
- **Undriven hardware is declared, not omitted.** Put an RTC, an extra LED or a test pad that no firmware drives under `[[present]]`. The validator then checks its pins against the driven ones.
- **Release ids and firmware names are permanent too.** An image's `id` is its update channel (the hub's update check and its updater look it up); its `firmware` is the app version's prefix (`zrh-gw90-<version>`) and the release assets'. Images of one board may share a firmware name (an edition, a PSRAM mode); another board's images never do. An image of a board that is not `hil-qualified` or `field-tested` must be `experimental`. Its release manifest entries say `"hardware_tested": false` (RFC 0001 decision Q2): the web flasher asks before it installs them.
- **Unknown keys are errors.** Editors that read the `#:schema` line (Taplo / Even Better TOML) show the schema while you type.

## Status

No firmware reads these files, at build time or at runtime: `boardc gen` writes what the firmware uses from them, and the generated files are committed. `tools/boardc/tests/equality.rs` checks that the registry and the shipped data agree:
- every board lowers to exactly its `hub_core::profile` constant;
- the chip files hold `HostChip`'s facts;
- the layouts are the tree's partition CSVs and hub-core's layout constants.

`hub_core::profile`'s constants are generated from the board files (`crates/hub-core/src/generated/profiles.rs`).

Every released image has an image file (the Thread BR board's six, the ZBBridge-PR2's two, the AVATTO GW90-TI's, the HMG-01 Plus's two, the Zigbee Bridge Pro's, the eWeLink ZB-GW03's, the Egony S3-MG21's two, the SONOFF Dongle-MP10's and the Dongle Max's two). `tools/release-images.py` takes its release tables from `generated/images.json` (`tables_from_images`; `passport.py` and `release-notes.py` read them through it). `tools/boardc/tests/images.rs` checks each image against its crate (package, binary, sdkconfig list, profile), its effective sdkconfig (app version, flash size, mode and frequency, PSRAM and its mode, minimum chip revision), `tools/build-hub-firmware.sh` (`tools/test_hub_build.py` runs it, with a stand-in cargo, for every image it builds and every updater) and the workflows (release builds and their features, target dirs, slot sizes); `tools/test_release_images.py` checks the tables derived from `generated/images.json` and the manifest entries `release-images.py` writes from them.

When you change a profile, a partition CSV, a board or image file, or a release table, change its counterpart in the same PR. RFC 0001 §17 lists the next steps.

## Changing a type the generator writes

`tools/boardc` links hub-core, and hub-core includes `crates/hub-core/src/generated/profiles.rs`. When a `BoardProfile` field's type changes, the stale generated file stops hub-core from compiling, and so `boardc` too. Edit the generated file just enough to compile (for example, give the new field a placeholder value), then run `cargo run -q --bin boardc -- gen`. It rewrites the file from the board files. CI's `gen --check` fails until the generated file matches the board files.
