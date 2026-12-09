//! The proof of concept's claims, as tests (RFC 0001, §9 and §15):
//!
//! 1. Every board definition lowers to exactly the `BoardProfile` the
//!    firmware ships (`hub_core::profile`), and every shipped profile has a
//!    definition.
//! 2. The generated Rust source is deterministic, committed, compiles
//!    against hub-core and equals the shipped constants.
//! 3. Chip files hold the same pin facts as `HostChip`.
//! 4. Layout files hold exactly the partition CSVs (and hub-core's layout
//!    constants); the generated CSV parses back to the same table.
//! 5. Image files reproduce today's build inputs (build script, Cargo
//!    metadata, release-images.py).
//! 6. Validation catches what it must (negative cases).
//! 7. The committed JSON Schemas are the generated ones.

use std::path::{Path, PathBuf};

use boardc_poc::model::*;
use boardc_poc::*;
use hub_core::profile as hp;

fn here() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}
fn repo() -> PathBuf {
    here().join("../..")
}
fn defs() -> Defs {
    Defs::load(&here().join("defs")).expect("defs load")
}
fn text(rel: &str) -> String {
    std::fs::read_to_string(repo().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn every_board_lowers_to_the_shipped_profile() {
    let d = defs();
    for b in d.boards.values() {
        let shipped = hp::by_id(&b.id).unwrap_or_else(|| panic!("{}: no hub_core profile", b.id));
        assert_eq!(&d.lower(b).unwrap(), shipped, "{}", b.id);
    }
    for p in hp::ALL {
        assert!(d.boards.contains_key(p.id), "{}: no definition", p.id);
    }
}

mod generated {
    use hub_core::profile::*;
    include!("../golden/profiles.rs");
}

#[test]
fn generated_source_is_committed_deterministic_and_equal() {
    let d = defs();
    let a = gen_rust(&d).unwrap();
    assert_eq!(a, gen_rust(&defs()).unwrap(), "two runs differ");
    let golden = std::fs::read_to_string(here().join("golden/profiles.rs")).unwrap();
    assert_eq!(a, golden, "golden/profiles.rs is stale: cargo run -- gen-rust > golden/profiles.rs");
    // The committed source compiles (include! above) and equals the shipped constants.
    let pairs: [(&hp::BoardProfile, &hp::BoardProfile); 7] = [
        (&generated::GEN_THREAD_BR, &hp::THREAD_BR),
        (&generated::GEN_DONGLE_M, &hp::DONGLE_M),
        (&generated::GEN_SLZB_06, &hp::SLZB_06),
        (&generated::GEN_HMG01_PLUS, &hp::HMG01_PLUS),
        (&generated::GEN_ZBBRIDGE_PRO, &hp::ZBBRIDGE_PRO),
        (&generated::GEN_AVATTO_GW90, &hp::AVATTO_GW90),
        (&generated::GEN_SONOFF_ZBBRIDGE_PR2, &hp::ZBBRIDGE_PR2),
    ];
    for (g, s) in pairs {
        assert_eq!(g, s, "{}", s.id);
    }
    assert_eq!(generated::GEN_ALL.len(), hp::ALL.len());
}

#[test]
fn chip_files_hold_the_host_chip_facts() {
    let d = defs();
    for (id, hc) in [("esp32", hp::HostChip::Esp32), ("esp32s3", hp::HostChip::Esp32S3)] {
        let c = &d.chips[id];
        let g = c.gpio.as_ref().unwrap();
        let out = ranges(&g.output).unwrap();
        let input_only = ranges(&g.input_only).unwrap();
        for pin in 0..64u8 {
            assert_eq!(hc.is_output_capable(pin), out.contains(&pin), "{id} GPIO{pin} output");
            assert_eq!(hc.is_input_capable(pin), out.contains(&pin) || input_only.contains(&pin), "{id} GPIO{pin} input");
            assert_eq!(hc.has_pulls(pin), out.contains(&pin), "{id} GPIO{pin} pulls");
        }
        assert_eq!(hc.strapping_pins(), g.strapping.as_slice(), "{id}");
        let mut reserved: Vec<u8> = ranges(&g.flash).unwrap().into_iter().chain(g.in_package_psram_cs).collect();
        reserved.sort();
        assert_eq!(hc.reserved_pins(), reserved.as_slice(), "{id}");
        assert_eq!(hc.uart0_pins(), g.uart0, "{id}");
        assert_eq!(Some(hc.idf_target()), c.idf_target.as_deref(), "{id}");
    }
    // The S3's octal PSRAM pins: what `is_reserved` adds with 8 MB or more
    // (the PR2), and nothing with 2 MB (the Thread BR profile).
    let s3 = d.chips["esp32s3"].gpio.as_ref().unwrap();
    let (flash, octal) = (ranges(&s3.flash).unwrap(), ranges(s3.octal_psram.as_ref().unwrap()).unwrap());
    for g in 0..64u8 {
        assert_eq!(hp::ZBBRIDGE_PR2.is_reserved(g), flash.contains(&g) || octal.contains(&g), "PR2 GPIO{g}");
        assert_eq!(hp::THREAD_BR.is_reserved(g), flash.contains(&g), "Thread BR GPIO{g}");
    }
    assert!(d.chips["esp32"].gpio.as_ref().unwrap().octal_psram.is_none());
    // The S3's USB pins: what `check` refuses with a USB console.
    for u in s3.usb.unwrap() {
        let mut p = hp::ZBBRIDGE_PR2;
        p.uart.tx = u;
        assert_eq!(p.check(), Err(hp::Issue::Reserved(u)), "GPIO{u}");
    }
    // The Rust targets the build script builds for.
    let script = text("tools/build-hub-firmware.sh");
    for id in ["esp32", "esp32s3"] {
        assert!(script.contains(d.chips[id].rust_target.as_deref().unwrap()), "{id}");
    }
    assert_eq!(d.chips["esp32"].gpio.as_ref().unwrap().rmii_data.as_deref(), Some(&hp::RMII_DATA_PINS[..]));
    assert_eq!(d.chips["esp32"].gpio.as_ref().unwrap().in_package_psram_cs, Some(hp::D0WDR2_V3_PSRAM_CS));
}

#[test]
fn layout_files_hold_the_partition_tables() {
    let d = defs();
    let mut seen = 0;
    for l in d.layouts.values() {
        assert!(!l.csv.is_empty(), "{}: no CSV", l.id);
        for csv in &l.csv {
            assert_eq!(parse_csv(&text(csv)).unwrap(), l.partitions, "{} vs {csv}", l.id);
            seen += 1;
        }
        assert_eq!(parse_csv(&gen_csv(l)).unwrap(), l.partitions, "{}: generated CSV", l.id);
    }
    // Every partition CSV of the tree is described (firmware/lite/partitions.csv:
    // 0.5.0's interim table, read only by the layout check, is the exception).
    let all: Vec<_> = std::fs::read_dir(repo().join("firmware"))
        .unwrap()
        .flatten()
        .flat_map(|e| std::fs::read_dir(e.path()).into_iter().flatten().flatten())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "csv"))
        .collect();
    assert_eq!(seen, all.len() - 1, "{all:?}");
    // hub-core's own copies of the 16 MB and lite tables.
    let p = |l: &str, n: &str| d.layouts[l].partitions.iter().find(|x| x.name == n).cloned().unwrap();
    use hub_core::layout::{lite, safeboot16};
    assert_eq!(
        (p("safeboot-16mb", "safeboot").offset, p("safeboot-16mb", "safeboot").size),
        (safeboot16::SAFEBOOT_OFFSET, safeboot16::SAFEBOOT_SIZE)
    );
    assert_eq!((p("safeboot-16mb", "app").offset, p("safeboot-16mb", "app").size), (safeboot16::APP_OFFSET, safeboot16::APP_SIZE));
    assert_eq!(
        (p("safeboot-16mb", "hubdata").offset, p("safeboot-16mb", "hubdata").size),
        (safeboot16::HUBDATA_OFFSET, safeboot16::HUBDATA_SIZE)
    );
    assert_eq!(d.layouts["safeboot-16mb"].flash_mb * 1024 * 1024, safeboot16::FLASH);
    assert_eq!((p("safeboot-lite-4mb", "app").offset, p("safeboot-lite-4mb", "hubdata").offset), (lite::APP_OFFSET, lite::HUBDATA_OFFSET));
    assert_eq!(
        (p("safeboot-lite-4mb", "safeboot").offset, p("safeboot-lite-4mb", "safeboot").size),
        (lite::SAFEBOOT_OFFSET, lite::SAFEBOOT_SIZE)
    );
}

