//! The registry is valid, and the validator refuses what it must (RFC 0001,
//! §13.1). Equality with the shipped `hub_core::profile` constants is the
//! next step (RFC 0001, PR 3).

use std::path::PathBuf;

use hub_boardc::model::*;
use hub_boardc::*;
use hub_core::profile as hp;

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

fn findings_of(d: &Defs, subject: &str, severity: Severity) -> Vec<String> {
    d.validate()
        .into_iter()
        .filter(|f| f.severity == severity && f.subject == subject)
        .map(|f| f.message)
        .collect()
}

fn has(list: &[String], what: &str) -> bool {
    list.iter().any(|m| m.contains(what))
}

#[test]
fn each_variant_is_checked_with_its_own_psram() {
    // GPIO35 is free with the Thread BR profile's 2 MB quad PSRAM and an
    // octal PSRAM pin on the N4R8, N8R8 and N16R8 modules.
    let d = with_board("espressif/thread-br.toml", |t| {
        t + "\n[[present]]\nkind = \"test-pad\"\npins = [35]\n"
    });
    let e = errors_of(&d, "thread-br");
    for v in ["n4r8", "n8r8", "n16r8"] {
        assert!(
            has(
                &e,
                &format!(
                    "variant {v}: GPIO35 of the test-pad (present, not driven): an octal PSRAM pin"
                )
            ),
            "{v}: {e:?}"
        );
    }
    assert!(
        !e.iter()
            .any(|m| m.contains("n4r2") || m.contains("n8r2") || m.starts_with("GPIO35")),
        "{e:?}"
    );
    // A driven line there (the W5500's INT): hub-core's check refuses it on the octal variants only.
    let d = with_board("espressif/thread-br.toml", |t| {
        t.replace("int = 39", "int = 35")
    });
    let e = errors_of(&d, "thread-br");
    assert!(
        has(
            &e,
            "variant n8r8: BoardProfile::check: GPIO35 belongs to flash/PSRAM"
        ),
        "{e:?}"
    );
    assert!(
        !has(&e, "variant n8r2") && !e.iter().any(|m| m.starts_with("BoardProfile::check")),
        "{e:?}"
    );
    // A PTA line too.
    let d = with_board("espressif/thread-br.toml", |t| {
        t.replace("tx_line = 11", "tx_line = 33")
    });
    assert!(has(
        &errors_of(&d, "thread-br"),
        "variant n4r8: PTA tx_line on GPIO33: an octal PSRAM pin"
    ));
}

#[test]
fn board_header_and_chip_roles() {
    let d = with_board("sonoff/zbbridge-pr2.toml", |t| {
        t.replace("schema = 1", "schema = 2")
    });
    assert!(has(
        &errors_of(&d, "sonoff-zbbridge-pr2"),
        "schema 2 (this compiler reads 1)"
    ));
    let d = with_board("avatto/gw90-ti.toml", |t| {
        let start = t.find("sources = [").unwrap();
        let end = start + t[start..].find("]\n").unwrap() + 2;
        format!("{}sources = []\n{}", &t[..start], &t[end..])
    });
    assert!(has(&errors_of(&d, "avatto-gw90"), "no sources"));
    let d = with_board("sonoff/zbbridge-pr2.toml", |t| {
        t.replace("chip = \"esp32s3\"", "chip = \"esp32h2\"")
    });
    assert!(has(
        &errors_of(&d, "sonoff-zbbridge-pr2"),
        "host chip \"esp32h2\" is not a host chip"
    ));
    let d = with_board("sonoff/zbbridge-pr2.toml", |t| {
        t.replace("chip = \"esp32h2\"", "chip = \"esp32\"")
    });
    assert!(has(
        &errors_of(&d, "sonoff-zbbridge-pr2"),
        "NCP chip \"esp32\" is not an NCP chip"
    ));
}

