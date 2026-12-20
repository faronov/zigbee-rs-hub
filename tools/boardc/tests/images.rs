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
/// What CI runs: ci.yml and its jobs' scripts (tools/ci/<job>.sh, where
/// the steps' commands are).
fn ci_text() -> String {
    let mut ci = text(".github/workflows/ci.yml");
    let mut scripts: Vec<_> = std::fs::read_dir(repo().join("tools/ci"))
        .expect("tools/ci")
        .map(|e| e.expect("tools/ci").path())
        .filter(|p| p.extension().is_some_and(|x| x == "sh"))
        .collect();
    scripts.sort();
    for p in scripts {
        ci.push('\n');
        ci.push_str(
            &std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display())),
        );
    }
    ci
}
fn plans() -> Vec<ImagePlan> {
    let d = defs();
    d.images.values().map(|i| d.plan(i).unwrap()).collect()
}

/// The sdkconfig ESP-IDF starts from: the files in order, each followed by
/// its target-specific file (`<file>.<idf target>`) if there is one, a later
/// line overriding an earlier one (`# CONFIG_X is not set` sets `n`); each
/// key with the index of its last line (a Kconfig choice is the option set
/// to `y` last).
fn effective_sdkconfig(files: &[String], target: &str) -> BTreeMap<String, (usize, String)> {
    let mut out = BTreeMap::new();
    let mut n = 0;
    for f in files {
        let specific = format!("{f}.{target}");
        let texts = [
            Some(text(f)),
            std::fs::read_to_string(repo().join(&specific)).ok(),
        ];
        for line in texts.iter().flatten().flat_map(|t| t.lines()) {
            let line = line.trim();
            let kv = match line.strip_prefix("# ") {
                Some(rest) => rest
                    .strip_suffix(" is not set")
                    .filter(|k| k.starts_with("CONFIG_"))
                    .map(|k| (k, "n")),
                None if line.starts_with('#') => None,
                None => line.split_once('='),
            };
            if let Some((k, v)) = kv {
                n += 1;
                out.insert(k.to_string(), (n, v.to_string()));
            }
        }
    }
    out
}

#[test]
fn the_sdkconfig_reader_follows_kconfig() {
    let dir = std::env::temp_dir().join(format!("boardc-sdkconfig-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let rel = |n: &str| dir.join(n).to_str().unwrap().to_string();
    std::fs::write(
        dir.join("a"),
        "CONFIG_SPIRAM=y\nCONFIG_X_4MB=y\n# a comment\n",
    )
    .unwrap();
    std::fs::write(dir.join("a.esp32"), "CONFIG_FREQ=\"80m\"\n").unwrap();
    std::fs::write(
        dir.join("b"),
        "# CONFIG_SPIRAM is not set\nCONFIG_X_16MB=y\n",
    )
    .unwrap();
    // Absolute paths: repo().join() keeps them.
    let cfg = effective_sdkconfig(&[rel("a"), rel("b")], "esp32");
    assert_eq!(cfg["CONFIG_SPIRAM"].1, "n");
    assert_eq!(cfg["CONFIG_FREQ"].1, "\"80m\"");
    assert_eq!(choice(&cfg, "CONFIG_X_"), Some("16MB"));
    let cfg = effective_sdkconfig(&[rel("a")], "esp32s3");
    assert!(!cfg.contains_key("CONFIG_FREQ"));
    let _ = std::fs::remove_dir_all(dir);
}

/// Whether `needle` is in `hay` as whole words: what precedes it is the
/// start, white space, `(`, `=` or a quote, what follows it the end, white space, a quote,
/// `;` or `)` (`--features board-gw90` is not in `--features board-gw90x`,
/// `$GITHUB_WORKSPACE/target-gw9` not in `$GITHUB_WORKSPACE/target-gw90`).
fn has_token(hay: &str, needle: &str) -> bool {
    hay.match_indices(needle).any(|(at, _)| {
        let before = hay[..at].chars().next_back();
        let after = hay[at + needle.len()..].chars().next();
        before.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '=' | '"' | '\''))
            && after.is_none_or(|c| c.is_whitespace() || matches!(c, '"' | '\'' | ';' | ')'))
    })
}

