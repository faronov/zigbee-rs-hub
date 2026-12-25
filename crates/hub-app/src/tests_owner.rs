//! The ownership tag of the hub's records end to end (design §7 row I):
//! the first start of a tagging build on PR A's untagged journal, a start
//! on records that are not this hub's, the operator's adopt and clear, and
//! records that turn foreign between their loads at the start.
// Most of them start on a journal of a release before 0.5.0 (JSON records).
#![cfg_attr(not(feature = "json-migration"), allow(dead_code, unused_imports))]

use std::cell::Cell;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::Receiver;

use hub_coord::{BackendKind, CoordStatus, OwnerTag, RegistryState};
use hub_ncp::coord::owner;
use hub_store::kv::{Guarded, Kv, scope};
use hub_store::{Flash, Gate, Journal, JournalStats, KvStore, OWNER_KEY, Scope, Store};
use hub_vecmap::VecMap;
use serde_json::{Value as J, json};

use crate::backend::Report;
use crate::{App, AppConfig, Backend, Records};
use crate::baseline;
use crate::tests::{T, call, cfg, form, ok, plug, rig, rig_with, session};
use crate::tests_baseline::SharedMem;

const KV_PUT: u8 = 0x20;
const KV_DEL: u8 = 0x21;

/// PR A's journal at the end of its scenario, as builds before the tag
/// wrote it: a network, two devices, their last values, the last backup.
fn untagged() -> SharedMem {
    let text = std::fs::read_to_string(baseline::path("untagged_store_end.hex")).unwrap();
    let mem = SharedMem::new(32, 4096);
    mem.flash.lock().unwrap().write(0, &baseline::unhexdump(&text)).unwrap();
    mem
}

/// [`untagged`] with a time zone, tagged as an EZSP image's records (that
/// image ran on this `hubdata`).
fn foreign() -> SharedMem {
    let mem = untagged();
    let mut store = Store::open(Box::new(mem.clone())).unwrap();
    store.kv_put("cfg/tz", b"UTC0").unwrap();
    let tag = OwnerTag::new(BackendKind::Ezsp, owner::identity(store.state()));
    store.kv_put(OWNER_KEY, tag.encode().as_bytes()).unwrap();
    mem.take_log();
    mem
}

/// The key/value records of the journal in `mem`, values read back.
fn kv(mem: &SharedMem) -> VecMap<String, Vec<u8>> {
    let j = Journal::open(mem.flash.lock().unwrap().clone()).unwrap();
    j.state().kv.keys().map(|k| (k.to_string(), j.kv_read(&k.as_str()).unwrap().unwrap())).collect()
}

fn key_records(log: &[(u8, Vec<u8>)]) -> Vec<String> {
    log.iter()
        .filter(|(t, _)| *t == KV_PUT || *t == KV_DEL)
        .map(|(t, p)| format!("{t:02x} {}", String::from_utf8_lossy(&p[1..1 + usize::from(p[0])])))
        .collect()
}

fn network_keys(kv: &VecMap<String, Vec<u8>>) -> Vec<&str> {
    kv.keys().map(String::as_str).filter(|k| scope(k) == Scope::Network).collect()
}

fn devices(app: &App, sid: u64, rx: &Receiver<String>) -> Vec<String> {
    let list = call(app, sid, rx, 50, json!({"type": "devices/list"}));
    ok(&list).as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap().to_string()).collect()
}

fn registry(app: &App, sid: u64, rx: &Receiver<String>) -> J {
    ok(&call(app, sid, rx, 51, json!({"type": "network/info"})))["registry"].clone()
}

#[test]
fn untagged_journal_gains_only_the_tag() {
    let mem = untagged();
    let old = mem.bytes();
    let mut store = Store::open(Box::new(mem.clone())).unwrap();
    let before = store.state().clone();
    assert!(before.network.is_some() && !before.kv.contains_key(OWNER_KEY));
    assert_eq!(owner::open(&mut store, true), RegistryState::Owned);

    // One record, the tag of the stored network.
    assert_eq!(key_records(&mem.take_log()), [format!("20 {OWNER_KEY}")]);
    let tag = OwnerTag::decode(&store.kv_get(OWNER_KEY).unwrap()).unwrap();
    assert_eq!(tag, OwnerTag::new(BackendKind::Zrhp, owner::identity(&before)));
    assert!(tag.identity.unwrap().key_id.is_some());

    // Programmed into erased flash: every other byte is as it was.
    let new = mem.bytes();
    let changed: Vec<usize> = (0..old.len()).filter(|i| old[*i] != new[*i]).collect();
    let (first, last) = (changed[0], *changed.last().unwrap());
    assert!(old[first..=last].iter().all(|b| *b == 0xFF), "{first}..={last}");
    let mut after = Journal::open(mem.flash.lock().unwrap().clone()).unwrap().state().clone();
    let mut want = before;
    assert_eq!(after.kv.remove(OWNER_KEY).map(|e| e.holds(tag.encode().as_bytes())), Some(true));
    want.kv_pending = None;
    assert_eq!(after, want);

    // Started again: nothing more.
    drop(store);
    let mut store = Store::open(Box::new(mem.clone())).unwrap();
    assert_eq!(owner::open(&mut store, true), RegistryState::Owned);
    assert_eq!(mem.bytes(), new);
}

#[test]
fn a_foreign_start_writes_and_deletes_nothing() {
    let mem = foreign();
    let before = kv(&mem);
    assert_eq!(network_keys(&before).len(), 5, "{before:?}");
    let r = rig(Store::open(Box::new(mem.clone())).unwrap());
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    let reg = registry(&app, sid, &rx);
    assert_eq!((reg["state"].as_str(), reg["backend"].as_str()), (Some("foreign"), Some("ezsp")), "{reg}");
    assert_eq!(reg["why"], "another coordinator backend");
    assert_eq!(devices(&app, sid, &rx), Vec::<String>::new(), "not loaded");
    assert_eq!(app.status().restored, 0);
    // The hub's own records are read and written as usual.
    let tz = call(&app, sid, &rx, 2, json!({"type": "hub/time"}));
    assert_eq!(ok(&tz)["tz"], "UTC0", "{tz}");
    // The registry is written at the stop (a full sweep).
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
    assert_eq!(key_records(&mem.take_log()), Vec::<String>::new(), "no key/value record written or deleted");
    assert_eq!(kv(&mem), before);
}