#[test]
fn lowering_failures_are_errors() {
    // An unknown layout.
    let d = with_board("avatto/gw90-ti.toml", |t| {
        t.replace("layout = \"safeboot-16mb\"", "layout = \"nope\"")
    });
    assert!(has(
        &errors_of(&d, "avatto-gw90"),
        "unknown layout \"nope\""
    ));
    // Chips the registry knows and hub-core's profile does not.
    let mut d = defs();
    let mut h = d.chips["esp32s3"].clone();
    h.id = "esp32c6".into();
    let mut n = d.chips["esp32h2"].clone();
    n.id = "efr32mg26".into();
    d.chips.insert(h.id.clone(), h);
    d.chips.insert(n.id.clone(), n);
    let mut b = d.boards["sonoff-zbbridge-pr2"].clone();
    b.ncp.chip = "efr32mg26".into();
    assert!(
        d.lower(&b)
            .unwrap_err()
            .contains("has no hub_core::profile::NcpChip")
    );
    b.host.chip = "esp32c6".into();
    d.boards.insert(b.id.clone(), b);
    assert!(has(
        &errors_of(&d, "sonoff-zbbridge-pr2"),
        "has no hub_core::profile::HostChip"
    ));
}

#[test]
fn psram_descriptions_against_the_chip() {
    let d = with_board("avatto/gw90-ti.toml", |t| {
        t.replace(
            "in_package = true, usable = false",
            "in_package = true, pins = { cs = 18, clk = 5 }, usable = false",
        )
    });
    assert!(has(
        &errors_of(&d, "avatto-gw90"),
        "in-package PSRAM has no pins of its own"
    ));
    let d = with_board("sonoff/zbbridge-pr2.toml", |t| {
        t.replace(
            "mode = \"octal\", usable = true",
            "mode = \"octal\", in_package = true, usable = true",
        )
    });
    assert!(has(
        &errors_of(&d, "sonoff-zbbridge-pr2"),
        "in-package PSRAM on a chip without one"
    ));
    // Unusable PSRAM: a warning while its chip select is driven (the GW90-TI's radio reset) ...
    let d = defs();
    assert!(has(
        &findings_of(&d, "avatto-gw90", Severity::Warning),
        "unusable in-package PSRAM: GPIO16 (its chip select) is a driven line"
    ));
    // ... information once nothing drives it.
    let d = with_board("avatto/gw90-ti.toml", |t| {
        t.replace("reset = { gpio = 16,", "reset = { gpio = 13,")
    });
    assert!(!has(
        &findings_of(&d, "avatto-gw90", Severity::Warning),
        "unusable in-package PSRAM"
    ));
    assert!(has(
        &findings_of(&d, "avatto-gw90", Severity::Info),
        "PSRAM present but not usable"
    ));
}

#[test]
fn variant_layouts() {
    let tbr = |edit: &dyn Fn(String) -> String| {
        errors_of(&with_board("espressif/thread-br.toml", edit), "thread-br")
    };
    assert!(has(
        &tbr(&|t| t.replacen("layout = \"safeboot-4mb\"", "layout = \"nope\"", 1)),
        "variant n4r2: unknown layout \"nope\""
    ));
    assert!(has(
        &tbr(&|t| t.replace("id = \"n4r8\"", "id = \"n4r2\"")),
        "variant n4r2 twice"
    ));
    assert!(has(
        &tbr(&|t| t.replacen("flash_mb = 8\n", "flash_mb = 4\n", 1)),
        "variant n8r2: layout safeboot-8mb does not fit"
    ));
}

#[test]
fn undriven_hardware_on_a_driven_line() {
    let d = with_board("sonoff/zbbridge-pr2.toml", |t| {
        t.replace("pins = [2, 3]", "pins = [2, 17]")
    });
    assert!(has(
        &errors_of(&d, "sonoff-zbbridge-pr2"),
        "GPIO17 of the rtc (present, not driven) is also a driven line"
    ));
}

#[test]
fn the_rtl8201_phy_lowers_and_other_phys_are_refused() {
    let d = defs();
    let p = d.lower(&d.boards["t-eth-lite"]).unwrap();
    assert!(matches!(
        p.ethernet,
        hp::Ethernet::Rmii {
            phy: hp::Phy::Rtl8201,
            phy_addr: 0,
            ..
        }
    ));
    // The same wiring with the other RMII PHYs lowers to them.
    for (name, phy) in [("lan8720", hp::Phy::Lan8720), ("ip101", hp::Phy::Ip101)] {
        let d = with_board("lilygo/t-eth-lite.toml", |t| {
            t.replace("phy = \"rtl8201\"", &format!("phy = \"{name}\""))
        });
        let p = d.lower(&d.boards["t-eth-lite"]).unwrap();
        assert!(matches!(p.ethernet, hp::Ethernet::Rmii { phy: q, .. } if q == phy));
    }
    // A PHY no firmware drives is refused when the board file is read.
    let t = board("lilygo/t-eth-lite.toml").replace("phy = \"rtl8201\"", "phy = \"dp83848\"");
    assert!(toml::from_str::<Board>(&t).is_err());
}

