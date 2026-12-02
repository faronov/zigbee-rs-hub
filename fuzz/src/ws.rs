//! The WebSocket JSON API of a running hub (`hub-app` `App`) on the
//! simulated ZRHP NCP with simulated devices behind it (`hub-host`
//! `simdev`: two plugs and a temperature sensor, and its `sim/*` requests),
//! the definitions catalog and the OTA image store: one app per process; every input gets a new session, unauthenticated or
//! authenticated, sends its frames, and is closed. A trusted session's
//! request after them shows that the app thread took them (it handles
//! inputs in order) and has not stopped or hung.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use arbitrary::Arbitrary;
use hub_app::catalog::data::{DataFlash, MemData, SharedFlash};
use hub_app::{App, AppConfig, CatalogSetup, OtaFlash};
use hub_ncp::lifecycle::{Hub as Ncp, HubConfig, Rng};
use hub_ncp::sim::SimNcp;
use hub_ncp::store::{MemFlash, Store};
use hub_ncp::transport::{Line, pipe};
use serde_json::{Map, Value as J, json};

pub const TOKEN: &str = "secret";

/// Request types of the API (`docs/` and the dispatchers).
pub const TYPES: &[&str] = &[
    "auth",
    "subscribe",
    "unsubscribe",
    "automations/create",
    "automations/delete",
    "automations/disable",
    "automations/get",
    "automations/list",
    "automations/run",
    "automations/traces",
    "automations/update",
    "automations/validate",
    "bindings/create",
    "bindings/delete",
    "bindings/list",
    "bindings/read",
    "catalog/abort",
    "catalog/commit",
    "catalog/config",
    "catalog/status",
    "catalog/upload_chunk",
    "definitions/delete",
    "definitions/fetch",
    "definitions/get",
    "definitions/list",
    "definitions/preview",
    "definitions/scaffold",
    "definitions/upload",
    "definitions/validate",
    "devices/diagnostics",
    "devices/get",
    "devices/list",
    "devices/pin_definition",
    "devices/reconfigure",
    "devices/reinterview",
    "devices/remove",
    "devices/update",
    "entities/command",
    "entities/delete",
    "entities/list",
    "entities/refresh",
    "entities/reporting",
    "entities/states",
    "entities/update",
    "gp/bindings/create",
    "gp/bindings/delete",
    "gp/bindings/list",
    "gp/bindings/update",
    "gp/bindings/verify",
    "gp/commissioning/close",
    "gp/commissioning/open",
    "gp/commissioning/status",
    "gp/config/get",
    "gp/config",
    "gp/devices/list",
    "gp/devices/remove",
    "gp/targets/probe",
    "groups/add_member",
    "groups/command",
    "groups/create",
    "groups/delete",
    "groups/endpoints",
    "groups/identify",
    "groups/list",
    "groups/membership",
    "groups/remove_member",
    "groups/update",
    "groups/view",
    "hub/crash",
    "hub/crash/ack",
    "hub/crash/clear",
    "hub/crash/coredump",
    "hub/developer/set",
    "hub/info",
    "hub/logs",
    "hub/mode/set",
    "hub/radio",
    "hub/radio/set",
    "hub/reboot",
    "hub/system",
    "hub/time",
    "hub/time/set",
    "hub/wifi/set",
    "network/active_scan",
    "network/backup",
    "network/backup/last",
    "network/backup/replaced",
    "network/change_channel",
    "network/diagnostics",
    "network/energy_scan",
    "network/events",
    "network/form",
    "network/import",
    "network/import/preview",
    "network/info",
    "network/install_code/add",
    "network/install_code/list",
    "network/install_code/remove",
    "network/job/cancel",
    "network/job/result",
    "network/jobs",
    "network/ncp_log",
    "network/permit_join",
    "network/registry/adopt",
    "network/registry/clear",
    "network/reset",
    "network/restore",
    "network/set_tx_power",
    "network/topology",
    "ota/abort",
    "ota/block_data",
    "ota/devices/check",
    "ota/devices/list",
    "ota/devices/policy",
    "ota/images/delete",
    "ota/images/list",
    "ota/settings/set",
    "ota/start",
    "ota/status",
    "ota/store/format",
    "ota/stream/close",
    "ota/stream/offer",
    "ota/upload/abort",
    "ota/upload/begin",
    "ota/upload/chunk",
    "ota/upload/commit",
    "reporting/defaults/get",
    "reporting/defaults/set",
    "scenes/recall",
    "scenes/remove",
    "scenes/store",
    "scenes/update",
    "scenes/view",
    "tuya/send",
    "zcl/command",
    "zcl/configure_reporting",
    "zcl/discover",
    "zcl/read_reporting",
    "zcl/read",
    "zcl/write",
    "sim/join",
    "sim/announce",
    "sim/leave",
];

