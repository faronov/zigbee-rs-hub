//! Devices that leave the network by themselves: which reports of each
//! backend remove one, and what it is given back when it joins the same hub
//! again (`crate::registry::Registry::depart`).

use super::*;

const PLUG_ID: &str = "zb:5a52530000000001";
const LAMP: u64 = 0x5A52_5300_0000_0002;
const LAMP_ID: &str = "zb:5a52530000000002";
const LAMP_NWK: u16 = 0x5A02;

/// Backends that hear a device's own Leave with its rejoin bit.
#[cfg(feature = "znp")]
const HEARS: &[Kind] = &[Kind::Zrhp, Kind::Znp];
#[cfg(not(feature = "znp"))]
const HEARS: &[Kind] = &[Kind::Zrhp];

fn grouped(ieee: u64, nwk: u16) -> SimDevice {
    SimDevice::new(ieee, nwk, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0003, 0x0004, 0x0006], &[])
        .basic("zigbee-rs", "SIM-PLUG", 1)
        .attr(1, 0x0006, 0x0000, TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))))
}

fn on(ieee: u64, nwk: u16) -> ApsIndication {
    grouped(ieee, nwk).report(1, 0x0006, None, &[(0x0000, TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))))])
}

fn start(kind: Kind, flash: &SharedFlash) -> Rig {
    match kind {
        Kind::Zrhp => Rig::zrhp_with(flash.store(), true),
        Kind::Ezsp => Rig::ezsp(ezsp_sim(true, 0xDD), flash.store()),
        #[cfg(feature = "znp")]
        Kind::Znp => Rig::znp(znp_sim(true, 0xDD), flash.store()),
    }
}

/// The hub restarts, its NCP too on ZNP.
fn restart(kind: Kind, rig: Rig, flash: &SharedFlash) -> Rig {
    if kind == Kind::Zrhp {
        return rig.restart_zrhp();
    }
    rig.finish();
    start(kind, flash)
}

struct Client<'a> {
    app: &'a App,
    sid: u64,
    rx: Receiver<String>,
}

impl<'a> Client<'a> {
    fn new(app: &'a App) -> Self {
        let (sid, rx) = session(app);
        Client { app, sid, rx }
    }
    fn raw(&self, req: J) -> J {
        call(self.app, self.sid, &self.rx, 7, req)
    }
    fn get(&self, req: J) -> J {
        ok(&self.raw(req)).clone()
    }
    /// Without the groups' own.
    fn devices(&self) -> Vec<String> {
        let mut l = devices_list(self.app, self.sid, &self.rx);
        l.retain(|d| d.starts_with("zb:"));
        l
    }
    fn device(&self, id: &str) -> J {
        self.raw(json!({"type": "devices/get", "device": id}))["result"].clone()
    }
    fn ready(&self, id: &str) -> bool {
        self.device(id)["interview"] == "complete"
    }
    fn name(&self, id: &str, name: &str) {
        self.get(json!({"type": "devices/update", "device": id, "name": name}));
    }
    fn state(&self) -> J {
        state(self.app, self.sid, &self.rx, SWITCH)
    }
    fn entity(&self, uid: &str) -> J {
        let l = self.get(json!({"type": "entities/list", "device": PLUG_ID}));
        l.as_array().unwrap().iter().find(|e| e["uid"] == *uid).cloned().unwrap_or(J::Null)
    }
    fn events(&self) -> usize {
        self.get(json!({"type": "network/events"})).as_array().unwrap().len()
    }
    fn members(&self) -> J {
        self.get(json!({"type": "groups/list"}))[0]["members"].clone()
    }
    fn bindings(&self) -> String {
        self.get(json!({"type": "bindings/list", "device": PLUG_ID})).to_string()
    }
}

fn departed(b: &[u8]) -> bool {
    hub_devices::record::departed(b).is_some()
}

/// The records of devices that left.
fn kept(rig: &Rig) -> Vec<String> {
    let left = |s: &mut dyn kv::Kv, k: &String| s.get(k).is_some_and(|b| departed(&b));
    kv::with(&*rig.kv, |s| s.keys("dev/").into_iter().filter(|k| left(s, k)).collect())
}