#[test]
fn the_t_eth_lites_tf_card_shares_no_driven_line() {
    // XZG's earlier wiring put the radio's reset and BSL on the TF card's
    // SCLK (GPIO14) and MOSI (GPIO13).
    let d = with_board("lilygo/t-eth-lite.toml", |t| {
        t.replace("reset = { gpio = 33,", "reset = { gpio = 14,")
            .replace("boot = { gpio = 32,", "boot = { gpio = 13,")
    });
    let errors = errors_of(&d, "t-eth-lite");
    assert!(has(
        &errors,
        "GPIO13 of the tf-card (present, not driven) is also a driven line"
    ));
    assert!(has(
        &errors,
        "GPIO14 of the tf-card (present, not driven) is also a driven line"
    ));
    assert!(errors_of(&defs(), "t-eth-lite").is_empty());
}

#[test]
fn a_w5500_without_its_reset_line_and_a_clock_out_of_gpio0_lower() {
    let d = defs();
    let elite = d.lower(&d.boards["t-eth-elite"]).unwrap();
    assert_eq!(
        elite.ethernet,
        hp::Ethernet::W5500NoReset {
            pins: [48, 21, 47, 45, 14]
        }
    );
    let lite_s3 = d.lower(&d.boards["t-eth-lite-s3"]).unwrap();
    assert_eq!(
        lite_s3.ethernet,
        hp::Ethernet::W5500 {
            pins: [10, 12, 11, 9, 13, 14]
        }
    );
    let pro = d.lower(&d.boards["t-poe-pro"]).unwrap();
    assert!(matches!(
        pro.ethernet,
        hp::Ethernet::Rmii {
            clock: hp::RmiiClock::OutGpio0,
            ..
        }
    ));
    // The clock out of GPIO0 is a driven line: nothing else may take GPIO0.
    let d = with_board("lilygo/t-poe-pro.toml", |t| {
        t.replace("host = { tx = 4,", "host = { tx = 0,")
    });
    assert!(has(
        &errors_of(&d, "t-poe-pro"),
        "BoardProfile::check: GPIO0 is used twice"
    ));
}

#[test]
fn the_mtdi_strap_is_a_warning() {
    assert!(has(
        &findings_of(&defs(), "t-eth-lite", Severity::Warning),
        "GPIO12 drives the flash-voltage strap (MTDI)"
    ));
    assert!(has(
        &findings_of(&defs(), "dongle-m", Severity::Warning),
        "GPIO12 drives the flash-voltage strap (MTDI)"
    ));
}

#[test]
fn chip_and_layout_files_are_checked() {
    let mut d = defs();
    let mut c = d.chips["esp32"].clone();
    c.schema = 2;
    c.gpio.as_mut().unwrap().output = "0-5,x".into();
    c.gpio.as_mut().unwrap().flash = "11-6".into();
    d.chips.insert(c.id.clone(), c);
    let e = findings_of(&d, "chip esp32", Severity::Error);
    assert!(
        has(&e, "schema 2")
            && has(&e, "gpio.output: bad range \"x\"")
            && has(&e, "gpio.flash: bad range \"11-6\""),
        "{e:?}"
    );
    // A board's undriven pins on that chip: an error, not a silent empty set.
    assert!(has(&errors_of(&d, "avatto-gw90"), "GPIO sets do not parse"));
    let mut h = d.chips["esp32s3"].clone();
    h.gpio = None;
    d.chips.insert(h.id.clone(), h);
    assert!(has(
        &findings_of(&d, "chip esp32s3", Severity::Error),
        "a host chip needs gpio"
    ));
    let mut l = d.layouts["safeboot-4mb"].clone();
    l.schema = 3;
    d.layouts.insert(l.id.clone(), l);
    assert!(has(
        &findings_of(&d, "layout safeboot-4mb", Severity::Error),
        "schema 3"
    ));
    // FlashLayout names are an enum: a wrong one does not parse.
    let t = std::fs::read_to_string(root().join("layouts/safeboot-4mb.toml")).unwrap();
    let e = toml::from_str::<Layout>(&t.replace("\"Safeboot4\"", "\"Safeboot5\""))
        .unwrap_err()
        .to_string();
    assert!(e.contains("unknown variant `Safeboot5`"), "{e}");
}

