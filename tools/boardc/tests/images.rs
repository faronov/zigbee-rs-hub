//! The image layer against the tree that builds and releases the images
//! today (RFC 0001, PR 5): each `boards/images` file resolves to what its
//! firmware crate, its effective sdkconfig, `tools/build-hub-firmware.sh`,
//! the release workflow and CI's size check use. A change on either side
//! fails here until the other follows. (`tools/test_release_images.py`
//! checks `boards/generated/images.json` against `tools/release-images.py`.)

use std::collections::BTreeMap;
use std::path::PathBuf;

use hub_boardc::*;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn defs() -> Defs {
    Defs::load(&repo().join("boards")).expect("boards/ loads")
}
fn text(rel: &str) -> String {
    std::fs::read_to_string(repo().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}
fn plans() -> Vec<ImagePlan> {
    let d = defs();
    d.images.values().map(|i| d.plan(i).unwrap()).collect()
}

/// The sdkconfig ESP-IDF starts from: the files in order, a later line
/// overriding an earlier one; each key with the index of its last line (a
/// Kconfig choice is the option set to `y` last).
fn effective_sdkconfig(files: &[String]) -> BTreeMap<String, (usize, String)> {
    let mut out = BTreeMap::new();
    let mut n = 0;
    for f in files {
        for line in text(f).lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                n += 1;
                out.insert(k.to_string(), (n, v.to_string()));
            }
        }
    }
    out
}

/// The option of a Kconfig choice (`CONFIG_ESPTOOLPY_FLASHSIZE_`) set last.
fn choice<'a>(cfg: &'a BTreeMap<String, (usize, String)>, prefix: &str) -> Option<&'a str> {
    cfg.iter()
        .filter(|(k, (_, v))| k.starts_with(prefix) && v == "y")
        .max_by_key(|(_, (n, _))| *n)
        .map(|(k, _)| &k[prefix.len()..])
}

#[test]
fn every_image_is_its_crates_build() {
    for p in plans() {
        let manifest: toml::Value = text(&format!("{}/Cargo.toml", p.krate)).parse().unwrap();
        let pkg = &manifest["package"];
        assert_eq!(
            pkg["name"].as_str(),
            Some(p.firmware.as_str()),
            "{}: package name",
            p.id
        );
        let bins = manifest["bin"].as_array().expect("[[bin]]");
        assert!(
            bins.iter()
                .any(|b| b["name"].as_str() == Some(p.firmware.as_str())),
            "{}: no binary {}",
            p.id,
            p.firmware
        );
        let defaults: Vec<&str> = pkg["metadata"]["esp-idf-sys"]["esp_idf_sdkconfig_defaults"]
            .as_array()
            .expect("esp_idf_sdkconfig_defaults")
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(
            defaults, p.sdkconfig,
            "{}: the crate's sdkconfig list",
            p.id
        );
        let main = text(&format!("{}/src/main.rs", p.krate));
        assert!(
            main.contains(&format!("hub_core::profile::{}", p.profile)),
            "{}: {}/src/main.rs does not run hub_core::profile::{}",
            p.id,
            p.krate,
            p.profile
        );
    }
}

#[test]
fn every_images_sdkconfig_says_its_name_flash_and_psram() {
    for p in plans() {
        let manifest: toml::Value = text(&format!("{}/Cargo.toml", p.krate)).parse().unwrap();
        let version = manifest["package"]["version"].as_str().unwrap();
        let cfg = effective_sdkconfig(&p.sdkconfig);
        assert_eq!(
            cfg.get("CONFIG_APP_PROJECT_VER").map(|(_, v)| v.as_str()),
            Some(format!("\"{}-{version}\"", p.firmware).as_str()),
            "{}: the app version",
            p.id
        );
        assert_eq!(
            choice(&cfg, "CONFIG_ESPTOOLPY_FLASHSIZE_"),
            Some(p.flash.size.as_str()),
            "{}: flash size",
            p.id
        );
        assert_eq!(
            choice(&cfg, "CONFIG_ESPTOOLPY_FLASHMODE_"),
            Some(p.flash.mode.to_uppercase().as_str()),
            "{}: flash mode",
            p.id
        );
        assert_eq!(
            choice(&cfg, "CONFIG_ESPTOOLPY_FLASHFREQ_"),
            Some(p.flash.freq.to_uppercase().as_str()),
            "{}: flash frequency",
            p.id
        );
        let spiram = cfg.get("CONFIG_SPIRAM").is_some_and(|(_, v)| v == "y");
        assert_eq!(spiram, p.psram.is_some(), "{}: CONFIG_SPIRAM", p.id);
    }
}