/// Of the plug, on the hub.
fn stored(rig: &Rig, key: &str) -> bool {
    kv::get(&*rig.kv, &format!("{key}{PLUG_ID}")).is_some_and(|b| !departed(&b))
}

/// The plug, as from its box, answers at `nwk`, and the lamp.
fn devices(rig: &mut Rig, nwk: u16) {
    rig.devices(vec![grouped(PLUG, nwk), grouped(LAMP, LAMP_NWK)], Default::default());
}

fn pair(rig: &mut Rig, nwk: u16) {
    devices(rig, nwk);
    rig.link.join(PLUG, nwk);
}

/// The user names the plug, one of its entities, disables another and the
/// device, puts it in a group, binds it. It leaves by itself: gone at once
/// with all that is stored of it, for clients with the reason. After a
/// restart of the hub it joins again: interviewed anew, with what the user
/// typed about it from the first event on, in no group and bound to nothing.
#[test]
fn a_device_that_joins_again_has_its_name_and_settings() {
    for &kind in HEARS {
        let flash = SharedFlash::new();
        let mut rig = start(kind, &flash);
        pair(&mut rig, PLUG_NWK);
        rig.link.join(LAMP, LAMP_NWK);
        let c = Client::new(&rig.app);
        wait(&format!("{kind:?}: interviewed"), || c.ready(PLUG_ID) && c.ready(LAMP_ID) && c.state() == json!(false));
        let lqi = format!("{PLUG_ID}:0:linkquality");
        c.get(json!({"type": "devices/update", "device": PLUG_ID, "name": "Чайник", "disabled": true}));
        c.get(json!({"type": "entities/update", "uid": SWITCH, "name": "Kettle"}));
        c.get(json!({"type": "entities/update", "uid": lqi, "enabled": true}));
        c.get(json!({"type": "groups/create", "name": "Kitchen"}));
        c.get(json!({"type": "groups/add_member", "group": 1, "device": PLUG_ID, "endpoint": 1}));
        let target = json!({"device": LAMP_ID, "endpoint": 1});
        c.get(json!({"type": "bindings/create", "device": PLUG_ID, "endpoint": 1, "cluster": 6, "target": target}));
        wait(&format!("{kind:?}: member"), || c.members()[0]["state"] == "ok" && stored(&rig, "bnd/"));

        let e = Client::new(&rig.app);
        e.get(json!({"type": "subscribe", "topics": ["devices"]}));
        rig.link.leave(PLUG, PLUG_NWK);
        wait(&format!("{kind:?}: gone"), || c.devices() == [LAMP_ID]);
        let gone = loop {
            let f: J = serde_json::from_str(&e.rx.recv_timeout(T).unwrap()).unwrap();
            if f["event"]["topic"] == "device_removed" {
                break f["event"].clone();
            }
        };
        assert_eq!(gone, json!({"topic": "device_removed", "id": PLUG_ID, "reason": "left"}), "{kind:?}");
        assert_eq!((c.members(), c.bindings()), (json!([]), "[]".into()), "{kind:?}");
        wait(&format!("{kind:?}: nothing stored"), || ["dev/", "bnd/", "st/", "ota/d/"].iter().all(|k| !stored(&rig, k)));
        assert_eq!(kept(&rig), [format!("dev/{PLUG_ID}")], "{kind:?}");

        let mut rig = restart(kind, rig, &flash);
        devices(&mut rig, 0x5A33);
        let c = Client::new(&rig.app);
        assert_eq!(c.devices(), [LAMP_ID], "{kind:?}: not imported from the NCP");
        // Power was cut before they went.
        let old = [format!("st/{PLUG_ID}"), format!("ota/d/{PLUG_ID}")];
        kv::with(&*rig.kv, |s| old.iter().for_each(|k| s.put(k, b"old").unwrap()));
        let e = Client::new(&rig.app);
        e.get(json!({"type": "subscribe", "topics": ["devices", "entities"]}));
        rig.link.join(PLUG, 0x5A33);
        wait(&format!("{kind:?}: back"), || c.ready(PLUG_ID) && !c.entity(&lqi).is_null());
        let d = c.device(PLUG_ID);
        assert_eq!((&d["name"], &d["disabled"], &d["nwk"]), (&json!("Чайник"), &json!(true), &json!(0x5A33)), "{kind:?}: {d}");
        assert_eq!((&c.entity(SWITCH)["name"], &c.entity(&lqi)["enabled_default"]), (&json!("Kettle"), &json!(true)), "{kind:?}");
        let mut seen = 0;
        while seen < 2 {
            let f: J = serde_json::from_str(&e.rx.recv_timeout(T).unwrap()).unwrap();
            let e = &f["event"];
            if e["topic"] == "device_added" && e["device"]["id"] == PLUG_ID {
                assert_eq!(e["device"]["name"], "Чайник", "{kind:?}");
                assert!(old.iter().all(|k| kv::get(&*rig.kv, k).as_deref() != Some(b"old")), "{kind:?}");
                seen += 1;
            }
            if e["topic"] == "entity_added" && e["entity"]["uid"] == SWITCH {
                assert_eq!(e["entity"]["name"], "Kettle", "{kind:?}");
                seen += 1;
            }
        }
        wait(&format!("{kind:?}: its own record has it"), || kept(&rig).is_empty() && stored(&rig, "dev/"));
        assert_eq!((c.members(), c.bindings().contains(LAMP_ID)), (json!([]), false), "{kind:?}");
        rig.finish();
    }
}