#[test]
fn tokens_are_whole_words() {
    let block = "  cargo build --features board-gw90 ${cargo_args}\n  stash \"$root/target-safeboot-gw90\"\n";
    assert!(has_token(block, "--features board-gw90"));
    assert!(!has_token(block, "--features board-gw9"));
    assert!(!has_token(
        "--features board-gw90,x",
        "--features board-gw90"
    ));
    assert!(has_token(block, "stash \"$root/target-safeboot-gw90\""));
    let release = "(cd firmware/gw90 && CARGO_TARGET_DIR=\"$GITHUB_WORKSPACE/target-gw90\" cargo";
    assert!(has_token(release, "$GITHUB_WORKSPACE/target-gw90"));
    assert!(!has_token(release, "$GITHUB_WORKSPACE/target-gw9"));
    assert!(has_token(
        "CARGO_TARGET_DIR: ${{ github.workspace }}/target-lite\n",
        "${{ github.workspace }}/target-lite"
    ));
    assert!(!has_token("MCU=esp32s3 cargo", "MCU=esp32"));
}

/// The `KEY=value` assignments before `tools/make-app-image.sh release <out>
/// <elf>` on the line of `ci` that writes `out`.
///
/// Or, for a firmware CI sizes in a loop (`for v in zrh-lite zrh-lite-znp;
/// do … tools/make-app-image.sh release "target/$v-app.bin" "$v"`), the line
/// of the loop over `elf`.
fn make_app_image(ci: &str, out: &str, elf: &str) -> Option<BTreeMap<String, String>> {
    let tail = format!("tools/make-app-image.sh release {out} {elf}");
    let lines: Vec<&str> = ci.lines().collect();
    let line = lines
        .iter()
        .find(|l| l.trim_end().ends_with(&tail))
        .or_else(|| {
            let start = lines.iter().position(|l| {
                let l = l.trim_start();
                l.starts_with("for v in ")
                    && l.split_whitespace().any(|w| w.trim_end_matches(';') == elf)
            })?;
            lines[start..].iter().find(|l| {
                l.trim_end()
                    .ends_with("tools/make-app-image.sh release \"target/$v-app.bin\" \"$v\"")
            })
        })?;
    let head = &line[..line.find("tools/make-app-image.sh").unwrap()];
    Some(
        head.split_whitespace()
            .filter_map(|w| w.split_once('='))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    )
}

