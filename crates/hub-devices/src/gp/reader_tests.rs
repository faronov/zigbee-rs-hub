//! The hand-written readers of the Green Power binding requests
//! (`CreateBinding::from_fields` and its parts) against the derived
//! `Deserialize` they replace in the firmware: the same requests accepted
//! with the same values and the same ones refused, in `gp/bindings/create`,
//! in `gp/bindings/update` and in stored and backed-up bindings. The texts
//! of the errors differ; each names the field.

use serde_json::{Value as J, json};

use super::bindings::*;
use super::stored::wish;
use crate::api::messages::Request;

/// Where a value sits: object keys and array indices.
type Path = Vec<String>;

fn at<'a>(v: &'a mut J, path: &[String]) -> Option<&'a mut J> {
    path.iter().try_fold(v, |v, k| match v {
        J::Object(o) => o.get_mut(k),
        J::Array(a) => a.get_mut(k.parse::<usize>().ok()?),
        _ => None,
    })
}

fn paths(v: &J) -> Vec<Path> {
    let inner: Vec<(String, &J)> = match v {
        J::Object(o) => o.iter().map(|(k, v)| (k.clone(), v)).collect(),
        J::Array(a) => a
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v))
            .collect(),
        _ => vec![],
    };
    let mut all = vec![];
    for (k, v) in inner {
        all.push(vec![k.clone()]);
        all.extend(paths(v).into_iter().map(|p| [vec![k.clone()], p].concat()));
    }
    all
}

/// Valid requests of every kind.
fn valid() -> Vec<J> {
    let device = json!({"device": "zb:lamp", "endpoint": 11});
    let mut all = vec![];
    for trigger in [
        json!({"command_id": 0x22}),
        json!({"command_id": 0x69, "contact_mask": 1, "contact_value": 1}),
        json!({"command_id": 0x69, "contact_mask": null, "contact_value": 255, "more": {}}),
    ] {
        for target in [
            device.clone(),
            json!({"group": 7}),
            json!({"group": 65535, "members": [["zb:lamp", 11], ["zb:plug", 1]]}),
            // Both fit: the device.
            json!({"device": "zb:lamp", "endpoint": 1, "group": 2, "members": []}),
        ] {
            for payload in [
                json!({"mode": "fixed", "bytes": [0, 254]}),
                json!({"mode": "fixed", "bytes": []}),
                json!({"mode": "derived"}),
                json!({"mode": "copy", "bytes": null}),
            ] {
                all.push(json!({
                    "gpd": "gp:1a2b3c4d", "trigger": trigger, "target": target,
                    "action": {"profile": 0x0104, "cluster": 6, "command": 2, "payload": payload},
                    "executor": "hub",
                }));
            }
        }
    }
    all.push(json!({
        "gpd": "gp:1a2b3c4d", "trigger": {"command_id": 0}, "target": device.clone(),
        "action": {"cluster": 0xFC00, "command": 0, "payload": {"mode": "derived"}}, "unknown": [1],
    }));
    // Structures as their values in order: serde reads them too, but not a
    // target.
    all.push(json!({
        "gpd": "gp:1a2b3c4d", "trigger": [0x69, 1, null], "target": device,
        "action": [0x0104, 6, 2, ["fixed", [1]]], "executor": {"auto": null},
    }));
    all.push(json!({
        "gpd": "gp:1a2b3c4d", "trigger": [0x69], "target": {"group": 7, "members": [["zb:lamp", 11]]},
        "action": [0x0104, 6, 2, ["derived", null]],
    }));
    all
}

/// What may stand in a value's place.
fn replacements() -> Vec<J> {
    vec![
        J::Null,
        json!(true),
        json!(0),
        json!(1),
        json!(255),
        json!(256),
        json!(65535),
        json!(65536),
        json!(-1),
        json!(1.0),
        json!(1.5),
        json!(1e300),
        json!(""),
        json!("1"),
        json!("fixed"),
        json!("derived"),
        json!("copy"),
        json!("Fixed"),
        json!("auto"),
        json!("device"),
        json!("hub"),
        json!([]),
        json!([1]),
        json!([null]),
        json!(["zb:x"]),
        json!(["zb:x", 1]),
        json!(["zb:x", 1, 2]),
        json!([["zb:x", 1]]),
        json!([["zb:x"]]),
        json!([1, 2, 3, 4, 5]),
        json!({}),
        json!({"mode": "copy"}),
        json!({"mode": "copy", "bytes": []}),
        json!({"mode": "fixed"}),
        json!({"device": "zb:x"}),
        json!({"device": "zb:x", "endpoint": 256, "group": 1}),
        json!({"device": 1, "endpoint": 1, "group": 1}),
        json!({"device": 1, "endpoint": 1, "group": 1, "members": null}),
        json!({"hub": null}),
        json!({"hub": 1}),
        json!({"command_id": 1}),
        json!({"cluster": 6, "command": 0, "payload": {"mode": "copy"}}),
    ]
}

