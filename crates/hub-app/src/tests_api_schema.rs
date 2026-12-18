//! The WebSocket API's machine-readable contract (`docs/api.md`): what the
//! schema `api/schema/zrh-api-1.schema.json` is checked against.
//!
//! - `api/schema/inventory.json`, generated from the code: the API
//!   version, the subscription topics, every request type the hub handles
//!   (found by sending each candidate, the string literals of the crates
//!   that route requests, to the app: a type it does not know answers
//!   `unknown request`/`unknown variant`), and for the engine's typed
//!   requests the parameters their parser requires with the JSON types it
//!   takes (found by parsing them without and with each), and the values
//!   the code's enums the API sends or takes serialize to, by the JSON
//!   pointer of their enumeration in the schema.
//! - `api/golden/session.jsonl`: a client session as Home Assistant's
//!   integration opens it (auth, `hub/info`, subscription and snapshot, the
//!   lists and status requests, a command and its state event, permit
//!   join, refused requests), every frame both ways, volatile values
//!   masked keeping their JSON type.
//!
//! Both are compared with the files (`UPDATE_GOLDENS=1` rewrites them);
//! `tools/api_schema.py check` validates the session and the other API
//! goldens against the schema and the schema against the inventory. The
//! files are made by the builds with every request family (the workspace
//! test run with hubctl's features: `advanced`, the OTA image store, the
//! full catalog, the health extras).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hub_coord::BackendKind;
use hub_devices::api::Request;
use hub_devices::gp::bindings::ExecutorChoice;
use hub_devices::model::{Category, LayerSource, PowerKind};
use hub_devices::zdo::LogicalType;
use hub_ncp::store::Store;
use serde_json::{Value as J, json};
use zigbee_zrhp::msg::ids;
use zigbee_zrhp::msg::network::EvtDeviceJoined;
use zigbee_zrhp::types::Ieee;

use crate::App;
use crate::baseline;
use crate::tests::{T, rig_with};
use crate::tests_baseline::{Air, LIGHT, LIGHT_NWK, config, light};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Compares `actual` with the file at `rel` (from the repository root), or
/// writes it with `UPDATE_GOLDENS=1`.
fn check(rel: &str, actual: &str) {
    let path = repo().join(rel);
    if baseline::updating() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{rel}: {e} (UPDATE_GOLDENS=1 writes it)"));
    if want != actual {
        panic!("{}", baseline::diff(rel, &want, actual));
    }
}

/// A raw client session: every frame both ways, in order.
struct Client {
    app: App,
    sid: u64,
    rx: Receiver<String>,
    id: u64,
    log: Vec<J>,
}

impl Client {
    fn connect(app: App) -> Client {
        let (tx, rx) = mpsc::channel();
        let sid = app.connect(Box::new(tx)).unwrap();
        let mut c = Client {
            app,
            sid,
            rx,
            id: 0,
            log: Vec::new(),
        };
        let hello = c.recv();
        assert_eq!(hello["type"], "auth_required", "{hello}");
        c.send(json!({"type": "auth", "token": "secret"}));
        let ok = c.recv();
        assert_eq!(ok["type"], "auth_ok", "{ok}");
        c
    }

    fn step(&mut self, name: &str) {
        self.log.push(json!({"step": name}));
    }

    fn send(&mut self, frame: J) {
        self.app.text(self.sid, frame.to_string());
        self.log.push(json!({"send": frame}));
    }

    fn next(&mut self) -> J {
        serde_json::from_str(&self.rx.recv_timeout(T).expect("a frame from the hub")).unwrap()
    }

    fn recv(&mut self) -> J {
        let f = self.next();
        self.log.push(json!({"recv": f.clone()}));
        f
    }

    /// Sends a request and logs its result; other frames are dropped.
    fn call(&mut self, mut body: J) -> J {
        self.id += 1;
        let id = self.id;
        body["id"] = id.into();
        self.send(body);
        loop {
            let f = self.next();
            if f["type"] == "result" && f["id"] == id {
                self.log.push(json!({"recv": f.clone()}));
                return f;
            }
        }
    }

