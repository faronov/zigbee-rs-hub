//! The check against canned GitHub answers: the newest matching release,
//! the board's file, versions, and the manifest's signature (verified,
//! unsigned, unchecked, bad, an unknown key).

use std::collections::HashMap;

use base64::Engine;
use ed25519_compact::{KeyPair, Seed};

use serde_json::{Value as J, json};

use super::*;
use crate::{hex, unhex32};

struct Fake(HashMap<String, Vec<u8>>);

impl Fetch for Fake {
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
        for c in body.chunks(1000) {
            sink(c)?;
        }
        Ok(body.len() as u64)
    }
}

const DL: &str = "https://github.com/faronov/zigbee-rs/releases/download";

fn manifest(tag: &str, app_version: &str) -> Vec<u8> {
    json!({
        "schema": 1, "tag": tag, "version": tag.trim_start_matches("ncp-v"),
        "boards": [
            {"id": "esp32c6-devkit-ncp", "app_version": app_version, "files": {"app": {"name": "c6.bin", "size": 10, "sha256": "00".repeat(32)}}},
            {"id": "thread-br-h2-ncp", "app_version": app_version, "files": {"app": {"name": format!("zrhp-ncp-h2-br-{app_version}-app.bin"), "size": 758048, "sha256": "ab".repeat(32)}}}
        ],
        "gecko_images": []
    })
    .to_string()
    .into_bytes()
}

fn release(tag: &str, prerelease: bool, signed: bool) -> J {
    let v = tag.trim_start_matches("ncp-v");
    let mut assets = vec![
        json!({"name": "release-manifest.json", "browser_download_url": format!("{DL}/{tag}/release-manifest.json"), "size": 1}),
        json!({"name": format!("zrhp-ncp-h2-br-{v}-app.bin"), "browser_download_url": format!("{DL}/{tag}/zrhp-ncp-h2-br-{v}-app.bin")}),
    ];
    if signed {
        assets.push(
            json!({"name": SIGNATURE, "browser_download_url": format!("{DL}/{tag}/{SIGNATURE}")}),
        );
    }
    json!({"tag_name": tag, "html_url": format!("https://github.com/faronov/zigbee-rs/releases/tag/{tag}"), "draft": false,
           "prerelease": prerelease, "body": "notes", "assets": assets})
}

fn key() -> KeyPair {
    KeyPair::from_seed(Seed::new([7; 32]))
}

fn sign(kp: &KeyPair, data: &[u8]) -> Vec<u8> {
    let pk: [u8; 32] = *kp.pk;
    json!({"alg": "ed25519", "key_id": hex(&key_id(&pk)),
           "signature": base64::engine::general_purpose::STANDARD.encode(*kp.sk.sign(data, None))})
    .to_string()
    .into_bytes()
}

/// GitHub with `latest` as the newest release and `list` as the release list.
fn github(latest: J, list: &[J], signature: Option<Vec<u8>>) -> Fake {
    let mut m = HashMap::new();
    m.insert(
        format!("{API}/repos/{NCP_REPO}/releases/latest"),
        latest.to_string().into_bytes(),
    );
    m.insert(
        format!("{API}/repos/{NCP_REPO}/releases?per_page=5"),
        J::Array(list.to_vec()).to_string().into_bytes(),
    );
    for r in list.iter().chain([&latest]) {
        let tag = r["tag_name"].as_str().unwrap();
        let v = tag.trim_start_matches("ncp-v");
        let man = manifest(tag, v);
        if let Some(s) = &signature {
            m.insert(format!("{DL}/{tag}/{SIGNATURE}"), s.clone());
        }
        m.insert(format!("{DL}/{tag}/release-manifest.json"), man);
    }
    Fake(m)
}

fn spec(current: Option<&str>) -> Spec<'_> {
    Spec {
        repo: NCP_REPO,
        prefix: "ncp-v",
        board: "thread-br-h2-ncp",
        current,
        tag: None,
        floor: &[],
    }
}

#[test]
fn the_newest_release_offers_this_boards_file() {
    let f = github(release("ncp-v0.1.6", false, false), &[], None);
    let o = check(&f, &spec(Some("0.1.5")), &[]).unwrap();
    assert_eq!(
        (o.tag.as_str(), o.version.as_str(), o.newer),
        ("ncp-v0.1.6", "0.1.6", true)
    );
    assert_eq!(o.file.name, "zrhp-ncp-h2-br-0.1.6-app.bin");
    assert_eq!(
        o.file.url,
        format!("{DL}/ncp-v0.1.6/zrhp-ncp-h2-br-0.1.6-app.bin")
    );
    assert_eq!((o.file.size, o.file.sha256), (758048, [0xAB; 32]));
    assert_eq!(
        o.notes_url,
        "https://github.com/faronov/zigbee-rs/releases/tag/ncp-v0.1.6"
    );
    assert_eq!(o.signature, Signature::Unchecked);
    // The same version: offered, not newer.
    assert!(!check(&f, &spec(Some("0.1.6")), &[]).unwrap().newer);
    // Another board: none in the release.
    let other = Spec {
        board: "thread-br-h2-ncp-2mb",
        ..spec(None)
    };
    assert!(
        check(&f, &other, &[])
            .unwrap_err()
            .contains("no board thread-br-h2-ncp-2mb")
    );
}

