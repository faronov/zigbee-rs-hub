//! The catalog store as the classic-ESP32 ZNP gateways start it, on the
//! simulated Z-Stack: the AVATTO GW90-TI's `zrh-gw90` (hub-app `znp`,
//! `ota`, `ota-store`, `catalog-full`, `cold-data`, `health-extras`; no
//! PSRAM, so on demand by default) maps the gateways' 1 920 KiB window of
//! its 8 MiB `hubdata` and hands it to the app through [`CatalogSetup`].
//! And a hub without its store: `catalog/status` says why (`unavailable`),
//! as `hub/system` does, and the other `catalog/` requests and
//! `definitions/fetch` are refused with the reason.

use std::io;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hub_core::layout::{Area, GATEWAY_HUBDATA, HubdataMap, safeboot16};
use hub_store::Store;
use serde_json::{Value as J, json};

use crate::catalog::data::{DataFlash, Held, MemData, SharedFlash};
use crate::{App, AppConfig, Backend, CatalogSetup};

const T: Duration = Duration::from_secs(10);

fn cfg() -> AppConfig {
    AppConfig { api_token: "secret".into(), builtin_catalog: false, ..AppConfig::default() }
}

/// The app on a simulated Z-Stack with a network (the simulator kept
/// while the app runs).
fn start(setup: Option<CatalogSetup>, cfg: AppConfig) -> (App, hub_znp::sim::Sim) {
    let (sim, transport, clock) =
        hub_znp::sim::Sim::new(hub_znp::sim::SimConfig { formed: true, ..Default::default() });
    sim.set_pace(Some(1));
    let backend = Backend::znp(transport, clock, hub_znp::coord::ZnpOptions::default(), Store::volatile());
    let app = App::start_backend(backend, cfg, setup);
    assert!(app.wait(T, |s| s.endpoint_registered), "the ZNP session");
    (app, sim)
}

fn session(app: &App) -> (u64, Receiver<String>) {
    let (tx, rx) = mpsc::channel();
    let sid = app.connect(Box::new(tx)).unwrap();
    let hello: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
    assert_eq!(hello["type"], "auth_required");
    app.text(sid, json!({"type": "auth", "token": "secret"}).to_string());
    let ok: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
    assert_eq!(ok["type"], "auth_ok", "{ok}");
    (sid, rx)
}

fn call(app: &App, sid: u64, rx: &Receiver<String>, id: u64, mut body: J) -> J {
    body["id"] = id.into();
    app.text(sid, body.to_string());
    loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "result" && f["id"] == id {
            return f;
        }
    }
}

fn shared(f: impl DataFlash + 'static) -> SharedFlash {
    Arc::new(Mutex::new(Box::new(f) as Box<dyn DataFlash>))
}

fn areas(m: &HubdataMap) -> [Area; 7] {
    [m.catalog_state, m.manifest, m.bank_a, m.bank_b, m.local, m.scratch, m.web]
}

#[test]
fn gw90_window_holds_the_catalog_and_the_app_opens_it() {
    // The window is the 8 MiB map's catalog areas, unchanged.
    let whole = HubdataMap::for_size(safeboot16::HUBDATA_SIZE).unwrap();
    let window = HubdataMap::for_size(GATEWAY_HUBDATA).unwrap();
    assert_eq!(areas(&whole), areas(&window));
    assert!(areas(&whole).iter().all(|a| a.offset + a.size <= GATEWAY_HUBDATA), "{whole:?}");
    assert!(whole.bank_a.size > 0 && whole.web.size > 0);

    let flash = shared(MemData::new(GATEWAY_HUBDATA));
    // No PSRAM: on demand by default (firmware/gateway `catalog_setup`).
    let setup = CatalogSetup { full_default: false, ..CatalogSetup::new(flash) };
    let (app, _sim) = start(Some(setup), cfg());
    assert_eq!(app.status().catalog_unavailable, None);
    let (sid, rx) = session(&app);
    let st = call(&app, sid, &rx, 1, json!({"type": "catalog/status"}));
    let s = &st["result"];
    assert_eq!(s.get("unavailable"), None, "{st}");
    assert!(s["config"]["base_url"].as_str().is_some_and(|u| !u.is_empty()), "{st}");
    assert_eq!(s["web_tools"]["installed"], false, "{st}");
    assert_eq!(s["mode"]["mode"], "on_demand", "{st}");
    let full = s["mode"]["available"].as_array().unwrap().iter().any(|m| m == "full");
    assert_eq!(full, cfg!(feature = "catalog-full"), "{st}");
    let cfg = call(&app, sid, &rx, 2, json!({"type": "catalog/config", "auto_update": false}));
    assert_eq!(cfg["success"], true, "{cfg}");
    let sys = call(&app, sid, &rx, 3, json!({"type": "hub/system"}));
    assert_eq!(sys["result"]["app"].get("catalog_unavailable"), None, "{sys}");
}