/// Field names of the requests.
pub const KEYS: &[&str] = &[
    "id",
    "type",
    "token",
    "device",
    "uid",
    "ep",
    "endpoint",
    "cluster",
    "attr",
    "attrs",
    "attributes",
    "command",
    "args",
    "params",
    "name",
    "value",
    "data",
    "offset",
    "size",
    "sha256",
    "topics",
    "topic",
    "group",
    "members",
    "ieee",
    "nwk",
    "channel",
    "channels",
    "duration",
    "duration_s",
    "target",
    "force",
    "options",
    "enabled",
    "rule",
    "automation",
    "trigger",
    "conditions",
    "actions",
    "document",
    "devices",
    "groups",
    "network",
    "network_devices",
    "more",
    "apply",
    "reconfigure",
    "backup",
    "keys",
    "skip_backup",
    "allow_ieee_change",
    "confirm",
    "mode",
    "policy",
    "image",
    "file_version",
    "format",
    "text",
    "definition",
    "dp",
    "dps",
    "mfr",
    "manufacturer",
    "min",
    "max",
    "change",
    "job",
    "limit",
    "since",
    "tz",
    "time",
    "ssid",
    "password",
    "radio",
    "scene",
    "transition",
    "state",
    "brightness",
    "settings",
    "chunk",
    "commit",
    "code",
    "key",
    "ttl_s",
    "install_code_only",
];

/// Values worth guessing: this hub's IDs and names.
pub const WORDS: &[&str] = &[
    "zb:5a52530000000001",
    "zb:5a52530000000001:1:switch",
    "zb:5a52530000000002",
    "zb:5a52530000000003",
    "zb:5a52530000000003:1:temperature",
    "5a52530000000001",
    "zb:00158d0001a2b3c4",
    "020100000000515a",
    "hub",
    "zigpy/open-coordinator-backup",
    "zigbee-rs-hub/import",
    "on",
    "off",
    "toggle",
    "turn_on",
    "auto",
    "manual",
    "always",
    "never",
    "devices",
    "entities",
    "network",
    "",
    "0x1234",
    "yaml",
    "json5",
    "*",
];

#[derive(Arbitrary, Debug, Clone)]
pub enum Val {
    Null,
    Bool(bool),
    Int(i64),
    Small(u8),
    Float(f64),
    Str(String),
    Word(u8),
    Type(u8),
    Arr(Vec<Val>),
    Obj(Vec<(u8, Val)>),
}

impl Val {
    pub fn json(&self, depth: u32) -> J {
        match self {
            Val::Null => J::Null,
            Val::Bool(b) => J::Bool(*b),
            Val::Int(i) => J::from(*i),
            Val::Small(i) => J::from(*i),
            Val::Float(f) => serde_json::Number::from_f64(*f).map_or(J::Null, J::Number),
            Val::Str(s) => J::String(s.clone()),
            Val::Word(i) => J::from(WORDS[usize::from(*i) % WORDS.len()]),
            Val::Type(i) => J::from(TYPES[usize::from(*i) % TYPES.len()]),
            Val::Arr(v) if depth < 8 => {
                J::Array(v.iter().take(16).map(|x| x.json(depth + 1)).collect())
            }
            Val::Obj(v) if depth < 8 => J::Object(obj(v, depth + 1)),
            Val::Arr(_) | Val::Obj(_) => J::Null,
        }
    }
}

fn obj(fields: &[(u8, Val)], depth: u32) -> Map<String, J> {
    fields
        .iter()
        .take(16)
        .map(|(k, v)| {
            (
                KEYS[usize::from(*k) % KEYS.len()].to_string(),
                v.json(depth),
            )
        })
        .collect()
}

#[derive(Arbitrary, Debug, Clone)]
pub enum Frame {
    /// Any text.
    Raw(String),
    /// A request of a known type with fields the input picks.
    Request {
        ty: u8,
        id: Option<u32>,
        fields: Vec<(u8, Val)>,
    },
}

