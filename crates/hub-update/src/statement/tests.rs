//! Image statements with throwaway keys made here (seeded, never a release
//! key): verified, rotation to the next key, a wrong or absent signature,
//! the wrong board, role or repository, a file that is not the one named,
//! no keys compiled in, and the statement's one canonical text.

use base64::Engine;
use ed25519_compact::{KeyPair, Seed};

use super::*;

fn current() -> KeyPair {
    KeyPair::from_seed(Seed::new([0x11; 32]))
}

fn next() -> KeyPair {
    KeyPair::from_seed(Seed::new([0x22; 32]))
}

fn pk(kp: &KeyPair) -> [u8; 32] {
    *kp.pk
}

fn sign(kp: &KeyPair, text: &str) -> Vec<u8> {
    format!(
        r#"{{"alg": "ed25519", "key_id": "{}", "signature": "{}"}}"#,
        hex(&key_id(&pk(kp))),
        base64::engine::general_purpose::STANDARD.encode(*kp.sk.sign(text, None))
    )
    .into_bytes()
}

fn h2_app() -> Statement {
    Statement {
        repository: "faronov/zigbee-rs".into(),
        tag: "ncp-v0.1.8".into(),
        board: "thread-br-h2-ncp".into(),
        role: "app".into(),
        name: "zrhp-ncp-h2-br-0.1.8-app.bin".into(),
        size: 760160,
        sha256: [0x38; 32],
    }
}

const H2: Expect<'static> = Expect {
    repository: "faronov/zigbee-rs",
    prefix: "ncp-v",
    boards: &["thread-br-h2-ncp"],
    roles: &["app", "bootloader", "partition_table", "otadata"],
};

/// The text tools/sign-manifest.py writes for the same file
/// (tools/test_sign_manifest.py has this string too).
const GOLDEN: &str = "zigbee-rs-release-image 1\nrepository faronov/zigbee-rs\ntag ncp-v0.1.8\nboard thread-br-h2-ncp\nrole app\n\
                      name zrhp-ncp-h2-br-0.1.8-app.bin\nsize 760160\n\
                      sha256 3838383838383838383838383838383838383838383838383838383838383838\n";

