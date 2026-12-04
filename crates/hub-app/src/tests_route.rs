//! Routing contract: a request goes where its top-level `type` says,
//! whatever the JSON encoding (spacing, key order, escapes, unknown
//! fields), and a method name inside a value routes nothing. Errors keep
//! the request's `id`. The answers are a golden file
//! (`tests/golden/baseline/contract/routing.txt`), over the groups and
//! maintenance families, the optional services, the bulk uploads and the
//! engine's requests.

use std::sync::mpsc::Receiver;

use hub_ncp::store::Store;
use serde_json::{Value as J, json};

use crate::App;
use crate::baseline;
use crate::tests::{T, cfg, rig, session};

/// Requests that must get the same answer (but for the `id`).
const SAME: &[&[&str]] = &[
    &[
        r#"{"id":1,"type":"groups/list"}"#,
        r#"{ "type" : "groups/list" ,	"id" : 1 }"#,
        r#"{"id":1,"type":"groups\/list"}"#,
        r#"{"id":1,"type":"\u0067roups/list"}"#,
        r#"{"id":1,"type":"groups/list","extra":{"type":"network/jobs","n":[1,2]}}"#,
        r#"{"id":1,"note":"network/jobs","type":"groups/list"}"#,
    ],
    &[
        r#"{"id":1,"type":"network/jobs"}"#,
        r#"{"type":"network\/jobs","id":1}"#,
        r#"{"id":1,"type":"network/jobs","note":"\"groups/list\"","x":"groups/"}"#,
    ],
    &[
        r#"{"id":1,"type":"devices/list"}"#,
        r#"{"id":1,"type":"devices\/list","x":"\"ota/block_data\"","data":"AAAA","session":1,"offset":0}"#,
        r#"{"id":1,"type":"devices/list","note":"catalog/upload_chunk","data":"AAAA","target":"web","offset":0}"#,
        r#"{"id":1,"type":"devices/list","note":"mqtt/config/get"}"#,
        r#"{"id":1,"type":"devices/list","note":"automations/list"}"#,
        r#"{"id":1,"type":"devices/list","note":"network/permit_join","duration_s":10}"#,
        r#"{"id":1,"type":"devices/list","note":"hub/reboot"}"#,
    ],
    &[
        r#"{"id":1,"type":"automations/list"}"#,
        r#"{"id":1,"type":"automations\/list","note":"groups/list"}"#,
    ],
    &[
        r#"{"id":1,"type":"mqtt/status"}"#,
        r#"{"id":1,"type":"mqtt\/status","note":"devices/list"}"#,
    ],
    &[
        r#"{"id":1,"type":"groups/view","group":4097}"#,
        r#"{"group":4097,"type":"groups\/view","id":1,"note":"hub/system"}"#,
    ],
    &[
        r#"{"id":1,"type":"bindings/list"}"#,
        r#"{"id":1,"type":"bindings\/list","note":"scenes/recall","group":4097,"scene":1}"#,
    ],
];

/// Requests that are not what they look like, and malformed ones.
const ONE: &[&str] = &[
    r#"{"id":11,"type":"groups/nope"}"#,
    r#"{"id":12,"type":"nope/x","note":"groups/list"}"#,
    r#"{"id":13,"note":"groups/list"}"#,
    r#"{"id":14,"type":7}"#,
    r#"{"type":"groups/list"}"#,
    r#"[1,2]"#,
    r#"not json"#,
    r#"{"id":15,"type":"groups/list","x":"network/reset","confirm":"RESET"}"#,
    r#"{"id":16,"type":"firmware/status","note":"groups/list"}"#,
];

fn answer(app: &App, sid: u64, rx: &Receiver<String>, text: &str) -> J {
    app.text(sid, text.to_string());
    loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "result" {
            return f;
        }
    }
}

/// The answer without what may differ between equal requests.
fn shape(mut f: J) -> String {
    f["id"] = J::Null;
    if let Some(r) = f.get_mut("result").filter(|r| r.is_object()) {
        for k in ["local_time", "seq", "time", "time_utc"] {
            r.as_object_mut().unwrap().remove(k);
        }
    }
    f.to_string()
}

#[test]
fn requests_route_by_their_top_level_type() {
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    // A group, so that the groups answers carry something.
    let g = answer(&app, sid, &rx, &json!({"id": 100, "type": "groups/create", "name": "Desk", "group": 4097}).to_string());
    assert_eq!(g["success"], true, "{g}");
    let mut golden = String::from("# The answer of each request, as text (the `id` included).\n");
    for same in SAME {
        let answers: Vec<J> = same.iter().map(|t| answer(&app, sid, &rx, t)).collect();
        for (t, a) in same.iter().zip(&answers) {
            assert_eq!(shape(a.clone()), shape(answers[0].clone()), "{t} answers otherwise than {}", same[0]);
            golden += &format!("> {t}\n< {}\n", shape(a.clone()));
        }
        assert!(answers.iter().all(|a| a["id"] == 1), "{answers:?}");
        golden.push('\n');
    }
    for t in ONE {
        let a = answer(&app, sid, &rx, t);
        golden += &format!("> {t}\n< {a}\n");
    }
    baseline::assert_all(vec![baseline::check("contract/routing.txt", &golden)]);
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}