    /// [`Client::call`], then the first frame `want` picks, logged after
    /// the result whichever came first (the session's order does not
    /// follow the threads' timing).
    fn call_then(&mut self, mut body: J, what: &str, want: impl Fn(&J) -> bool) -> J {
        self.id += 1;
        let id = self.id;
        body["id"] = id.into();
        self.send(body);
        let mut held = None;
        let result = loop {
            let f = self.next();
            if f["type"] == "result" && f["id"] == id {
                break f;
            }
            if held.is_none() && want(&f) {
                held = Some(f);
            }
        };
        self.log.push(json!({"recv": result.clone()}));
        match held {
            Some(f) => self.log.push(json!({"recv": f})),
            None => {
                self.wait(what, want);
            }
        }
        result
    }

    /// A request the schema refuses on purpose (marked `invalid`).
    fn call_invalid(&mut self, body: J) -> J {
        let f = self.call(body);
        let n = self.log.len();
        self.log[n - 2]["invalid"] = true.into();
        f
    }

    /// Waits for the frame `want` picks (logged); others are dropped.
    fn wait(&mut self, what: &str, want: impl Fn(&J) -> bool) -> J {
        let t = Instant::now();
        loop {
            assert!(t.elapsed() < T, "timed out waiting for {what}");
            let f = self.next();
            if want(&f) {
                self.log.push(json!({"recv": f.clone()}));
                return f;
            }
        }
    }
}

/// Values that follow the clock or thread timing, by key anywhere in a
/// frame: masked keeping their JSON type (numbers 0, strings
/// `"<volatile>"`), so a client replaying the session parses them as it
/// parses the hub's.
const VOLATILE_KEYS: &[&str] = &[
    "seq",
    "time",
    "time_utc",
    "last_seen",
    "last_changed",
    "last_reported",
    "last_set",
    "local",
    "local_time",
    "duration_ms",
    "uptime_s",
    "elapsed_ms",
    "eta_ms",
    "age_s",
    "since",
    "ts",
    "registry_writes",
    "last_values",
    "high_water",
    "host_link",
    "journal_live_sectors",
    "journal_generation",
    "used_bytes",
    "capacity_bytes",
    "fill_pct",
    "programmed_bytes",
    "copied_bytes",
    "erased_sectors",
    "remaining_s",
    "token",
    // `hub/system`: the app's counters follow the scenario's timing.
    "aps",
    "queued",
];

fn mask(v: &mut J) {
    fn typed(v: &mut J) {
        match v {
            J::Number(_) => *v = 0.into(),
            J::String(_) => *v = "<volatile>".into(),
            J::Array(a) => a.iter_mut().for_each(typed),
            J::Object(m) => m.values_mut().for_each(typed),
            _ => {}
        }
    }
    match v {
        J::Object(m) => {
            for (k, x) in m.iter_mut() {
                if VOLATILE_KEYS.contains(&k.as_str()) {
                    typed(x);
                } else {
                    mask(x);
                }
            }
        }
        J::Array(a) => a.iter_mut().for_each(mask),
        _ => {}
    }
}

