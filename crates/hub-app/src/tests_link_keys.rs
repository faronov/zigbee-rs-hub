//! The link keys a restore leaves behind (`admin/linkkeys.rs`), with an NCP
//! that stages 64 of them as the zigbee-rs NCPs up to 0.1.13.

use std::time::{Duration, Instant};

use hub_ncp::sim::SimState;
use hub_ncp::store::Store;
use serde_json::{Value as J, json};
use zigbee_zrhp::msg::ids;
use zigbee_zrhp::msg::network::EvtDeviceJoined;
use zigbee_zrhp::types::Ieee;

use crate::App;
use crate::tests::{T, admin_app, call, form, ok, rig, rig_with, session};

type Rx = std::sync::mpsc::Receiver<String>;

fn ieee(i: usize) -> [u8; 8] {
    [i as u8, (i >> 8) as u8, 0xA2, 0x01, 0x00, 0x8D, 0x15, 0x00]
}

fn key(i: usize) -> [u8; 16] {
    [0x11 ^ i as u8; 16]
}

fn id(i: usize) -> String {
    hub_devices::hub::zigbee_id(u64::from_le_bytes(ieee(i)))
}

/// The backup of a network with `n` devices that have a key of their own.
fn backup_of(n: usize) -> J {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 17);
    r.sim.with(|s| {
        s.table_devices = (0..n).map(|i| (ieee(i), 0x1000 + i as u16, None)).collect();
        s.link_keys = (0..n).map(|i| (ieee(i), key(i))).collect();
    });
    let b = ok(&call(&app, sid, &rx, 1, json!({"type": "network/backup"}))).clone();
    app.shutdown();
    b
}

fn link_keys(app: &App, sid: u64, rx: &Rx) -> J {
    ok(&call(app, sid, rx, 70, json!({"type": "network/info"})))["link_keys"].clone()
}

fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < 2 * T, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// How many of `n` devices the NCP has with their own key.
fn right(s: &SimState, n: usize) -> usize {
    (0..n).filter(|i| s.link_keys.contains(&(ieee(*i), key(*i)))).count()
}

fn pushed(s: &SimState) -> usize {
    s.log.iter().filter(|(id, _)| *id == ids::TBL_PUSH).count()
}

/// The devices of `backup` with their own key, and `provisioned_link_keys`.
fn keys_in(backup: &J, n: usize) -> (usize, usize) {
    let hex = |k: [u8; 16]| k.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let devices = backup["devices"].as_array().unwrap();
    let has = |i: usize| {
        let a = format!("{:016x}", u64::from_le_bytes(ieee(i)));
        devices.iter().any(|d| d["ieee_address"] == a.as_str() && d["link_key"]["key"] == hex(key(i)).as_str())
    };
    let given = backup["metadata"]["internal"]["zigbee_rs"]["provisioned_link_keys"].as_array().unwrap().len();
    ((0..n).filter(|i| has(*i)).count(), given)
}

/// The keys the restore left are written after it, one per request; until
/// then the radio takes no backup, restore, channel change or update. The
/// next backup has every key, and none of them as given by the host.
#[test]
fn every_key_of_a_large_network_reaches_the_radio() {
    const N: usize = 256;
    let backup = backup_of(N);
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    let done = ok(&call(&app, sid, &rx, 1, json!({"type": "network/restore", "backup": backup}))).clone();
    assert_eq!((done["link_keys_on_ncp"].as_u64(), done["link_keys_host_backed"].as_u64()), (Some(64), Some(192)));
    assert_eq!(done["link_keys"], json!({"state": "writing", "written": 0, "total": 192, "lost": 0, "lost_devices": []}));
    for req in [
        json!({"type": "network/backup"}),
        json!({"type": "network/restore", "backup": backup, "force": true}),
        json!({"type": "network/change_channel", "channel": 20}),
        json!({"type": "ncp/update/start", "confirm": true}),
    ] {
        let f = call(&app, sid, &rx, 2, req.clone());
        assert_eq!(f["error"]["code"], "busy", "{req}: {f}");
        assert!(f["error"]["message"].as_str().unwrap().contains("of 192 keys written"), "{f}");
    }
    // Joining is not held.
    ok(&call(&app, sid, &rx, 3, json!({"type": "network/permit_join", "duration_s": 5})));
    wait("every key written", || link_keys(&app, sid, &rx).is_null());
    assert_eq!((right(&r.sim.state(), N), pushed(&r.sim.state())), (N, 192));
    let again = ok(&call(&app, sid, &rx, 4, json!({"type": "network/backup"}))).clone();
    assert_eq!(keys_in(&again, N), (N, 0));
    app.shutdown();
}