/// The body of `tools/build-hub-firmware.sh`'s `if` for `--layout <layout>`
/// (`if [ "$layout" = x ]; then`, or `if [ "$layout" = all ] || [ "$layout"
/// = x ]; then`), up to its `fi`.
fn layout_block<'a>(script: &'a str, layout: &str) -> Option<&'a str> {
    let test = format!("[ \"$layout\" = {layout} ]");
    let mut at = 0;
    for line in script.split_inclusive('\n') {
        at += line.len();
        let l = line.trim_end();
        if l.starts_with("if ") && l.ends_with("; then") && l.contains(&test) {
            let body = &script[at..];
            return Some(&body[..body.find("\nfi\n")?]);
        }
    }
    None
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
            Some(p.package.as_str()),
            "{}: package name",
            p.id
        );
        let bins = manifest["bin"].as_array().expect("[[bin]]");
        assert!(
            bins.iter()
                .any(|b| b["name"].as_str() == Some(p.package.as_str())),
            "{}: no binary {}",
            p.id,
            p.package
        );
        let defaults: Vec<&str> = pkg["metadata"]["esp-idf-sys"]["esp_idf_sdkconfig_defaults"]
            .as_array()
            .expect("esp_idf_sdkconfig_defaults")
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        // A crate build reads the crate's list; tools/build-hub-firmware.sh
        // sets its own (tools/test_hub_build.py runs it for every image).
        if p.script.is_none() {
            assert_eq!(
                defaults, p.sdkconfig,
                "{}: the crate's sdkconfig list",
                p.id
            );
        }
        for x in &p.cargo_features {
            assert!(
                manifest["features"].get(x).is_some(),
                "{}: {} has no feature {x}",
                p.id,
                p.krate
            );
        }
        // The crate runs the board's profile (`hub_core::profile::X` in
        // main.rs, or `profile::X` in tbr-hub's board.rs).
        let path = format!("profile::{}", p.profile);
        let names_it = |src: &str| {
            src.match_indices(&path).any(|(at, _)| {
                !src[at + path.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
            })
        };
        let srcs = std::fs::read_dir(repo().join(&p.krate).join("src")).unwrap();
        assert!(
            srcs.filter_map(|e| std::fs::read_to_string(e.unwrap().path()).ok())
                .any(|t| names_it(&t)),
            "{}: {}/src never names profile::{}",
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
        let cfg = effective_sdkconfig(&p.sdkconfig, &p.chip);
        assert_eq!(
            cfg.get("CONFIG_APP_PROJECT_VER").map(|(_, v)| v.as_str()),
            Some(format!("\"{}-{version}\"", p.firmware).as_str()),
            "{}: the app version",
            p.id
        );
        assert_eq!(
            choice(&cfg, "CONFIG_ESPTOOLPY_FLASHSIZE_"),
            Some(p.idf_flash.as_ref().unwrap_or(&p.flash.size).as_str()),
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
        // The S3's PSRAM mode is a choice (quad by default); the classic
        // ESP32's PSRAM is quad only.
        if p.chip == "esp32s3"
            && let Some(mode) = p.psram
        {
            let got = choice(&cfg, "CONFIG_SPIRAM_MODE_").unwrap_or("QUAD");
            let want = if mode == "octal" { "OCT" } else { "QUAD" };
            assert_eq!(got, want, "{}: CONFIG_SPIRAM_MODE_", p.id);
        }
        // The minimum chip revision: a choice, `CONFIG_ESP32_REV_MIN_3`
        // (v3.0, 300), `_3_1` (v3.1, 301); none set: 0.
        let prefix = format!("CONFIG_{}_REV_MIN_", p.chip.to_uppercase());
        let rev = choice(&cfg, &prefix).map_or(0, |r| {
            let (major, minor) = r.split_once('_').unwrap_or((r, "0"));
            major.parse::<u32>().unwrap() * 100 + minor.parse::<u32>().unwrap()
        });
        assert_eq!(rev, p.min_rev_full, "{}: {prefix}", p.id);
    }
}

#[test]
fn every_images_hardware_settings_are_its_board_fragment_alone() {
    // RFC 0001 PR 9: the flash, PSRAM and chip revision settings come from
    // the generated board fragment, last in the list; no hand-written file
    // of the image repeats one. Two files still do, for builds that have no
    // image in the registry: the Thread BR bridge's (tbr-bridge) and the
    // no-PSRAM profile (zrh-slzb06).
    const OTHER_BUILDS: [&str; 2] = [
        "firmware/bridge/sdkconfig.defaults",
        "firmware/gateway/sdkconfig.no-psram",
    ];
    let key = |line: &str| {
        let line = line.trim();
        line.strip_prefix("# ")
            .and_then(|l| l.strip_suffix(" is not set"))
            .or_else(|| line.split_once('=').map(|(k, _)| k))
            .filter(|k| k.starts_with("CONFIG_"))
            .map(str::to_string)
    };
    for p in plans() {
        let (fragment, hand) = p.sdkconfig.split_last().unwrap();
        let (name, lines) = board_sdkconfig(&p).unwrap();
        assert_eq!(
            fragment,
            &format!("boards/{SDKCONFIG_DIR}/{name}"),
            "{}",
            p.id
        );
        let generated = text(fragment);
        for l in &lines {
            assert!(
                generated.lines().any(|g| g == l),
                "{}: {fragment} lacks {l}",
                p.id
            );
        }
        // A choice's other options count as the same setting.
        let setting = |k: &str| {
            [
                "CONFIG_ESPTOOLPY_FLASHSIZE_",
                "CONFIG_ESPTOOLPY_FLASHMODE_",
                "CONFIG_ESPTOOLPY_FLASHFREQ_",
                "CONFIG_SPIRAM_MODE_",
                "CONFIG_SPIRAM_SPEED_",
                "CONFIG_ESP32_REV_MIN_",
                "CONFIG_ESP32S3_REV_MIN_",
            ]
            .into_iter()
            .find(|c| k.starts_with(c))
            .map_or(k.to_string(), str::to_string)
        };
        let fixed: Vec<String> = lines
            .iter()
            .filter_map(|l| key(l))
            .map(|k| setting(&k))
            .collect();
        for f in hand.iter().filter(|f| !OTHER_BUILDS.contains(&f.as_str())) {
            for l in text(f).lines() {
                if let Some(k) = key(l) {
                    assert!(
                        !fixed.contains(&setting(&k)),
                        "{}: {f} sets {k}, a hardware setting of the board fragment",
                        p.id
                    );
                }
            }
        }
        // The classic ESP32's PSRAM: its clock is the flash's, its pins the board's.
        let cfg = effective_sdkconfig(&p.sdkconfig, &p.chip);
        if p.chip == "esp32" && p.psram.is_some() {
            assert_eq!(
                choice(&cfg, "CONFIG_SPIRAM_SPEED_"),
                Some(p.flash.freq.to_uppercase().as_str()),
                "{}",
                p.id
            );
        }
        for (k, pin) in [
            ("CONFIG_D0WD_PSRAM_CS_IO", p.psram_pins.map(|x| x.cs)),
            ("CONFIG_D0WD_PSRAM_CLK_IO", p.psram_pins.map(|x| x.clk)),
        ] {
            assert_eq!(
                cfg.get(k).map(|(_, v)| v.clone()),
                pin.map(|n| n.to_string()),
                "{}: {k}",
                p.id
            );
        }
    }
}

#[test]
fn every_updater_is_what_build_hub_firmware_builds() {
    let script = text("tools/build-hub-firmware.sh");
    for p in plans() {
        let Some(u) = &p.updater else { continue };
        let block = layout_block(&script, &u.build).unwrap_or_else(|| {
            panic!("{}: no --layout {} in build-hub-firmware.sh", p.id, u.build)
        });
        for want in [
            format!("cd \"$root/{}\"", u.krate),
            // Built there (CARGO_TARGET_DIR=…), or stashed there.
            format!("\"$root/{}\"", u.target_dir),
        ] {
            assert!(
                has_token(block, &want),
                "{}: --layout {} lacks {want:?}",
                p.id,
                u.build
            );
        }
        // The S3 is the script's default chip; another one is named.
        if p.chip != "esp32s3" {
            for want in [
                format!("MCU={}", p.chip),
                format!("--target {}", p.rust_target),
            ] {
                assert!(
                    has_token(block, &want),
                    "{}: --layout {} lacks {want:?}",
                    p.id,
                    u.build
                );
            }
        }
        if u.features.is_empty() {
            assert!(
                !block.contains("--features"),
                "{}: --layout {} builds with features, the image lists none",
                p.id,
                u.build
            );
        } else {
            let want = format!("--features {}", u.features.join(","));
            assert!(
                has_token(block, &want),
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

/// The `KEY=value` assignments of every line of `ci` that makes an image
/// of `elf` (`tools/make-app-image.sh release <out> <elf>`), with its `out`.
fn sized(ci: &str, elf: &str) -> Vec<(String, BTreeMap<String, String>)> {
    let tail = format!(" {elf}");
    ci.lines()
        .filter(|l| l.contains("tools/make-app-image.sh release ") && l.trim_end().ends_with(&tail))
        .filter_map(|l| {
            let out = l.split_whitespace().rev().nth(1)?.to_string();
            Some((out.clone(), make_app_image(ci, &out, elf)?))
        })
        .collect()
}

/// Partition tables no `make-partition-table.sh` line of CI makes (the
/// lite edition's safeboot table, of the HMG-01 Plus and the Zigbee Bridge
/// Pro: CI's release-images.py dry runs make it).
const NO_CI_TABLE: [&str; 1] = ["firmware/lite/partitions-safeboot.csv"];

#[test]
fn every_image_is_built_and_sized_as_the_workflows_do() {
    let release = text(".github/workflows/hub-release.yml");
    let ci = ci_text();
    for p in plans() {
        if let Some(script) = &p.script {
            // tools/build-hub-firmware.sh builds it (tools/test_hub_build.py
            // checks how): --layout <script>, or its default (all) for the
            // Thread BR board's layouts.
            let named = has_token(
                &release,
                &format!("tools/build-hub-firmware.sh --layout {script} --locked"),
            );
            let all = matches!(script.as_str(), "4mb" | "8mb" | "devtools")
                && release.lines().any(|l| {
                    l.trim_end()
                        .ends_with("tools/build-hub-firmware.sh --locked")
                });
            assert!(
                named || all,
                "{}: hub-release.yml never runs build-hub-firmware.sh for {script}",
                p.id
            );
        } else {
            // The release build: `(cd <crate> && … cargo build --release
            // --locked [--features …])`, with exactly the image's features.
            let open = format!("(cd {} && ", p.krate);
            let builds: Vec<&str> = release
                .lines()
                .filter(|l| l.contains(&open) && l.contains("cargo build --release"))
                .collect();
            let want = match p.cargo_features.as_slice() {
                [] => None,
                f => Some(format!("--features {}", f.join(","))),
            };
            assert!(
                builds.iter().any(|l| match &want {
                    None => !l.contains("--features"),
                    Some(w) => has_token(l, w),
                }),
                "{}: hub-release.yml never builds {} with {want:?}: {builds:?}",
                p.id,
                p.krate
            );
            // Into its target dir: the default `target`, CARGO_TARGET_DIR,
            // or a copy of the ELF there (the Dongle Max's developer edition).
            let target = [
                format!("$GITHUB_WORKSPACE/{}", p.target_dir),
                format!("${{{{ github.workspace }}}}/{}", p.target_dir),
                format!("\"{}/$elf\"", p.target_dir),
            ];
            assert!(
                p.target_dir == "target" || target.iter().any(|t| has_token(&release, t)),
                "{}: hub-release.yml never builds into {}",
                p.id,
                p.target_dir
            );
        }
        // CI makes the image's partition table, for the image's flash (the
        // CSVs themselves are the layouts': tests/equality.rs); but for the
        // tables only the release's dry run makes.
        let table = format!("tools/make-partition-table.sh {} ", p.csv);
        let lines: Vec<&str> = ci.lines().filter(|l| l.contains(&table)).collect();
        assert!(
            !lines.is_empty() || NO_CI_TABLE.contains(&p.csv.as_str()),
            "{}: ci.yml never makes {}'s table",
            p.id,
            p.csv
        );
        for l in lines {
            assert!(
                l.trim_end().ends_with(&format!(" {}", p.flash.size)),
                "{}: {l:?} is not for {}",
                p.id,
                p.flash.size
            );
        }
        // CI's size check of the app: the line that writes
        // `target/<firmware>-app.bin`, or the one in the image's target dir
        // (the S3's: `TARGET_DIR=target-8mb-opi … tbr-hub`; `target`, the
        // default). A developer edition may have none.
        let own = format!("target/{}-app.bin", p.firmware);
        let env = make_app_image(&ci, &own, &p.package).or_else(|| {
            sized(&ci, &p.package)
                .into_iter()
                .find(|(_, e)| {
                    e.get("TARGET_DIR").map_or("target", String::as_str) == p.target_dir
                        && e.contains_key("MAX_APP_BYTES")
                })
                .map(|(_, e)| e)
        });
        let Some(env) = env else {
            assert_eq!(
                p.edition, "devtools",
                "{}: ci.yml never sizes its app",
                p.id
            );
            continue;
        };
        let get = |k: &str| env.get(k).map(String::as_str);
        assert_eq!(
            get("MAX_APP_BYTES"),
            Some(p.max_app.to_string().as_str()),
            "{}: app MAX_APP_BYTES",
            p.id
        );
        assert_eq!(
            get("FLASH_SIZE").unwrap_or("4MB"),
            p.flash.size,
            "{}: app FLASH_SIZE",
            p.id
        );
        assert_eq!(
            get("CHIP").unwrap_or("esp32s3"),
            p.chip,
            "{}: app CHIP",
            p.id
        );
        assert_eq!(
            get("FLASH_FREQ").unwrap_or("80m"),
            p.flash.freq,
            "{}: app FLASH_FREQ",
            p.id
        );
        assert_eq!(
            get("MIN_REV_FULL").unwrap_or("0"),
            p.min_rev_full.to_string(),
            "{}: app MIN_REV_FULL",
            p.id
        );
        if let Some(u) = &p.updater {
            let named = has_token(
                &release,
                &format!("tools/build-hub-firmware.sh --layout {} --locked", u.build),
            );
            let all = u.build == "safeboot"
                && release.lines().any(|l| {
                    l.trim_end()
                        .ends_with("tools/build-hub-firmware.sh --locked")
                });
            assert!(
                named || all,
                "{}: hub-release.yml never builds the updater (--layout {})",
                p.id,
                u.build
            );
            // CI's size checks of the updater built there for this chip (one
            // target dir may hold another chip's updater too: target-safeboot
            // has the S3's and the classic ESP32's), for this flash size.
            let mine: Vec<BTreeMap<String, String>> = sized(&ci, "zrh-safeboot")
                .into_iter()
                .map(|(_, e)| e)
                .filter(|e| {
                    e.get("TARGET_DIR").map_or("target", String::as_str) == u.target_dir
                        && e.get("CHIP").map_or("esp32s3", String::as_str) == p.chip
                })
                .collect();
            assert!(
                !mine.is_empty(),
                "{}: ci.yml never sizes the {} updater in {}",
                p.id,
                p.chip,
                u.target_dir
            );
            // The check for this flash size's slot; or, for the same ELF (one
            // updater build for every flash size: the S3's), a check at a
            // slot no larger (ci.yml sizes it in the 4 MB layout's 832 KiB,
            // the 8 MB layout's slot is 1 MiB).
            let slot = |e: &BTreeMap<String, String>| {
                e.get("MAX_APP_BYTES").and_then(|v| v.parse::<u32>().ok())
            };
            let same: Vec<_> = mine
                .iter()
                .filter(|e| e.get("FLASH_SIZE").map_or("4MB", String::as_str) == p.flash.size)
                .collect();
            if same.is_empty() {
                assert!(
                    mine.iter().any(|e| slot(e).is_some_and(|m| m <= u.max_app)),
                    "{}: ci.yml sizes the updater in {} at no slot of {} B or less",
                    p.id,
                    u.target_dir,
                    u.max_app
                );
            }
            for e in same {
                assert_eq!(slot(e), Some(u.max_app), "{}: updater MAX_APP_BYTES", p.id);
            }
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
