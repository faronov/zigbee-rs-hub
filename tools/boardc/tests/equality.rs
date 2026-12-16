//! The registry against what the firmware ships today (RFC 0001, PR 3):
//! every board lowers to exactly its `hub_core::profile` constant, the chip
//! files hold `HostChip`'s facts, the layouts are the tree's partition CSVs
//! and hub-core's layout constants. A change on either side fails here
//! until the other follows.

use std::path::PathBuf;

use hub_boardc::*;
use hub_core::profile as hp;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn defs() -> Defs {
    Defs::load(&repo().join("boards")).expect("boards/ loads")
}
fn text(rel: &str) -> String {
    std::fs::read_to_string(repo().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn every_board_lowers_to_its_shipped_profile() {
    let d = defs();
    for b in d.boards.values() {
        let shipped =
            hp::by_id(&b.id).unwrap_or_else(|| panic!("{}: no hub_core::profile constant", b.id));
        assert_eq!(
            &d.lower(b).unwrap(),
            shipped,
            "{} ({})",
            b.id,
            d.board_files[&b.id].display()
        );
    }
    for p in hp::ALL {
        assert!(
            d.boards.contains_key(p.id),
            "hub_core::profile::{}: no board file in boards/boards",
            p.id
        );
    }
}

#[test]
fn chip_files_hold_the_host_chip_facts() {
    let d = defs();
    for (id, hc) in [
        ("esp32", hp::HostChip::Esp32),
        ("esp32s3", hp::HostChip::Esp32S3),
    ] {
        let c = &d.chips[id];
        let g = c.gpio.as_ref().unwrap();
        let out = ranges(&g.output).unwrap();
        let input_only = ranges(&g.input_only).unwrap();
        for pin in 0..64u8 {
            assert_eq!(
                hc.is_output_capable(pin),
                out.contains(&pin),
                "{id} GPIO{pin} output"
            );
            assert_eq!(
                hc.is_input_capable(pin),
                out.contains(&pin) || input_only.contains(&pin),
                "{id} GPIO{pin} input"
            );
            assert_eq!(
                hc.has_pulls(pin),
                out.contains(&pin),
                "{id} GPIO{pin} pulls"
            );
        }
        assert_eq!(
            hc.strapping_pins(),
            g.strapping.as_slice(),
            "{id} strapping"
        );
        let mut reserved: Vec<u8> = ranges(&g.flash)
            .unwrap()
            .into_iter()
            .chain(g.in_package_psram_cs)
            .collect();
        reserved.sort();
        assert_eq!(hc.reserved_pins(), reserved.as_slice(), "{id} reserved");
        assert_eq!(hc.uart0_pins(), g.uart0, "{id} UART0");
        assert_eq!(
            Some(hc.idf_target()),
            c.idf_target.as_deref(),
            "{id} IDF target"
        );
    }
    let esp32 = d.chips["esp32"].gpio.clone().unwrap();
    assert_eq!(esp32.rmii_data.as_deref(), Some(&hp::RMII_DATA_PINS[..]));
    assert_eq!(esp32.in_package_psram_cs, Some(hp::D0WDR2_V3_PSRAM_CS));
    assert!(esp32.octal_psram.is_none() && esp32.usb.is_none());
    // The S3's octal PSRAM pins: what `is_reserved` adds with 8 MB or more
    // (the PR2), nothing with 2 MB (the Thread BR profile).
    let s3 = d.chips["esp32s3"].gpio.clone().unwrap();
    let (flash, octal) = (
        ranges(&s3.flash).unwrap(),
        ranges(s3.octal_psram.as_ref().unwrap()).unwrap(),
    );
    for g in 0..64u8 {
        assert_eq!(
            hp::ZBBRIDGE_PR2.is_reserved(g),
            flash.contains(&g) || octal.contains(&g),
            "PR2 GPIO{g}"
        );
        assert_eq!(
            hp::THREAD_BR.is_reserved(g),
            flash.contains(&g),
            "Thread BR GPIO{g}"
        );
    }
    // The S3's USB pins: what `check` refuses with a USB console.
    for u in s3.usb.unwrap() {
        let mut p = hp::ZBBRIDGE_PR2;
        p.uart.tx = u;
        assert_eq!(p.check(), Err(hp::Issue::Reserved(u)), "GPIO{u}");
    }
    // The Rust targets the build script builds for.
    let script = text("tools/build-hub-firmware.sh");
    for id in ["esp32", "esp32s3"] {
        assert!(
            script.contains(d.chips[id].rust_target.as_deref().unwrap()),
            "{id}"
        );
    }
}

#[test]
fn layout_files_hold_the_partition_tables() {
    let d = defs();
    let mut described = Vec::new();
    for l in d.layouts.values() {
        assert!(!l.csv.is_empty(), "{}: no CSV", l.id);
        for csv in &l.csv {
            assert_eq!(
                parse_csv(&text(csv)).unwrap(),
                l.partitions,
                "{} vs {csv}",
                l.id
            );
            described.push(csv.clone());
        }
    }
    // Every partition CSV of the tree is described, but for 0.5.0's interim
    // lite table (read only by hub-core's layout check), the ESP32-S31's
    // H0 table and the ESP32-C5 spike's single-slot table (no `FlashLayout`
    // and no board file for either yet: boardc has no boards without an
    // NCP; docs/esp32-s31.md, docs/esp32-c5.md).
    let mut all: Vec<String> = std::fs::read_dir(repo().join("firmware"))
        .unwrap()
        .flatten()
        .flat_map(|e| std::fs::read_dir(e.path()).into_iter().flatten().flatten())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "csv"))
        .map(|p| {
            p.strip_prefix(repo())
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|p| {
            ![
                "firmware/lite/partitions.csv",
                "firmware/s31hub/partitions.csv",
                "firmware/c5hub/partitions.csv",
            ]
            .contains(&p.as_str())
        })
        .collect();
    all.sort();
    described.sort();
    assert_eq!(described, all);
    // hub-core's own copies of the 16 MB, lite and S3 safeboot tables.
    use hub_core::layout::{self as hl, lite, safeboot16};
    let part = |l: &str, n: &str| {
        let p = d.layouts[l]
            .partitions
            .iter()
            .find(|x| x.name == n)
            .unwrap_or_else(|| panic!("{l}: no {n}"));
        (p.offset, p.size)
    };
    assert_eq!(
        part("safeboot-16mb", "safeboot"),
        (safeboot16::SAFEBOOT_OFFSET, safeboot16::SAFEBOOT_SIZE)
    );
    assert_eq!(
        part("safeboot-16mb", "app"),
        (safeboot16::APP_OFFSET, safeboot16::APP_SIZE)
    );
    assert_eq!(
        part("safeboot-16mb", "hubdata"),
        (safeboot16::HUBDATA_OFFSET, safeboot16::HUBDATA_SIZE)
    );
    assert_eq!(
        d.layouts["safeboot-16mb"].flash_mb * 1024 * 1024,
        safeboot16::FLASH
    );
    assert_eq!(
        part("safeboot-lite-4mb", "safeboot"),
        (lite::SAFEBOOT_OFFSET, lite::SAFEBOOT_SIZE)
    );
    assert_eq!(part("safeboot-lite-4mb", "app").0, lite::APP_OFFSET);
    assert_eq!(part("safeboot-lite-4mb", "hubdata").0, lite::HUBDATA_OFFSET);
    assert_eq!(part("safeboot-4mb", "safeboot").1, hl::SAFEBOOT_4MB);
    assert_eq!(part("safeboot-4mb", "app").1, hl::APP_4MB);
    assert_eq!(part("safeboot-4mb", "hubdata").1, hl::HUBDATA_4MB);
    assert_eq!(part("safeboot-8mb", "safeboot").1, hl::SAFEBOOT_8MB);
    assert_eq!(part("safeboot-8mb", "app").1, hl::APP_8MB);
    assert_eq!(part("safeboot-8mb", "hubdata").1, hl::HUBDATA_8MB);
    assert_eq!(part("safeboot-lite-4mb", "app").1, hl::LITE_APP);
    assert_eq!(part("safeboot-lite-4mb", "hubdata").1, hl::LITE_HUBDATA);
    // The Dongle-M's stock `files` partition and the gateway table's.
    assert_eq!(
        part("sonoff-dongle-m-stock", "files").1,
        hl::dongle_files::SIZE
    );
    assert_eq!(part("gateway-16mb", "files").1, hl::dongle_files::SIZE);
}

#[test]
fn the_zigbee_bridge_pro_psram_pins_are_its_images_sdkconfig() {
    let d = defs();
    let pins = d.boards["zbbridge-pro"]
        .host
        .psram
        .as_ref()
        .unwrap()
        .pins
        .unwrap();
    // The image's board fragment (RFC 0001 PR 9) sets them, last in the
    // crate's sdkconfig list; no hand-written file does any more.
    let manifest: toml::Value = text("firmware/zbbp/Cargo.toml").parse().unwrap();
    let list: Vec<&str> =
        manifest["package"]["metadata"]["esp-idf-sys"]["esp_idf_sdkconfig_defaults"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
    let (fragment, hand) = list.split_last().unwrap();
    assert!(fragment.starts_with("boards/generated/sdkconfig/"));
    let sdk = text(fragment);
    assert!(sdk.contains(&format!("CONFIG_D0WD_PSRAM_CS_IO={}\n", pins.cs)));
    assert!(sdk.contains(&format!("CONFIG_D0WD_PSRAM_CLK_IO={}\n", pins.clk)));
    for f in hand {
        assert!(!text(f).contains("CONFIG_D0WD_PSRAM_"), "{f}");
    }
}

#[test]
fn csv_parsing() {
    let rows =
        parse_csv("# c\nnvs, data, nvs, 0x9000, 24K\n\napp, app, ota_0, 65536, 1M # x\n").unwrap();
    assert_eq!(
        (rows[0].offset, rows[0].size, rows[1].offset, rows[1].size),
        (0x9000, 24 * 1024, 0x10000, 1024 * 1024)
    );
    assert!(parse_csv("nvs, data, nvs, 0x9000\n").is_err());
    assert!(parse_csv("nvs, data, nvs, 0xZZ, 1K\n").is_err());
    assert!(parse_csv("nvs, data, nvs, 0x9000, 9999999M\n").is_err());
}

#[test]
fn hub_cores_profile_constants_are_the_generated_ones() {
    let generated = gen_profiles(&defs()).unwrap();
    assert_eq!(
        text(PROFILES_RS),
        generated,
        "{PROFILES_RS} is stale: cargo run -q --bin boardc -- gen"
    );
    assert_eq!(generated, gen_profiles(&defs()).unwrap(), "two runs differ");
    // Every board's constant, under the name hub-core and the firmware use.
    for b in defs().boards.values() {
        assert!(
            generated.contains(&format!("pub const {}: BoardProfile", const_name(b))),
            "{}",
            b.id
        );
    }
    assert!(generated.contains("pub const ZBBRIDGE_PR2: BoardProfile"));
}

/// The generated file names each board file by its path in the repository,
/// wherever the tree is checked out: a copy of the registry under
/// directories that are themselves called `boards` gives the same bytes.
#[test]
fn generated_profiles_do_not_depend_on_the_checkout_path() {
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let p = e.unwrap().path();
            let q = to.join(p.file_name().unwrap());
            if p.is_dir() {
                copy(&p, &q)
            } else {
                std::fs::copy(&p, &q).unwrap();
            }
        }
    }
    let tmp = std::env::temp_dir().join(format!("boardc-path-{}", std::process::id()));
    let root = tmp
        .join("boards")
        .join("work")
        .join("boards")
        .join("zigbee-rs-hub")
        .join("boards");
    let _ = std::fs::remove_dir_all(&tmp);
    copy(&repo().join("boards"), &root);
    let moved = Defs::load(&root).unwrap();
    let generated = gen_profiles(&moved).unwrap();
    let _ = std::fs::remove_dir_all(&tmp);
    assert_eq!(generated, gen_profiles(&defs()).unwrap());
    assert_eq!(generated, text(PROFILES_RS));
    assert!(!generated.contains(&*tmp.to_string_lossy()));
    assert!(
        generated.contains(": `boards/boards/sonoff/zbbridge-pr2.toml` ("),
        "doc paths are repository paths"
    );
    assert!(moved.registry_path(&repo().join("Cargo.toml")).is_err());
}
