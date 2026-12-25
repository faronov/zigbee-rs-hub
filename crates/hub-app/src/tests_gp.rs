//! Green Power bindings (device-support 13.8) in the host store: kept over
//! a restart of the hub, deleted with the binding, in the network's backup
//! and gone with the network's records.

use std::time::{Duration, Instant};

use hub_core::resources::WS_MAX_FRAME;
use hub_ncp::store::{MemFlash, Store};
use serde_json::{Value as J, json};
use zigbee_zrhp::codec::{Reader, Wire};
use zigbee_zrhp::msg::data::{ApsDataRequest, ApsDst};
use zigbee_zrhp::msg::{gp as wg, ids};
use zigbee_zrhp::records::{GpSinkRecord, GpdId, Record};

use crate::App;
use crate::tests::{Rig, T, call, cfg, form, ok, rig, session, stop};

const GPD: u32 = 0x00F4_0002;
const GROUP: u16 = 0x0123;
/// The first binding's record.
const RECORD: &str = "gpb/00000001";

fn wait(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < T, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn event<'a, W: Wire<'a>>(r: &Rig, id: u16, body: &W) {
    r.sim
        .inject_event(id, hub_ncp::driver::encode_body(body).unwrap());
}

fn commission(r: &Rig) {
    let record = GpSinkRecord {
        gpd_id: GpdId::SrcId(GPD),
        device_id: 0x02,
        communication_mode: 2,
        group: 0x0B84,
        assigned_alias: 0xFFFF,
        flags: 0,
        security_level: 0,
        key_type: 0,
        key: None,
        frame_counter: 1,
        groupcast_radius: 0,
    };
    let done = wg::EvtGpCommissioned {
        gpd_id: GpdId::SrcId(GPD),
        device_id: 0x02,
        flags: 0,
        record: Record::GpSink(record),
    };
    event(r, ids::EVT_GP_COMMISSIONED, &done);
}

/// Presses the switch; the On/Off commands the hub sends to the group.
fn press(r: &Rig, frame_counter: u32) {
    let sent = || {
        let st = r.sim.state();
        let to_group = |p: &Vec<u8>| {
            let a = ApsDataRequest::read(&mut Reader::new(p)).unwrap();
            a.dst == ApsDst::Group(GROUP) && a.cluster == 6 && a.asdu[2] == 0x02
        };
        st.aps.iter().filter(|p| to_group(p)).count()
    };
    let before = sent();
    let toggle = wg::EvtGpFrame {
        origin: 1,
        result: 1,
        gpd_id: GpdId::SrcId(GPD),
        device_id: 0x02,
        command_id: 0x22,
        frame_counter,
        security_level: 0,
        key_type: 0,
        flags: 0,
        proxy_nwk: 0xFFFF,
        gpp_gpd_link: 0,
        rssi: -40,
        lqi: 200,
        payload: zigbee_zrhp::codec::Bytes8(&[]),
    };
    event(r, ids::EVT_GP_FRAME, &toggle);
    wait("the group command", || sent() == before + 1);
}

fn stored(r: &Rig) -> bool {
    r.ncp.with_store(|s| s.kv_get(RECORD).is_some())
}

/// A hub with the switch, its API session.
struct Hub {
    app: App,
    sid: u64,
    rx: std::sync::mpsc::Receiver<String>,
    id: std::cell::Cell<u64>,
}

impl Hub {
    fn new(r: &Rig) -> Self {
        let app = App::start(r.ncp.clone(), cfg());
        assert!(app.wait(T, |s| s.endpoint_registered));
        let (sid, rx) = session(&app);
        Self { app, sid, rx, id: 1.into() }
    }

    /// On a new network, with the switch.
    fn formed(r: &Rig) -> Self {
        let h = Self::new(r);
        form(&h.app, h.sid, &h.rx, 17);
        commission(r);
        wait("the switch", || h.ok(json!({"type": "gp/devices/list"})).as_array().unwrap().len() == 1);
        h
    }

    fn call(&self, body: J) -> J {
        self.id.set(self.id.get() + 1);
        call(&self.app, self.sid, &self.rx, self.id.get(), body)
    }

    fn ok(&self, body: J) -> J {
        ok(&self.call(body)).clone()
    }

    fn refused(&self, body: J) -> String {
        let r = self.call(body);
        assert_eq!(r["success"], false, "{r}");
        r["error"]["message"].as_str().unwrap().to_string()
    }

    fn create(&self) -> J {
        self.ok(Self::wish())
    }

    fn create_refused(&self) -> String {
        self.refused(Self::wish())
    }

    fn wish() -> J {
        json!({"type": "gp/bindings/create", "gpd": format!("gp:{GPD:08x}"), "trigger": {"command_id": 0x22},
            "target": {"group": GROUP}, "action": {"cluster": 6, "command": 2, "payload": {"mode": "derived"}}})
    }

    fn list(&self) -> J {
        self.ok(json!({"type": "gp/bindings/list"}))
    }

    fn delete(&self, id: u32) {
        self.ok(json!({"type": "gp/bindings/delete", "binding": id}));
    }

    /// The hub's records in a backup taken now.
    fn backup(&self) -> (J, J) {
        let b = self.ok(json!({"type": "network/backup"}));
        let z = b["metadata"]["internal"]["zigbee_rs"].clone();
        (b, z)
    }
}

fn restore_of(mut backup: J, bindings: Option<J>) -> J {
    backup["devices"] = json!([]);
    let z = &mut backup["metadata"]["internal"]["zigbee_rs"];
    match bindings {
        Some(b) => z["gp_bindings"] = b,
        None => drop(z.as_object_mut().unwrap().remove("gp_bindings")),
    }
    json!({"type": "network/restore", "backup": backup, "force": true, "skip_backup": true})
}

fn memory() -> Rig {
    rig(Store::open(Box::new(MemFlash::new(32, 4096))).unwrap())
}

#[test]
fn gp_bindings_survive_a_restart_and_a_restore() {
    let r = memory();
    let h = Hub::formed(&r);
    let made = h.create();
    assert_eq!(
        (&made["id"], &made["executor"], &made["state"]),
        (&json!(1), &json!("hub"), &json!("active"))
    );
    assert!(stored(&r), "before the answer");
    press(&r, 10);
    let (backup, _) = h.backup();
    stop(&h.app);

    // A new process on the same store: the switch works at once, a new
    // binding gets a new ID.
    let h = Hub::new(&r);
    assert_eq!(h.list(), json!([made]));
    press(&r, 11);
    assert_eq!(h.create()["id"], 2);
    h.delete(2);
    h.delete(1);
    assert!(!stored(&r), "before the answer");

    // The backup brings it back, in effect once the network is up.
    let list = json!([h.backup().1["gp_bindings"].clone(), backup["metadata"]["internal"]["zigbee_rs"]["gp_bindings"].clone()]);
    assert_eq!((list[0].as_array().unwrap().len(), list[1].as_array().unwrap().len()), (0, 1));
    h.ok(restore_of(backup, Some(list[1].clone())));
    assert!(stored(&r), "stored with the answer");
    wait("the binding in effect", || h.list() == json!([made]));
    // IDs given out before the restore stay used.
    assert_eq!(h.create()["id"], 3);

    // Cleared records take it along: not written again for the next owner.
    h.ok(json!({"type": "network/registry/clear", "confirm": true}));
    assert_eq!(h.list(), json!([]));
    stop(&h.app);
    assert!(!stored(&r));
    r.ncp.shutdown();
    r.sim.stop();
}

/// A zigbee-rs radio that refuses to remove the switch, or is not there:
/// the switch and its binding stay, and work.
#[test]
fn a_removal_the_radio_does_not_take_keeps_the_bindings() {
    let r = memory();
    let h = Hub::formed(&r);
    let made = h.create();
    press(&r, 10);
    let device = format!("gp:{GPD:08x}");
    let removals = [json!({"type": "gp/devices/remove", "device": device}), json!({"type": "devices/remove", "device": device})];
    let kept = |at: &str| {
        assert!(stored(&r), "{at}");
        assert_eq!(h.list(), json!([made]), "{at}");
        assert_eq!(h.ok(json!({"type": "gp/devices/list"})).as_array().unwrap().len(), 1, "{at}");
    };
    r.sim.with(|s| s.refusals.push((ids::GP_SINK_REMOVE, zigbee_zrhp::types::Status::InvalidState)));
    for (n, removal) in removals.iter().enumerate() {
        h.refused(removal.clone());
        kept("refused");
        press(&r, 11 + n as u32);
    }
    // No answer: longer than a request of the tests waits.
    r.sim.with(|s| (s.refusals.clear(), s.stuck = true));
    let mut removal = removals[0].clone();
    removal["id"] = json!(900);
    h.app.text(h.sid, removal.to_string());
    let answer = loop {
        let f: J = serde_json::from_str(&h.rx.recv_timeout(6 * T).unwrap()).unwrap();
        if f["id"] == 900 {
            break f;
        }
    };
    assert_eq!(answer["success"], false, "{answer}");
    kept("no answer");
    r.sim.with(|s| s.stuck = false);
    wait("the switch removed", || h.call(removals[0].clone())["success"] == true);
    wait("the binding gone with it", || h.list() == json!([]) && !stored(&r));
    stop(&h.app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// The targets of waiting bindings are asked whatever brought the records:
/// here an adoption, long after the session came up.
#[test]
fn waiting_bindings_go_on_after_an_adoption() {
    use hub_coord::{BackendKind, OwnerTag};
    use hub_ncp::coord::owner::identity;
    let mem = crate::tests_baseline::SharedMem::new(32, 4096);
    let open = || Store::open(Box::new(mem.clone())).unwrap();
    let r = rig(open());
    let h = Hub::formed(&r);
    h.create();
    stop(&h.app);
    r.ncp.shutdown();
    r.sim.stop();
    // It waited when the hub stopped, and another coordinator ran since.
    let mut s = open();
    let mut b: J = serde_json::from_slice(&s.kv_get(RECORD).unwrap()).unwrap();
    b["state"] = "pending".into();
    s.kv_put(RECORD, b.to_string().as_bytes()).unwrap();
    let other = OwnerTag::new(BackendKind::Ezsp, identity(s.state()));
    s.kv_put(hub_store::OWNER_KEY, other.encode().as_bytes()).unwrap();
    let n = s.state().network.unwrap();
    let r = crate::tests::rig_with(s, |sim| {
        sim.with(|s| (s.network_state, s.pan_id, s.ext_pan_id, s.channel, s.key) = (2, n.pan_id, n.ext_pan_id, n.channel, n.network_key));
    });
    let h = Hub::new(&r);
    assert_eq!(h.list(), json!([]), "hidden");
    std::thread::sleep(Duration::from_millis(1500));
    h.ok(json!({"type": "network/registry/adopt", "confirm": true}));
    wait("the binding in effect", || h.list()[0]["state"] == "active");
    stop(&h.app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// A change the hub has confirmed is in the next backup, stored or not.
#[test]
fn a_backup_has_the_bindings_as_they_are() {
    let flash = crate::registry::tests::Shared::new();
    let r = rig(Store::open(Box::new(flash.clone())).unwrap());
    let h = Hub::formed(&r);
    let count = |z: &J| z["gp_bindings"].as_array().unwrap().len();
    flash.fail_writes(true);
    // What cannot be stored is not made, and a deletion says so.
    assert!(h.create_refused().contains("not made"));
    assert_eq!(count(&h.backup().1), 0);
    flash.fail_writes(false);
    let id = h.create()["id"].clone();
    flash.fail_writes(true);
    assert!(h.refused(json!({"type": "gp/bindings/delete", "binding": id})).contains("cannot be stored"));
    assert_eq!(count(&h.backup().1), 0);
    flash.fail_writes(false);

    // A record that cannot be read is named, its ID stays used.
    h.create();
    stop(&h.app);
    r.ncp.with_store(|s| s.kv_put("gpb/00000007", b"{").unwrap());
    let h = Hub::new(&r);
    let (file, z) = h.backup();
    assert_eq!((count(&z), &z["unreadable"]), (1, &json!(["gpb/00000007"])));
    assert_eq!(h.create()["id"], 8);
    // A restore replaces it with the others.
    h.ok(restore_of(file, Some(json!([]))));
    wait("the unreadable record deleted", || r.ncp.with_store(|s| s.kv_get("gpb/00000007").is_none()));
    assert!(h.backup().1.get("unreadable").is_none());
    stop(&h.app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// As many bindings as a hub holds go through its largest API frame, in
/// pieces; a damaged one is refused before anything is replaced.
#[test]
fn a_full_set_of_bindings_restores_in_pieces() {
    let r = memory();
    let h = Hub::formed(&r);
    let mut one = h.create();
    let (backup, z) = h.backup();
    one["target"] = json!({"group": GROUP, "members": [["zb:00124b0000000001", 1], ["zb:00124b0000000002", 1]]});
    let binding = |id: u32| {
        let mut b = one.clone();
        b["id"] = id.into();
        b
    };
    let all: Vec<J> = (1..=64).map(binding).collect();
    let whole = restore_of(backup.clone(), Some(json!(all)));
    assert!(whole.to_string().len() > WS_MAX_FRAME, "the test needs more than one frame");
    let send = |mut first: J, pieces: &[J]| -> J {
        first["more"] = true.into();
        assert!(first.to_string().len() < WS_MAX_FRAME);
        let mut last = h.call(first);
        for (i, p) in pieces.iter().enumerate() {
            if last["success"] != true {
                break;
            }
            let mut q = p.clone();
            q["type"] = "network/restore".into();
            q["more"] = (i + 1 < pieces.len()).into();
            assert!(q.to_string().len() < WS_MAX_FRAME);
            last = h.call(q);
        }
        last
    };
    let head = || restore_of(backup.clone(), None);
    let pieces = |l: &[J]| l.chunks(20).map(|c| json!({"gp_bindings": c})).collect::<Vec<_>>();

    // Refused, and the hub's own stay: one twice, one too many, one with
    // an unknown state, a list that is none.
    let mut twice = all.clone();
    twice[63] = binding(1);
    let mut many = all.clone();
    many.push(binding(65));
    let mut odd = all.clone();
    odd[40]["state"] = "actve".into();
    for (bad, why) in [(twice, "twice"), (many, "more than 64"), (odd, "gp_bindings[40]")] {
        let e = send(head(), &pieces(&bad));
        assert_eq!(e["success"], false);
        assert!(e["error"]["message"].as_str().unwrap().contains(why), "{e}");
    }
    assert!(h.refused(restore_of(backup.clone(), Some(json!({"1": one})))).contains("not a list"));
    assert!(h.refused(json!({"type": "network/restore", "gp_bindings": []})).contains("backup first"));
    assert_eq!(h.backup().1["gp_bindings"], z["gp_bindings"]);

    let done = send(head(), &pieces(&all));
    assert_eq!(done["success"], true, "{done}");
    assert_eq!(h.list().as_array().unwrap().len(), 64);
    // Groups travel the same way.
    let group = |i: u32| json!({"id": i, "name": format!("Group {i}"), "members": []});
    let groups: Vec<J> = (1..=30).map(group).collect();
    let done = send(head(), &[json!({"groups": groups[..15]}), json!({"groups": groups[15..]})]);
    assert_eq!(done["success"], true, "{done}");
    assert_eq!(h.ok(json!({"type": "groups/list"})).as_array().unwrap().len(), 30);
    // A file without bindings leaves the hub's.
    assert_eq!(h.list().as_array().unwrap().len(), 64);
    stop(&h.app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// Hubs up to 0.7.4 do not know the bindings and do not delete them with
/// the network's other records. After such a hub ran, they are not
/// restored (its sweep deletes the mark that is not its own record).
#[test]
fn bindings_do_not_come_back_after_an_older_hub_ran() {
    let r = memory();
    let h = Hub::formed(&r);
    h.create();
    wait("the record", || stored(&r));
    stop(&h.app);
    assert!(r.ncp.with_store(|s| s.kv_get("bnd/gp").is_some()));
    r.ncp.with_store(|s| s.kv_delete("bnd/gp").unwrap());
    let h = Hub::new(&r);
    assert_eq!(h.list(), json!([]));
    h.create();
    stop(&h.app);
    let h = Hub::new(&r);
    assert_eq!(h.list().as_array().unwrap().len(), 1, "only the new one");
    stop(&h.app);
    r.ncp.shutdown();
    r.sim.stop();
}
