//! An upload's release statement (`release` in `firmware/begin` and
//! `ncp/update/begin`), checked against the release keys compiled into
//! this image (`hub_update::statement`, docs/release-signing.md), and the
//! answer's `authenticity`.
//!
//! ```json
//! "release": {"statement": "zigbee-rs-release-image 1\n...", "signature": {"alg": "ed25519", "key_id": "...", "signature": "..."}}
//! ```
//!
//! Home Assistant and the web UI copy both from the release's
//! `image-signatures.json` (the web flasher's `releases.json` has them
//! per file). Without `release` the upload is a local one, allowed and
//! labelled `unauthenticated`; a statement that does not verify, or names
//! another board, role or file, refuses the upload before anything is
//! written.

use hub_devices::hub::ApiError;
use hub_update::release::{self, NCP_REPO};
use hub_update::statement::key_ids;
pub use hub_update::statement::{Authenticity, Expect, Provenance, Statement};
use hub_devices::json;
use serde_json::Value as J;

/// A hub release's app for the board `board`.
pub fn hub_app<'a>(board: &'a [&'a str]) -> Expect<'a> {
    Expect { repository: release::HUB_REPO, prefix: "hub-v", boards: board, roles: &["app"] }
}

/// A zigbee-rs NCP release's file `roles` for the image ids `boards`.
pub fn ncp<'a>(boards: &'a [&'a str], roles: &'a [&'a str]) -> Expect<'a> {
    Expect { repository: NCP_REPO, prefix: "ncp-v", boards, roles }
}

/// The statement of `req["release"]` checked for an upload of `size` bytes
/// (`sha256`: the one announced); none: a local upload.
pub fn from_request(req: &J, expect: &Expect<'_>, size: u32, sha256: Option<[u8; 32]>) -> Result<Provenance, ApiError> {
    from_request_with(req, &release::release_keys(), expect, size, sha256)
}

/// [`from_request`] with `keys` (tests).
pub fn from_request_with(
    req: &J,
    keys: &[[u8; 32]],
    expect: &Expect<'_>,
    size: u32,
    sha256: Option<[u8; 32]>,
) -> Result<Provenance, ApiError> {
    let r = &req["release"];
    if r.is_null() {
        return Ok(Provenance::LOCAL);
    }
    let bad = |m: &str| ApiError::new("invalid_format", format!("release: {m}"));
    let text = r["statement"].as_str().ok_or_else(|| bad("statement (text) missing"))?;
    let sig = match &r["signature"] {
        J::Object(_) => r["signature"].to_string(),
        J::String(s) => s.clone(),
        _ => return Err(bad("signature (the statement's detached signature) missing")),
    };
    if expect.boards.is_empty() {
        return Err(ApiError::new("unsupported", "release: this image has no release board id to check a statement against"));
    }
    Provenance::check(text, sig.as_bytes(), keys, expect, size, sha256).map_err(|e| ApiError::new("verification_failed", e))
}

/// `authenticity`, `release` and `key_id` for an answer.
pub fn json(a: &Authenticity) -> J {
    json!({"authenticity": a.as_str(), "release": a.tag(), "key_id": a.key_id()})
}

/// Adds [`json`]'s fields to `obj`.
pub fn add(obj: &mut J, a: &Authenticity) {
    if let (J::Object(o), J::Object(add)) = (obj, json(a)) {
        o.extend(add);
    }
}

/// The release keys this image checks statements and manifests with.
pub fn trust() -> J {
    json!({"release_keys": key_ids(&release::release_keys())})
}

/// `firmware/status` `trust` on the safeboot layout: this image's release
/// keys (`ours`) and the updater's, from its trust marker (`None`: an
/// updater from before the marker). `updater`:
///
/// - `keyed`: it checks online installs with a key of this release's;
/// - `keyless`: no key, it installs releases `unchecked`; only a USB
///   reflash of the updater changes that (docs/release-signing.md);
/// - `other_keys`: it has keys, none of this image's (a rotation it
///   predates): it refuses releases signed with the new key; reflash it.
///
/// [`updater_trust_now`] adds `unknown`, for an updater whose marker cannot
/// be read now.
pub fn updater_trust(marker: Option<[Option<[u8; 32]>; 2]>, ours: &[[u8; 32]]) -> J {
    let theirs: Vec<[u8; 32]> = marker.map(|m| m.into_iter().flatten().collect()).unwrap_or_default();
    let state = if theirs.is_empty() {
        "keyless"
    } else if ours.is_empty() || theirs.iter().any(|k| ours.contains(k)) {
        "keyed"
    } else {
        "other_keys"
    };
    json!({
        "release_keys": key_ids(ours),
        "updater_keys": key_ids(&theirs),
        "updater_marker": marker.is_some(),
        "updater": state,
        "reflash": state != "keyed",
    })
}

/// [`updater_trust`] of an updater in `state` (`firmware/status` `updater.state`):
/// while it is being installed (`installing`) or `broken` its partition's
/// head, where the marker is, may be erased or half written, so it says
/// nothing of the keys: `updater` is `unknown` and `reflash` false (an
/// install of the updater, not a USB reflash, ends it). `ok`: as read.
/// `note`: what to do, in words (the web UI's Settings › Firmware shows it;
/// none for `keyed`).
pub fn updater_trust_now(marker: Option<[Option<[u8; 32]>; 2]>, ours: &[[u8; 32]], state: &str) -> J {
    let ok = state == "ok";
    let mut t = updater_trust(if ok { marker } else { None }, ours);
    if !ok {
        t["updater"] = "unknown".into();
        t["reflash"] = false.into();
    }
    let note = match (state, t["updater"].as_str()) {
        ("installing", _) => "being installed: app updates wait until it is done",
        ("broken", _) => "broken: install a release's updater (zrh-safeboot) again before an app update",
        (_, Some("keyless")) => "no release key, installs releases unchecked: install a release's updater (zrh-safeboot)",
        (_, Some("other_keys")) => "keys of an older release, refuses this one's: install a release's updater (zrh-safeboot)",
        _ => return t,
    };
    t["note"] = note.into();
    t
}

/// The weakest of several files' authenticity (a set is only as
/// authentic as its least file): verified only when all are, from one release.
pub fn weakest<'a>(all: impl IntoIterator<Item = &'a Authenticity>) -> Authenticity {
    let mut out: Option<Authenticity> = None;
    for a in all {
        out = Some(match (out, a) {
            (None, a) => a.clone(),
            (Some(Authenticity::Local), _) | (_, Authenticity::Local) => Authenticity::Local,
            (Some(Authenticity::Verified { tag: t, key_id }), Authenticity::Verified { tag, .. }) if &t == tag => {
                Authenticity::Verified { tag: t, key_id }
            }
            (Some(Authenticity::Verified { .. }), Authenticity::Verified { .. }) => Authenticity::Local,
            (Some(Authenticity::Unchecked { tag }), _) => Authenticity::Unchecked { tag },
            (_, Authenticity::Unchecked { tag }) => Authenticity::Unchecked { tag: tag.clone() },
        });
    }
    out.unwrap_or(Authenticity::Local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use ed25519_compact::{KeyPair, Seed};

    fn kp() -> KeyPair {
        KeyPair::from_seed(Seed::new([0x5A; 32]))
    }

    fn signed(s: &Statement) -> J {
        let k = kp();
        json!({"statement": s.text(), "signature": {
            "alg": "ed25519",
            "key_id": hub_update::hex(&release::key_id(&k.pk)),
            "signature": base64::engine::general_purpose::STANDARD.encode(*k.sk.sign(s.text(), None)),
        }})
    }

    fn mg24() -> Statement {
        Statement {
            repository: NCP_REPO.into(),
            tag: "ncp-v0.1.8".into(),
            board: "sonoff-dongle-m-mg24-ncp".into(),
            role: "file".into(),
            name: "efr32mg24-ncp-sonoff-dongle-m.gbl".into(),
            size: 300_000,
            sha256: [7; 32],
        }
    }

    #[test]
    fn a_request_with_a_statement_is_checked_and_one_without_is_local() {
        let keys = [*kp().pk];
        let expect = ncp(&["sonoff-dongle-m-mg24-ncp"], &["file"]);
        let p = from_request_with(&json!({"size": 300_000, "release": signed(&mg24())}), &keys, &expect, 300_000, None).unwrap();
        let a = p.finish(300_000, &[7; 32]).unwrap();
        assert_eq!(json(&a)["authenticity"], "verified");
        assert_eq!(json(&a)["release"], "ncp-v0.1.8");
        // The signature as the text of the .sig object works too.
        let mut req = json!({"release": signed(&mg24())});
        req["release"]["signature"] = J::String(req["release"]["signature"].to_string());
        assert!(from_request_with(&req, &keys, &expect, 300_000, None).is_ok());
        // Without a statement: local.
        let local = from_request_with(&json!({"size": 1}), &keys, &expect, 1, None).unwrap();
        assert_eq!(json(&local.finish(1, &[0; 32]).unwrap())["authenticity"], "unauthenticated");
        // A statement without its signature, or for the H2.
        let mut req = json!({"release": signed(&mg24())});
        req["release"].as_object_mut().unwrap().remove("signature");
        assert_eq!(from_request_with(&req, &keys, &expect, 300_000, None).unwrap_err().code, "invalid_format");
        let h2 = Statement { board: "thread-br-h2-ncp".into(), role: "app".into(), ..mg24() };
        let e = from_request_with(&json!({"release": signed(&h2)}), &keys, &expect, 300_000, None).unwrap_err();
        assert_eq!(e.code, "verification_failed");
        // A hub image without a board id cannot check one.
        let e = from_request_with(&json!({"release": signed(&mg24())}), &keys, &hub_app(&[]), 300_000, None).unwrap_err();
        assert_eq!(e.code, "unsupported");
    }

    #[test]
    fn the_updater_is_keyed_keyless_or_on_other_keys() {
        let (a, b, c) = ([1; 32], [2; 32], [3; 32]);
        // 0.5.0's updater: no marker.
        let t = updater_trust(None, &[a, b]);
        assert_eq!((t["updater"].as_str(), t["reflash"].as_bool(), t["updater_marker"].as_bool()), (Some("keyless"), Some(true), Some(false)));
        assert_eq!(t["release_keys"].as_array().unwrap().len(), 2);
        // A marker without keys (built before keys/ had one).
        assert_eq!(updater_trust(Some([None, None]), &[a])["updater"], "keyless");
        // The current key, or only the next one after a rotation.
        assert_eq!(updater_trust(Some([Some(a), Some(b)]), &[a, b])["updater"], "keyed");
        assert_eq!(updater_trust(Some([Some(a), Some(b)]), &[b, c])["updater"], "keyed");
        // Rotated past it: neither of its keys is this release's.
        let t = updater_trust(Some([Some(a), None]), &[b, c]);
        assert_eq!((t["updater"].as_str(), t["reflash"].as_bool()), (Some("other_keys"), Some(true)));
        assert_eq!(t["updater_keys"][0], hub_update::hex(&release::key_id(&a)));
    }

    #[test]
    fn an_updater_being_installed_or_broken_is_unknown_not_keyless() {
        let a = [1; 32];
        // Its first sector erased: no marker, which an idle updater would report as keyless.
        for state in ["installing", "broken"] {
            let t = updater_trust_now(None, &[a], state);
            assert_eq!((t["updater"].as_str(), t["reflash"].as_bool()), (Some("unknown"), Some(false)), "{state}");
            assert!(t["note"].as_str().unwrap().starts_with(if state == "broken" { "broken" } else { "being installed" }));
        }
        let t = updater_trust_now(None, &[a], "ok");
        assert_eq!(t["updater"], "keyless");
        assert!(t["note"].as_str().unwrap().contains("install a release's updater"));
        assert!(updater_trust_now(Some([Some([2; 32]), None]), &[a], "ok")["note"].as_str().unwrap().contains("install a release's updater"));
        let t = updater_trust_now(Some([Some(a), None]), &[a], "ok");
        assert_eq!(t["updater"], "keyed");
        assert!(t.get("note").is_none());
    }

    #[test]
    fn a_set_is_as_authentic_as_its_weakest_file() {
        let v = |t: &str| Authenticity::Verified { tag: t.into(), key_id: [1; 8] };
        assert_eq!(weakest([&v("ncp-v1"), &v("ncp-v1")]).as_str(), "verified");
        assert_eq!(weakest([&v("ncp-v1"), &v("ncp-v2")]).as_str(), "unauthenticated");
        assert_eq!(weakest([&v("ncp-v1"), &Authenticity::Local]).as_str(), "unauthenticated");
        assert_eq!(weakest([&v("ncp-v1"), &Authenticity::Unchecked { tag: "ncp-v1".into() }]).as_str(), "unchecked");
        assert_eq!(weakest([]).as_str(), "unauthenticated");
    }
}