/// The link resets while the radio stores the network, and writing stops in
/// the middle (the radio refuses, then the hub restarts): it goes on with
/// what the radio lacks. A backup made meanwhile has every key.
#[test]
fn an_interrupted_write_goes_on_with_what_is_missing() {
    const N: usize = 100;
    let backup = backup_of(N);
    let r = rig_with(Store::volatile(), |sim| {
        sim.with(|s| (s.pushes_left, s.lose_answer) = (Some(10), Some((ids::BKP_RESTORE_COMMIT, false))))
    });
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    ok(&call(&app, sid, &rx, 1, json!({"type": "network/restore", "backup": backup})));
    wait("refused", || link_keys(&app, sid, &rx)["state"] == "waiting");
    assert_eq!(link_keys(&app, sid, &rx)["written"], 10);
    let mut b = J::Null;
    wait("a backup between two attempts", || {
        b = call(&app, sid, &rx, 2, json!({"type": "network/backup"}));
        b["success"] == true
    });
    assert_eq!(keys_in(&b["result"], N), (N, 0));
    app.shutdown();
    r.sim.with(|s| s.pushes_left = None);
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    wait("the rest", || right(&r.sim.state(), N) == N);
    wait("done", || link_keys(&app, sid, &rx).is_null());
    assert_eq!(pushed(&r.sim.state()), 36, "no key twice");
    assert_eq!(keys_in(ok(&call(&app, sid, &rx, 3, json!({"type": "network/backup"}))), N), (N, 0));
    app.shutdown();
}

/// A table with too little room: the devices without a key are named, and
/// their keys stay in every backup. A device removed makes room for one.
#[test]
fn a_full_table_names_the_devices_that_lose_their_key() {
    const N: usize = 100;
    let backup = backup_of(N);
    let r = rig_with(Store::volatile(), |sim| sim.with(|s| s.table_capacity = 90));
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    ok(&call(&app, sid, &rx, 1, json!({"type": "network/restore", "backup": backup})));
    wait("the table is full", || link_keys(&app, sid, &rx)["state"] == "incomplete");
    let k = link_keys(&app, sid, &rx);
    assert_eq!((k["written"].as_u64(), k["total"].as_u64(), k["lost"].as_u64()), (Some(26), Some(36), Some(10)), "{k}");
    let named: Vec<&str> = k["lost_devices"].as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap()).collect();
    assert_eq!(named, (90..100).map(id).collect::<Vec<_>>());
    let b = ok(&call(&app, sid, &rx, 2, json!({"type": "network/backup"}))).clone();
    assert_eq!(keys_in(&b, N), (N, 0));
    wait("imported", || app.status().imported > 0);
    ok(&call(&app, sid, &rx, 3, json!({"type": "devices/remove", "device": id(3), "force": true})));
    wait("the free place is taken", || link_keys(&app, sid, &rx)["lost"] == 9);
    assert_eq!(right(&r.sim.state(), 91), 90, "device 90 took the place of device 3");
    app.shutdown();
}

/// A device that is paired again before its old key was written keeps the
/// new one; the old key goes to no backup.
#[test]
fn the_key_of_a_new_join_is_not_overwritten() {
    const N: usize = 70;
    let backup = backup_of(N);
    let r = rig_with(Store::volatile(), |sim| sim.with(|s| s.pushes_left = Some(0)));
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    ok(&call(&app, sid, &rx, 1, json!({"type": "network/restore", "backup": backup})));
    wait("refused", || link_keys(&app, sid, &rx)["state"] == "waiting");
    let join = |i: usize, join_type| {
        let ev = EvtDeviceJoined { nwk: 0x1000 + i as u16, ieee: Ieee(ieee(i)), parent_nwk: 0, join_type, capability: 0x80, decision: 0 };
        r.sim.inject_event(ids::EVT_DEVICE_JOINED, hub_ncp::driver::encode_body(&ev).unwrap());
    };
    // 66 paired anew, 67 rejoined with the key it has.
    join(66, 0);
    join(67, 1);
    wait("one key less", || link_keys(&app, sid, &rx)["total"] == 5);
    r.sim.with(|s| s.pushes_left = None);
    wait("the others", || link_keys(&app, sid, &rx).is_null());
    let s = r.sim.state();
    assert_eq!(right(&s, N), N - 1);
    assert!(!s.link_keys.iter().any(|k| k.0 == ieee(66)), "never written");
    assert_eq!(keys_in(ok(&call(&app, sid, &rx, 2, json!({"type": "network/backup"}))), N), (N - 1, 0));
    app.shutdown();
}