#[test]
// The journal of a release before 0.5.0: its device records in JSON.
#[cfg(feature = "json-migration")]
fn adopt_and_clear_need_confirm_and_do_what_they_say() {
    let mem = foreign();
    let r = rig(Store::open(Box::new(mem.clone())).unwrap());
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    for (i, body) in [
        json!({"type": "network/registry/adopt"}),
        json!({"type": "network/registry/adopt", "confirm": false}),
        json!({"type": "network/registry/clear", "confirm": "yes"}),
        json!({"type": "network/registry/clear"}),
    ]
    .into_iter()
    .enumerate()
    {
        let f = call(&app, sid, &rx, 10 + i as u64, body);
        assert_eq!((&f["success"], &f["error"]["code"]), (&J::Bool(false), &J::from("invalid_value")), "{f}");
    }
    assert_eq!(registry(&app, sid, &rx)["state"], "foreign");
    assert_eq!(key_records(&mem.take_log()), Vec::<String>::new());

    // Adopt: the records become this hub's (its stored network) and load.
    let a = call(&app, sid, &rx, 20, json!({"type": "network/registry/adopt", "confirm": true}));
    assert_eq!(ok(&a)["restored"], 2, "{a}");
    assert_eq!(ok(&a)["registry"], json!({"state": "owned"}));
    assert_eq!(devices(&app, sid, &rx), ["gp:00f40002", "zb:5a52530000000001"]);
    let tag = OwnerTag::decode(&kv(&mem)[OWNER_KEY]).unwrap();
    assert_eq!(tag, OwnerTag::new(BackendKind::Zrhp, owner::identity(&r.ncp.store_state())));
    assert_eq!(key_records(&mem.take_log()), [format!("20 {OWNER_KEY}")]);

    // Clear: the network's records go, in the store and the engine; the
    // hub's own stay.
    let c = call(&app, sid, &rx, 21, json!({"type": "network/registry/clear", "confirm": true}));
    assert_eq!((&ok(&c)["deleted"], &ok(&c)["forgotten"]), (&J::from(5), &J::from(2)), "{c}");
    assert_eq!(ok(&c)["registry"]["state"], "owned");
    assert_eq!(devices(&app, sid, &rx), Vec::<String>::new());
    // Written as before a reboot (the test has no platform to reboot).
    call(&app, sid, &rx, 22, json!({"type": "hub/reboot"}));
    let after = kv(&mem);
    assert_eq!(network_keys(&after), Vec::<&str>::new(), "{after:?}");
    assert_eq!(after["cfg/tz"], b"UTC0");
    assert_eq!(OwnerTag::decode(&after[OWNER_KEY]).unwrap(), tag);
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

#[test]
// The journal of a release before 0.5.0: its device records in JSON.
#[cfg(feature = "json-migration")]
fn a_network_formed_over_foreign_records_takes_them() {
    let mem = foreign();
    let r = rig(Store::open(Box::new(mem.clone())).unwrap());
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    assert_eq!(devices(&app, sid, &rx), Vec::<String>::new());
    // `network/reset` is explicit: the records become the new network's
    // (devices must join again) and are loaded.
    form(&app, sid, &rx, 20);
    assert_eq!(registry(&app, sid, &rx)["state"], "owned");
    assert!(app.wait(T, |s| s.restored == 2), "{:?}", app.status());
    assert_eq!(devices(&app, sid, &rx), ["gp:00f40002", "zb:5a52530000000001"]);
    let tag = OwnerTag::decode(&kv(&mem)[OWNER_KEY]).unwrap();
    assert_eq!(tag.identity.unwrap().channel, 20);
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
    assert_eq!(network_keys(&kv(&mem)).len(), 5, "kept");
}

#[test]
fn a_backup_while_foreign_is_returned_but_not_kept() {
    let mem = foreign();
    let store = Store::open(Box::new(mem.clone())).unwrap();
    let n = store.state().network.unwrap();
    let before = kv(&mem);
    // The NCP runs the stored network: the backend owns it, the records
    // stay another backend's.
    let r = rig_with(store, |sim| {
        sim.with(|s| (s.network_state, s.pan_id, s.ext_pan_id, s.channel, s.key) = (2, n.pan_id, n.ext_pan_id, n.channel, n.network_key))
    });
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    let info = ok(&call(&app, sid, &rx, 1, json!({"type": "network/info"}))).clone();
    assert_eq!((&info["ownership"], &info["registry"]["state"]), (&J::from("owned"), &J::from("foreign")), "{info}");
    let b = call(&app, sid, &rx, 2, json!({"type": "network/backup"}));
    assert_eq!(ok(&b)["metadata"]["format"], "zigpy/open-coordinator-backup", "{b}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
    assert_eq!(kv(&mem), before, "the other network's last backup stays");
}

/// Frames until the result of request `id`, which is sent after `body`.
fn frames_until(app: &App, sid: u64, rx: &Receiver<String>, id: u64, body: J) -> Vec<J> {
    let mut body = body;
    body["id"] = id.into();
    app.text(sid, body.to_string());
    let mut out = Vec::new();
    loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        let done = f["type"] == "result" && f["id"] == id;
        out.push(f);
        if done {
            return out;
        }
    }
}

#[test]
// The journal of a release before 0.5.0: its device records in JSON.
#[cfg(feature = "json-migration")]
fn adopt_keeps_the_devices_imported_meanwhile_and_their_last_values() {
    let mem = foreign();
    let store = Store::open(Box::new(mem.clone())).unwrap();
    let n = store.state().network.unwrap();
    let plug = "zb:5a52530000000001";
    let st = format!("st/{plug}");
    let stored_st = kv(&mem)[&st].clone();
    // The NCP runs the stored network and knows the plug: the app imports
    // it while the records are foreign.
    let r = rig_with(store, |sim| {
        sim.with(|s| {
            (s.network_state, s.pan_id, s.ext_pan_id, s.channel, s.key) = (2, n.pan_id, n.ext_pan_id, n.channel, n.network_key);
            s.table_devices = vec![(0x5a52530000000001u64.to_le_bytes(), 0x5A01, None)];
        })
    });
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.imported == 1), "{:?}", app.status());
    let (sid, rx) = session(&app);
    assert_eq!(devices(&app, sid, &rx), [plug]);
    ok(&call(&app, sid, &rx, 1, json!({"type": "subscribe", "topics": ["devices"]})));

    let frames = frames_until(&app, sid, &rx, 3, json!({"type": "network/registry/adopt", "confirm": true}));
    let frames = [frames, frames_until(&app, sid, &rx, 4, json!({"type": "devices/list"}))].concat();
    let topics: Vec<&str> = frames.iter().filter_map(|f| f["event"]["topic"].as_str()).collect();
    assert!(!topics.contains(&"device_removed"), "{topics:?}");
    assert_eq!(topics.iter().filter(|t| **t == "device_added").count(), 1, "only the GP switch is new: {topics:?}");
    assert_eq!(devices(&app, sid, &rx), ["gp:00f40002", plug]);
    // Written as before a reboot: the plug's last values stay.
    call(&app, sid, &rx, 5, json!({"type": "hub/reboot"}));
    let after = kv(&mem);
    assert!(after.contains_key(&st), "{after:?}");
    let values = |b: &[u8]| crate::laststate::decode(b).unwrap()["e"].clone();
    assert_eq!(values(&after[&st]), values(&stored_st));
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