/// It joins again at once, its leave not handled yet: the new association
/// stays with the coordinator, which is asked to purge nothing.
#[test]
fn a_new_join_is_not_purged() {
    use zigbee_zrhp::msg::ids::{NWK_REMOVE_DEVICE, TBL_INVALIDATE};
    let mut rig = Rig::zrhp(true);
    pair(&mut rig, PLUG_NWK);
    let c = Client::new(&rig.app);
    wait("interviewed", || c.ready(PLUG_ID));
    let ncp = rig.zrhp.clone().unwrap();
    let purges = || {
        let trace = rig.zsim.as_ref().unwrap().state().trace.unwrap();
        trace.iter().filter(|(id, _)| [NWK_REMOVE_DEVICE, TBL_INVALIDATE].contains(id)).count()
    };
    rig.link.leave(PLUG, PLUG_NWK);
    rig.link.join(PLUG, 0x5A33);
    wait("back", || c.device(PLUG_ID)["nwk"] == 0x5A33);
    thread::sleep(Duration::from_millis(500));
    assert_eq!(purges(), 0);
    assert!(ncp.store_state().devices.contains_key(&PLUG.to_le_bytes()));
    rig.finish();
}

/// A late report of the device that left, from the address another has by
/// now, is nobody's: not the other's, and no return.
#[test]
fn a_late_report_is_not_booked_on_the_addresses_new_owner() {
    let mut rig = Rig::zrhp(true);
    let devs = Arc::new(Mutex::new(vec![grouped(PLUG, PLUG_NWK)]));
    rig.devices_shared(devs.clone(), Default::default());
    rig.link.join(PLUG, PLUG_NWK);
    let c = Client::new(&rig.app);
    wait("interviewed", || c.ready(PLUG_ID));
    rig.link.leave(PLUG, PLUG_NWK);
    wait("gone", || c.devices().is_empty());
    *devs.lock().unwrap() = vec![grouped(LAMP, PLUG_NWK)];
    rig.link.join(LAMP, PLUG_NWK);
    let uid = format!("{LAMP_ID}:1:switch");
    let lamp = || state(c.app, c.sid, &c.rx, &uid);
    wait("the lamp at its address", || c.ready(LAMP_ID) && lamp() == json!(false));
    rig.link.indicate(&on(PLUG, PLUG_NWK));
    thread::sleep(Duration::from_millis(500));
    assert_eq!((lamp(), c.devices()), (json!(false), vec![LAMP_ID.to_string()]));
    rig.link.indicate(&on(LAMP, PLUG_NWK));
    wait("its own", || lamp() == json!(true));
    rig.finish();
}