/// A key the radio never takes does not keep the others from it, and is
/// named after three tries. Once all are written a start of the hub reads
/// nothing.
#[test]
fn a_key_the_radio_refuses_does_not_hold_the_others() {
    const N: usize = 80;
    let backup = backup_of(N);
    let r = rig_with(Store::volatile(), |sim| sim.with(|s| s.refused_keys = vec![ieee(66)]));
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    ok(&call(&app, sid, &rx, 1, json!({"type": "network/restore", "backup": backup})));
    wait("given up", || link_keys(&app, sid, &rx)["state"] == "incomplete");
    assert_eq!(link_keys(&app, sid, &rx)["lost_devices"][0]["id"], id(66));
    assert_eq!((right(&r.sim.state(), N), pushed(&r.sim.state())), (N - 1, 15 + 3));
    app.shutdown();
    r.sim.with(|s| s.refused_keys.clear());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    wait("taken now", || right(&r.sim.state(), N) == N && link_keys(&app, sid, &rx).is_null());
    app.shutdown();
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    std::thread::sleep(Duration::from_millis(1500));
    let jobs = ok(&call(&app, sid, &rx, 1, json!({"type": "network/jobs"}))).clone();
    assert_eq!(jobs, json!({"running": [], "results": []}), "nothing to do");
    assert_eq!(keys_in(ok(&call(&app, sid, &rx, 2, json!({"type": "network/backup"}))), N), (N, 0));
    app.shutdown();
}

/// An NCP that stores the keys of a request with one write (capability bit
/// 28) gets eight at a time, and nothing is left to remember.
#[test]
fn an_ncp_with_batches_gets_eight_keys_a_write() {
    const N: usize = 256;
    let backup = backup_of(N);
    let r = rig_with(Store::volatile(), |sim| sim.with(|s| s.key_batches = true));
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    ok(&call(&app, sid, &rx, 1, json!({"type": "network/restore", "backup": backup})));
    wait("every key written", || link_keys(&app, sid, &rx).is_null());
    let s = r.sim.state();
    assert_eq!((right(&s, N), s.key_stores, pushed(&s)), (N, 24, 24));
    wait("the record is gone", || !r.ncp.store_state().kv.keys().any(|k| k.starts_with("bkp/keys")));
    app.shutdown();
}

/// Such an NCP whose flash fails takes none of the eight: they come again.
/// A device that got a new key there meanwhile, unheard by the hub, keeps
/// it, and is not called lost.
#[test]
fn a_batch_the_radio_cannot_store_is_written_again() {
    const N: usize = 88;
    let backup = backup_of(N);
    let r = rig_with(Store::volatile(), |sim| sim.with(|s| {
        (s.key_batches, s.failing_key_stores, s.rekeyed) = (true, 1, Some(ieee(80)));
    }));
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    ok(&call(&app, sid, &rx, 1, json!({"type": "network/restore", "backup": backup})));
    wait("the first try failed", || link_keys(&app, sid, &rx)["state"] == "waiting");
    let b = ok(&call(&app, sid, &rx, 2, json!({"type": "network/backup"}))).clone();
    assert_eq!(keys_in(&b, N), (N, 0));
    wait("every key written", || link_keys(&app, sid, &rx).is_null());
    let s = r.sim.state();
    assert_eq!((right(&s, N), s.key_stores), (N - 1, 3));
    assert!(s.link_keys.contains(&(ieee(80), [0xEE; 16])));

    app.shutdown();
}

/// An import of another hub's network takes the same way.
#[test]
fn an_import_writes_the_keys_the_restore_left() {
    const N: usize = 100;
    let backup = backup_of(N);
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    let doc = json!({
        "format": "zigbee-rs-hub/import", "version": 1, "source": {"kind": "z2m", "name": "Zigbee2MQTT"},
        "network": backup, "devices": [], "groups": [],
    });
    let done = ok(&call(&app, sid, &rx, 1, json!({"type": "network/import", "document": doc}))).clone();
    assert_eq!(done["network"]["link_keys"]["total"], 36, "{done}");
    wait("every key written", || right(&r.sim.state(), N) == N);
    app.shutdown();
}