#[test]
fn rules_cannot_change_while_the_records_are_foreign() {
    let mem = foreign();
    let r = rig(Store::open(Box::new(mem.clone())).unwrap());
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    let rule = json!({"id": "night", "triggers": [{"type": "time", "cron": "0 22 * * *"}],
        "actions": [{"type": "request", "request": {"type": "network/permit_join", "duration_s": 0}}]});
    let create = json!({"type": "automations/create", "rule": rule});
    let f = call(&app, sid, &rx, 1, create.clone());
    assert_eq!(f["error"]["code"], "registry_read_only", "{f}");
    assert!(f["error"]["message"].as_str().unwrap().contains("foreign"), "{f}");
    let f = call(&app, sid, &rx, 2, json!({"type": "automations/enable", "automation": "night"}));
    assert_eq!(f["error"]["code"], "registry_read_only", "{f}");
    // Reading and validating still work.
    ok(&call(&app, sid, &rx, 3, json!({"type": "automations/list"})));
    assert_eq!(ok(&call(&app, sid, &rx, 4, json!({"type": "automations/validate", "rule": rule})))["ok"], true);
    assert_eq!(key_records(&mem.take_log()), Vec::<String>::new());
    // Once adopted, rules are stored.
    ok(&call(&app, sid, &rx, 5, json!({"type": "network/registry/adopt", "confirm": true})));
    ok(&call(&app, sid, &rx, 6, create));
    call(&app, sid, &rx, 7, json!({"type": "hub/reboot"}));
    assert!(kv(&mem).contains_key("auto/night"));
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// The OTA server's device states (`ota/d/`) are network records: not
/// written while foreign (requests that would are refused), loaded on
/// adopt, dropped by clear.
#[cfg(feature = "ota")]
#[test]
// The journal of a release before 0.5.0: its device records in JSON.
#[cfg(feature = "json-migration")]
fn ota_device_states_follow_the_registry() {
    let mem = foreign();
    let mut store = Store::open(Box::new(mem.clone())).unwrap();
    let n = store.state().network.unwrap();
    let plug = "zb:5a52530000000001";
    let key = format!("ota/d/{plug}");
    let st = hub_ota::server::DevState { policy: Some(hub_ota::Policy::Off), ..Default::default() };
    store.kv_put(&key, &st.to_bytes()).unwrap();
    mem.take_log();
    let r = rig_with(store, |sim| {
        sim.with(|s| {
            (s.network_state, s.pan_id, s.ext_pan_id, s.channel, s.key) = (2, n.pan_id, n.ext_pan_id, n.channel, n.network_key);
            s.table_devices = vec![(0x5a52530000000001u64.to_le_bytes(), 0x5A01, None)];
        })
    });
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.imported == 1), "{:?}", app.status());
    let (sid, rx) = session(&app);
    let ota_list = |id| ok(&call(&app, sid, &rx, id, json!({"type": "ota/devices/list"}))).clone();
    assert_eq!(ota_list(1), json!([]), "not loaded while foreign");
    for (i, ty) in ["ota/devices/policy", "ota/start"].into_iter().enumerate() {
        let f = call(&app, sid, &rx, 2 + i as u64, json!({"type": ty, "device": plug, "policy": "auto"}));
        assert_eq!(f["error"]["code"], "registry_read_only", "{f}");
    }
    call(&app, sid, &rx, 4, json!({"type": "hub/reboot"}));
    assert_eq!(key_records(&mem.take_log()), Vec::<String>::new());

    // Adopted: the stored state loads.
    ok(&call(&app, sid, &rx, 5, json!({"type": "network/registry/adopt", "confirm": true})));
    let l = ota_list(6);
    assert_eq!((l[0]["device"].as_str(), l[0]["policy"].as_str()), (Some(plug), Some("off")), "{l}");

    // Cleared: gone from the store and the server; a new policy is written.
    ok(&call(&app, sid, &rx, 7, json!({"type": "network/registry/clear", "confirm": true})));
    assert!(app.wait(T, |s| s.imported == 2), "{:?}", app.status());
    assert_eq!(ota_list(8), json!([]));
    assert!(!kv(&mem).contains_key(&key));
    ok(&call(&app, sid, &rx, 9, json!({"type": "ota/devices/policy", "device": plug, "policy": "manual"})));
    call(&app, sid, &rx, 10, json!({"type": "hub/reboot"}));
    let stored = hub_ota::server::DevState::from_bytes(&kv(&mem)[&key], 0).unwrap();
    assert_eq!(stored.policy, Some(hub_ota::Policy::Manual));
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// While the records are foreign the devices' own policies are unknown (a
/// stored `off` among them): the hub-wide `auto` starts nothing; adopted,
/// the stored policy applies.
#[cfg(feature = "ota")]
#[test]
fn while_foreign_the_hub_wide_auto_starts_no_download() {
    use std::sync::{Arc, Mutex};

    use base64::Engine as _;
    use hub_ncp::sim::{SimAps, indication};
    use hub_ota::sim::{SimClient, frame};
    use zigbee_zrhp::msg::ids;

    let mem = foreign();
    let mut store = Store::open(Box::new(mem.clone())).unwrap();
    let n = store.state().network.unwrap();
    let (ieee, nwk) = (0x5a52_5300_0000_0001u64, 0x5A01u16);
    let plug = format!("zb:{ieee:016x}");
    let off = hub_ota::server::DevState { policy: Some(hub_ota::Policy::Off), ..Default::default() };
    store.kv_put(&format!("ota/d/{plug}"), &off.to_bytes()).unwrap();
    let r = rig_with(store, |sim| {
        sim.with(|s| {
            (s.network_state, s.pan_id, s.ext_pan_id, s.channel, s.key) = (2, n.pan_id, n.ext_pan_id, n.channel, n.network_key);
            s.table_devices = vec![(ieee.to_le_bytes(), nwk, None)];
        })
    });
    let client = Arc::new(Mutex::new(SimClient::new(0x6D6B, 1, 0x0001_0000)));
    let c = client.clone();
    r.sim.set_aps_hook(Box::new(move |a: &SimAps<'_>| {
        if a.dst != nwk || a.cluster != 0x0019 {
            return Vec::new();
        }
        let frames = c.lock().unwrap().on_zcl(a.asdu, 0);
        frames.into_iter().map(|f| indication(nwk, ieee, a.dst_ep, a.src_ep, 0x0104, 0x0019, &f)).collect()
    }));
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.imported == 1), "{:?}", app.status());
    let (sid, rx) = session(&app);
    ok(&call(&app, sid, &rx, 1, json!({"type": "ota/settings/set", "policy": "auto"})));
    let file = hub_ota::file::build(0x6D6B, 1, 0x0001_0100, "", &[7; 3000], None);
    let header = base64::engine::general_purpose::STANDARD.encode(&file[..256]);
    ok(&call(&app, sid, &rx, 2, json!({"type": "ota/stream/offer", "size": file.len(), "header": header, "name": "p.ota"})));

    // The plug asks: recorded, not offered.
    let q = frame(client.lock().unwrap().query());
    r.sim.inject_event(ids::EVT_APS_DATA_INDICATION, indication(nwk, ieee, 1, 1, 0x0104, 0x0019, &q));
    let t = std::time::Instant::now();
    let row = loop {
        let l = ok(&call(&app, sid, &rx, 3, json!({"type": "ota/devices/list"}))).clone();
        if l[0]["current_version"] == 0x0001_0000 {
            break l[0].clone();
        }
        assert!(t.elapsed() < T, "{l}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(row["available"].is_object(), "{row}");
    assert_eq!((&row["effective_policy"], &row["job"]), (&J::from("manual"), &J::Null), "{row}");
    assert_eq!(client.lock().unwrap().upgrades, 0);

    // Adopted: the stored policy.
    ok(&call(&app, sid, &rx, 4, json!({"type": "network/registry/adopt", "confirm": true})));
    let l = ok(&call(&app, sid, &rx, 5, json!({"type": "ota/devices/list"}))).clone();
    assert_eq!((&l[0]["policy"], &l[0]["effective_policy"]), (&J::from("off"), &J::from("off")), "{l}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// Records of the host core that turn foreign during the start, right
/// after the app read the `after` records `reads` times (0: never; the gate closes
/// between two kinds of network records), until adopted, cleared or
/// [`settle`]d; or, with `start_foreign`, that are foreign until then.
///
/// [`settle`]: Racy::settle
struct Racy {
    hub: hub_ncp::Hub,
    after: &'static str,
    reads: u8,
    start_foreign: bool,
    /// 0: before, 1: foreign, 2: as the host core says.
    phase: AtomicU8,
    hits: AtomicU8,
    /// Device and group records are refused (`storage full`).
    full: AtomicBool,
}

impl Racy {
    fn foreign(&self) -> bool {
        match self.phase.load(Ordering::SeqCst) {
            0 => self.start_foreign,
            1 => true,
            _ => false,
        }
    }

    /// The records are the host core's again, without the operator.
    fn settle(&self) {
        self.phase.store(2, Ordering::SeqCst);
    }
}

/// Notes a read of the `after` records.
struct Spy<'a> {
    kv: &'a mut dyn Kv,
    after: &'a str,
    hit: &'a Cell<bool>,
    full: bool,
}

impl Kv for Spy<'_> {
    fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.kv.get(key)
    }
    fn keys(&self, prefix: &str) -> Vec<String> {
        self.hit.set(self.hit.get() || prefix == self.after);
        self.kv.keys(prefix)
    }
    fn holds(&self, key: &str, value: &[u8]) -> bool {
        self.kv.holds(key, value)
    }
    fn put(&mut self, key: &str, value: &[u8]) -> io::Result<()> {
        if self.full && (key.starts_with("dev/") || key.starts_with("grp/")) {
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.kv.put(key, value)
    }
    fn put_freeing(&mut self, key: &str, value: &[u8], freed: usize) -> io::Result<()> {
        self.kv.put_freeing(key, value, freed)
    }
    fn delete(&mut self, key: &str) -> io::Result<()> {
        self.kv.delete(key)
    }
    fn gate(&self) -> Gate {
        self.kv.gate()
    }
}

impl KvStore for Racy {
    fn with_kv(&self, f: &mut dyn FnMut(&mut dyn Kv)) {
        let (foreign, hit) = (self.foreign(), Cell::new(false));
        self.hub.with_kv(&mut |kv| {
            let mut closed;
            let kv: &mut dyn Kv = if foreign {
                closed = Guarded::new(kv, Gate::Closed);
                &mut closed
            } else {
                kv
            };
            f(&mut Spy { kv, after: self.after, hit: &hit, full: self.full.load(Ordering::SeqCst) });
        });
        if hit.get() && self.hits.fetch_add(1, Ordering::SeqCst) + 1 == self.reads {
            let next = if self.start_foreign { 2 } else { 1 };
            let _ = self.phase.compare_exchange(0, next, Ordering::SeqCst, Ordering::SeqCst);
        }
    }
    fn stats(&self) -> JournalStats {
        self.hub.stats()
    }
}

impl Records for Racy {
    fn registry(&self) -> RegistryState {
        if self.foreign() { RegistryState::Foreign { backend: "zrhp", why: "another network" } } else { self.hub.registry() }
    }
    fn adopt(&self, now: Report<'_>) -> io::Result<RegistryState> {
        self.settle();
        Records::adopt(&self.hub, now)
    }
    fn clear(&self, now: Report<'_>) -> io::Result<usize> {
        self.settle();
        Records::clear(&self.hub, now)
    }
    fn system(&self, st: &CoordStatus) -> (J, J) {
        Records::system(&self.hub, st)
    }
}

const RACE_PLUG: &str = "zb:5a52530000000001";

/// The app on [`untagged`] records with one record of each kind network
/// records load as (the plug's last values are there already): the group
/// `Kitchen`, the rule `night`, the plug's OTA state with policy `auto`;
/// behind [`Racy`] records.
fn racy_start(after: &'static str, reads: u8, start_foreign: bool) -> (SharedMem, crate::tests::Rig, Arc<Racy>, App) {
    racy_start_with(after, reads, start_foreign, &[])
}

/// [`racy_start`] with `extra` records in the store.
fn racy_start_with(
    after: &'static str,
    reads: u8,
    start_foreign: bool,
    extra: &[(&str, J)],
) -> (SharedMem, crate::tests::Rig, Arc<Racy>, App) {
    let mem = untagged();
    let mut store = Store::open(Box::new(mem.clone())).unwrap();
    for (k, v) in extra {
        store.kv_put(k, v.to_string().as_bytes()).unwrap();
    }
    store.kv_put("grp/0001", br#"{"id":1,"name":"Kitchen","hub_member":false,"members":[],"scenes":[]}"#).unwrap();
    store.kv_put("auto/night", rule("night").to_string().as_bytes()).unwrap();
    #[cfg(feature = "ota")]
    {
        let st = hub_ota::server::DevState { policy: Some(hub_ota::Policy::Auto), ..Default::default() };
        store.kv_put(&format!("ota/d/{RACE_PLUG}"), &st.to_bytes()).unwrap();
    }
    let r = rig(store);
    let racy = Arc::new(Racy { hub: r.ncp.clone(), after, reads, start_foreign, phase: AtomicU8::new(0), hits: AtomicU8::new(0), full: AtomicBool::new(false) });
    let mut backend = Backend::zrhp(r.ncp.clone());
    backend.kv = racy.clone();
    let app = App::start_backend(backend, cfg(), None);
    assert!(app.wait(T, |s| s.endpoint_registered));
    (mem, r, racy, app)
}

fn rule(id: &str) -> J {
    json!({"id": id, "triggers": [{"type": "time", "cron": "0 22 * * *"}],
        "actions": [{"type": "request", "request": {"type": "network/permit_join", "duration_s": 0}}]})
}

/// What of the network records the app has: `[groups and bindings, last
/// values, rules, OTA device states]` (see [`racy_start`]).
fn loaded(app: &App, sid: u64, rx: &Receiver<String>) -> [bool; 4] {
    let groups = ok(&call(app, sid, rx, 60, json!({"type": "groups/list"})))[0]["name"] == "Kitchen";
    let last = app.status().last_values.0 > 0;
    let rules = ok(&call(app, sid, rx, 61, json!({"type": "automations/list"})))["rules"][0]["id"] == "night";
    #[cfg(feature = "ota")]
    let ota = {
        let l = ok(&call(app, sid, rx, 62, json!({"type": "ota/devices/list"}))).clone();
        let row = l.as_array().unwrap().iter().find(|r| r["device"] == RACE_PLUG).cloned();
        // Loaded, and the hold lifted: `auto` acts as `auto` again.
        row.is_some_and(|r| (&r["policy"], &r["effective_policy"]) == (&J::from("auto"), &J::from("auto")))
    };
    #[cfg(not(feature = "ota"))]
    let ota = true;
    [groups, last, rules, ota]
}

/// Until every kind is loaded (a tick loads what became readable).
fn all_loaded(app: &App, sid: u64, rx: &Receiver<String>) -> [bool; 4] {
    let t = std::time::Instant::now();
    loop {
        let l = loaded(app, sid, rx);
        if l == [true; 4] || t.elapsed() > T {
            return l;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Written once loaded: a new rule is stored, the other records kept.
fn written_and_kept(app: &App, sid: u64, rx: &Receiver<String>, mem: &SharedMem) {
    ok(&call(app, sid, rx, 70, json!({"type": "automations/create", "rule": rule("late")})));
    call(app, sid, rx, 71, json!({"type": "hub/reboot"}));
    let kv = kv(mem);
    let mut want = vec!["auto/late".to_string(), "auto/night".into(), "grp/0001".into(), format!("st/{RACE_PLUG}")];
    if cfg!(feature = "ota") {
        want.push(format!("ota/d/{RACE_PLUG}"));
    }
    for k in want {
        assert!(kv.contains_key(&k), "{k}: {kv:?}");
    }
}

/// The records turn foreign right after the start read `after`; then they
/// are adopted (`adopt`) or become readable again by themselves: every
/// kind the start did not load is loaded then (`at_start`: what it did).
fn gate_closes_during_the_start(after: &'static str, mut at_start: [bool; 4], adopt: bool) {
    // Without Zigbee OTA there are no OTA states.
    at_start[3] |= cfg!(not(feature = "ota"));
    let (mem, r, racy, app) = racy_start(after, 1, false);
    let (sid, rx) = session(&app);
    assert!(racy.foreign(), "the gate closed after {after}");
    assert_eq!(registry(&app, sid, &rx)["state"], "foreign");
    assert_eq!(loaded(&app, sid, &rx), at_start, "after {after}: loaded at the start");
    if adopt {
        ok(&call(&app, sid, &rx, 1, json!({"type": "network/registry/adopt", "confirm": true})));
    } else {
        racy.settle();
    }
    assert_eq!(all_loaded(&app, sid, &rx), [true; 4], "after {after}, adopt {adopt}");
    written_and_kept(&app, sid, &rx, &mem);
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

#[test]
// The journal of a release before 0.5.0: its device records in JSON.
#[cfg(feature = "json-migration")]
fn records_hidden_after_the_devices_load_on_adopt() {
    // Groups and bindings are read with the devices; the rest after.
    gate_closes_during_the_start("dev/", [true, false, false, false], true);
}

#[test]
// The journal of a release before 0.5.0: its device records in JSON.
#[cfg(feature = "json-migration")]
fn records_hidden_after_the_last_values_load_on_adopt() {
    gate_closes_during_the_start("st/", [true, true, false, false], true);
}

#[cfg(feature = "ota")]
#[test]
// The journal of a release before 0.5.0: its device records in JSON.
#[cfg(feature = "json-migration")]
fn ota_states_hidden_after_the_rules_load_on_adopt() {
    gate_closes_during_the_start("auto/", [true, true, true, false], true);
}

#[test]
// The journal of a release before 0.5.0: its device records in JSON.
#[cfg(feature = "json-migration")]
fn records_hidden_during_the_start_load_once_readable() {
    gate_closes_during_the_start("dev/", [true, false, false, false], false);
}

/// The other way round: hidden when the devices were read (by the start's
/// registry and again with the rest), readable right after. The devices'
/// last values and OTA states wait for them (a value of a device not
/// restored yet would be lost, its OTA state deleted).
#[test]
// The journal of a release before 0.5.0: its device records in JSON.
#[cfg(feature = "json-migration")]
fn records_readable_after_the_devices_wait_for_them() {
    let (mem, r, racy, app) = racy_start("dev/", 2, true);
    let (sid, rx) = session(&app);
    assert!(!racy.foreign());
    assert_eq!(all_loaded(&app, sid, &rx), [true; 4]);
    written_and_kept(&app, sid, &rx, &mem);
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// Last values are network records too: while the kept ones are not
/// loaded (hidden right after the devices loaded) none is written and no
/// write counts as failed; what changed meanwhile stays noted and is
/// written once they are loaded with the gate open.
#[test]
// The journal of a release before 0.5.0: its device records in JSON.
#[cfg(feature = "json-migration")]
fn last_values_changed_before_they_load_wait_for_them() {
    use hub_ncp::sim::indication;
    use zigbee_zrhp::msg::ids;

    let (mem, r, racy, app) = racy_start("dev/", 1, false);
    let (sid, rx) = session(&app);
    assert!(racy.foreign());
    let key = format!("st/{RACE_PLUG}");
    let stored = kv(&mem)[&key].clone();
    let switch = |b: &[u8]| crate::laststate::decode(b).unwrap()["e"]["1:switch"]["v"].clone();
    assert_eq!(switch(&stored), J::Bool(false), "{}", String::from_utf8_lossy(&stored));
    let uid = format!("{RACE_PLUG}:1:switch");
    let state = |id| ok(&call(&app, sid, &rx, id, json!({"type": "entities/states", "uids": [uid]})))[0]["state"].clone();

    // The plug reports On/Off: on.
    let on = [0x18, 0x01, 0x0A, 0x00, 0x00, 0x10, 0x01];
    r.sim.inject_event(ids::EVT_APS_DATA_INDICATION, indication(0x5A01, 0x5a52_5300_0000_0001, 1, 1, 0x0104, 0x0006, &on));
    let t = std::time::Instant::now();
    while state(1) != J::Bool(true) {
        assert!(t.elapsed() < T, "{}", state(1));
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // Written as before a reboot: nothing yet.
    call(&app, sid, &rx, 2, json!({"type": "hub/reboot"}));
    assert_eq!(kv(&mem)[&key], stored);

    // Adopted: loaded (the live value stays), written with the next flush.
    ok(&call(&app, sid, &rx, 3, json!({"type": "network/registry/adopt", "confirm": true})));
    assert!(app.wait(T, |s| s.last_values.0 > 0), "{:?}", app.status().last_values);
    call(&app, sid, &rx, 4, json!({"type": "hub/reboot"}));
    assert_eq!(switch(&kv(&mem)[&key]), J::Bool(true));
    assert!(app.wait(T, |s| s.last_values.1 > 0), "{:?}", app.status().last_values);
    assert_eq!(app.status().last_values.3, 0, "no write failed: none was attempted while foreign");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// State triggers compare with the devices' restored last values, not
/// with an unknown one: rules readable before their devices (the order of
/// [`records_readable_after_the_devices_wait_for_them`]) wait for them and
/// their last values, and the restored devices' first states (never
/// reported, unknown) do not replace the values the rules read; also when
/// the records load on adopt. The plug was off (its stored last values): a
/// first report of off fires no `equals false` (a change from unknown
/// would), one of on fires `changed` (from unknown it would not). A
/// reported unknown (an invalid value) is the previous value as before:
/// off after it fires `equals false` again, and no `changed`. `reported`
/// off fires at every report of off (twice in a row too), never at the
/// restored value or a read response (a refresh).
#[test]
// The journal of a release before 0.5.0: its device records in JSON.
#[cfg(feature = "json-migration")]
fn state_triggers_compare_with_the_restored_values() {
    use hub_ncp::sim::indication;
    use zigbee_zrhp::msg::ids;

    let uid = format!("{RACE_PLUG}:1:switch");
    let state_rule = |id: &str, op: &str| {
        let mut t = json!({"type": "state", "uid": uid, "op": op});
        if op != "changed" {
            t["value"] = false.into();
        }
        let mut r = rule(id);
        r["triggers"] = json!([t]);
        (format!("auto/{id}"), r)
    };
    let (off, chg, rep) = (state_rule("off", "equals"), state_rule("chg", "changed"), state_rule("rep", "reported"));
    for (adopt, first) in [(false, false), (false, true), (true, false), (true, true)] {
        let extra = [(off.0.as_str(), off.1.clone()), (chg.0.as_str(), chg.1.clone()), (rep.0.as_str(), rep.1.clone())];
        // Readable right after the devices were read, or foreign until adopted.
        let (_mem, r, racy, app) = racy_start_with("dev/", if adopt { 0 } else { 2 }, true, &extra);
        let (sid, rx) = session(&app);
        if adopt {
            assert!(racy.foreign());
            ok(&call(&app, sid, &rx, 3, json!({"type": "network/registry/adopt", "confirm": true})));
        }
        assert!(!racy.foreign());
        assert!(app.wait(T, |s| s.last_values.0 > 0), "{:?}", app.status().last_values);
        ok(&call(&app, sid, &rx, 1, json!({"type": "subscribe", "topics": ["entities"]})));
        // On/Off from the plug (0xFF: invalid), seen by the rules before
        // their subscribers.
        let frame = |zcl: &[u8]| {
            r.sim.inject_event(ids::EVT_APS_DATA_INDICATION, indication(0x5A01, 0x5a52_5300_0000_0001, 1, 1, 0x0104, 0x0006, zcl));
            loop {
                let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
                if f["event"]["topic"] == "entity_state" && f["event"]["uid"] == uid.as_str() {
                    assert!(!f["event"]["last_reported"].is_null(), "{f}");
                    assert!(f["event"].get("pushed").is_none(), "internal: {f}");
                    return f["event"]["state"].clone();
                }
            }
        };
        let report = |v: u8, tsn: u8| frame(&[0x18, tsn, 0x0A, 0x00, 0x00, 0x10, v]);
        let runs = |id: u64| {
            let list = ok(&call(&app, sid, &rx, id, json!({"type": "automations/list"}))).clone();
            let n = |r: &str| list["rules"].as_array().unwrap().iter().find(|x| x["id"] == r).map(|x| x["runs"].clone());
            (n("off"), n("chg"), n("rep"))
        };
        let want = |off: u64, chg: u64, rep: u64| (Some(J::from(off)), Some(J::from(chg)), Some(J::from(rep)));
        // `reported` off: at every report of off, not at the restored value.
        let rep = u64::from(!first);
        assert_eq!(report(u8::from(first), 1), J::Bool(first));
        assert_eq!(runs(2), want(0, u64::from(first), rep), "adopt {adopt}, first report {first}");
        assert_eq!(report(0xFF, 2), J::Null);
        assert_eq!(report(0, 3), J::Bool(false));
        assert_eq!(runs(4), want(1, u64::from(first), rep + 1), "adopt {adopt}, first {first}: unknown, then off");
        assert_eq!(report(0, 4), J::Bool(false));
        assert_eq!(runs(5), want(1, u64::from(first), rep + 2), "off again: a report, not a change");
        assert_eq!(frame(&[0x18, 5, 0x01, 0x00, 0x00, 0x00, 0x10, 0]), J::Bool(false));
        assert_eq!(runs(6), want(1, u64::from(first), rep + 2), "a read response is not the device's own report");
        app.shutdown();
        r.ncp.shutdown();
        r.sim.stop();
    }
}

/// The records of [`many_devices`] and groups of them, as the store holds
/// them: every plug is off by its last values but the last one, which is
/// on; groups 2 to 17 have two plugs each, group 17 the last one.
fn many_devices(n: u16) -> Vec<(String, J)> {
    use hub_devices::{Hub, HubConfig, resolve::MemoryCatalog, transport::MockTransport};
    let mut e = Hub::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
    let mut out = Vec::new();
    let id = |i: u16| hub_devices::hub::zigbee_id(plug(i).ieee);
    for i in 0..n {
        e.import_device(&plug(i), hub_devices::hub::import::IMPORT_VERIFY, 0).unwrap();
        let record = e.snapshot_device(&id(i)).unwrap().to_bytes();
        out.push((format!("dev/{}", id(i)), serde_json::from_slice(&record).unwrap()));
        out.push((format!("st/{}", id(i)), json!({"e": {"1:switch": {"v": i + 1 == n, "c": 1, "r": 1}}})));
    }
    for g in 2..=17u16 {
        let member = |i: u16| json!({"device": id(i), "endpoint": 1, "state": "ok"});
        let last = if g == 17 { n - 1 } else { g + 1 };
        let group = json!({"id": g, "name": format!("Group {g}"), "hub_member": false, "members": [member(g), member(last)], "scenes": []});
        out.push((format!("grp/{g:04x}"), group));
    }
    out
}

/// What a client is told while [`many_devices`] load, up to the answer of
/// a request sent after they did.
fn told_until_loaded(app: &App, sid: u64, rx: &Receiver<String>, n: usize) -> Vec<J> {
    assert!(app.wait(T, |s| s.devices >= n && !s.telling), "{:?}", app.status());
    let frames = frames_until(app, sid, rx, 90, json!({"type": "devices/list"}));
    frames.into_iter().filter(|f| f["type"] == "event").map(|f| f["event"].clone()).collect()
}

/// Every device and group once, before its entities; the states last, as
/// the entities have them.
fn check_told(events: &[J], n: usize) {
    let of = |topic: &str| events.iter().filter(|e| e["topic"] == topic).collect::<Vec<_>>();
    let ids = |v: Vec<&J>, k: &str| -> Vec<String> { v.iter().map(|e| e[k]["id"].as_str().unwrap().to_string()).collect() };
    let added = ids(of("device_added"), "device");
    let (devices, groups): (Vec<&String>, Vec<&String>) = added.iter().partition(|d| !d.starts_with("grp:"));
    assert!(devices.len() >= n && devices.is_sorted_by(|a, b| a < b), "{devices:?}");
    assert_eq!(groups.len(), 16);
    let updated: Vec<u64> = of("group_updated").iter().filter_map(|e| e["group"]["id"].as_u64()).filter(|g| *g > 1).collect();
    assert_eq!(updated, (2..=17).collect::<Vec<u64>>());
    let on: Vec<&str> = of("entity_state").iter().filter(|e| e["state"] == true).filter_map(|e| e["uid"].as_str()).collect();
    let last = hub_devices::hub::zigbee_id(plug(n as u16 - 1).ieee);
    assert_eq!(on, [format!("{last}:1:switch").as_str(), "grp:0011:0:switch"]);
    let uids: Vec<&str> = of("entity_state").iter().filter_map(|e| e["uid"].as_str()).collect();
    let set: std::collections::BTreeSet<&&str> = uids.iter().collect();
    assert_eq!(set.len(), uids.len(), "each state once");
    assert_eq!(uids.len(), of("entity_added").len());
}

/// Adopting the records of many devices: the event queue stays short; a
/// client gets everything once after the answer, one that connects right
/// behind the request has it all in its snapshot.
#[test]
#[cfg(feature = "json-migration")]
fn adopting_many_devices_keeps_the_event_queue_short() {
    const N: usize = 33;
    let mem = foreign();
    let mut store = Store::open(Box::new(mem.clone())).unwrap();
    for (k, v) in many_devices(N as u16) {
        store.kv_put(&k, v.to_string().as_bytes()).unwrap();
    }
    let r = rig(store);
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    let topics = json!({"type": "subscribe", "topics": ["devices", "entities", "groups", "network"]});
    ok(&call(&app, sid, &rx, 1, topics.clone()));
    app.text(sid, json!({"id": 2, "type": "network/registry/adopt", "confirm": true}).to_string());
    let (late, rx2) = session(&app);
    let sub = frames_until(&app, late, &rx2, 1, topics);
    let snap: J = serde_json::from_str(&rx2.recv_timeout(T).unwrap()).unwrap();
    assert_eq!((sub.len(), &snap["event"]["topic"]), (1, &J::from("snapshot")));
    let events = told_until_loaded(&app, sid, &rx, N);
    check_told(&events, N);
    let topics: Vec<&str> = events.iter().filter_map(|e| e["topic"].as_str()).collect();
    let at = |t: &str| topics.iter().rposition(|x| *x == t).unwrap();
    assert!(at("network_updated") > at("entity_state"), "after what was loaded");
    let count = |k: &str| snap["event"][k].as_array().unwrap().len();
    let all = topics.iter().filter(|t| **t == "device_added").count();
    assert_eq!((count("devices"), count("groups")), (all, 16));
    let later = told_until_loaded(&app, late, &rx2, N);
    assert!(later.iter().all(|e| e["topic"] != "device_added" && e["topic"] != "entity_added"), "{later:?}");
    let peak = app.status().events_peak;
    assert!(peak < 48, "{peak} events queued at once");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// The same when a tick finds the records readable: the tick goes on with
/// the engine's (its groups' upkeep) before anything is told. State
/// triggers of a group compare with its restored state, and the rules can
/// command it.
#[test]
#[cfg(feature = "json-migration")]
fn records_readable_later_load_on_a_tick_in_batches() {
    const N: usize = 33;
    let mut extra = many_devices(N as u16);
    let uid = "grp:0011:0:switch";
    let mut on = rule("on");
    on["triggers"] = json!([{"type": "state", "uid": uid, "op": "equals", "value": true}]);
    let mut off = rule("off");
    off["conditions"] = json!([{"type": "state", "uid": uid, "op": "equals", "value": true}]);
    off["actions"] = json!([{"type": "command", "uid": uid, "command": "turn_off"}]);
    extra.push(("auto/on".into(), on));
    extra.push(("auto/off".into(), off));
    let extra: Vec<(&str, J)> = extra.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    let (_mem, r, racy, app) = racy_start_with("dev/", 0, true, &extra);
    let (sid, rx) = session(&app);
    assert!(racy.foreign());
    ok(&call(&app, sid, &rx, 1, json!({"type": "subscribe", "topics": ["devices", "entities", "groups"]})));
    racy.settle();
    let events = told_until_loaded(&app, sid, &rx, N);
    check_told(&events, N);
    let peak = app.status().events_peak;
    assert!(peak < 48, "{peak} events queued at once");
    let list = ok(&call(&app, sid, &rx, 2, json!({"type": "automations/list"}))).clone();
    let on = list["rules"].as_array().unwrap().iter().find(|x| x["id"] == "on").unwrap();
    assert_eq!(on["runs"], 0, "restored, not switched on: {on}");
    let run = call(&app, sid, &rx, 3, json!({"type": "automations/run", "automation": "off", "conditions": true}));
    let trace = &ok(&run)["trace"];
    assert_eq!(trace["actions"].as_array().map(Vec::len), Some(1), "its condition holds: {run}");
    assert_ne!(trace["actions"][0]["error"]["code"], "not_found", "{run}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// An import whose devices the store refuses removes none of the hub's.
#[test]
fn an_import_that_is_not_stored_removes_nothing() {
    use crate::tests::{import, import_entry, stop};
    let (_mem, r, racy, app) = racy_start_with("dev/", 0, false, &[]);
    let (sid, rx) = session(&app);
    let list = |from: u16| (from..from + 3).map(|i| import_entry(i, "SIM-PLUG", 1)).collect::<Vec<_>>();
    ok(&import(&app, sid, &rx, 1, "a1", list(0), json!({"remove_missing": true})));
    let key = |i: u16| format!("dev/zb:{}", import_entry(i, "", 1)["ieee"].as_str().unwrap());
    let stored = || (0..5).filter(|i| r.ncp.with_store(|s| s.kv_get(&key(*i)).is_some())).collect::<Vec<_>>();
    assert_eq!(stored(), [0, 1, 2]);
    racy.full.store(true, Ordering::SeqCst);
    let res = import(&app, sid, &rx, 2, "a1", list(2), json!({"remove_missing": true}));
    let res = ok(&res);
    assert_eq!((&res["stored"], &res["removed"], &res["devices"]["new"]), (&json!(false), &json!(0), &json!(2)), "{res}");
    assert_eq!(stored(), [0, 1, 2], "the hub's own stay");
    racy.full.store(false, Ordering::SeqCst);
    let res = import(&app, sid, &rx, 3, "a1", list(2), json!({"remove_missing": true}));
    assert_eq!(ok(&res)["stored"], true, "{res}");
    assert_eq!(stored(), [2, 3, 4]);
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// Records of another network would load with the import, and what they
/// take is not known: a hub without PSRAM refuses until they are cleared.
#[test]
fn an_import_over_records_of_another_network_is_refused_without_psram() {
    use crate::tests::{import, import_entry, stop};
    let r = rig(Store::open(Box::new(foreign())).unwrap());
    let app = App::start(r.ncp.clone(), AppConfig { max_devices: Some(33), ..cfg() });
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    let info = || ok(&call(&app, sid, &rx, 9, json!({"type": "network/info"}))).clone();
    let before = info();
    assert_eq!(before["registry"]["state"], "foreign");
    let one = || vec![import_entry(0, "SIM-PLUG", 1)];
    let res = import(&app, sid, &rx, 1, "a1", one(), json!({}));
    assert_eq!(res["error"]["code"], "registry_read_only", "{res}");
    assert!(res["error"]["message"].as_str().unwrap().contains("nothing was changed; clear them first"), "{res}");
    assert_eq!(info()["ext_pan_id"], before["ext_pan_id"]);
    ok(&call(&app, sid, &rx, 2, json!({"type": "network/registry/clear", "confirm": true})));
    let res = import(&app, sid, &rx, 3, "a1", one(), json!({}));
    assert_eq!(ok(&res)["stored"], true, "{res}");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// Restores a backup of network `ext` with `groups`.
fn restore(app: &App, sid: u64, rx: &Receiver<String>, id: u64, groups: J) -> J {
    let mut b = crate::tests::network_backup("a1");
    b["metadata"]["internal"]["zigbee_rs"] = json!({"groups": groups});
    call(app, sid, rx, id, json!({"type": "network/restore", "backup": b, "force": true, "confirm": true, "skip_backup": true}))
}

/// Restoring a backup over records that were hidden since the start: its
/// groups replace those of the records too, and are stored when the answer
/// comes.
#[test]
fn restored_groups_replace_those_of_records_hidden_until_then() {
    use crate::tests::stop;
    let group = |id: u16, name: &str| json!({"id": id, "name": name, "hub_member": false, "members": [], "scenes": []});
    let mut store = Store::open(Box::new(foreign())).unwrap();
    store.kv_put("grp/0005", group(5, "Hidden").to_string().as_bytes()).unwrap();
    let r = rig(store);
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    ok(&restore(&app, sid, &rx, 1, json!([group(7, "Hall")])));
    let stored = r.ncp.with_store(|s| s.kv_keys("grp/"));
    assert_eq!(stored, ["grp/0007"], "with the answer");
    let list = ok(&call(&app, sid, &rx, 2, json!({"type": "groups/list"}))).clone();
    assert_eq!((list[0]["name"].as_str(), list.as_array().map(Vec::len)), (Some("Hall"), Some(1)), "{list}");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// A hub without PSRAM has no room for all groups of a larger hub's backup:
/// the answer names those it left out.
#[test]
fn a_restore_names_the_groups_it_left_out() {
    use crate::tests::stop;
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), AppConfig { groups_bytes: Some(2 * 1024), ..cfg() });
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    let groups: Vec<J> = (1..=9).map(|i| json!({"id": i, "name": format!("Room {i}"), "hub_member": false, "members": [], "scenes": []})).collect();
    let res = restore(&app, sid, &rx, 1, json!(groups));
    let left_out = ok(&res)["groups_left_out"].as_array().unwrap().clone();
    let list = ok(&call(&app, sid, &rx, 2, json!({"type": "groups/list"}))).clone();
    let kept = list.as_array().unwrap().len();
    assert!((1..9).contains(&kept), "{list}");
    assert_eq!(kept + left_out.len(), 9);
    assert_eq!(left_out.last().unwrap(), "Room 9");
    let stored = r.ncp.with_store(|s| s.kv_keys("grp/").len());
    assert_eq!(stored, kept);
    // All of them fit: nothing to name.
    let res = restore(&app, sid, &rx, 3, json!(groups[..1]));
    assert!(ok(&res).get("groups_left_out").is_none(), "{res}");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// Groups of a backup the store refuses: the restore says so.
#[test]
fn restored_groups_that_are_not_stored_fail_the_restore() {
    use crate::tests::stop;
    let (_mem, r, racy, app) = racy_start_with("dev/", 0, false, &[]);
    let (sid, rx) = session(&app);
    let group = json!({"id": 7, "name": "Hall", "hub_member": false, "members": [], "scenes": []});
    racy.full.store(true, Ordering::SeqCst);
    let res = restore(&app, sid, &rx, 1, json!([group]));
    assert_eq!(res["error"]["code"], "failed", "{res}");
    assert!(res["error"]["message"].as_str().unwrap().contains("groups of the backup could not be stored"), "{res}");
    racy.full.store(false, Ordering::SeqCst);
    ok(&restore(&app, sid, &rx, 2, json!([group])));
    assert!(r.ncp.with_store(|s| s.kv_get("grp/0007").is_some()));
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}