/// A copy of the registry in a temporary directory, with `edit` applied.
fn scratch(name: &str, edit: impl Fn(&std::path::Path)) -> PathBuf {
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let p = e.unwrap().path();
            let q = to.join(p.file_name().unwrap());
            if p.is_dir() {
                copy(&p, &q)
            } else {
                std::fs::copy(&p, &q).map(|_| ()).unwrap()
            }
        }
    }
    let dir = std::env::temp_dir().join(format!("boardc-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy(&root(), &dir);
    edit(&dir);
    dir
}

#[test]
fn duplicate_ids_and_malformed_files_fail_the_load() {
    let dir = scratch("dup", |d| {
        std::fs::copy(
            d.join("boards/sonoff/zbbridge-pr2.toml"),
            d.join("boards/sonoff/zz-copy.toml"),
        )
        .unwrap();
    });
    let e = Defs::load(&dir).unwrap_err();
    assert!(
        e.contains("duplicate id \"sonoff-zbbridge-pr2\"") && e.contains("zz-copy.toml"),
        "{e}"
    );
    let dir2 = scratch("bad", |d| {
        std::fs::write(d.join("chips/broken.toml"), "schema = = 1\n").unwrap()
    });
    let e = Defs::load(&dir2).unwrap_err();
    assert!(e.contains("broken.toml"), "{e}");
    let _ = (std::fs::remove_dir_all(dir), std::fs::remove_dir_all(dir2));
}

#[test]
fn the_command_line_exit_codes() {
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_boardc"))
            .args(args)
            .output()
            .unwrap()
            .status
            .code()
    };
    // The shipped registry: no errors, some warnings.
    assert_eq!(run(&["validate"]), Some(0));
    assert_eq!(run(&["validate", "--strict"]), Some(1));
    assert_eq!(run(&["schema", "--check"]), Some(0));
    assert_eq!(run(&["inspect", "thread-br"]), Some(0));
    assert_eq!(run(&["inspect", "no-such-board"]), Some(1));
    assert_eq!(run(&["--defs", "/no/such/dir", "validate"]), Some(1));
    assert_eq!(run(&["frobnicate"]), Some(1));
    // A registry with an error fails `validate`; a stale schema fails `schema --check`.
    let dir = scratch("cli", |d| {
        let p = d.join("boards/sonoff/zbbridge-pr2.toml");
        let t = std::fs::read_to_string(&p)
            .unwrap()
            .replace("rx = 18, rts = 15", "rx = 15, rts = 15");
        std::fs::write(&p, t).unwrap();
        std::fs::write(d.join("schema/board.schema.json"), "{}\n").unwrap();
    });
    let d = dir.to_str().unwrap();
    assert_eq!(run(&["--defs", d, "validate"]), Some(1));
    assert_eq!(run(&["--defs", d, "schema", "--check"]), Some(1));
    let _ = std::fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------- images

fn image_errors(d: &Defs) -> Vec<String> {
    errors_of(d, "image avatto-gw90")
}

/// The shipped registry with the GW90-TI's image changed by `edit`.
fn gw90_image(edit: impl Fn(&mut Image)) -> Defs {
    let mut d = defs();
    edit(
        d.images
            .get_mut("avatto-gw90")
            .expect("the GW90-TI's image"),
    );
    d
}

#[test]
fn the_shipped_images_resolve() {
    let d = defs();
    assert!(!d.images.is_empty());
    assert!(image_errors(&d).is_empty(), "{:?}", image_errors(&d));
    assert_eq!(
        gen_images(&d).unwrap(),
        std::fs::read_to_string(root().join("generated/images.json")).unwrap()
    );
}

#[test]
fn an_image_must_resolve_against_its_board_and_layout() {
    for (edit, want) in [
        (
            Box::new(|i: &mut Image| i.schema = 2) as Box<dyn Fn(&mut Image)>,
            "schema 2",
        ),
        (
            Box::new(|i| i.board = "no-such-board".into()),
            "unknown board \"no-such-board\"",
        ),
        (
            Box::new(|i| i.build.csv = "firmware/lite/partitions-safeboot.csv".into()),
            "is not one of layout \"safeboot-16mb\"'s",
        ),
        (
            Box::new(|i| i.build.app_partition = "hubdata".into()),
            "app partition \"hubdata\" is not an app partition",
        ),
        (
            Box::new(|i| i.updater.as_mut().unwrap().partition = "nvs".into()),
            "updater partition \"nvs\" is not an app partition",
        ),
        (
            Box::new(|i| i.features.push("znp".into())),
            "feature \"znp\" listed twice",
        ),
    ] {
        let d = gw90_image(edit);
        let e = image_errors(&d);
        assert!(e.iter().any(|m| m.contains(want)), "want {want:?} in {e:?}");
        if !want.starts_with("schema") && !want.starts_with("board") && !want.starts_with("feature")
        {
            assert!(gen_images(&d).is_err(), "gen_images must refuse {want:?}");
        }
    }
}

#[test]
fn a_firmware_name_belongs_to_one_board() {
    // Another image of the same board (an edition) may share it.
    let mut d = defs();
    let mut same = d.images["avatto-gw90"].clone();
    same.id = "avatto-gw90-devtools".into();
    d.images.insert(same.id.clone(), same);
    assert!(image_errors(&d).is_empty(), "{:?}", image_errors(&d));
    // Another board's may not.
    let mut other = d.images["avatto-gw90"].clone();
    other.id = "zbbridge-pro-copy".into();
    other.board = "zbbridge-pro".into();
    d.images.insert(other.id.clone(), other);
    let e = image_errors(&d);
    assert!(
        e.iter().any(|m| m.contains(
            "firmware \"zrh-gw90\" is also image \"zbbridge-pro-copy\"'s, for board \"zbbridge-pro\""
        )),
        "{e:?}"
    );
}

#[test]
fn an_image_file_is_strict_and_the_images_directory_required() {
    let t = std::fs::read_to_string(root().join("images/zrh-gw90.toml")).unwrap();
    assert!(toml::from_str::<Image>(&t).is_ok());
    let e = toml::from_str::<Image>(
        &t.replace("usb_erase = true", "usb_erase = true\nusb_eras = true"),
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("unknown field `usb_eras`"), "{e}");
    let e = toml::from_str::<Image>(&t.replace("edition = \"lite\"", "edition = \"mini\""))
        .unwrap_err()
        .to_string();
    assert!(e.contains("unknown variant `mini`"), "{e}");
    let dir = scratch("noimages", |d| {
        std::fs::remove_dir_all(d.join("images")).unwrap()
    });
    let e = Defs::load(&dir).unwrap_err();
    assert!(e.contains("images"), "{e}");
    let dir2 = scratch("dupimage", |d| {
        std::fs::copy(
            d.join("images/zrh-gw90.toml"),
            d.join("images/zz-copy.toml"),
        )
        .unwrap();
    });
    let e = Defs::load(&dir2).unwrap_err();
    assert!(
        e.contains("duplicate id \"avatto-gw90\"") && e.contains("zz-copy.toml"),
        "{e}"
    );
    let _ = (std::fs::remove_dir_all(dir), std::fs::remove_dir_all(dir2));
}

#[test]
fn chip_families_are_esp_web_tools_names() {
    assert_eq!(images::chip_family("esp32"), "ESP32");
    assert_eq!(images::chip_family("esp32s3"), "ESP32-S3");
    assert_eq!(images::chip_family("esp32h2"), "ESP32-H2");
}

#[test]
fn plan_and_gen_on_the_command_line() {
    let run = |args: &[&str]| {
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_boardc"))
            .args(args)
            .output()
            .unwrap();
        (o.status.code(), String::from_utf8(o.stdout).unwrap())
    };
    let (code, out) = run(&["plan", "avatto-gw90"]);
    assert_eq!(code, Some(0));
    assert!(
        out.contains("tools/build-hub-firmware.sh --layout safeboot-gw90"),
        "{out}"
    );
    let (code, out) = run(&["plan", "avatto-gw90", "--json"]);
    assert_eq!(code, Some(0));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["max_app"], 0x60_0000);
    assert_eq!(run(&["plan", "no-such-image"]).0, Some(1));
    assert_eq!(run(&["plan", "avatto-gw90", "--yaml"]).0, Some(1));
    assert_eq!(run(&["gen", "--check"]).0, Some(0));
}