/// What ZRHP's `EVT_DEVICE_LEFT` can say besides the device's own Leave
/// for good: none of it removes the device.
#[test]
fn zrhp_other_leaves_remove_nothing() {
    use zigbee_zrhp::msg::network::{EvtDeviceLeft, EvtNetworkState};
    let mut rig = Rig::zrhp(true);
    pair(&mut rig, PLUG_NWK);
    let c = Client::new(&rig.app);
    wait("the plug's state", || c.state() == json!(false));
    let sim = rig.zsim.clone().unwrap();
    let left = |ieee: u64, nwk, flags, reason| {
        let ev = EvtDeviceLeft { nwk, ieee: zigbee_zrhp::types::Ieee::from_u64(ieee), flags, reason };
        sim.inject_event(zigbee_zrhp::msg::ids::EVT_DEVICE_LEFT, hub_ncp::driver::encode_body(&ev).unwrap());
    };
    let coordinator = rig.app.status().coordinator_ieee.unwrap();
    // What, the report, and whether the device is unavailable for it.
    for (what, (ieee, nwk, flags, reason), gone) in [
        ("rejoin announced", (PLUG, PLUG_NWK, 1, 1), false),
        ("aged out", (PLUG, PLUG_NWK, 0, 4), false),
        ("an old address", (PLUG, 0x5AEE, 0, 1), false),
        ("the coordinator", (coordinator, 0, 0, 1), false),
        ("a parent's report", (PLUG, PLUG_NWK, 4, 2), true),
        ("the trust center's removal", (PLUG, PLUG_NWK, 2, 3), true),
        ("unknown", (PLUG, PLUG_NWK, 0, 0), true),
        ("no IEEE", (0, PLUG_NWK, 0, 1), true),
        ("no address", (PLUG, 0xFFFF, 0, 1), true),
    ] {
        rig.link.indicate(&on(PLUG, PLUG_NWK));
        wait(what, || c.device(PLUG_ID)["available"] == true);
        let n = c.events();
        left(ieee, nwk, flags, reason);
        wait(what, || c.events() > n);
        let d = c.device(PLUG_ID);
        assert_eq!((d["available"] == false, d["unavailable_reason"] == "left"), (gone, gone), "{what}: {d}");
    }
    // While the network is down (a reset, a restart) it says nothing about
    // the device.
    let network = |state: u8| {
        sim.with(|s| s.network_state = state);
        let ev = EvtNetworkState { state, reason: 0, zb_status: 0, req_tid: 0 };
        sim.inject_event(zigbee_zrhp::msg::ids::EVT_NETWORK_STATE, hub_ncp::driver::encode_body(&ev).unwrap());
        wait("the network's state", || rig.app.wait(T, |s| s.network_up == (state == 2)));
    };
    network(0);
    let n = c.events();
    left(PLUG, PLUG_NWK, 0, 1);
    wait("while down", || c.events() > n);
    assert_eq!(c.devices(), [PLUG_ID], "while down");
    network(2);
    assert!(kept(&rig).is_empty());
    left(PLUG, PLUG_NWK, 0, 1);
    wait("its own Leave", || c.devices().is_empty());
    rig.finish();
}

/// EmberZNet's trust center reports a leave without saying whether the
/// device rejoins, and a parent's report of a lost child the same way: the
/// device stays, shown as left.
#[test]
fn ezsp_a_leave_removes_nothing() {
    let mut rig = Rig::new(Kind::Ezsp, true);
    pair(&mut rig, PLUG_NWK);
    let c = Client::new(&rig.app);
    wait("the plug's state", || c.state() == json!(false));
    rig.link.leave(PLUG, PLUG_NWK);
    wait("left", || c.device(PLUG_ID)["unavailable_reason"] == "left");
    assert!(kept(&rig).is_empty());
    rig.finish();
}

