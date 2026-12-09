//! `boardc`: the RFC 0001 proof of concept's command line.
//!
//!   cargo run -- list                 boards, layouts, images
//!   cargo run -- validate             every finding; exit 1 on an error
//!   cargo run -- inspect <board>      the lowered BoardProfile and its pins
//!   cargo run -- gen-rust             the profiles as Rust source (stdout)
//!   cargo run -- gen-csv <layout>     a partition table as CSV (stdout)
//!   cargo run -- plan <image>         the image's build plan
//!   cargo run -- schema               (re)write defs/schema/*.schema.json

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;

use boardc_poc::{Defs, Severity, collect_pins, gen_csv, gen_rust, schemas};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("defs")
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let defs = match Defs::load(&root()) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    match arg(0) {
        "list" => {
            for b in defs.boards.values() {
                println!("board  {:24} {:?} {} + {}", b.id, b.status, b.host.chip, b.ncp.chip);
            }
            for l in defs.layouts.values() {
                println!("layout {:24} {} MB", l.id, l.flash_mb);
            }
            for i in defs.images.values() {
                println!("image  {:24} {} on {} ({}, {})", i.id, i.firmware, i.board, i.edition, i.resources);
            }
        }
        "validate" => {
            let f = defs.validate();
            for x in &f {
                println!("{x}");
            }
            let errors = f.iter().filter(|x| x.severity == Severity::Error).count();
            println!("{} boards, {} layouts, {} images: {errors} errors", defs.boards.len(), defs.layouts.len(), defs.images.len());
            if errors > 0 {
                return ExitCode::FAILURE;
            }
        }
        "inspect" => {
            let Some(b) = defs.boards.get(arg(1)) else {
                eprintln!("unknown board {:?}", arg(1));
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
        "gen-rust" => match gen_rust(&defs) {
            Ok(s) => print!("{s}"),
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        },
        "gen-csv" => match defs.layouts.get(arg(1)) {
            Some(l) => print!("{}", gen_csv(l)),
            None => {
                eprintln!("unknown layout {:?}", arg(1));
                return ExitCode::FAILURE;
            }
        },
        "plan" => match defs.plan(arg(1)) {
            Ok(p) => println!("{p:#?}\n{}", p.command()),
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        },
        "schema" => {
            let dir = root().join("schema");
            std::fs::create_dir_all(&dir).unwrap();
            for (name, text) in schemas() {
                std::fs::write(dir.join(name), text).unwrap();
                println!("wrote defs/schema/{name}");
            }
        }
        _ => {
            eprintln!("usage: boardc list | validate | inspect <board> | gen-rust | gen-csv <layout> | plan <image> | schema");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