/// Build features that `hub/info` reports (as `tests_baseline` does).
fn mask_features(v: &mut J) {
    if let Some(info) = v
        .pointer_mut("/recv/result")
        .filter(|r| r.get("api_version").is_some() && r.get("maintenance").is_some())
    {
        if info.get("advanced").is_some() {
            info["advanced"] = J::Bool(true);
        }
        if info.get("edition").is_some() {
            info["edition"] = "standard".into();
        }
    }
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < T, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The topics Home Assistant subscribes to (its `TOPICS`, then `network`,
/// `automations` and `ota` on hubs that have them).
const HA_TOPICS: &[&str] = &[
    "devices",
    "entities",
    "events",
    "network",
    "automations",
    "ota",
];

#[test]
fn api_session_transcript() {
    let r = rig_with(Store::volatile(), |sim| {
        sim.with(|s| s.trace = Some(Vec::new()))
    });
    let devs = Arc::new(Mutex::new(vec![light()]));
    let _air = Air::start(&r.sim, devs);
    let app = App::start(r.ncp.clone(), config());
    assert!(app.wait(T, |s| s.endpoint_registered));

    // The first tick of the ready NCP session done, before the network:
    // its NCP device import, then the coordinator's manufacturer code (the
    // tick's last request). A tick before the session was ready leaves
    // both to the next one, a second later.
    let (sid, rx) = crate::tests::session(&app);
    let mut n = 0;
    until("the coordinator's manufacturer code", || {
        n += 1;
        let m = crate::tests::call(
            &app,
            sid,
            &rx,
            n,
            json!({"type": "network/manufacturer_code"}),
        );
        m["result"]["code"].is_string() && m["result"]["code"] == m["result"]["desired"]
    });

    // A network with the light joined and interviewed, before the client.
    n += 1;
    let formed = crate::tests::call(
        &app,
        sid,
        &rx,
        n,
        json!({"type": "network/reset", "confirm": "RESET", "channel": 15, "pan_id": 0x1A2B, "ext_pan_id": "00124b0001020304"}),
    );
    crate::tests::ok(&formed);
    let ev = EvtDeviceJoined {
        nwk: LIGHT_NWK,
        ieee: Ieee::from_u64(LIGHT),
        parent_nwk: 0,
        join_type: 0,
        capability: 0x8E,
        decision: 0,
    };
    r.sim.inject_event(
        ids::EVT_DEVICE_JOINED,
        hub_ncp::driver::encode_body(&ev).unwrap(),
    );
    let light_id = format!("zb:{LIGHT:016x}");
    // `complete` once its configure queue is drained, the last op answered
    // (no later device_updated in the session).
    until("the interview of the light", || {
        n += 1;
        crate::tests::call(
            &app,
            sid,
            &rx,
            n,
            json!({"type": "devices/get", "device": light_id}),
        )["result"]["interview"]
            == "complete"
    });

    let mut c = Client::connect(app.clone());
    c.log
        .insert(0, json!({"step": "connect: auth_required, auth, auth_ok"}));

    c.step("identity: hub/info");
    c.call(json!({"type": "hub/info"}));

    c.step("subscribe: result, then the snapshot event");
    let sub = c.call(json!({"type": "subscribe", "topics": HA_TOPICS}));
    let sub_id = sub["id"].clone();
    c.wait("the snapshot", |f| {
        f["type"] == "event" && f["id"] == sub_id && f["event"]["topic"] == "snapshot"
    });

    c.step("catalog: its own subscription and snapshot");
    let sub = c.call(json!({"type": "subscribe", "topics": ["catalog"]}));
    let cat_id = sub["id"].clone();
    c.wait("the catalog snapshot", |f| {
        f["type"] == "event" && f["id"] == cat_id && f["event"]["topic"] == "snapshot"
    });

    c.step("status: what the integration asks after the snapshot");
    c.call(json!({"type": "network/topology", "refresh": false}));
    for ty in [
        "hub/system",
        "network/ncp_log",
        "automations/list",
        "catalog/status",
        "catalog/mode/get",
        "reporting/defaults/get",
        "hub/time",
        "network/info",
        "network/health",
        "firmware/status",
        "ncp/update/status",
        "ota/status",
        "ota/devices/list",
        "mqtt/status",
        "hub/crash",
        "groups/list",
    ] {
        c.call(json!({"type": ty}));
    }

    c.step("lists: devices, entities, states, one device, its bindings");
    c.call(json!({"type": "devices/list"}));
    c.call(json!({"type": "entities/list"}));
    c.call(json!({"type": "entities/states"}));
    c.call(json!({"type": "devices/get", "device": light_id}));
    c.call(json!({"type": "bindings/list", "device": light_id}));
    c.call(json!({"type": "devices/diagnostics", "device": light_id}));

    c.step("command: the light on, then its state event");
    let uid = format!("{light_id}:11:light");
    c.call_then(
        json!({"type": "entities/command", "uid": uid, "command": "turn_on", "params": {}}),
        "the light's state",
        |f| {
            f["type"] == "event"
                && f["event"]["topic"] == "entity_state"
                && f["event"]["uid"] == uid
        },
    );

    c.step("permit join: open and its event, close");
    c.call_then(
        json!({"type": "network/permit_join", "duration_s": 60, "include_gp": false}),
        "the permit_join event",
        |f| f["type"] == "event" && f["event"]["topic"] == "permit_join",
    );
    c.call(json!({"type": "network/permit_join", "duration_s": 0}));

    c.step("refused: unknown request, missing parameter, unknown device, unknown topic");
    c.call_invalid(json!({"type": "nope/x"}));
    c.call_invalid(json!({"type": "devices/get"}));
    c.call(json!({"type": "devices/get", "device": "zb:0000000000000000"}));
    c.call_invalid(json!({"type": "subscribe", "topics": ["nope"]}));
    c.call(json!({"type": "unsubscribe", "subscription": sub_id}));

    let mut text = String::new();
    for mut l in std::mem::take(&mut c.log) {
        mask_features(&mut l);
        mask(&mut l);
        text.push_str(&serde_json::to_string(&l).unwrap());
        text.push('\n');
    }
    check("api/golden/session.jsonl", &text);
}

/// String literals that look like request types (`family/name`), in the
/// sources of the crates that route requests; `automations/` plus the
/// arms of the automation requests' match.
fn candidates() -> BTreeSet<String> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    for c in [
        "hub-app",
        "hub-devices",
        "hub-ota",
        "hub-mqtt",
        "hub-matter",
        "hub-coord",
    ] {
        walk(&repo().join("crates").join(c).join("src"), &mut files);
    }
    let looks = |s: &str| {
        s.contains('/')
            && !s.starts_with('/')
            && !s.ends_with('/')
            && !s.contains("//")
            && s.as_bytes()[0].is_ascii_lowercase()
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'/')
    };
    // The subscription requests' types have no family.
    let mut out: BTreeSet<String> = ["subscribe", "unsubscribe"].map(String::from).into();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        let automations = f.ends_with("automations/mod.rs");
        for (i, s) in text.split('"').enumerate() {
            if i % 2 == 0 {
                continue;
            }
            if looks(s) {
                out.insert(s.to_string());
            }
            if automations
                && !s.is_empty()
                && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
            {
                out.insert(format!("automations/{s}"));
            }
        }
    }
    out
}

