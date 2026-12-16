//! `cargo run --bin boardc`: the board compiler's command line (RFC 0001).
//!
//!   boardc list                  boards, layouts and images
//!   boardc validate [--strict]   every finding; exit 1 on an error (on a warning with --strict)
//!   boardc inspect <board>       the lowered BoardProfile, its pins and its check
//!   boardc plan <image> [--json] how the image is built and released (--json: its images.json entry)
//!   boardc schema [--check]      write boards/schema/*.schema.json (--check: fail if stale)
//!   boardc gen [--check]         write the generated files (hub-core's profile constants,
//!                                boards/generated/images.json, resources.json, the images'
//!                                board sdkconfig fragments; --check: fail if one is stale)
//!
//! (`cargo run -q --bin boardc -- <command>` from the repository root.)
//!
//! The registry is `boards/` at the repository root (`--defs <dir>` for
//! another one).

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;

use hub_boardc::{
    Defs, IMAGES_JSON, ImagePlan, PROFILES_RS, RESOURCES_JSON, SDKCONFIG_DIR, Severity,
    collect_pins, gen_images, gen_profiles, gen_resources, gen_sdkconfigs, schemas,
};

const USAGE: &str = "usage: cargo run -q --bin boardc -- [--defs <dir>] list | validate [--strict] | inspect <board> | plan <image> [--json] | schema [--check] | gen [--check]";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../boards");
    if let Some(i) = args.iter().position(|a| a == "--defs") {
        let Some(dir) = args.get(i + 1) else {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        };
        root = PathBuf::from(dir);
        args.drain(i..=i + 1);
    }
    let defs = match Defs::load(&root) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    match (arg(0), arg(1)) {
        ("list", "") => {
            for b in defs.boards.values() {
                println!(
                    "board  {:24} {:?} {} + {}",
                    b.id, b.status, b.host.chip, b.ncp.chip
                );
            }
            for l in defs.layouts.values() {
                println!("layout {:24} {} MB", l.id, l.flash_mb);
            }
            for i in defs.images.values() {
                println!("image  {:24} {} on {}", i.id, i.firmware, i.board);
            }
        }
        ("validate", strict @ ("" | "--strict")) => {
            let findings = defs.validate();
            for x in &findings {
                println!("{x}");
            }
            let count = |s| findings.iter().filter(|x| x.severity == s).count();
            let (errors, warnings) = (count(Severity::Error), count(Severity::Warning));
            println!(
                "{} boards, {} layouts, {} chips, {} images: {errors} errors, {warnings} warnings",
                defs.boards.len(),
                defs.layouts.len(),
                defs.chips.len(),
                defs.images.len()
            );
            if errors > 0 || (strict == "--strict" && warnings > 0) {
                return ExitCode::FAILURE;
            }
        }
        ("inspect", id) if !id.is_empty() => {
            let Some(b) = defs.boards.get(id) else {
                eprintln!("error: unknown board {id:?}");
                return ExitCode::FAILURE;
            };
            match defs.lower(b) {
                Ok(p) => {
                    let mut pins = BTreeSet::new();
                    collect_pins(&p, &mut pins);
                    println!("{p:#?}\npins: {pins:?}\ncheck: {:?}", p.check());
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::FAILURE;
                }
            }
        }
        ("plan", id) if !id.is_empty() && matches!(arg(2), "" | "--json") && args.len() <= 3 => {
            let Some(img) = defs.images.get(id) else {
                eprintln!("error: unknown image {id:?}");
                return ExitCode::FAILURE;
            };
            match defs.plan(img) {
                Ok(p) if arg(2) == "--json" => {
                    println!("{}", serde_json::to_string_pretty(&p).unwrap())
                }
                Ok(p) => print_plan(&p),
                Err(e) => {
                    eprintln!("error: image {id}: {e}");
                    return ExitCode::FAILURE;
                }
            }
        }
        ("schema", check @ ("" | "--check")) => {
            let dir = root.join("schema");
            let mut stale = false;
            for (name, text) in schemas() {
                let path = dir.join(name);
                if check == "--check" {
                    if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
                        eprintln!(
                            "error: boards/schema/{name} is stale: run `cargo run -q --bin boardc -- schema`"
                        );
                        stale = true;
                    }
                } else {
                    if let Err(e) = write_atomic(&path, &text) {
                        eprintln!("error: {}: {e}", path.display());
                        return ExitCode::FAILURE;
                    }
                    println!("wrote boards/schema/{name}");
                }
            }
            if stale {
                return ExitCode::FAILURE;
            }
        }
        ("gen", check @ ("" | "--check")) => {
            // Both generated before either is written: a failing one leaves
            // neither half updated.
            let generated = gen_profiles(&defs)
                .and_then(|p| Ok((p, gen_images(&defs)?, gen_sdkconfigs(&defs)?)));
            let outputs = match generated {
                Ok((profiles, images, fragments)) => [
                    (
                        PROFILES_RS.to_string(),
                        root.join("..").join(PROFILES_RS),
                        profiles,
                    ),
                    (
                        format!("boards/{IMAGES_JSON}"),
                        root.join(IMAGES_JSON),
                        images,
                    ),
                    (
                        format!("boards/{RESOURCES_JSON}"),
                        root.join(RESOURCES_JSON),
                        gen_resources(),
                    ),
                ]
                .into_iter()
                .chain(fragments.into_iter().map(|(name, text)| {
                    (
                        format!("boards/{SDKCONFIG_DIR}/{name}"),
                        root.join(SDKCONFIG_DIR).join(&name),
                        text,
                    )
                }))
                .collect::<Vec<_>>(),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let mut stale = false;
            // A board fragment no image uses any more goes too.
            let fragments = root.join(SDKCONFIG_DIR);
            let wanted: Vec<_> = outputs.iter().map(|(_, path, _)| path.clone()).collect();
            for old in std::fs::read_dir(&fragments)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| !wanted.contains(p))
            {
                let name = format!(
                    "boards/{SDKCONFIG_DIR}/{}",
                    old.file_name().unwrap().to_string_lossy()
                );
                if check == "--check" {
                    eprintln!(
                        "error: {name} is no image's board fragment: run `cargo run -q --bin boardc -- gen`"
                    );
                    stale = true;
                } else if let Err(e) = std::fs::remove_file(&old) {
                    eprintln!("error: {}: {e}", old.display());
                    return ExitCode::FAILURE;
                } else {
                    println!("removed {name}");
                }
            }
            for (name, path, text) in outputs {
                if check == "--check" {
                    if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
                        eprintln!("error: {name} is stale: run `cargo run -q --bin boardc -- gen`");
                        stale = true;
                    }
                } else {
                    if let Err(e) = write_atomic(&path, &text) {
                        eprintln!("error: {}: {e}", path.display());
                        return ExitCode::FAILURE;
                    }
                    println!("wrote {name}");
                }
            }
            if stale {
                return ExitCode::FAILURE;
            }
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