#[test]
fn an_image_on_an_updater_layout_needs_its_updater_in_another_slot() {
    let d = gw90_image(|i| i.updater = None);
    let e = image_errors(&d);
    assert!(
        e.iter()
            .any(|m| m.contains("has an updater slot (\"safeboot\") but the image no updater")),
        "{e:?}"
    );
    let d = gw90_image(|i| i.updater.as_mut().unwrap().partition = "app".into());
    let e = image_errors(&d);
    assert!(
        e.iter().any(|m| m.contains("share partition \"app\"")),
        "{e:?}"
    );
}

#[test]
fn an_images_variant_is_one_of_its_boards() {
    // The Thread BR board's N8R8: 8 MB flash, octal PSRAM, the 8 MB layout.
    let mut d = defs();
    let mut i = d.images["avatto-gw90"].clone();
    i.id = "thread-br-8mb-opi".into();
    i.firmware = "tbr-hub-test".into();
    i.board = "thread-br".into();
    i.variant = Some("n8r8".into());
    i.build.csv = d.layouts["safeboot-8mb"].csv[0].clone();
    let u = i.updater.as_mut().unwrap();
    u.partition = "safeboot".into();
    let p = d.plan(&i).unwrap();
    assert_eq!(
        (
            p.flash.size.as_str(),
            p.psram,
            p.layout.as_str(),
            p.chip_family.as_str()
        ),
        ("8MB", Some("octal"), "safeboot-8mb", "ESP32-S3")
    );
    i.variant = Some("n99r99".into());
    d.images.insert(i.id.clone(), i);
    let e = errors_of(&d, "image thread-br-8mb-opi");
    assert!(
        e.iter()
            .any(|m| m.contains("board \"thread-br\" has no variant \"n99r99\"")),
        "{e:?}"
    );
}