#[test]
fn every_updater_is_what_build_hub_firmware_builds() {
    let script = text("tools/build-hub-firmware.sh");
    for p in plans() {
        let Some(u) = &p.updater else { continue };
        let open = format!("if [ \"$layout\" = {} ]; then\n", u.build);
        let at = script.find(&open).unwrap_or_else(|| {
            panic!("{}: no --layout {} in build-hub-firmware.sh", p.id, u.build)
        });
        let block = &script[at + open.len()..];
        let block = &block[..block.find("\nfi\n").unwrap()];
        for want in [
            format!("cd \"$root/{}\"", u.krate),
            format!("MCU={}", p.chip),
            format!("--target {}", p.rust_target),
            format!("--features {}", u.features.join(",")),
            format!("stash \"$root/{}\"", u.target_dir),
        ] {
            assert!(
                block.contains(&want),
                "{}: --layout {} lacks {want:?}",
                p.id,
                u.build
            );
        }
        let cargo: toml::Value = text(&format!("{}/Cargo.toml", u.krate)).parse().unwrap();
        for x in &u.features {
            assert!(
                cargo["features"].get(x).is_some(),
                "{}: {} has no feature {x}",
                p.id,
                u.krate
            );
        }
    }
}

#[test]
fn every_image_is_built_and_sized_as_the_workflows_do() {
    let release = text(".github/workflows/hub-release.yml");
    let ci = text(".github/workflows/ci.yml");
    for p in plans() {
        let app = format!(
            "(cd {} && CARGO_TARGET_DIR=\"$GITHUB_WORKSPACE/{}\"",
            p.krate, p.target_dir
        );
        assert!(
            release.contains(&app),
            "{}: hub-release.yml lacks {app:?}",
            p.id
        );
        let image = format!(
            "CHIP={} FLASH_SIZE={} FLASH_FREQ={} MAX_APP_BYTES={} tools/make-app-image.sh release target/{}-app.bin {}",
            p.chip, p.flash.size, p.flash.freq, p.max_app, p.firmware, p.firmware
        );
        assert!(ci.contains(&image), "{}: ci.yml lacks {image:?}", p.id);
        let table = format!("tools/make-partition-table.sh {} ", p.csv);
        assert!(ci.contains(&table), "{}: ci.yml lacks {table:?}", p.id);
        if let Some(u) = &p.updater {
            let layout = format!("tools/build-hub-firmware.sh --layout {} --locked", u.build);
            assert!(
                release.contains(&layout),
                "{}: hub-release.yml lacks {layout:?}",
                p.id
            );
            let image = format!(
                "TARGET_DIR={} CHIP={} FLASH_SIZE={} FLASH_FREQ={} MAX_APP_BYTES={} tools/make-app-image.sh release",
                u.target_dir, p.chip, p.flash.size, p.flash.freq, u.max_app
            );
            assert!(ci.contains(&image), "{}: ci.yml lacks {image:?}", p.id);
        }
    }
}

#[test]
fn gw90_plan() {
    let p = plans()
        .into_iter()
        .find(|p| p.id == "avatto-gw90")
        .expect("avatto-gw90");
    assert_eq!(
        (
            p.firmware.as_str(),
            p.profile.as_str(),
            p.edition,
            p.layout.as_str()
        ),
        ("zrh-gw90", "AVATTO_GW90", "lite", "safeboot-16mb")
    );
    // Its in-package PSRAM is not usable: no PSRAM in the image.
    assert_eq!(p.psram, None);
    assert_eq!((p.app_offset, p.max_app), (0x20_0000, 0x60_0000));
    let u = p.updater.unwrap();
    assert_eq!(
        (u.offset, u.max_app, u.suffix.as_str()),
        (0x1_0000, 0x1F_0000, "gw90")
    );
}