impl Frame {
    pub fn text(&self) -> String {
        match self {
            Frame::Raw(s) => s.clone(),
            Frame::Request { ty, id, fields } => {
                let mut m = obj(fields, 1);
                m.insert(
                    "type".into(),
                    J::from(TYPES[usize::from(*ty) % TYPES.len()]),
                );
                if let Some(id) = id {
                    m.insert("id".into(), J::from(*id));
                }
                J::Object(m).to_string()
            }
        }
    }
}

fn rng() -> Rng {
    let n = Arc::new(AtomicU32::new(7));
    Arc::new(move |buf: &mut [u8]| {
        for b in buf {
            *b = (n.fetch_add(0x9E37_79B9, Ordering::Relaxed) >> 11) as u8;
        }
    })
}

struct Hub {
    app: App,
    trusted: Mutex<(u64, Receiver<String>)>,
    next_id: AtomicU64,
    _ncp: Ncp,
    _sim: SimNcp,
}

fn start() -> Hub {
    let (host, ncp_end) = pipe::pair();
    let sim = SimNcp::start(ncp_end);
    let (rx, tx) = host.split();
    let mut cfg = HubConfig::default();
    cfg.driver.lines = vec![Line::BR_DEFAULT];
    let ncp = Ncp::start(cfg, rx, tx, None, Store::volatile(), rng());
    assert!(
        ncp.wait_ready(Duration::from_secs(30)),
        "simulated NCP ready"
    );
    ncp.form(hub_ncp::FormRequest::default())
        .expect("network formed");
    hub_host::simdev::start(&ncp, &sim).expect("simulated devices");
    let ota = MemFlash::new(64, 4096);
    let catalog: SharedFlash = Arc::new(Mutex::new(
        Box::new(MemData::new(1 << 20)) as Box<dyn DataFlash>
    ));
    let cfg = AppConfig {
        api_token: TOKEN.into(),
        ota_flash: OtaFlash::new(Box::new(ota)),
        ..AppConfig::default()
    };
    let app = App::start_with(
        ncp.clone(),
        cfg,
        Some(CatalogSetup {
            flash: catalog,
            extra_keys: vec![],
        }),
    );
    assert!(
        app.wait(Duration::from_secs(30), |s| s.endpoint_registered),
        "hub endpoint registered"
    );
    assert!(
        app.wait(Duration::from_secs(60), |s| s.devices >= 3),
        "simulated devices imported"
    );
    if let Some(h) = hub_host::simdev::SimHook::new() {
        app.add_hook(Box::new(h));
    }
    let (tx, rx) = mpsc::channel();
    let sid = app.connect_trusted(Box::new(tx)).expect("trusted session");
    Hub {
        app,
        trusted: Mutex::new((sid, rx)),
        next_id: AtomicU64::new(1 << 40),
        _ncp: ncp,
        _sim: sim,
    }
}

fn hub() -> &'static Hub {
    static HUB: OnceLock<Hub> = OnceLock::new();
    HUB.get_or_init(start)
}

/// Waits until the app thread answered a request of the trusted session.
fn barrier(h: &Hub) {
    let (sid, rx) = &*h.trusted.lock().unwrap();
    let id = h.next_id.fetch_add(1, Ordering::Relaxed);
    h.app
        .text(*sid, json!({"id": id, "type": "hub/info"}).to_string());
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let f = rx
            .recv_timeout(left)
            .expect("the app thread answers within 30 s");
        if let Ok(v) = serde_json::from_str::<J>(&f)
            && v["type"] == "result"
            && v["id"] == id
        {
            assert_eq!(v["success"], true, "hub/info fails after the input: {v}");
            return;
        }
    }
}

/// One session: `auth` first when `authed`, then `frames`.
pub fn session(authed: bool, frames: &[String]) {
    let h = hub();
    let (tx, rx) = mpsc::channel::<String>();
    let sid = h.app.connect(Box::new(tx)).expect("session");
    if authed {
        h.app
            .text(sid, json!({"type": "auth", "token": TOKEN}).to_string());
    }
    for f in frames.iter().take(16) {
        h.app.text(sid, f.clone());
    }
    barrier(h);
    h.app.disconnect(sid);
    drop(rx);
}
