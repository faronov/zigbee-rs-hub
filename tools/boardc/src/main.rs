//! `cargo run --bin boardc`: the board compiler's command line (RFC 0001).
//!
//!   boardc list                  boards and layouts
//!   boardc validate [--strict]   every finding; exit 1 on an error (on a warning with --strict)
//!   boardc inspect <board>       the lowered BoardProfile, its pins and its check
//!   boardc schema [--check]      write boards/schema/*.schema.json (--check: fail if stale)
//!   boardc gen [--check]         write the generated sources (hub-core's profile constants;
//!                                --check: fail if one is stale)
//!
//! (`cargo run -q --bin boardc -- <command>` from the repository root.)
//!
//! The registry is `boards/` at the repository root (`--defs <dir>` for
//! another one).

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;

use hub_boardc::{Defs, PROFILES_RS, Severity, collect_pins, gen_profiles, schemas};

const USAGE: &str = "usage: cargo run -q --bin boardc -- [--defs <dir>] list | validate [--strict] | inspect <board> | schema [--check] | gen [--check]";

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
        }
        ("validate", strict @ ("" | "--strict")) => {
            let findings = defs.validate();
            for x in &findings {
                println!("{x}");
            }
            let count = |s| findings.iter().filter(|x| x.severity == s).count();
            let (errors, warnings) = (count(Severity::Error), count(Severity::Warning));
            println!(
                "{} boards, {} layouts, {} chips: {errors} errors, {warnings} warnings",
                defs.boards.len(),
                defs.layouts.len(),
                defs.chips.len()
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
                    if let Err(e) =
                        std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, text))
                    {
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
            let text = match gen_profiles(&defs) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let path = root.join("..").join(PROFILES_RS);
            if check == "--check" {
                if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
                    eprintln!(
                        "error: {PROFILES_RS} is stale: run `cargo run -q --bin boardc -- gen`"
                    );
                    return ExitCode::FAILURE;
                }
            } else {
                if let Err(e) = std::fs::create_dir_all(path.parent().unwrap())
                    .and_then(|()| std::fs::write(&path, text))
                {
                    eprintln!("error: {}: {e}", path.display());
                    return ExitCode::FAILURE;
                }
                println!("wrote {PROFILES_RS}");
            }
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