/// The JSON types (of string, integer, boolean, array, object) a parser
/// takes for `field`, given `ok` says whether a value parses.
fn kinds(mut ok: impl FnMut(J) -> bool) -> Vec<&'static str> {
    let samples: [(&str, J); 5] = [
        ("string", json!("x")),
        ("integer", json!(1)),
        ("boolean", json!(true)),
        ("array", json!([])),
        ("object", json!({})),
    ];
    samples
        .into_iter()
        .filter(|(_, v)| ok(v.clone()))
        .map(|(k, _)| k)
        .collect()
}

/// The parameters the engine's parser requires of request `ty`, with the
/// JSON types it takes for each, and whether that is all of them (a
/// parameter whose value is a structure reports the structure's own
/// missing fields, which end the search); `None` when the engine does not
/// parse `ty` (the app's own requests).
fn engine_required(ty: &str) -> Option<(BTreeMap<String, Vec<&'static str>>, bool)> {
    let parse = |m: &serde_json::Map<String, J>| Request::from_fields(m.clone());
    let missing = |e: &str| {
        e.strip_prefix("missing field `")
            .and_then(|r| r.split('`').next())
            .map(str::to_string)
    };
    let mut m = serde_json::Map::new();
    m.insert("type".into(), ty.into());
    let mut req = BTreeMap::new();
    loop {
        let field = match parse(&m) {
            Ok(_) => return Some((req, true)),
            Err(e) if e.starts_with("unknown variant") => return None,
            Err(e) => missing(&e).unwrap_or_else(|| panic!("{ty}: {e}")),
        };
        // A value parses when the parser goes on to another missing field.
        let ks = kinds(|v| {
            let mut t = m.clone();
            t.insert(field.clone(), v);
            match parse(&t) {
                Ok(_) => true,
                Err(e) => missing(&e).is_some_and(|f| f != field),
            }
        });
        let Some(first) = ks.first() else {
            // A structure's field, not the request's.
            return Some((req, false));
        };
        let sample = match *first {
            "string" => json!("x"),
            "integer" => json!(1),
            "boolean" => json!(true),
            "array" => json!([]),
            _ => json!({}),
        };
        m.insert(field.clone(), sample);
        req.insert(field, ks);
    }
}