fn metadata_sdkconfig(krate: &str) -> Vec<String> {
    let t: toml::Value = toml::from_str(&text(&format!("{krate}/Cargo.toml"))).unwrap();
    t["package"]["metadata"]["esp-idf-sys"]["esp_idf_sdkconfig_defaults"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn images_reproduce_todays_build_inputs() {
    let d = defs();
    let script = text("tools/build-hub-firmware.sh");
    let workflow = text(".github/workflows/hub-release.yml");
    let release = text("tools/release-images.py");
    for i in d.images.values() {
        let plan = d.plan(&i.id).unwrap();
        if i.krate == "firmware/hub" {
            // tbr-hub images: the build script's whole command (sdkconfig layering,
            // target dir and the complete feature list, up to its cargo arguments).
            let cmd = format!(
                "ESP_IDF_SDKCONFIG_DEFAULTS=\"{}\" \\\n    CARGO_TARGET_DIR=\"$root/{}\" cargo build --release --features {} ${{cargo_args",
                plan.sdkconfig_defaults,
                i.target_dir,
                plan.features.join(",")
            );
            assert!(script.contains(&cmd), "{}: {cmd}", i.id);
        } else {
            // The gateway images: their crate's esp-idf-sys metadata, and the release
            // workflow's build in the image's target dir without --features.
            assert_eq!(metadata_sdkconfig(&i.krate), i.sdkconfig, "{}", i.id);
            assert!(i.cargo_features.is_empty() && !i.no_default_features, "{}", i.id);
            let tail = "../../tools/ci-retry-download.sh cargo build --release --locked)";
            let inline = format!("(cd {} && CARGO_TARGET_DIR=\"$GITHUB_WORKSPACE/{}\" {tail}", i.krate, i.target_dir);
            let step_env = format!("CARGO_TARGET_DIR: ${{{{ github.workspace }}}}/{}", i.target_dir);
            let step_cmd = format!("(cd {} && {tail}", i.krate);
            assert!(workflow.contains(&inline) || (workflow.contains(&step_env) && workflow.contains(&step_cmd)), "{}", i.id);
        }
        // The updater: its target dir and features in the build script.
        if let Some(u) = &i.updater {
            assert!(script.contains(&format!("\"$root/{}\"", u.target_dir)), "{}: updater dir", i.id);
            if !u.features.is_empty() {
                assert!(script.contains(&format!("--features {} ${{cargo_args", u.features.join(","))), "{}: updater features", i.id);
            }
        }
        assert!(release.contains(&format!("\"id\": \"{}\", \"firmware\": \"{}\"", i.id, i.firmware)), "{}: id/firmware", i.id);
        let sdk = i.sdkconfig.iter().map(|f| text(f)).collect::<String>();
        assert!(sdk.contains(&format!("CONFIG_APP_PROJECT_VER=\"{}-", i.firmware)), "{}: app family", i.id);
    }
    // The manifest features as release-images.py lists them: literally for zrh-pr2,
    // zrh-gw90 and zrh-lite; zrh-pr2-matter's are zrh-pr2's plus matter-bridge, sorted.
    let f = |id: &str| format!("\"features\": {:?}", d.images[id].features).replace("\",\"", "\", \"");
    for id in ["sonoff-zbbridge-pr2", "avatto-gw90", "hmg01-plus"] {
        assert!(release.contains(&f(id)), "{id}");
    }
    assert!(release.contains("\"features\": sorted(PR2[\"features\"] + [\"matter-bridge\"])"));
    let mut m = d.images["sonoff-zbbridge-pr2"].features.clone();
    m.push("matter-bridge".into());
    m.sort();
    assert_eq!(d.images["sonoff-zbbridge-pr2-matter"].features, m);
}

#[test]
fn the_zigbee_bridge_pro_psram_pins_are_its_sdkconfigs() {
    // The fragment phase 7 would generate is what the image has today.
    let d = defs();
    let pins = d.boards["zbbridge-pro"].host.psram.as_ref().unwrap().pins.unwrap();
    let sdk = text("firmware/zbbp/sdkconfig.defaults");
    assert!(sdk.contains(&format!("CONFIG_D0WD_PSRAM_CS_IO={}\n", pins.cs)));
    assert!(sdk.contains(&format!("CONFIG_D0WD_PSRAM_CLK_IO={}\n", pins.clk)));
}

#[test]
fn the_shipped_definitions_have_no_errors() {
    let errors: Vec<_> = defs().validate().into_iter().filter(|f| f.severity == Severity::Error).collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

fn board(path: &str) -> String {
    std::fs::read_to_string(here().join("defs/boards").join(path)).unwrap()
}

fn errors_of(d: &Defs, id: &str) -> Vec<String> {
    d.validate().into_iter().filter(|f| f.severity == Severity::Error && f.subject == id).map(|f| f.message).collect()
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
    let d = with_board("sonoff/zbbridge-pr2.toml", |t| t.replace("rx = 18, rts = 15", "rx = 15, rts = 15"));
    assert!(errors_of(&d, "sonoff-zbbridge-pr2").iter().any(|e| e.contains("GPIO15 is used twice")));
    // An output on an input-only pin (the HMG-01 Plus's TX on GPIO36).
    let d = with_board("hamgeek/hmg01-plus.toml", |t| t.replace("host = { tx = 4, rx = 36 }", "host = { tx = 36, rx = 4 }"));
    assert!(errors_of(&d, "hmg01-plus").iter().any(|e| e.contains("GPIO36 cannot drive an output")));
    // The GW90-TI's PSRAM declared usable: GPIO16 (its radio reset) becomes the PSRAM's chip select.
    let d = with_board("avatto/gw90-ti.toml", |t| t.replace("in_package = true, usable = false", "in_package = true, usable = true"));
    assert!(errors_of(&d, "avatto-gw90").iter().any(|e| e.contains("GPIO16 belongs to flash/PSRAM")));
    // Flow control on one side of the link only.
    let d = with_board("sonoff/zbbridge-pr2.toml", |t| t.replace(", rts = \"GPIO11\", cts = \"GPIO12\"", ""));
    assert!(errors_of(&d, "sonoff-zbbridge-pr2").iter().any(|e| e.contains("one side of the link")));
    // A PTA line on a driven pin.
    let d = with_board("sonoff/zbbridge-pr2.toml", |t| t.replace("tx_line = 11", "tx_line = 14"));
    assert!(errors_of(&d, "sonoff-zbbridge-pr2").iter().any(|e| e.contains("PTA line GPIO14")));
    // Octal PSRAM on a classic ESP32.
    let d = with_board("avatto/gw90-ti.toml", |t| t.replace("mode = \"quad\", in_package", "mode = \"octal\", in_package"));
    assert!(errors_of(&d, "avatto-gw90").iter().any(|e| e.contains("octal PSRAM")));
    // A layout bigger than the flash.
    let d = with_board("hamgeek/hmg01-plus.toml", |t| t.replace("layout = \"safeboot-lite-4mb\"", "layout = \"safeboot-16mb\""));
    assert!(errors_of(&d, "hmg01-plus").iter().any(|e| e.contains("needs 16 MB")));
    // An octal PSRAM variant on a classic ESP32.
    let d = with_board("avatto/gw90-ti.toml", |t| {
        t + "\n[[variants]]\nid = \"x\"\ntitle = \"x\"\nflash_mb = 16\nlayout = \"safeboot-16mb\"\npsram = { size_mb = 8, mode = \"octal\", usable = true }\n"
    });
    assert!(errors_of(&d, "avatto-gw90").iter().any(|e| e.contains("variant x: octal PSRAM")));
    // An LED set no hub driver handles.
    let d = with_board("avatto/gw90-ti.toml", |t| t.replace("role = \"status\"", "role = \"zigbee\""));
    assert!(errors_of(&d, "avatto-gw90").iter().any(|e| e.contains("no hub LED driver")));
}

#[test]
fn malformed_files_are_refused() {
    // Unknown key (a typo is an error, not a silently ignored line).
    let t = board("sonoff/zbbridge-pr2.toml").replace("[buzzer]", "[buzzer]\nvolume = 3");
    assert!(toml::from_str::<Board>(&t).unwrap_err().to_string().contains("unknown field `volume`"));
    // Missing required field.
    let t = board("sonoff/zbbridge-pr2.toml").replace(", pulse_ms = 20", "");
    assert!(toml::from_str::<Board>(&t).unwrap_err().to_string().contains("missing field `pulse_ms`"));
    assert!(toml::from_str::<Board>(&t).is_err());
    // Wrong enum value.
    let t = board("sonoff/zbbridge-pr2.toml").replace("active = \"high\"\ncolour = \"blue\"", "active = \"on\"\ncolour = \"blue\"");
    assert!(toml::from_str::<Board>(&t).is_err());
}

#[test]
fn validation_catches_image_errors() {
    let mut d = defs();
    // The Matter edition on the GW90-TI (no usable PSRAM, classic ESP32).
    let mut i = d.images["avatto-gw90"].clone();
    i.edition = "matter".into();
    d.images.insert(i.id.clone(), i);
    let e: Vec<_> = d.validate().into_iter().filter(|f| f.severity == Severity::Error && f.subject == "image avatto-gw90").collect();
    assert!(e.iter().any(|f| f.message.contains("needs PSRAM")), "{e:?}");
    assert!(e.iter().any(|f| f.message.contains("does not run on esp32")), "{e:?}");
    // The full edition (8 MB of flash at least) on the 4 MB HMG-01 Plus.
    let mut d2 = defs();
    let mut i = d2.images["hmg01-plus"].clone();
    i.edition = "full".into();
    d2.images.insert(i.id.clone(), i);
    assert!(d2.validate().iter().any(|f| f.subject == "image hmg01-plus" && f.message.contains("needs 8 MB of flash")));
    // A PSRAM resource profile on a board without usable PSRAM.
    let mut d = defs();
    let mut i = d.images["avatto-gw90"].clone();
    i.resources = "psram".into();
    d.images.insert(i.id.clone(), i);
    assert!(d.validate().iter().any(|f| f.severity == Severity::Error && f.message.contains("needs PSRAM; the board has none usable")));
}

#[test]
fn layout_checks() {
    let mut d = defs();
    let mut l = d.layouts["safeboot-16mb"].clone();
    l.partitions[3].offset = 0x1F_8000; // app slot overlapping the updater, not 64 KiB aligned
    d.layouts.insert(l.id.clone(), l);
    let e: Vec<_> = d.validate().into_iter().filter(|f| f.subject == "layout safeboot-16mb").map(|f| f.message).collect();
    assert!(e.iter().any(|m| m.contains("not aligned")) && e.iter().any(|m| m.contains("overlaps")), "{e:?}");
}

#[test]
fn committed_schemas_are_generated() {
    for (name, text) in schemas() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("defs/schema").join(name);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text, "{name} is stale: cargo run -- schema");
    }
}