/// Z-Stack passes on only NWK Leaves it heard (`ZDO_LEAVE_IND`), with
/// their request and rejoin bits: only a device's own without rejoin
/// removes it.
#[cfg(feature = "znp")]
#[test]
fn znp_other_leaves_remove_nothing() {
    use hub_znp::command::Callback;
    let mut rig = Rig::new(Kind::Znp, true);
    pair(&mut rig, PLUG_NWK);
    let c = Client::new(&rig.app);
    wait("the plug's state", || c.state() == json!(false));
    let sim = rig.znp.clone().unwrap();
    let left = |ieee: u64, nwk, request, rejoin| {
        sim.ncp(|n| n.callback(Callback::Leave { nwk, ieee: ieee.to_le_bytes(), request, remove: false, rejoin }));
    };
    let n = c.events();
    left(PLUG, PLUG_NWK, true, false);
    left(rig.app.status().coordinator_ieee.unwrap(), 0, false, false);
    left(PLUG, PLUG_NWK, false, true);
    left(PLUG, 0x5AEE, false, false);
    // A request and the coordinator's own are not even logged.
    wait("logged", || c.events() == n + 2);
    assert_eq!(c.device(PLUG_ID)["available"], true);
    assert!(kept(&rig).is_empty());
    left(PLUG, PLUG_NWK, false, false);
    wait("its own Leave", || c.devices().is_empty());
    rig.finish();
}

/// What is kept of a device that left is forgotten by `devices/remove`,
/// and with the network's records; the next network does not get it either
/// when the hub stops before it could delete the records.
#[test]
fn what_is_kept_is_forgotten() {
    let requests = [
        json!({"type": "devices/remove", "device": PLUG_ID}),
        json!({"type": "network/registry/clear", "confirm": true}),
        json!({"type": "network/reset", "confirm": "RESET"}),
    ];
    for req in requests {
        let mut rig = Rig::zrhp(true);
        pair(&mut rig, PLUG_NWK);
        let c = Client::new(&rig.app);
        wait("interviewed", || c.ready(PLUG_ID));
        c.name(PLUG_ID, "Kettle");
        rig.link.leave(PLUG, PLUG_NWK);
        wait("gone", || c.devices().is_empty() && kept(&rig).len() == 1);
        let key = format!("dev/{PLUG_ID}");
        let record = kv::get(&*rig.kv, &key).unwrap();
        c.get(req.clone());
        wait(&format!("{req}: nothing kept"), || kept(&rig).is_empty());
        if req["type"] == "network/reset" {
            // Not deleted (hidden then, refused, power cut): the other
            // network's, nothing here.
            kv::with(&*rig.kv, |s| s.put(&key, &record)).unwrap();
        }
        if req["type"] == "devices/remove" {
            assert_eq!(c.raw(req.clone())["error"]["code"], "not_found");
        }
        rig.link.join(PLUG, PLUG_NWK);
        wait(&format!("{req}: a new device"), || c.ready(PLUG_ID));
        assert_eq!(c.device(PLUG_ID)["name"], "SIM-PLUG", "{req}");
        rig.finish();
    }
}

/// A reset the radio refused changed nothing: what is kept stays.
#[test]
fn a_refused_reset_forgets_nothing() {
    let mut rig = Rig::zrhp(true);
    pair(&mut rig, PLUG_NWK);
    let c = Client::new(&rig.app);
    wait("interviewed", || c.ready(PLUG_ID));
    c.name(PLUG_ID, "Kettle");
    rig.link.leave(PLUG, PLUG_NWK);
    wait("gone", || c.devices().is_empty());
    let sim = rig.zsim.clone().unwrap();
    sim.with(|s| s.unsupported.push(zigbee_zrhp::msg::ids::NWK_LEAVE_RESET));
    let r = c.raw(json!({"type": "network/reset", "confirm": "RESET", "skip_backup": true}));
    assert_eq!(r["success"], false, "{r}");
    rig.link.join(PLUG, PLUG_NWK);
    wait("back", || c.device(PLUG_ID)["name"] == "Kettle");
    rig.finish();
}