/// Every variant of an enum, by an exhaustive match: a new variant does not
/// compile until it is listed here (and so reaches `enums`).
macro_rules! variants {
    ($t:ident: $($v:ident),+ $(,)?) => {{
        let _exhaustive = |x: $t| match x {
            $($t::$v)|+ => (),
        };
        [$($t::$v),+]
    }};
}

/// [`variants!`] of a serde enum, serialized.
macro_rules! serialized {
    ($($t:tt)*) => {
        variants!($($t)*)
            .iter()
            .map(|v| serde_json::to_value(v).unwrap())
            .collect::<J>()
    };
}

/// The values the code's enums serialize to (as the API sends or parses
/// them), by the JSON pointer of their enumeration in the schema.
fn enums() -> J {
    let executor = serialized!(ExecutorChoice: Auto, Device, Hub);
    // The backends API 1 names (not the Linux daemon's ZiGate).
    let backends: Vec<&str> = [BackendKind::Zrhp, BackendKind::Ezsp, BackendKind::Znp]
        .into_iter()
        .filter_map(crate::transport::api_backend)
        .collect();
    json!({
        "/$defs/device/properties/logical_type":
            serialized!(LogicalType: Coordinator, Router, EndDevice, Unknown),
        "/$defs/device/properties/power": serialized!(PowerKind: Mains, Battery, EnergyHarvesting),
        "/$defs/definition_layer/properties/source":
            serialized!(LayerSource: Generic, Catalog, Fetched, SelfDescription, User),
        "/$defs/entity/properties/category": serialized!(Category: Config, Diagnostic),
        "/$defs/network/properties/ncp/properties/backend": backends,
        "/$defs/requests/gp~1bindings~1create/properties/executor": executor,
        "/$defs/requests/gp~1bindings~1update/properties/executor": executor,
    })
}

#[test]
fn api_inventory() {
    let r = rig_with(Store::volatile(), |_| {});
    let app = App::start(r.ncp.clone(), config());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = crate::tests::session(&app);
    let mut known = BTreeMap::new();
    for (i, ty) in candidates().into_iter().enumerate() {
        // Requests whose effect would end the session or the app.
        if matches!(ty.as_str(), "hub/token/rotate") {
            known.insert(ty, J::Null);
            continue;
        }
        let id = 1000 + i as u64;
        let f = crate::tests::call(&app, sid, &rx, id, json!({"type": ty}));
        let msg = f["error"]["message"].as_str().unwrap_or("");
        if f["success"] == false
            && f["error"]["code"] == "invalid_format"
            && (msg.starts_with("unknown request") || msg.starts_with("unknown variant"))
        {
            continue;
        }
        known.insert(ty, J::Null);
    }
    let mut requests = serde_json::Map::new();
    for ty in known.keys() {
        let mut e = serde_json::Map::new();
        if let Some((req, complete)) = engine_required(ty) {
            e.insert("engine".into(), true.into());
            e.insert("required".into(), json!(req));
            if !complete {
                e.insert("required_complete".into(), false.into());
            }
        }
        requests.insert(ty.clone(), J::Object(e));
    }
    let inv = json!({
        "comment": "Generated by crates/hub-app/src/tests_api_schema.rs (UPDATE_GOLDENS=1); tools/api_schema.py checks the schema against it",
        "api_version": hub_devices::api::API_VERSION,
        "topics": hub_devices::api::TOPICS,
        "requests": requests,
        "enums": enums(),
    });
    let mut text = serde_json::to_string_pretty(&inv).unwrap();
    text.push('\n');
    check("api/schema/inventory.json", &text);
}