/// `boardc plan <image>`: the image and the commands that build it, as the
/// release workflow (`.github/workflows/hub-release.yml`) runs them.
fn print_plan(p: &ImagePlan) {
    println!(
        "image   {} ({}-<version>): board {}{} (hub_core::profile::{}), {} edition",
        p.id,
        p.firmware,
        p.board,
        p.variant
            .as_deref()
            .map(|v| format!(", variant {v}"))
            .unwrap_or_default(),
        p.profile,
        p.edition
    );
    println!(
        "chip    {} ({}), {}, flash {} {} {}, PSRAM {}",
        p.chip,
        p.rust_target,
        match p.min_rev_full {
            0 => "any revision".to_string(),
            r => format!("revision v{}.{} or later", r / 100, r % 100),
        },
        p.flash.size,
        p.flash.mode,
        p.flash.freq,
        p.psram.unwrap_or("none")
    );
    println!(
        "layout  {} ({}): app in `{}` at 0x{:X}, at most {} B",
        p.layout, p.csv, p.app_partition, p.app_offset, p.max_app
    );
    println!("sdkconfig {}", p.sdkconfig.join(" "));
    println!("package {} (its binary: {})", p.package, p.package);
    match &p.script {
        // The script picks the sdkconfig list, features and target dir
        // (`target_dir` may be where it keeps the ELF, not where cargo builds).
        Some(script) => println!(
            "app     tools/build-hub-firmware.sh --layout {script} --psram {} --locked  (the ELF in {}/)",
            p.psram.unwrap_or("quad"),
            p.target_dir
        ),
        None => println!(
            "app     (export CARGO_TARGET_DIR=\"$PWD/{}\"; cd {} && cargo build --release --locked{}{})",
            p.target_dir,
            p.krate,
            if p.default_features {
                ""
            } else {
                " --no-default-features"
            },
            if p.cargo_features.is_empty() {
                String::new()
            } else {
                format!(" --features {}", p.cargo_features.join(","))
            }
        ),
    }
    if let Some(s) = &p.shares {
        println!("shares  the bootloader, partition table, otadata and updater files of image {s}");
    }
    if let Some(s) = &p.bootloader_from {
        println!("boot    the bootloader of image {s}'s ESP-IDF build");
    }
    if let Some(u) = &p.updater {
        println!(
            "updater tools/build-hub-firmware.sh --layout {} --locked  ({} with {}, kept in {}/; `{}` at 0x{:X}, at most {} B; zrh-safeboot-<version>-{}.bin)",
            u.build,
            u.krate,
            if u.features.is_empty() {
                "no features".to_string()
            } else {
                u.features.join(",")
            },
            u.target_dir,
            u.partition,
            u.offset,
            u.max_app,
            u.suffix
        );
    }
}

/// Writes `text` to `path` through a temporary file beside it and a rename:
/// an interrupted run leaves the old file or the new one, never half of one.
fn write_atomic(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    let dir = path.parent().expect("a file path");
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().expect("a file name").to_string_lossy();
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}
