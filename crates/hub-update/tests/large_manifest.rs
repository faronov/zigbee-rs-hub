//! The updater's online check against a release manifest far larger than
//! the classic ESP32's updater can hold (hub 0.7.0's was 84 KB; its
//! largest free block 110 KB, and a buffer that doubles asks for 128 KiB):
//! the check streams it, so the memory it takes stays small and does not
//! grow with the manifest. A counting allocator (this test binary's own)
//! measures the peak above what was held before the check.

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine;
use ed25519_compact::{KeyPair, Seed};
use hub_update::fetch::Fetch;
use hub_update::release::{self, MANIFEST, SIGNATURE, Signature, Spec};

struct Counting;

static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            let now = NOW.fetch_add(l.size(), Ordering::SeqCst) + l.size();
            PEAK.fetch_max(now, Ordering::SeqCst);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        NOW.fetch_sub(l.size(), Ordering::SeqCst);
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static A: Counting = Counting;

/// A release server answering in the updater's pieces (4096 B, as
/// `esp_http_client_read` fills them).
struct Server(HashMap<String, Vec<u8>>);

impl Fetch for Server {
    fn get(
        &self,
        url: &str,
        _accept: &str,
        max: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<u64, String> {
        let body = self.0.get(url).ok_or_else(|| format!("{url}: HTTP 404"))?;
        if body.len() as u64 > max {
            return Err(format!("{url}: more than {max} B"));
        }
        for c in body.chunks(4096) {
            sink(c)?;
        }
        Ok(body.len() as u64)
    }
}

const BASE: &str = "https://github.com/faronov/zigbee-rs-hub/releases";

/// A hub manifest of `boards` boards with notes and install steps as long
/// as the real ones (and longer), `board` among them.
fn manifest(tag: &str, boards: usize, board: &str) -> Vec<u8> {
    let note = "Install over USB with the web flasher, keep a backup, then … ".repeat(30);
    let mut list = Vec::new();
    for i in 0..boards {
        let id = if i == boards / 2 {
            board.to_string()
        } else {
            format!("board-{i}")
        };
        list.push(serde_json::json!({
            "id": id, "title": format!("Board {i} (16 MB): zigbee-rs hub"), "note": note,
            "install_steps": [note, note], "radio": {"chip": "CC2652P", "note": note},
            "app_version": "zrh-gw90-0.7.0", "chip_family": "ESP32",
            "files": {
                "full": {"name": format!("full-{i}.bin"), "size": 16777216, "sha256": "cd".repeat(32), "offset": 0},
                "app": {"name": format!("{id}-0.7.0-app.bin"), "size": 2777360, "sha256": "ab".repeat(32), "offset": 2097152},
            },
        }));
    }
    serde_json::to_vec_pretty(&serde_json::json!({
        "schema": 1, "product": "zigbee-rs-hub", "repository": "faronov/zigbee-rs-hub", "tag": tag,
        "version": tag.trim_start_matches("hub-v"), "boards": list,
    }))
    .unwrap()
}

fn sign(kp: &KeyPair, data: &[u8]) -> Vec<u8> {
    let pk: [u8; 32] = *kp.pk;
    serde_json::to_vec(&serde_json::json!({
        "alg": "ed25519", "key_id": hub_update::hex(&release::key_id(&pk)),
        "signature": base64::engine::general_purpose::STANDARD.encode(*kp.sk.sign(data, None)),
    }))
    .unwrap()
}

#[test]
fn a_manifest_larger_than_the_updaters_ram_is_checked_as_it_streams() {
    let kp = KeyPair::from_seed(Seed::new([9; 32]));
    let pk: [u8; 32] = *kp.pk;
    let tag = "hub-v0.7.0";
    let man = manifest(tag, 28, "avatto-gw90");
    // Larger than hub 0.7.0's, within the cap on bytes read.
    assert!(
        man.len() > 200 * 1024 && (man.len() as u64) < release::MANIFEST_MAX,
        "{} B",
        man.len()
    );
    let mut files = HashMap::new();
    files.insert(format!("{BASE}/latest/download/{MANIFEST}"), man.clone());
    files.insert(format!("{BASE}/download/{tag}/{MANIFEST}"), man.clone());
    files.insert(
        format!("{BASE}/download/{tag}/{SIGNATURE}"),
        sign(&kp, &man),
    );
    let server = Server(files);
    for asked in [None, Some(tag)] {
        let spec = Spec {
            repo: release::HUB_REPO,
            prefix: "hub-v",
            board: "avatto-gw90",
            current: Some("0.6.0"),
            tag: asked,
            floor: &["0.6.0"],
        };
        let before = NOW.load(Ordering::SeqCst);
        PEAK.store(before, Ordering::SeqCst);
        let offer = release::check_direct(&server, BASE, &spec, &[pk]).unwrap();
        let peak = PEAK.load(Ordering::SeqCst) - before;
        eprintln!(
            "{} B manifest (asked {asked:?}): {peak} B at most held by the check",
            man.len()
        );
        assert_eq!(offer.signature, Signature::Verified(release::key_id(&pk)));
        assert_eq!(
            (offer.tag.as_str(), offer.version.as_str(), offer.newer),
            (tag, "0.7.0", true)
        );
        assert_eq!(
            (offer.file.name.as_str(), offer.file.size, offer.file.sha256),
            ("avatto-gw90-0.7.0-app.bin", 2777360, [0xAB; 32])
        );
        // A few KiB (URLs, the signature, the board's fields, the path):
        // nothing that grows with the manifest.
        assert!(
            peak < 8 * 1024,
            "peak {peak} B for a {} B manifest (asked {asked:?})",
            man.len()
        );
    }
    // A byte changed in transit: the signature does not verify, though the board's entry reads the same.
    let mut bad = man.clone();
    let at = bad.len() / 3
        + bad[bad.len() / 3..]
            .windows(4)
            .position(|w| w == b"keep")
            .unwrap();
    bad[at] = b'K';
    let mut files = server.0;
    files.insert(format!("{BASE}/download/{tag}/{MANIFEST}"), bad);
    let spec = Spec {
        repo: release::HUB_REPO,
        prefix: "hub-v",
        board: "avatto-gw90",
        current: None,
        tag: Some(tag),
        floor: &[],
    };
    let e = release::check_direct(&Server(files), BASE, &spec, &[pk]).unwrap_err();
    assert!(e.contains("does not verify"), "{e}");
}
