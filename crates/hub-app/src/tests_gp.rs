//! Green Power bindings (device-support 13.8) in the host store: kept over
//! a restart of the hub, deleted with the binding, in the network's backup
//! and gone with the network's records.

use std::time::{Duration, Instant};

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

fn start(r: &Rig) -> App {
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    app
}

#[test]
fn gp_bindings_survive_a_restart_and_a_restore() {
    let flash: Box<dyn hub_ncp::store::Flash> = Box::new(MemFlash::new(32, 4096));
    let r = rig(Store::open(flash).unwrap());
    let app = start(&r);
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 17);
    commission(&r);
    let gpd = format!("gp:{GPD:08x}");
    let list = |app: &App, sid, rx: &_, id| {
        ok(&call(app, sid, rx, id, json!({"type": "gp/bindings/list"}))).clone()
    };
    let devices = |app: &App, sid, rx: &_| {
        let l = call(app, sid, rx, 90, json!({"type": "gp/devices/list"}));
        ok(&l).as_array().unwrap().len()
    };
    wait("the switch", || devices(&app, sid, &rx) == 1);
    let create = json!({"type": "gp/bindings/create", "gpd": gpd, "trigger": {"command_id": 0x22},
        "target": {"group": GROUP}, "action": {"cluster": 6, "command": 2, "payload": {"mode": "derived"}}});
    let made = ok(&call(&app, sid, &rx, 1, create.clone())).clone();
    assert_eq!(
        (&made["id"], &made["executor"], &made["state"]),
        (&json!(1), &json!("hub"), &json!("active"))
    );
    press(&r, 10);
    wait("the record", || stored(&r));
    let backup = ok(&call(&app, sid, &rx, 2, json!({"type": "network/backup"}))).clone();
    let in_backup = |b: &J| {
        b["metadata"]["internal"]["zigbee_rs"]["gp_bindings"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(in_backup(&backup), 1);
    stop(&app);

    // A new process on the same store: the switch works at once, a new
    // binding gets a new ID.
    let app = start(&r);
    let (sid, rx) = session(&app);
    assert_eq!(list(&app, sid, &rx, 1), json!([made]));
    press(&r, 11);
    assert_eq!(ok(&call(&app, sid, &rx, 2, create))["id"], 2);
    ok(&call(
        &app,
        sid,
        &rx,
        3,
        json!({"type": "gp/bindings/delete", "binding": 2}),
    ));
    ok(&call(
        &app,
        sid,
        &rx,
        4,
        json!({"type": "gp/bindings/delete", "binding": 1}),
    ));
    wait("the record deleted", || !stored(&r));

    // The backup brings it back.
    let mut head = backup;
    head["devices"] = json!([]);
    let restore =
        json!({"type": "network/restore", "backup": head, "force": true, "skip_backup": true});
    ok(&call(&app, sid, &rx, 5, restore));
    wait("the record restored", || stored(&r));
    assert_eq!(list(&app, sid, &rx, 6), json!([made]));

    // Cleared records take it along: not written again for the next owner.
    ok(&call(
        &app,
        sid,
        &rx,
        7,
        json!({"type": "network/registry/clear", "confirm": true}),
    ));
    assert_eq!(list(&app, sid, &rx, 8), json!([]));
    stop(&app);
    assert!(!stored(&r));
    r.ncp.shutdown();
    r.sim.stop();
}
