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
```

## Commands

Run these from the repository root (`boardc` is a host crate of the workspace, `tools/boardc`):

```sh
cargo run -q --bin boardc -- list                 # boards and layouts
cargo run -q --bin boardc -- validate             # findings; exit 1 on an error (--strict: also on a warning)
cargo run -q --bin boardc -- inspect thread-br    # the BoardProfile a board lowers to, its pins, its check
cargo run -q --bin boardc -- schema               # regenerate boards/schema after changing tools/boardc/src/model.rs
```

CI runs `cargo run -q --bin boardc -- validate`, `cargo run -q --bin boardc -- schema --check` and the compiler's tests.

## Rules

- **Ids are permanent.** A board's `id` is its hardware id. The hub derives its host name and setup access point from it (`zrh-<id>-xxxx`), so a released board's id is never renamed. A board whose wiring changes in a new PCB revision gets a new file with a new id.
- **Every pin has a source** (`sources`): a schematic, register reads of a unit, or the vendor's firmware. `status` says how far that is proven: `hil-qualified`, `field-tested`, `bring-up` or `untested`.
- **Undriven hardware is declared, not omitted.** Put an RTC, an extra LED or a test pad that no firmware drives under `[[present]]`. The validator then checks its pins against the driven ones.
- **Unknown keys are errors.** Editors that read the `#:schema` line (Taplo / Even Better TOML) show the schema while you type.

## Status

These files are checked, but the firmware does not use them yet. `hub_core::profile` still holds the shipped constants. RFC 0001 §17 lists the next steps: first an equality test against those constants, then generated constants.