#[test]
fn gen_writes_images_json_into_the_registry_and_nothing_on_an_error() {
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_boardc"))
            .args(args)
            .output()
            .unwrap()
            .status
            .code()
    };
    // A registry not called `boards`: images.json goes under it, the
    // profiles beside it (`<registry>/../crates/...`).
    let tmp = std::env::temp_dir().join(format!("boardc-genroot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let reg = tmp.join("registry");
    let copied = scratch("genpath", |_| {});
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::rename(&copied, &reg).unwrap();
    let r = reg.to_str().unwrap();
    assert_eq!(run(&["--defs", r, "gen"]), Some(0));
    assert_eq!(
        std::fs::read_to_string(reg.join("generated/images.json")).unwrap(),
        std::fs::read_to_string(root().join("generated/images.json")).unwrap()
    );
    assert!(
        tmp.join("crates/hub-core/src/generated/profiles.rs")
            .is_file()
    );
    assert!(!tmp.join("boards").exists());
    assert_eq!(run(&["--defs", r, "gen", "--check"]), Some(0));
    // The board fragments: each one the images use, the same bytes; one no
    // image uses any more fails --check, and gen removes it.
    let fragments = |dir: &std::path::Path| {
        let mut v: Vec<_> = std::fs::read_dir(dir.join(SDKCONFIG_DIR))
            .unwrap()
            .map(|e| {
                let p = e.unwrap().path();
                (
                    p.file_name().unwrap().to_owned(),
                    std::fs::read(&p).unwrap(),
                )
            })
            .collect();
        v.sort();
        v
    };
    assert_eq!(fragments(&reg), fragments(&root()));
    let old = reg
        .join(SDKCONFIG_DIR)
        .join("esp32-2mb-qio-80m-no-psram.defaults");
    std::fs::write(&old, "CONFIG_ESPTOOLPY_FLASHSIZE_2MB=y\n").unwrap();
    assert_eq!(run(&["--defs", r, "gen", "--check"]), Some(1));
    assert_eq!(run(&["--defs", r, "gen"]), Some(0));
    assert!(!old.exists());
    assert_eq!(run(&["--defs", r, "gen", "--check"]), Some(0));
    // An image that does not resolve: neither file is written.
    let _ = std::fs::remove_dir_all(tmp.join("crates"));
    let _ = std::fs::remove_file(reg.join("generated/images.json"));
    let p = reg.join("images/zrh-gw90.toml");
    let t = std::fs::read_to_string(&p)
        .unwrap()
        .replace("board = \"avatto-gw90\"", "board = \"nope\"");
    std::fs::write(&p, t).unwrap();
    assert_eq!(run(&["--defs", r, "gen"]), Some(1));
    assert!(!tmp.join("crates").exists() && !reg.join("generated/images.json").exists());
    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn other_radio_firmware_links_are_checked() {
    let dm = |edit: &dyn Fn(String) -> String| {
        errors_of(&with_board("sonoff/dongle-max.toml", edit), "dongle-m")
    };
    assert!(dm(&|t| t).is_empty());
    // The link's own protocol again.
    assert!(has(
        &dm(&|t| t.replacen("protocol = \"zrhp\"", "protocol = \"ezsp\"", 1)),
        "repeats the link's own protocol"
    ));
    // A ZRHP firmware without its zigbee-rs release target.
    assert!(has(
        &dm(&|t| t.replace("target = \"sonoff-dongle-m-mg24-ncp\"\n", "")),
        "needs its zigbee-rs release `target`"
    ));
    // Two other firmwares.
    assert!(has(
        &dm(&|t| t
            + "\n[[link.other]]\nprotocol = \"znp\"\nline = { baud = 115200, flow = false }\n"),
        "more than one other radio firmware"
    ));
    // Flow control in the other firmware's settings without RTS/CTS (hub-core's check).
    assert!(has(
        &dm(&|t| t.replace(
            "line = { baud = 460800, flow = false }",
            "line = { baud = 460800, flow = true }"
        )),
        "flow control needs both RTS and CTS"
    ));
    // ZRHP on an EFR32MG21.
    let d = with_board("smlight/slzb-06m.toml", |t| {
        t.replace("protocol = \"ezsp\"", "protocol = \"zrhp\"")
    });
    assert!(has(&errors_of(&d, "slzb-06m"), "ZRHP on an EFR32MG21"));
    // A missing protocol does not parse.
    let t = board("sonoff/dongle-max.toml").replacen("protocol = \"ezsp\"\n", "", 1);
    assert!(
        toml::from_str::<Board>(&t)
            .unwrap_err()
            .to_string()
            .contains("missing field `protocol`")
    );
}

#[test]
fn shared_files_come_from_another_image_of_the_board() {
    // zrh-lite-znp ships zrh-lite's boot files and updater.
    assert_eq!(
        defs().images["hmg01-plus-znp"].build.shares.as_deref(),
        Some("hmg01-plus")
    );
    let with = |edit: &dyn Fn(&mut Image)| {
        let mut d = defs();
        edit(d.images.get_mut("hmg01-plus-znp").unwrap());
        errors_of(&d, "image hmg01-plus-znp")
    };
    type Edit<'a> = (&'a dyn Fn(&mut Image), &'a str);
    let cases: [Edit; 5] = [
        (
            &|i| i.build.shares = Some("nope".into()),
            "shares \"nope\": no such other image",
        ),
        (
            &|i| i.build.shares = Some("hmg01-plus-znp".into()),
            "no such other image",
        ),
        (
            &|i| i.build.shares = Some("zbbridge-pro".into()),
            "an image of board \"zbbridge-pro\"",
        ),
        (
            &|i| i.updater.as_mut().unwrap().suffix = "other".into(),
            "another partition table or updater",
        ),
        (
            &|i| i.build.bootloader_from = Some("sonoff-zbbridge-pr2-matter".into()),
            "ships another's files itself",
        ),
    ];
    for (edit, want) in cases {
        let e = with(edit);
        assert!(e.iter().any(|m| m.contains(want)), "want {want:?} in {e:?}");
    }
}

#[test]
fn a_developer_edition_names_the_feature_it_needs() {
    let mut d = defs();
    d.images
        .get_mut("sonoff-dongle-max-devtools")
        .unwrap()
        .requires_feature = None;
    let e = errors_of(&d, "image sonoff-dongle-max-devtools");
    assert!(e.iter().any(|m| m.contains("requires_feature")), "{e:?}");
}

#[test]
fn only_an_untested_boards_image_must_be_experimental() {
    // The GW90-TI is field-tested: its image may leave experimental.
    let mut d = gw90_image(|i| i.experimental = false);
    let e = image_errors(&d);
    assert!(e.is_empty(), "{e:?}");
    d.boards.get_mut("avatto-gw90").unwrap().status = Status::Untested;
    let e = image_errors(&d);
    let want = "board \"avatto-gw90\" is Untested: its image must be experimental";
    assert!(e.iter().any(|m| m.contains(want)), "want {want:?} in {e:?}");
}

#[test]
fn hardware_tested_is_the_boards_status() {
    // RFC 0001 decision Q2: an image is hardware-tested when a unit of its
    // board ran the hub (`hil-qualified` or `field-tested`).
    let d = defs();
    for i in d.images.values() {
        let p = d.plan(i).unwrap();
        let status = d.boards[&i.board].status;
        assert_eq!(
            p.hardware_tested,
            matches!(status, Status::HilQualified | Status::FieldTested),
            "{}",
            i.id
        );
    }
    assert!(
        d.plan(&d.images["thread-br-s3-hub-8mb"])
            .unwrap()
            .hardware_tested
    );
    assert!(d.plan(&d.images["avatto-gw90"]).unwrap().hardware_tested);
    assert!(!d.plan(&d.images["s3-mg21"]).unwrap().hardware_tested);
}

#[test]
fn resources_json_is_hub_cores() {
    // The stack gates' inputs (RFC 0001 PR 8): hub-core's own values.
    let text = gen_resources();
    assert_eq!(
        text,
        std::fs::read_to_string(root().join("generated/resources.json")).unwrap()
    );
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let lite = v["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "lite")
        .unwrap();
    let r = hub_core::resources::Resources::LITE;
    assert_eq!(lite["app_stack"], r.app_stack);
    assert_eq!(lite["http_stack"], r.http_stack);
}

#[test]
fn ncp_flash_variants_name_their_firmware() {
    let errs = |edit: &dyn Fn(String) -> String| {
        errors_of(&with_board("espressif/thread-br.toml", edit), "thread-br")
    };
    assert!(errs(&|t| t).is_empty());
    let e = errs(&|t| {
        t.replace(
            "firmware_target = \"thread-br-h2-ncp-2mb\"",
            "firmware_target = \"thread-br-h2-ncp-1mb\"",
        )
    });
    assert!(
        e.iter()
            .any(|m| m.contains("not one of its firmware_targets")),
        "{e:?}"
    );
    let e = errs(&|t| {
        t.replace(
            "flash_mb = 2\nfirmware_target",
            "flash_mb = 4\nfirmware_target",
        )
    });
    assert!(e.iter().any(|m| m.contains("4 MB twice")), "{e:?}");
    let e = errs(&|t| t.replace("[ncp]\n", "[ncp]\nflash_mb = 4\n"));
    assert!(e.iter().any(|m| m.contains("one size or several")), "{e:?}");
}

#[test]
fn a_ch390_the_usb_serial_jtag_console_and_a_cc2674_lower() {
    let d = defs();
    let p = d.lower(&d.boards["sonoff-dongle-mp10"]).unwrap();
    assert_eq!(
        p.ethernet,
        hp::Ethernet::Ch390 {
            pins: [42, 41, 39, 2, 38]
        }
    );
    assert_eq!(p.console, hp::Console::UsbSerialJtag);
    assert_eq!(p.ncp, hp::NcpChip::Cc2674);
    assert_eq!(p.ncp.ti_family(), Some(hub_core::tibsl::Family::Cc26x4));
    // The USB-Serial-JTAG console's D-/D+ (GPIO19/20) are the console's.
    let d = with_board("sonoff/dongle-mp10.toml", |t| {
        t.replace("host = { tx = 17,", "host = { tx = 19,")
    });
    assert!(has(
        &errors_of(&d, "sonoff-dongle-mp10"),
        "GPIO19 belongs to flash/PSRAM or the console"
    ));
    // The CH390's lines are taken: nothing else may drive its CS.
    let d = with_board("sonoff/dongle-mp10.toml", |t| {
        t.replace("gpio = 10\n", "gpio = 2\n")
    });
    assert!(has(
        &errors_of(&d, "sonoff-dongle-mp10"),
        "GPIO2 is used twice"
    ));
}