#[test]
fn without_its_store_the_hub_says_why() {
    let why = "hubdata not used: the partition table is not this board's (Foreign)";
    let (app, _sim) = start(None, AppConfig { catalog_unavailable: Some(why.into()), ..cfg() });
    assert_eq!(app.status().catalog_unavailable.as_deref(), Some(why));
    let (sid, rx) = session(&app);
    let st = call(&app, sid, &rx, 1, json!({"type": "catalog/status"}));
    assert_eq!(st["result"]["unavailable"], why, "{st}");
    assert_eq!(st["result"]["definitions"], 0, "{st}");
    assert!(st["result"]["features"].is_array(), "{st}");
    assert_eq!(st["result"].get("config"), None, "{st}");
    for (id, ty) in [(2, "catalog/config"), (3, "catalog/update"), (4, "catalog/mode/set"), (6, "definitions/fetch")] {
        let r = call(&app, sid, &rx, id, json!({"type": ty, "mode": "full", "device": "zb:0000000000000001"}));
        assert_eq!(r["error"]["code"], "unsupported", "{r}");
        assert!(r["error"]["message"].as_str().unwrap().contains(why), "{r}");
    }
    let sys = call(&app, sid, &rx, 5, json!({"type": "hub/system"}));
    assert_eq!(sys["result"]["app"]["catalog_unavailable"], why, "{sys}");

    // A host without a catalog store at all (no setup, no reason).
    let (app, _sim) = start(None, cfg());
    let (sid, rx) = session(&app);
    let st = call(&app, sid, &rx, 1, json!({"type": "catalog/status"}));
    assert_eq!(st["result"]["unavailable"], "this hub has no catalog store", "{st}");
    let sys = call(&app, sid, &rx, 2, json!({"type": "hub/system"}));
    assert_eq!(sys["result"]["app"].get("catalog_unavailable"), None, "{sys}");
}

/// `hubdata` whose erases fail (a write-protected or failing flash).
struct NoErase(MemData);

impl DataFlash for NoErase {
    fn size(&self) -> u32 {
        self.0.size()
    }
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> io::Result<()> {
        self.0.read(offset, buf)
    }
    fn write(&mut self, offset: u32, data: &[u8]) -> io::Result<()> {
        self.0.write(offset, data)
    }
    fn erase(&mut self, _offset: u32, _len: u32) -> io::Result<()> {
        Err(io::Error::other("esp_partition: 259"))
    }
    fn view(&self, offset: u32, len: u32) -> Held {
        self.0.view(offset, len)
    }
}

#[test]
fn a_store_that_does_not_open_is_unavailable_with_its_error() {
    let setup = CatalogSetup { full_default: false, ..CatalogSetup::new(shared(NoErase(MemData::new(GATEWAY_HUBDATA)))) };
    let (app, _sim) = start(Some(setup), cfg());
    let why = app.status().catalog_unavailable.expect("the store did not open");
    assert_eq!(why, "store: esp_partition: 259");
    let (sid, rx) = session(&app);
    let st = call(&app, sid, &rx, 1, json!({"type": "catalog/status"}));
    assert_eq!(st["result"]["unavailable"], why.as_str(), "{st}");

    // A window without the catalog's areas.
    let setup = CatalogSetup::new(shared(MemData::new(64 * 1024)));
    let (app, _sim) = start(Some(setup), cfg());
    assert_eq!(app.status().catalog_unavailable.as_deref(), Some("hubdata of 65536 B has no catalog areas"));
}