/// Broken in one place each: (request, where).
fn broken(v: &J) -> Vec<(J, Path)> {
    let mut all = vec![];
    for p in paths(v) {
        for r in replacements() {
            let mut b = v.clone();
            *at(&mut b, &p).unwrap() = r;
            all.push((b, p.clone()));
        }
        let mut b = v.clone();
        match at(&mut b, &p[..p.len() - 1]).unwrap() {
            J::Object(o) => drop(o.remove(p.last().unwrap())),
            J::Array(a) => drop(a.remove(p.last().unwrap().parse().unwrap())),
            _ => unreachable!(),
        }
        all.push((b, p.clone()));
        let mut b = v.clone();
        if let Some(J::Array(a)) = at(&mut b, &p) {
            a.push(json!(1));
            all.push((b, p));
        }
    }
    all
}

fn derived<T: serde::de::DeserializeOwned>(v: &J) -> Result<T, String> {
    serde_json::from_value(v.clone()).map_err(|e| e.to_string())
}

/// Compares the readers on one request; whether both accept it.
fn compare(v: &J, place: Option<&Path>) -> bool {
    let mut bad = vec![];
    let mut same = |what: &str, old: Result<String, String>, new: Result<String, String>| {
        let ok = old.is_ok();
        match (old, new) {
            (Ok(a), Ok(b)) => assert_eq!(a, b, "{what}: {v}"),
            (Err(_), Err(e)) => bad.push(format!("{what}: {e}")),
            (a, b) => panic!("{what}: derived {a:?}, by hand {b:?}: {v}"),
        }
        ok
    };
    let text = |b: CreateBinding| format!("{b:?}");

    let mut m = v.as_object().unwrap().clone();
    m.insert("type".into(), "gp/bindings/create".into());
    let new = Request::from_fields(m).map(|r| match r {
        Request::GpBindingsCreate(b) => text(b),
        r => panic!("{r:?}"),
    });
    let ok = same("create", derived::<CreateBinding>(v).map(text), new);

    // An update has any of the three.
    let part = |k: &str| v.get(k).cloned().unwrap_or(J::Null);
    let m = json!({"type": "gp/bindings/update", "binding": 3, "executor": part("executor"), "action": part("action"), "trigger": part("trigger")});
    let old = (|| {
        let e = derived::<Option<ExecutorChoice>>(&m["executor"])?;
        let a = derived::<Option<BindAction>>(&m["action"])?;
        Ok(format!(
            "{:?}",
            (e, a, derived::<Option<BindTrigger>>(&m["trigger"])?)
        ))
    })();
    let new = Request::from_fields(m.as_object().unwrap().clone()).map(|r| match r {
        Request::GpBindingsUpdate {
            binding_id: 3,
            executor,
            action,
            trigger,
        } => format!("{:?}", (executor, action, trigger)),
        r => panic!("{r:?}"),
    });
    same("update", old, new);

    // A stored or backed-up record: the executor under another name, and
    // always there.
    let mut s = v.clone();
    let o = s.as_object_mut().unwrap();
    let choice = o.remove("executor").unwrap_or("auto".into());
    o.insert("choice".into(), choice);
    let old = json!({"gpd": s["gpd"], "trigger": s["trigger"], "target": s["target"], "action": s["action"], "executor": s["choice"]});
    same(
        "stored",
        derived::<CreateBinding>(&old).map(text),
        wish(&s).map(text),
    );

    // Every error names the broken field (`auto` is a value's name); where one field decides what
    // another may be (a payload's, a target's), that one or the other.
    let names: Vec<&str> = place
        .into_iter()
        .flatten()
        .map(|k| &**k)
        .filter(|k| k.parse::<usize>().is_err() && *k != "auto")
        .collect();
    if let Some((field, inside)) = names.split_last() {
        let twins: &[&str] = match inside.last().copied() {
            Some("payload") => &["mode", "bytes"],
            Some("target") => &["device", "endpoint", "group", "members"],
            _ => &[],
        };
        for e in &bad {
            let named = e.contains(field) || twins.iter().any(|t| e.contains(t));
            assert!(
                named && inside.iter().all(|k| e.contains(k)),
                "{e:?} does not name {names:?}: {v}"
            );
        }
    }
    ok
}

#[test]
fn valid_requests_read_as_the_derive_reads_them() {
    for v in valid() {
        assert!(compare(&v, None), "{v}");
    }
}

#[test]
fn a_request_broken_in_one_place_is_judged_as_by_the_derive() {
    let (mut accepted, mut refused) = (0, 0);
    for v in valid() {
        for (b, place) in broken(&v) {
            if compare(&b, Some(&place)) {
                accepted += 1
            } else {
                refused += 1
            }
        }
    }
    // Both kinds, many of each.
    assert!(
        accepted > 2_000 && refused > 10_000,
        "{accepted} accepted, {refused} refused"
    );
}

/// Two to four places at once, picked by a fixed sequence.
#[test]
fn a_request_broken_in_several_places_is_judged_as_by_the_derive() {
    let mut seed = 0x2545_F491u32;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % n
    };
    let (all, values) = (valid(), replacements());
    for _ in 0..40_000 {
        let mut v = all[next(all.len())].clone();
        for _ in 0..2 + next(3) {
            let p = paths(&v);
            if p.is_empty() {
                break;
            }
            let p = &p[next(p.len())];
            let r = values[next(values.len())].clone();
            match (next(4), at(&mut v, &p[..p.len() - 1])) {
                (0, Some(J::Object(o))) => drop(o.remove(p.last().unwrap())),
                _ => *at(&mut v, p).unwrap() = r,
            }
        }
        compare(&v, None);
    }
}