#[test]
fn one_canonical_text() {
    assert_eq!(h2_app().text(), GOLDEN);
    assert_eq!(Statement::parse(GOLDEN), Ok(h2_app()));
    for bad in [
        GOLDEN.trim_end().to_string(),
        GOLDEN.replace("3838\n", "3838 \n"),
        GOLDEN.replace("sha256 38", "sha256 3B"),
        GOLDEN.replace("size 760160", "size 0760160"),
        format!("{GOLDEN}extra 1\n"),
        GOLDEN.replace("role app\n", ""),
        GOLDEN.replace("board thread-br-h2-ncp", "board thread br"),
        GOLDEN.replace("zigbee-rs-release-image 1", "zigbee-rs-release-image 2"),
    ] {
        assert!(Statement::parse(&bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_signed_statement_verifies_and_pins_the_file() {
    let text = h2_app().text();
    let sig = sign(&current(), &text);
    let p = Provenance::check(
        &text,
        &sig,
        &[pk(&current()), pk(&next())],
        &H2,
        760160,
        None,
    )
    .unwrap();
    let id = key_id(&pk(&current()));
    assert_eq!(
        p.expected(),
        Authenticity::Verified {
            tag: "ncp-v0.1.8".into(),
            key_id: id
        }
    );
    assert_eq!(p.finish(760160, &[0x38; 32]).unwrap().as_str(), "verified");
    // Another file under the same statement.
    assert!(
        p.finish(760160, &[0x39; 32])
            .unwrap_err()
            .contains("not zrhp-ncp-h2-br-0.1.8-app.bin")
    );
    assert!(p.finish(760161, &[0x38; 32]).is_err());
    // The announced SHA-256 and size are checked before anything is written.
    assert!(
        Provenance::check(
            &text,
            &sig,
            &[pk(&current())],
            &H2,
            760160,
            Some([0x38; 32])
        )
        .is_ok()
    );
    assert!(Provenance::check(&text, &sig, &[pk(&current())], &H2, 760160, Some([0; 32])).is_err());
    assert!(
        Provenance::check(&text, &sig, &[pk(&current())], &H2, 1000, None)
            .unwrap_err()
            .contains("760160 B")
    );
}

#[test]
fn rotation_the_next_key_verifies_once_compiled_in() {
    let text = h2_app().text();
    let by_next = sign(&next(), &text);
    let both = [pk(&current()), pk(&next())];
    let p = Provenance::check(&text, &by_next, &both, &H2, 760160, None).unwrap();
    assert_eq!(p.expected().key_id(), Some(hex(&key_id(&pk(&next())))));
    // A firmware with the current key only does not trust the next one.
    let e = Provenance::check(&text, &by_next, &[pk(&current())], &H2, 760160, None).unwrap_err();
    assert!(e.contains("does not trust"), "{e}");
    // After a rotation that retires the old key, new firmware refuses its statements.
    let by_current = sign(&current(), &text);
    assert!(Provenance::check(&text, &by_current, &[pk(&next())], &H2, 760160, None).is_err());
}

#[test]
fn a_wrong_or_absent_signature_is_refused() {
    let text = h2_app().text();
    let keys = [pk(&current())];
    // The signature of another statement (another size).
    let other = Statement {
        size: 1,
        ..h2_app()
    }
    .text();
    let e =
        Provenance::check(&text, &sign(&current(), &other), &keys, &H2, 760160, None).unwrap_err();
    assert!(e.contains("does not verify"), "{e}");
    // No signature, or not one.
    for sig in [
        &b""[..],
        b"{}",
        br#"{"alg": "ed25519"}"#,
        br#"{"alg": "rsa", "signature": "AA=="}"#,
    ] {
        assert!(
            Provenance::check(&text, sig, &keys, &H2, 760160, None).is_err(),
            "{sig:?}"
        );
    }
    // A key nobody trusts.
    let stranger = KeyPair::from_seed(Seed::new([0x33; 32]));
    let e =
        Provenance::check(&text, &sign(&stranger, &text), &keys, &H2, 760160, None).unwrap_err();
    assert!(e.contains("does not trust"), "{e}");
}

#[test]
fn the_wrong_board_role_or_repository_is_refused() {
    let keys = [pk(&current())];
    let check = |s: Statement| {
        let text = s.text();
        Provenance::check(&text, &sign(&current(), &text), &keys, &H2, s.size, None)
    };
    // The H2 DevKit's build (its USB console, not the S3's UART).
    let e = check(Statement {
        board: "esp32h2-devkit-ncp".into(),
        ..h2_app()
    })
    .unwrap_err();
    assert!(e.contains("board esp32h2-devkit-ncp"), "{e}");
    // The whole-flash image is not an app.
    assert!(
        check(Statement {
            role: "merged".into(),
            ..h2_app()
        })
        .unwrap_err()
        .contains("merged")
    );
    // A hub release's statement (same key) at the NCP updater.
    let hub = Statement {
        repository: "faronov/zigbee-rs-hub".into(),
        tag: "hub-v0.6.0".into(),
        ..h2_app()
    };
    assert!(
        check(hub)
            .unwrap_err()
            .contains("ncp-v* releases of faronov/zigbee-rs")
    );
    assert!(
        check(Statement {
            tag: "hub-v0.1.8".into(),
            ..h2_app()
        })
        .is_err()
    );
}

#[test]
fn no_statement_is_a_local_upload_and_no_keys_leave_it_unchecked() {
    // The offline recovery path: allowed, labelled.
    let local = Provenance::LOCAL.finish(1234, &[1; 32]).unwrap();
    assert_eq!((local.as_str(), local.tag()), ("unauthenticated", None));
    // A firmware built without a release key cannot check a statement.
    let text = h2_app().text();
    let p = Provenance::check(&text, b"not even json", &[], &H2, 760160, None).unwrap();
    let a = p.finish(760160, &[0x38; 32]).unwrap();
    assert_eq!((a.as_str(), a.tag()), ("unchecked", Some("ncp-v0.1.8")));
    // It still pins the file it names.
    assert!(p.finish(760160, &[0; 32]).is_err());
}

#[test]
fn the_trust_marker_round_trips() {
    use crate::release::{TRUST_LEN, parse_trust_marker, trust_marker};
    let (a, b) = (pk(&current()), pk(&next()));
    assert_eq!(
        parse_trust_marker(&trust_marker([Some(a), Some(b)])),
        Some([Some(a), Some(b)])
    );
    assert_eq!(
        parse_trust_marker(&trust_marker([None, Some(b)])),
        Some([None, Some(b)])
    );
    // Keyless: a marker without keys, or none at all (an updater from before it).
    assert_eq!(
        parse_trust_marker(&trust_marker([None, None])),
        Some([None, None])
    );
    assert_eq!(parse_trust_marker(&[0xFF; TRUST_LEN]), None);
    assert_eq!(
        parse_trust_marker(&trust_marker([Some(a), None])[..TRUST_LEN - 1]),
        None
    );
}
