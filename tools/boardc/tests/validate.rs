//! The registry is valid, and the validator refuses what it must (RFC 0001,
//! §13.1). Equality with the shipped `hub_core::profile` constants is the
//! next step (RFC 0001, PR 3).

use std::path::PathBuf;

use hub_boardc::model::*;
use hub_boardc::*;

fn here() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}
fn root() -> PathBuf {
    here().join("../../boards")
}
fn defs() -> Defs {
    Defs::load(&root()).expect("boards/ loads")
}

#[test]
fn the_shipped_definitions_have_no_errors() {
    let d = defs();
    // Something was read: an empty registry would validate too.
    assert!(!d.chips.is_empty() && !d.boards.is_empty() && !d.layouts.is_empty());
    let errors: Vec<_> = d
        .validate()
        .into_iter()
        .filter(|f| f.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

fn board(path: &str) -> String {
    std::fs::read_to_string(root().join("boards").join(path)).unwrap()
}

fn errors_of(d: &Defs, id: &str) -> Vec<String> {
    d.validate()
        .into_iter()
        .filter(|f| f.severity == Severity::Error && f.subject == id)
        .map(|f| f.message)
        .collect()
}

fn with_board(path: &str, edit: impl Fn(String) -> String) -> Defs {
    let mut d = defs();
    let b: Board = toml::from_str(&edit(board(path))).expect("parses");
    d.boards.insert(b.id.clone(), b);
    d
}

#[test]
fn validation_catches_wiring_errors() {
    // A pin used twice (the PR2's RX on its RTS line).
    let d = with_board("sonoff/zbbridge-pr2.toml", |t| {
        t.replace("rx = 18, rts = 15", "rx = 15, rts = 15")
    });
    assert!(
        errors_of(&d, "sonoff-zbbridge-pr2")
            .iter()
            .any(|e| e.contains("GPIO15 is used twice"))
    );
    // An output on an input-only pin (the HMG-01 Plus's TX on GPIO36).
    let d = with_board("hamgeek/hmg01-plus.toml", |t| {
        t.replace("host = { tx = 4, rx = 36 }", "host = { tx = 36, rx = 4 }")
    });
    assert!(
        errors_of(&d, "hmg01-plus")
            .iter()
            .any(|e| e.contains("GPIO36 cannot drive an output"))
    );
    // The GW90-TI's PSRAM declared usable: GPIO16 (its radio reset) becomes the PSRAM's chip select.
    let d = with_board("avatto/gw90-ti.toml", |t| {
        t.replace(
            "in_package = true, usable = false",
            "in_package = true, usable = true",
        )
    });
    assert!(
        errors_of(&d, "avatto-gw90")
            .iter()
            .any(|e| e.contains("GPIO16 belongs to flash/PSRAM"))
    );
    // Flow control on one side of the link only.
    let d = with_board("sonoff/zbbridge-pr2.toml", |t| {
        t.replace(", rts = \"GPIO11\", cts = \"GPIO12\"", "")
    });
    assert!(
        errors_of(&d, "sonoff-zbbridge-pr2")
            .iter()
            .any(|e| e.contains("one side of the link"))
    );
    // A PTA line on a driven pin.
    let d = with_board("sonoff/zbbridge-pr2.toml", |t| {
        t.replace("tx_line = 11", "tx_line = 14")
    });
    assert!(
        errors_of(&d, "sonoff-zbbridge-pr2")
            .iter()
            .any(|e| e.contains("PTA line GPIO14"))
    );
    // Octal PSRAM on a classic ESP32.
    let d = with_board("avatto/gw90-ti.toml", |t| {
        t.replace(
            "mode = \"quad\", in_package",
            "mode = \"octal\", in_package",
        )
    });
    assert!(
        errors_of(&d, "avatto-gw90")
            .iter()
            .any(|e| e.contains("octal PSRAM"))
    );
    // A layout bigger than the flash.
    let d = with_board("hamgeek/hmg01-plus.toml", |t| {
        t.replace(
            "layout = \"safeboot-lite-4mb\"",
            "layout = \"safeboot-16mb\"",
        )
    });
    assert!(
        errors_of(&d, "hmg01-plus")
            .iter()
            .any(|e| e.contains("needs 16 MB"))
    );
    // An octal PSRAM variant on a classic ESP32.
    let d = with_board("avatto/gw90-ti.toml", |t| {
        t + "\n[[variants]]\nid = \"x\"\ntitle = \"x\"\nflash_mb = 16\nlayout = \"safeboot-16mb\"\npsram = { size_mb = 8, mode = \"octal\", usable = true }\n"
    });
    assert!(
        errors_of(&d, "avatto-gw90")
            .iter()
            .any(|e| e.contains("variant x: octal PSRAM"))
    );
    // An LED set no hub driver handles.
    let d = with_board("avatto/gw90-ti.toml", |t| {
        t.replace("role = \"status\"", "role = \"zigbee\"")
    });
    assert!(
        errors_of(&d, "avatto-gw90")
            .iter()
            .any(|e| e.contains("no hub LED driver"))
    );
}

#[test]
fn malformed_files_are_refused() {
    // Unknown key (a typo is an error, not a silently ignored line).
    let t = board("sonoff/zbbridge-pr2.toml").replace("[buzzer]", "[buzzer]\nvolume = 3");
    assert!(
        toml::from_str::<Board>(&t)
            .unwrap_err()
            .to_string()
            .contains("unknown field `volume`")
    );
    // Missing required field.
    let t = board("sonoff/zbbridge-pr2.toml").replace(", pulse_ms = 20", "");
    assert!(
        toml::from_str::<Board>(&t)
            .unwrap_err()
            .to_string()
            .contains("missing field `pulse_ms`")
    );
    assert!(toml::from_str::<Board>(&t).is_err());
    // Wrong enum value.
    let t = board("sonoff/zbbridge-pr2.toml").replace(
        "active = \"high\"\ncolour = \"blue\"",
        "active = \"on\"\ncolour = \"blue\"",
    );
    assert!(toml::from_str::<Board>(&t).is_err());
}

#[test]
fn layout_checks() {
    let mut d = defs();
    let mut l = d.layouts["safeboot-16mb"].clone();
    l.partitions[3].offset = 0x1F_8000; // app slot overlapping the updater, not 64 KiB aligned
    d.layouts.insert(l.id.clone(), l);
    let e: Vec<_> = d
        .validate()
        .into_iter()
        .filter(|f| f.subject == "layout safeboot-16mb")
        .map(|f| f.message)
        .collect();
    assert!(
        e.iter().any(|m| m.contains("not aligned")) && e.iter().any(|m| m.contains("overlaps")),
        "{e:?}"
    );
}

#[test]
fn layout_numbers_that_overflow_are_findings_not_panics() {
    let mut d = defs();
    let mut l = d.layouts["safeboot-16mb"].clone();
    l.partitions[4].offset = 0xFFFF_0000;
    l.partitions[4].size = 0x2_0000;
    d.layouts.insert(l.id.clone(), l);
    assert!(
        d.validate()
            .iter()
            .any(|f| f.subject == "layout safeboot-16mb" && f.message.contains("past 16 MB"))
    );
    let mut b = d.boards["avatto-gw90"].clone();
    b.host.flash.size_mb = 4096;
    assert!(d.lower(&b).unwrap_err().contains("does not fit"));
}

#[test]
fn a_missing_registry_is_an_error() {
    let e = Defs::load(&root().join("no-such-dir")).unwrap_err();
    assert!(e.contains("no-such-dir"), "{e}");
}

#[test]
fn pta_and_present_pins_are_checked_against_the_chip() {
    // The S3's USB pins (the PR2's console), a flash pin, a GPIO the S3 lacks.
    for (pin, why) in [
        ("19", "the USB console"),
        ("28", "a flash pin"),
        ("22", "no such GPIO"),
    ] {
        let d = with_board("sonoff/zbbridge-pr2.toml", |t| {
            t.replace("tx_line = 11", &format!("tx_line = {pin}"))
        });
        let e = errors_of(&d, "sonoff-zbbridge-pr2");
        assert!(
            e.iter()
                .any(|m| m.contains("PTA tx_line") && m.contains(why)),
            "{pin}: {e:?}"
        );
    }
    // One GPIO for two PTA lines.
    let d = with_board("sonoff/zbbridge-pr2.toml", |t| {
        t.replace("tx_line = 11", "tx_line = 12")
    });
    assert!(
        errors_of(&d, "sonoff-zbbridge-pr2")
            .iter()
            .any(|m| m.contains("GPIO12 is both PTA"))
    );
    // Undriven hardware on an octal PSRAM pin of the PR2 (8 MB octal), and on a PTA line.
    let d = with_board("sonoff/zbbridge-pr2.toml", |t| {
        t.replace("pins = [2, 3]", "pins = [2, 35]")
    });
    assert!(
        errors_of(&d, "sonoff-zbbridge-pr2")
            .iter()
            .any(|m| m.contains("GPIO35") && m.contains("octal PSRAM"))
    );
    let d = with_board("sonoff/zbbridge-pr2.toml", |t| {
        t.replace("pins = [2, 3]", "pins = [2, 13]")
    });
    assert!(
        errors_of(&d, "sonoff-zbbridge-pr2")
            .iter()
            .any(|m| m.contains("GPIO13") && m.contains("is also PTA grant"))
    );
    // On the GW90-TI (PSRAM unusable) GPIO16 is no PSRAM pin; on the Dongle-M (in use) it is.
    let d = with_board("sonoff/dongle-max.toml", |t| {
        t + "\n[[present]]\nkind = \"test-pad\"\npins = [16]\n"
    });
    assert!(
        errors_of(&d, "dongle-m")
            .iter()
            .any(|m| m.contains("in-package PSRAM's chip select"))
    );
}

#[test]
fn committed_schemas_are_generated() {
    for (name, text) in schemas() {
        let p = root().join("schema").join(name);
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            text,
            "{name} is stale: cargo run -q --bin boardc -- schema"
        );
    }
}