#[test]
fn the_offered_version_is_the_releases() {
    // A hub release: the board's `app_version` carries the image's prefix.
    let mut f = github(release("ncp-v0.1.6", false, false), &[], None);
    let mut man: J = serde_json::from_slice(&manifest("ncp-v0.1.6", "0.1.6")).unwrap();
    man["boards"][1]["app_version"] = "tbr-hub-0.1.6".into();
    f.0.insert(
        format!("{DL}/ncp-v0.1.6/release-manifest.json"),
        man.to_string().into_bytes(),
    );
    let o = check(&f, &spec(Some("0.1.6")), &[]).unwrap();
    assert_eq!((o.version.as_str(), o.newer), ("0.1.6", false));
}

#[test]
fn a_latest_release_of_another_kind_or_a_pre_release_is_skipped() {
    let latest = json!({"tag_name": "v1.0.0", "assets": []});
    let list = [
        release("ncp-v0.1.7-rc.1", true, false),
        release("ncp-v0.1.6", false, false),
        release("ncp-v0.1.5", false, false),
    ];
    let f = github(latest, &list, None);
    assert_eq!(
        check(&f, &spec(Some("0.1.5")), &[]).unwrap().tag,
        "ncp-v0.1.6"
    );
}

#[test]
fn a_tagged_release_is_looked_up_by_its_tag() {
    let mut f = github(
        release("ncp-v0.1.6", false, false),
        &[release("ncp-v0.1.5", false, false)],
        None,
    );
    f.0.insert(
        format!("{API}/repos/{NCP_REPO}/releases/tags/ncp-v0.1.5"),
        release("ncp-v0.1.5", false, false).to_string().into_bytes(),
    );
    let o = check(
        &f,
        &Spec {
            tag: Some("ncp-v0.1.5"),
            ..spec(Some("0.1.6"))
        },
        &[],
    )
    .unwrap();
    assert_eq!(
        (o.tag.as_str(), o.version.as_str(), o.newer),
        ("ncp-v0.1.5", "0.1.5", false)
    );
    assert!(
        check(
            &f,
            &Spec {
                tag: Some("ncp-v0.0.1"),
                ..spec(None)
            },
            &[]
        )
        .unwrap_err()
        .contains("404")
    );
}

#[test]
fn signatures() {
    let kp = key();
    let pk: [u8; 32] = *kp.pk;
    let man = manifest("ncp-v0.1.6", "0.1.6");
    // Verified.
    let f = github(
        release("ncp-v0.1.6", false, true),
        &[],
        Some(sign(&kp, &man)),
    );
    assert_eq!(
        check(&f, &spec(None), &[pk]).unwrap().signature,
        Signature::Verified(key_id(&pk))
    );
    // A trusted key, an unsigned release: offered with a warning.
    let f = github(release("ncp-v0.1.6", false, false), &[], None);
    assert_eq!(
        check(&f, &spec(None), &[pk]).unwrap().signature,
        Signature::Unsigned
    );
    // Another manifest under the signature: refused.
    let f = github(
        release("ncp-v0.1.6", false, true),
        &[],
        Some(sign(&kp, b"other")),
    );
    assert!(
        check(&f, &spec(None), &[pk])
            .unwrap_err()
            .contains("does not verify")
    );
    // A key this firmware does not trust.
    let other = KeyPair::from_seed(Seed::new([9; 32]));
    assert!(
        verify_manifest(&man, Some(&sign(&other, &man)), &[pk])
            .unwrap_err()
            .contains("does not trust")
    );
    // Not checked without keys, whatever the file says.
    assert_eq!(
        verify_manifest(&man, Some(b"garbage"), &[]),
        Ok(Signature::Unchecked)
    );
    assert!(verify_manifest(&man, Some(b"{\"alg\": \"rsa\"}"), &[pk]).is_err());
}