/// The store refuses: a device that leaves then stays on the hub, and
/// `devices/remove` of one that left before says so and forgets nothing.
#[test]
fn nothing_is_forgotten_that_the_store_does_not_take() {
    let flash = SharedFlash::new();
    let mut rig = start(Kind::Zrhp, &flash);
    pair(&mut rig, PLUG_NWK);
    rig.link.join(LAMP, LAMP_NWK);
    let c = Client::new(&rig.app);
    wait("interviewed", || c.ready(PLUG_ID) && c.ready(LAMP_ID));
    c.name(PLUG_ID, "Kettle");
    rig.link.leave(PLUG, PLUG_NWK);
    wait("gone", || c.devices() == [LAMP_ID]);
    flash.0.lock().unwrap().budget = Some(0);
    let r = c.raw(json!({"type": "devices/remove", "device": PLUG_ID}));
    assert_eq!(r["error"]["code"], "failed", "{r}");
    rig.link.leave(LAMP, LAMP_NWK);
    wait("shown as left", || c.device(LAMP_ID)["unavailable_reason"] == "left");
    flash.0.lock().unwrap().budget = None;
    rig.link.join(PLUG, PLUG_NWK);
    wait("back", || c.device(PLUG_ID)["name"] == "Kettle");
    rig.finish();
}

/// The hub stops, or the device leaves once more, before its entities have
/// appeared: they get their names later, and what the user changed
/// meanwhile stays.
#[test]
fn settings_wait_for_their_entities() {
    for again in [false, true] {
        let mut rig = Rig::zrhp(true);
        pair(&mut rig, PLUG_NWK);
        let c = Client::new(&rig.app);
        wait("interviewed", || c.ready(PLUG_ID));
        c.name(PLUG_ID, "Kettle");
        c.get(json!({"type": "entities/update", "uid": SWITCH, "name": "Power"}));
        rig.link.leave(PLUG, PLUG_NWK);
        wait("gone", || c.devices().is_empty());
        // It does not answer: no entities yet.
        rig.stop.store(true, Ordering::SeqCst);
        rig.pump.take().unwrap().join().unwrap();
        rig.link.join(PLUG, 0x5A33);
        wait("back", || c.device(PLUG_ID)["name"] == "Kettle");
        assert!(stored(&rig, "dev/"), "at once: the hub may stop now");
        c.name(PLUG_ID, "Teapot");
        if again {
            rig.link.leave(PLUG, 0x5A33);
            wait("gone again", || c.devices().is_empty());
        }
        let mut rig = rig.restart_zrhp();
        assert_eq!(kept(&rig).len(), usize::from(again));
        devices(&mut rig, 0x5A33);
        let c = Client::new(&rig.app);
        rig.link.join_as(PLUG, 0x5A33, 1, false);
        wait("interviewed after the restart", || c.entity(SWITCH)["name"] == "Power");
        assert_eq!(c.device(PLUG_ID)["name"], "Teapot");
        wait("its own record", || stored(&rig, "dev/"));
        rig.finish();
    }
}

/// What is kept cannot be read when the device joins: a new device, whose
/// record replaces it.
#[test]
fn unreadable_settings_make_a_new_device() {
    let flash = SharedFlash::new();
    let mut rig = start(Kind::Zrhp, &flash);
    pair(&mut rig, PLUG_NWK);
    let c = Client::new(&rig.app);
    wait("interviewed", || c.ready(PLUG_ID));
    c.name(PLUG_ID, "Kettle");
    rig.link.leave(PLUG, PLUG_NWK);
    wait("gone", || c.devices().is_empty() && !kept(&rig).is_empty());
    let key = format!("dev/{PLUG_ID}");
    let at = rig.zrhp.as_ref().unwrap().with_store(|s| s.state().kv[&key].data.places().expect("in RAM")[0].0);
    flash.0.lock().unwrap().read_faults = Some((at..at + 1, usize::MAX));
    rig.link.join(PLUG, PLUG_NWK);
    wait("a new device", || c.ready(PLUG_ID) && stored(&rig, "dev/"));
    assert_eq!(c.device(PLUG_ID)["name"], "SIM-PLUG");
    rig.finish();
}
