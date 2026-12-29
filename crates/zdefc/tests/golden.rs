//! Golden tests over definitions/examples.

use std::fs;
use std::path::{Path, PathBuf};
use zdefc::{Format, Options, compile_str};

fn examples() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../definitions/examples");
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "yaml"))
        .collect();
    v.sort();
    v
}

fn stem(p: &Path) -> String {
    p.file_stem().unwrap().to_string_lossy().into_owned()
}

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn compile(p: &Path, opts: &Options) -> zdefc::Compiled {
    let src = fs::read_to_string(p).unwrap();
    compile_str(&src, Format::Yaml, opts).unwrap_or_else(|e| {
        panic!(
            "{}:\n{}",
            p.display(),
            zdefc::format_diags(&p.display().to_string(), &e)
        )
    })
}

/// Files where the prototype output is known to differ (see docs/zdef.md, "Prototype differences").
const PROTO_DIVERGENT: &[&str] = &["philips-rwl022-dimmer"];

#[test]
fn byte_exact_with_prototype() {
    for p in examples() {
        let name = stem(&p);
        let ours = compile(
            &p,
            &Options {
                emit_requires: false,
                strip_description: false,
            },
        );
        let proto = fs::read(golden_dir().join("proto").join(format!("{name}.cbor"))).unwrap();
        if PROTO_DIVERGENT.contains(&name.as_str()) {
            assert_ne!(
                ours.cbor, proto,
                "{name} now equals the prototype: remove it from PROTO_DIVERGENT"
            );
            // The prototype output still decodes and carries the same model up to the constant order.
            let d = zdef::decode(&proto).unwrap();
            assert_eq!(d.entities.len(), ours.def.entities.len());
        } else {
            assert_eq!(
                zdefc::hex(&ours.cbor),
                zdefc::hex(&proto),
                "{name} differs from the prototype"
            );
        }
    }
}

#[test]
fn golden_cbor() {
    let update = std::env::var("ZDEF_UPDATE_GOLDEN").is_ok();
    for p in examples() {
        let name = stem(&p);
        let c = compile(&p, &Options::default());
        let f = golden_dir().join(format!("{name}.cbor"));
        if update {
            fs::write(&f, &c.cbor).unwrap();
        }
        let want = fs::read(&f)
            .unwrap_or_else(|_| panic!("missing {} (run with ZDEF_UPDATE_GOLDEN=1)", f.display()));
        assert_eq!(zdefc::hex(&c.cbor), zdefc::hex(&want), "{name}");
        zdef::load(&c.cbor, &zdef::HubFeatures::v1()).unwrap();
    }
}

#[test]
fn yaml_cbor_round_trip() {
    for p in examples() {
        for fmt in [Format::Yaml, Format::Json, Format::Json5] {
            let c1 = compile(&p, &Options::default());
            let text = zdefc::decompile(&c1.cbor, fmt)
                .unwrap_or_else(|e| panic!("{}: {e:?}", p.display()));
            let c2 = compile_str(&text, fmt, &Options::default()).unwrap_or_else(|e| {
                panic!(
                    "{} {fmt:?}:\n{}\n{text}",
                    p.display(),
                    zdefc::format_diags("decompiled", &e)
                )
            });
            assert_eq!(
                zdefc::hex(&c1.cbor),
                zdefc::hex(&c2.cbor),
                "{} via {fmt:?}:\n{text}",
                p.display()
            );
            let again = zdefc::decompile(&c2.cbor, fmt).unwrap();
            assert_eq!(text, again, "decompile is stable");
        }
    }
}

/// An event entity whose first trigger has `x-mute: <mute>`.
fn muting(source: &str, mute: &str) -> String {
    format!(
        "zdef: 1\nid: t/x\nrevision: 1\nvendor: V\nmodel: M\nmatch: [{{model: M}}]\n\
         entities:\n  - key: action\n    platform: event\n    event_types: [\"off\", \"on\"]\n    \
         triggers:\n      - {{{source}, event: 'null', x-mute: {mute}}}\n      \
         - {{cmd: {{cluster: 6, id: 1}}, event: '\"on\"'}}\n"
    )
}