#[test]
fn versions() {
    assert!(newer("0.4.4", "0.4.5"));
    assert!(newer("tbr-hub-0.4.4", "0.4.10"));
    assert!(!newer("0.4.10", "0.4.9"));
    assert!(newer("0.4.5-rc.1", "0.4.5"));
    assert!(!newer("0.4.5", "0.4.5-rc.2"));
    assert!(newer("0.1.4-rc.1", "0.1.4-rc.2"));
    assert!(!newer("0.1.5", "0.1.5"));
    assert!(!newer("unknown", "0.1.5"));
    // Pre-releases of one version by SemVer precedence: numeric identifiers numerically.
    assert!(newer("0.7.0-rc.9", "0.7.0-rc.10"));
    assert!(!newer("0.7.0-rc.10", "0.7.0-rc.9"));
    assert!(newer("0.7.0-dev.9", "0.7.0-dev.10"));
    assert!(!newer("0.7.0-dev.10", "0.7.0-dev.9"));
    // Alphanumeric identifiers in ASCII order (dev before rc), numeric before alphanumeric,
    // more identifiers after a shorter equal prefix.
    assert!(newer("0.7.0-dev.10", "0.7.0-rc.1"));
    assert!(!newer("0.7.0-rc.1", "0.7.0-dev.10"));
    assert!(newer("0.7.0-1", "0.7.0-alpha"));
    assert!(newer("0.7.0-rc", "0.7.0-rc.1"));
    assert!(newer("0.7.0-rc.09", "0.7.0-rc.10"));
    assert!(!newer("0.7.0-rc.010", "0.7.0-rc.10"));
    // The rollback floor follows it: rc.9 is older than an installed rc.10.
    assert_eq!(
        older_than("0.7.0-rc.9", &["0.7.0-rc.10"]),
        Some("0.7.0-rc.10")
    );
    assert_eq!(older_than("0.7.0-rc.10", &["0.7.0-rc.9"]), None);
}

/// A manifest signed by tools/sign-manifest.py (OpenSSL, a throwaway key)
/// verifies here: the release workflows' format is the hub's.
#[test]
fn the_release_tools_signature_verifies() {
    let manifest = include_bytes!("fixtures/release-manifest.json");
    let sig = include_bytes!("fixtures/release-manifest.json.sig");
    let key = unhex32(include_str!("fixtures/test-key.hex").trim()).unwrap();
    assert_eq!(hex(&key_id(&key)), "21cd3abe596ac67e");
    assert_eq!(
        verify_manifest(manifest, Some(sig), &[key]),
        Ok(Signature::Verified(key_id(&key)))
    );
    let mut changed = manifest.to_vec();
    changed[30] ^= 1;
    assert!(verify_manifest(&changed, Some(sig), &[key]).is_err());
}

fn check_direct_t(f: &Fake, spec: &Spec<'_>, keys: &[[u8; 32]]) -> Result<Offer, String> {
    check_direct(f, &releases_url(NCP_REPO), spec, keys)
}

/// The updater's check: download URLs only, the newest (GitHub's `latest`) or a tag.
#[test]
fn the_direct_check_uses_the_download_urls_only() {
    let kp = key();
    let pk: [u8; 32] = *kp.pk;
    let base = "https://github.com/faronov/zigbee-rs/releases";
    let man = manifest("ncp-v0.1.6", "0.1.6");
    let mut m = HashMap::new();
    m.insert(format!("{base}/latest/download/{MANIFEST}"), man.clone());
    m.insert(
        format!("{base}/download/ncp-v0.1.6/{MANIFEST}"),
        man.clone(),
    );
    let f = Fake(m.clone());
    let o = check_direct_t(&f, &spec(Some("0.1.5")), &[]).unwrap();
    assert_eq!(
        (o.tag.as_str(), o.version.as_str(), o.newer, o.signature),
        ("ncp-v0.1.6", "0.1.6", true, Signature::Unchecked)
    );
    assert_eq!(
        o.file.url,
        format!("{base}/download/ncp-v0.1.6/zrhp-ncp-h2-br-0.1.6-app.bin")
    );
    assert_eq!(o.notes_url, format!("{base}/tag/ncp-v0.1.6"));
    // A trusted key: unsigned (no .sig: 404) is offered with the warning; signed verifies; a bad one is refused.
    assert_eq!(
        check_direct_t(&f, &spec(None), &[pk]).unwrap().signature,
        Signature::Unsigned
    );
    m.insert(
        format!("{base}/download/ncp-v0.1.6/{SIGNATURE}"),
        sign(&kp, &man),
    );
    assert_eq!(
        check_direct_t(&Fake(m.clone()), &spec(None), &[pk])
            .unwrap()
            .signature,
        Signature::Verified(key_id(&pk))
    );
    m.insert(
        format!("{base}/download/ncp-v0.1.6/{SIGNATURE}"),
        sign(&kp, b"other"),
    );
    assert!(
        check_direct_t(&Fake(m.clone()), &spec(None), &[pk])
            .unwrap_err()
            .contains("does not verify")
    );
    // A tag asked for: its manifest; one that names another tag is refused.
    let t = Spec {
        tag: Some("ncp-v0.1.6"),
        ..spec(None)
    };
    assert_eq!(
        check_direct_t(&Fake(m.clone()), &t, &[]).unwrap().tag,
        "ncp-v0.1.6"
    );
    m.insert(
        format!("{base}/download/ncp-v0.1.7/{MANIFEST}"),
        man.clone(),
    );
    assert!(
        check_direct_t(
            &Fake(m),
            &Spec {
                tag: Some("ncp-v0.1.7"),
                ..spec(None)
            },
            &[]
        )
        .unwrap_err()
        .contains("names \"ncp-v0.1.6\"")
    );
}

