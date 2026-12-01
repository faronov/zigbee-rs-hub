//! The trusted release-manifest keys, from the repository's `keys/`:
//! `release-manifest-ed25519.pub.pem` (slot 0) and
//! `release-manifest-ed25519-2.pub.pem` (slot 1, a rotation key), each an
//! Ed25519 public key as `openssl pkey -pubout` writes it. A missing file
//! leaves its slot empty; without any, `release::RELEASE_KEYS` is empty and
//! the hub and its updater report releases as `unchecked`.

use std::path::Path;
use std::{env, fs};

/// DER prefix of an Ed25519 SubjectPublicKeyInfo (RFC 8410) before the 32 key bytes.
const SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

fn base64(s: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for v in s.bytes().filter_map(val) {
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

fn key(path: &Path) -> Option<[u8; 32]> {
    let pem = fs::read_to_string(path).ok()?;
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = base64(&body);
    if der.len() != 44 || der[..12] != SPKI_PREFIX {
        panic!(
            "{}: not an Ed25519 public key (openssl pkey -pubout)",
            path.display()
        );
    }
    der[12..].try_into().ok()
}

fn main() {
    let keys = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../keys");
    println!("cargo:rerun-if-changed={}", keys.display());
    let slots = [
        "release-manifest-ed25519.pub.pem",
        "release-manifest-ed25519-2.pub.pem",
    ]
    .map(|f| key(&keys.join(f)));
    let item = |k: &Option<[u8; 32]>| match k {
        Some(k) => format!("Some({k:?})"),
        None => "None".into(),
    };
    let code = format!(
        "pub const RELEASE_KEYS: [Option<[u8; 32]>; 2] = [{}, {}];\n",
        item(&slots[0]),
        item(&slots[1])
    );
    fs::write(
        Path::new(&env::var("OUT_DIR").unwrap()).join("release_keys.rs"),
        code,
    )
    .unwrap();
}