/// `x-mute` needs no feature of the hub: one before it skips the key.
#[test]
fn x_mute_round_trips_and_needs_no_feature() {
    let mute = "{events: [\"on\", \"off\"], ms: 700}";
    let src = muting("cmd: {cluster: 5, id: 9}", mute);
    let c = compile_str(&src, Format::Yaml, &Options::default()).unwrap();
    let m = c.def.entities[0].more().triggers[0].mute.clone().unwrap();
    assert_eq!((m.events.join(" "), m.ms), ("on off".into(), 700));
    let without = compile_str(
        &src.replace(&format!(", x-mute: {mute}"), ""),
        Format::Yaml,
        &Options::default(),
    )
    .unwrap();
    assert_eq!(c.def.requires, without.def.requires);
    assert_eq!(c.def.consts, without.def.consts);

    let text = zdefc::decompile(&c.cbor, Format::Yaml).unwrap();
    assert!(text.contains("x-mute"), "{text}");
    let again = compile_str(&text, Format::Yaml, &Options::default()).unwrap();
    assert_eq!(again.cbor, c.cbor, "{text}");
}

#[test]
fn x_mute_is_refused_when_it_cannot_work() {
    let cmd = "cmd: {cluster: 5, id: 9}";
    for (source, mute) in [
        (cmd, "{events: [toggle], ms: 700}"),
        (cmd, "{events: [\"on\"], ms: 0}"),
        (cmd, "{events: [\"on\"], ms: 5001}"),
        (cmd, "{events: [\"on\"]}"),
        (cmd, "{events: [], ms: 700}"),
        (cmd, "{ms: 700}"),
        ("tuya: [1, enum]", "{events: [\"on\"], ms: 700}"),
    ] {
        let r = compile_str(&muting(source, mute), Format::Yaml, &Options::default());
        let e = zdefc::format_diags("x", &r.err().unwrap_or_else(|| panic!("{mute} compiles")));
        assert!(e.contains("x-mute"), "{source} {mute}: {e}");
    }
}

/// An event entity with one trigger of `source`.
fn reported(source: &str, when: &str) -> String {
    format!(
        "zdef: 1\nid: t/x\nrevision: 1\nvendor: V\nmodel: M\nmatch: [{{model: M}}]\n\
         entities:\n  - key: action\n    platform: event\n    event_types: [\"off\", \"on\"]\n    \
         triggers:\n      - {{{source}, when: '{when}', event: 'x == 1 ? \"on\" : \"off\"', attrs: {{raw: x}}}}\n"
    )
}

#[test]
fn an_attr_trigger_round_trips() {
    for source in [
        "attr: {cluster: 0xFC12, attr: 0}",
        "attr: {ep: 2, cluster: 0xFCC0, attr: 0x0118, mfr: 0x115F}",
    ] {
        let c = compile_str(
            &reported(source, "x < 2"),
            Format::Yaml,
            &Options::default(),
        )
        .unwrap();
        assert!(c.def.requires.contains(&13), "{:?}", c.def.requires);
        assert_eq!(zdef::decode_canonical(&c.cbor).unwrap(), c.def);
        let text = zdefc::decompile(&c.cbor, Format::Yaml).unwrap();
        let again = compile_str(&text, Format::Yaml, &Options::default()).unwrap();
        assert_eq!(again.cbor, c.cbor, "{text}");
    }
}

#[test]
fn an_attr_trigger_has_x_and_no_payload() {
    let attr = "attr: {cluster: 0xFC12, attr: 0}";
    for (source, when) in [
        (attr, "payload[0] == 1"),
        ("cmd: {cluster: 6, id: 1}", "true"),
        ("attr: {cluster: 6}", "true"),
        (
            "cmd: {cluster: 6, id: 1}, attr: {cluster: 6, attr: 0}",
            "true",
        ),
    ] {
        let r = compile_str(&reported(source, when), Format::Yaml, &Options::default());
        assert!(r.is_err(), "{source} {when}");
    }
}

/// A hub without the trigger's extension key reads a valid definition that
/// needs a feature: it names the definition and fetches it once updated.
#[test]
fn a_hub_before_attr_triggers_lacks_a_feature() {
    let src = reported("attr: {cluster: 0xFC12, attr: 0}", "x < 2");
    let mut cbor = compile_str(&src, Format::Yaml, &Options::default())
        .unwrap()
        .cbor;
    let key = [0x18, zdef::keys::KEY_REPORTED as u8, 0xA4];
    let at: Vec<usize> = (0..cbor.len())
        .filter(|&i| cbor[i..].starts_with(&key))
        .collect();
    assert_eq!(at.len(), 1);
    cbor[at[0] + 1] = 127; // a key this build does not know either
    let every = zdef::HubFeatures(u128::MAX);
    assert!(zdef::load(&cbor, &every).unwrap().requires.contains(&13));
    let before = zdef::HubFeatures::v1().without(13);
    assert_eq!(
        zdef::load(&cbor, &before),
        Err(zdef::LoadError::Requires(13))
    );
}
