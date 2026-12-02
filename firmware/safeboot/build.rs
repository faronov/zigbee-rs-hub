//! Test builds only (both unset in the release): `ZRH_RELEASES_URL`, the
//! releases base the online install reads instead of GitHub's
//! (`https://host:port/releases`, with `download/<tag>/…` and
//! `latest/download/…` under it), and `ZRH_TEST_ROOT`, a DER root
//! certificate trusted besides GitHub's (the test server's).

use std::path::Path;
use std::{env, fs};

fn main() {
    embuild::espidf::sysenv::output();
    println!("cargo:rerun-if-env-changed=ZRH_RELEASES_URL");
    println!("cargo:rerun-if-env-changed=ZRH_TEST_ROOT");
    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("test-root.der");
    let der = match env::var("ZRH_TEST_ROOT") {
        Ok(p) if !p.is_empty() => {
            println!("cargo:rerun-if-changed={p}");
            fs::read(&p).unwrap_or_else(|e| panic!("ZRH_TEST_ROOT {p}: {e}"))
        }
        _ => Vec::new(),
    };
    fs::write(out, der).unwrap();
}