/// Anti-rollback: the newest release is never older than the installed or the last good one; a tag
/// asked for (an explicit downgrade) is not held to them.
#[test]
fn the_newest_release_older_than_the_installed_one_is_refused() {
    let kp = key();
    let pk: [u8; 32] = *kp.pk;
    let base = "https://github.com/faronov/zigbee-rs/releases";
    // A validly signed old release that GitHub marks as the latest again.
    let man = manifest("ncp-v0.1.6", "0.1.6");
    let mut m = HashMap::new();
    m.insert(format!("{base}/latest/download/{MANIFEST}"), man.clone());
    m.insert(
        format!("{base}/download/ncp-v0.1.6/{MANIFEST}"),
        man.clone(),
    );
    m.insert(
        format!("{base}/download/ncp-v0.1.6/{SIGNATURE}"),
        sign(&kp, &man),
    );
    let f = Fake(m);
    let with = |floor: &'static [&'static str]| Spec {
        floor,
        ..spec(None)
    };
    for floor in [
        &["0.1.7"][..],
        &["", "0.1.6", "ncp-v0.2.0-rc.1"],
        &["zrh-safeboot-x", "tbr-hub-0.1.7"],
    ] {
        let e = check_direct_t(&f, &with(floor), &[pk]).unwrap_err();
        assert!(
            e.contains("rollback refused") && e.contains("older than"),
            "{floor:?}: {e}"
        );
    }
    // The same version (a reinstall), a newer one, floors that do not parse: installed.
    for floor in [&["0.1.6"][..], &["0.1.5", "0.1.6-rc.2"], &["unknown"], &[]] {
        let o = check_direct_t(&f, &with(floor), &[pk]).unwrap();
        assert_eq!(
            (o.tag.as_str(), o.signature),
            ("ncp-v0.1.6", Signature::Verified(key_id(&pk)))
        );
    }
    // By its tag: an explicit downgrade.
    let t = Spec {
        tag: Some("ncp-v0.1.6"),
        floor: &["0.1.7"],
        ..spec(None)
    };
    assert_eq!(check_direct_t(&f, &t, &[pk]).unwrap().version, "0.1.6");
    assert_eq!(older_than("0.1.6", &["0.1.5", "0.1.7"]), Some("0.1.7"));
    assert_eq!(older_than("garbage", &["x", "0.1.0"]), Some("0.1.0"));
    assert_eq!(older_than("garbage", &["x"]), None);
}

#[test]
fn manifest_entries() {
    let man = manifest("ncp-v0.1.6", "0.1.6");
    let b = manifest_board(&man, "thread-br-h2-ncp").unwrap();
    assert_eq!(
        (b.tag.as_str(), b.version.as_str(), b.app.size, b.app.sha256),
        ("ncp-v0.1.6", "0.1.6", 758048, [0xAB; 32])
    );
    assert!(
        manifest_board(&man, "nope")
            .unwrap_err()
            .contains("no board nope")
    );
    let mut v: J = serde_json::from_slice(&man).unwrap();
    v["boards"][1]["files"]["app"]["sha256"] = "zz".into();
    assert!(
        manifest_board(v.to_string().as_bytes(), "thread-br-h2-ncp")
            .unwrap_err()
            .contains("bad sha256")
    );
    v["boards"][1]["files"] =
        json!({"merged": {"name": "m.bin", "size": 1, "sha256": "00".repeat(32)}});
    assert!(
        manifest_board(v.to_string().as_bytes(), "thread-br-h2-ncp")
            .unwrap_err()
            .contains("no app file")
    );
    assert!(manifest_board(b"{\"boards\": [", "x").is_err());
}
