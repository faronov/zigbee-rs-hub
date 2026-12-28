//! Migration from Zigbee2MQTT or ZHA (`network/import/preview`,
//! `network/import`, `docs/migration.md`) on every backend: the network
//! restored from the source's backup, the devices from its records without
//! an interview, verified when they are heard from, configured again only
//! when the coordinator IEEE changed; refusals change nothing, a second
//! run over the same network changes nothing more.

use std::collections::BTreeMap;

use std::sync::atomic::AtomicUsize;

use hub_devices::hub::ApiError;

use super::*;

/// The imported network (Zigbee2MQTT's form, generated values): one router
/// on the coordinator's child table, with a unique link key.
fn network(coordinator: &str) -> J {
    json!({
        "metadata": {"format": "zigpy/open-coordinator-backup", "version": 1, "source": "zigbee-herdsman@3.2.0",
            "internal": {"date": "2026-11-20T10:00:00.000Z", "znpVersion": 2}},
        "stack_specific": {"zstack": {"tclk_seed": "77777777777777777777777777777777"}},
        "coordinator_ieee": coordinator, "pan_id": "1b2c", "extended_pan_id": "a1a1a1a1a1a1a1a1",
        "nwk_update_id": 0, "security_level": 5, "channel": 15, "channel_mask": [15],
        "network_key": {"key": "8899aabbccddeeff0011223344556677", "sequence_number": 0, "frame_counter": 5000},
        "devices": [{"nwk_address": "5a01", "ieee_address": "5a52530000000001", "is_child": true,
            "link_key": {"key": "0123456789abcdef0123456789abcdef", "tx_counter": 3, "rx_counter": 4}}]
    })
}

fn plug_entry() -> J {
    json!({"ieee": "0x5a52530000000001", "nwk": PLUG_NWK, "name": "Desk plug", "type": "router",
        "manufacturer": "zigbee-rs", "model": "SIM-PLUG", "manufacturer_code": 0x1234, "power_source": 1,
        "endpoints": [{"id": 1, "profile": 260, "device_id": 81, "in": [0, 3, 6], "out": []}]})
}

fn document(coordinator: &str) -> J {
    json!({
        "format": "zigbee-rs-hub/import", "version": 1,
        "source": {"kind": "z2m", "name": "Zigbee2MQTT 2.1.3"},
        "network": network(coordinator),
        "devices": [plug_entry(), {"ieee": "0x00000000017880ff", "nwk": 1, "type": "green_power", "name": "Remote"}],
        "groups": [{"id": 4097, "name": "Desk", "members": [{"ieee": "5a52530000000001", "ep": 1}]}]
    })
}

/// The coordinator IEEE of each simulated NCP (big-endian hex).
fn sim_ieee(kind: Kind) -> &'static str {
    match kind {
        Kind::Zrhp => "020100000000515a",
        Kind::Ezsp => "000b57fffe123456",
        #[cfg(feature = "znp")]
        Kind::Znp => "00124b00a1b2c3d4",
    }
}

const PLUG_ID: &str = "zb:5a52530000000001";

fn device(app: &App, sid: u64, rx: &Receiver<String>) -> J {
    call(
        app,
        sid,
        rx,
        70,
        json!({"type": "devices/get", "device": PLUG_ID}),
    )
}

fn zdo(answered: &Mutex<Vec<ApsRequest>>, cluster: u16) -> bool {
    answered
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.profile == 0 && r.cluster == cluster)
}

/// The same coordinator IEEE (the same radio, or an IEEE the new one
/// took): preview, refusals, the import, verification by the first
/// answer, and a second run that changes nothing.
#[test]
fn an_import_restores_the_network_and_the_devices_without_pairing() {
    for &kind in ALL {
        let mut rig = Rig::new(kind, true);
        let answered = Arc::new(Mutex::new(Vec::new()));
        rig.devices(vec![plug()], answered.clone());
        let (sid, rx) = session(&rig.app);
        wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
        let before = rig.tag().map(|t| t.ext_pan_id);
        let doc = document(sim_ieee(kind));

        let p = call(
            &rig.app,
            sid,
            &rx,
            1,
            json!({"type": "network/import/preview", "document": doc}),
        );
        let p = ok(&p).clone();
        let n = &p["network"];
        assert_eq!(
            (n["action"].as_str(), n["coordinator"].as_str()),
            (Some("restore"), Some("same")),
            "{kind:?}: {p}"
        );
        assert_eq!(
            (
                n["ext_pan_id"].as_str(),
                n["link_keys"].as_u64(),
                n["nwk_margin"].as_u64()
            ),
            (Some("a1a1a1a1a1a1a1a1"), Some(1), Some(1 << 20))
        );
        assert!(
            n["needs"].as_array().unwrap().contains(&json!("force")),
            "{kind:?}: {n}"
        );
        assert_eq!(p["restore_check"], "ok", "{kind:?}: {p}");
        assert_eq!(
            p["summary"],
            json!({"new": 1, "replace": 0, "keep": 0, "skip": 1}),
            "{kind:?}"
        );
        let rows = p["devices"].as_array().unwrap();
        assert_eq!(
            (rows[0]["status"].as_str(), rows[0]["name"].as_str()),
            (Some("new"), Some("Desk plug"))
        );
        assert!(
            rows[0]["entities"].as_u64().unwrap() >= 1,
            "{kind:?}: {rows:?}"
        );
        assert_eq!(
            (rows[1]["status"].as_str(), rows[1]["reason"].as_str()),
            (Some("skip"), Some("green_power"))
        );
        assert_eq!(p["groups"], 1);
        assert_eq!(
            rig.tag().map(|t| t.ext_pan_id),
            before,
            "{kind:?}: a preview changes nothing"
        );
        assert_eq!(device(&rig.app, sid, &rx)["error"]["code"], "not_found");

        let r = call(
            &rig.app,
            sid,
            &rx,
            2,
            json!({"type": "network/import", "document": doc}),
        );
        assert!(
            r["error"]["message"]
                .as_str()
                .unwrap()
                .contains("set force"),
            "{kind:?}: {r}"
        );
        let r = call(
            &rig.app,
            sid,
            &rx,
            3,
            json!({"type": "network/import", "document": doc, "force": true, "confirm": true}),
        );
        let res = ok(&r).clone();
        assert_eq!(res["network"]["action"], "restored", "{kind:?}: {res}");
        assert_eq!(
            res["devices"],
            json!({"new": 1, "replace": 0, "keep": 0, "skip": 1}),
            "{kind:?}"
        );
        assert_eq!(
            (
                res["coordinator_changed"].as_bool(),
                res["reconfigure"].as_bool()
            ),
            (Some(false), Some(false)),
            "{kind:?}: {res}"
        );
        assert_eq!(res["groups"], 1);
        assert_eq!(
            res["stored"], true,
            "{kind:?}: the devices went in once the registry was writable"
        );
        assert_eq!(res["previous_network_backed_up"], true);
        assert_eq!(
            res["previous_backup"]["ext_pan_id"].as_str().map(str::len),
            Some(16),
            "the replaced network's backup, summarised"
        );
        assert!(!r.to_string().contains("\"key\""), "{kind:?}: no keys in the answer: {r}");
        assert!(
            res["network"]["nwk_fc_start"].as_u64().unwrap() >= 5000 + (1 << 20),
            "{kind:?}: {res}"
        );
        if kind == Kind::Ezsp {
            assert_eq!(
                res["network"]["link_keys_on_ncp"], 1,
                "the unique link key in the NCP's key table"
            );
        }
        wait("the imported network owned", || {
            let i = info(&rig.app, sid, &rx);
            i["ext_pan_id"] == "a1a1a1a1a1a1a1a1" && i["registry"]["state"] == "owned"
        });
        assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some([0xA1; 8]));
        // At once, with its name and entities; verified by its answer to the probe.
        let d = device(&rig.app, sid, &rx);
        assert_eq!(ok(&d)["name"], "Desk plug", "{kind:?}: {d}");
        wait(&format!("{kind:?}: verified"), || {
            ok(&device(&rig.app, sid, &rx))["interview"] == "complete"
        });
        wait(&format!("{kind:?}: its state read"), || {
            state(&rig.app, sid, &rx, SWITCH) == json!(false)
        });
        assert!(
            !zdo(&answered, 0x0002),
            "{kind:?}: no interview (Node_Desc_req)"
        );
        assert!(
            !zdo(&answered, 0x0021),
            "{kind:?}: the same coordinator IEEE: no binds"
        );
        wait("stored", || {
            kv::with(&*rig.kv, |s| s.get(&format!("dev/{PLUG_ID}")).is_some())
        });
        let kept = call(
            &rig.app,
            sid,
            &rx,
            6,
            json!({"type": "network/backup/replaced"}),
        );
        assert_eq!(
            ok(&kept)["backup"]["extended_pan_id"],
            res["previous_backup"]["ext_pan_id"],
            "{kind:?}: kept before the leave"
        );
        let g = call(&rig.app, sid, &rx, 4, json!({"type": "groups/list"}));
        assert_eq!(ok(&g)[0]["name"], "Desk", "{kind:?}: {g}");
        assert_eq!(ok(&g)[0]["members"][0]["device"], PLUG_ID);

        // Again: the network runs already, the device is the hub's now.
        let r = call(
            &rig.app,
            sid,
            &rx,
            5,
            json!({"type": "network/import", "document": doc, "force": true, "confirm": true}),
        );
        let res = ok(&r).clone();
        assert_eq!(res["network"]["action"], "same", "{kind:?}: {res}");
        assert_eq!(
            res["devices"],
            json!({"new": 0, "replace": 0, "keep": 1, "skip": 1})
        );
        assert_eq!(
            (
                res["previous_network_backed_up"].as_bool(),
                res["groups"].as_u64()
            ),
            (Some(false), Some(0))
        );
        rig.finish();
    }
}

/// Another coordinator IEEE (a new radio that keeps its own): the devices
/// are configured again (binds to the new IEEE) once they answer.
#[test]
fn a_new_coordinator_ieee_configures_the_devices_again() {
    for &kind in ALL {
        let mut rig = Rig::new(kind, true);
        let answered = Arc::new(Mutex::new(Vec::new()));
        rig.devices(vec![plug()], answered.clone());
        let (sid, rx) = session(&rig.app);
        wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
        let doc = document("00124b0001020304");
        let p = ok(&call(
            &rig.app,
            sid,
            &rx,
            1,
            json!({"type": "network/import/preview", "document": doc, "allow_ieee_change": false}),
        ))
        .clone();
        assert_eq!(p["network"]["coordinator"], "differs", "{kind:?}: {p}");
        let req = json!({"type": "network/import", "document": doc, "force": true, "confirm": true, "allow_ieee_change": false});
        let res = ok(&call(&rig.app, sid, &rx, 2, req)).clone();
        assert_eq!(
            (
                res["coordinator_changed"].as_bool(),
                res["reconfigure"].as_bool()
            ),
            (Some(true), Some(true)),
            "{kind:?}: {res}"
        );
        wait(&format!("{kind:?}: bound to the new coordinator"), || {
            zdo(&answered, 0x0021)
        });
        wait(&format!("{kind:?}: verified"), || {
            ok(&device(&rig.app, sid, &rx))["interview"] == "complete"
        });
        assert!(
            !zdo(&answered, 0x0002),
            "{kind:?}: configured, not interviewed"
        );
        rig.finish();
    }
}

/// A large document goes in batches; the session that started it only;
/// refusals name what is missing and change nothing.
#[test]
fn imports_are_staged_in_batches_and_refused_clearly() {
    let rig = Rig::new(Kind::Zrhp, true);
    let (sid, rx) = session(&rig.app);
    let mut head = document(sim_ieee(Kind::Zrhp));
    head["devices"] = json!([]);
    head["network"]["devices"] = json!([]);
    let r = call(
        &rig.app,
        sid,
        &rx,
        1,
        json!({"type": "network/import/preview", "document": head, "more": true}),
    );
    assert_eq!(
        (
            ok(&r)["staged_devices"].as_u64(),
            ok(&r)["network"]["devices"].as_u64()
        ),
        (Some(0), Some(0)),
        "{r}"
    );
    // Another session cannot continue it.
    let (sid2, rx2) = session(&rig.app);
    let r = call(
        &rig.app,
        sid2,
        &rx2,
        2,
        json!({"type": "network/import/preview", "devices": [plug_entry()]}),
    );
    assert_eq!(r["error"]["code"], "busy", "{r}");
    let nd = network(sim_ieee(Kind::Zrhp))["devices"].clone();
    let r = call(
        &rig.app,
        sid,
        &rx,
        3,
        json!({"type": "network/import/preview", "network_devices": nd, "more": true}),
    );
    assert_eq!(ok(&r)["staged_devices"], 0);
    // A device without its short address takes the network part's.
    let mut e = plug_entry();
    e.as_object_mut().unwrap().remove("nwk");
    let r = call(
        &rig.app,
        sid,
        &rx,
        4,
        json!({"type": "network/import/preview", "devices": [e, plug_entry()]}),
    );
    let p = ok(&r);
    assert_eq!(
        p["summary"],
        json!({"new": 1, "replace": 0, "keep": 0, "skip": 1}),
        "the second one is a duplicate: {p}"
    );
    assert_eq!(p["network"]["devices"], 1);
    assert_eq!(p["devices"][1]["reason"], "duplicate");
    assert_eq!(p["devices"][0]["definition"], J::Null, "SIM-PLUG: generic");
    // The staging ended with that request.
    let r = call(
        &rig.app,
        sid,
        &rx,
        5,
        json!({"type": "network/import/preview", "devices": []}),
    );
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("send the document first"),
        "{r}"
    );

    let mut no_net = document(sim_ieee(Kind::Zrhp));
    no_net.as_object_mut().unwrap().remove("network");
    let r = call(
        &rig.app,
        sid,
        &rx,
        6,
        json!({"type": "network/import", "document": no_net}),
    );
    assert_eq!(r["error"]["code"], "network_required", "{r}");
    let r = call(
        &rig.app,
        sid,
        &rx,
        7,
        json!({"type": "network/import", "document": {"format": "zigbee2mqtt", "version": 1}}),
    );
    assert_eq!(r["error"]["code"], "invalid_value", "{r}");
    let mut bad_key = document(sim_ieee(Kind::Zrhp));
    bad_key["network"]["network_key"]["key"] = json!("00000000000000000000000000000000");
    let r = call(
        &rig.app,
        sid,
        &rx,
        8,
        json!({"type": "network/import", "document": bad_key, "force": true}),
    );
    assert_eq!(r["error"]["code"], "invalid_value", "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("network key"),
        "{r}"
    );
    let r = call(
        &rig.app,
        sid,
        &rx,
        9,
        json!({"type": "network/import", "document": document(sim_ieee(Kind::Zrhp)), "force": true, "reconfigure": "maybe"}),
    );
    assert_eq!(r["error"]["code"], "invalid_value", "{r}");
    assert_ne!(
        info(&rig.app, sid, &rx)["ext_pan_id"],
        "a1a1a1a1a1a1a1a1",
        "nothing changed"
    );
    rig.finish();
}

/// The preview resolves the definition an interview would have found
/// (the built-in examples: Philips SML001) from the imported fingerprint.
#[test]
fn the_preview_resolves_catalog_definitions() {
    let rig = Rig::new(Kind::Zrhp, true);
    let (sid, rx) = session(&rig.app);
    let mut doc = document(sim_ieee(Kind::Zrhp));
    doc["devices"] = json!([{"ieee": "0017880103334444", "nwk": 0x6003, "type": "end_device", "power_source": "Battery",
        "manufacturer": "Signify Netherlands B.V.", "model": "SML001", "manufacturer_code": 0x100B,
        "endpoints": [{"id": 1, "profile": 0xC05E, "device_id": 0x0850, "in": [0], "out": [6]},
                      {"id": 2, "profile": 260, "device_id": 0x0107, "in": [0, 1, 0x0406, 0x0400, 0x0402], "out": [25]}]}]);
    let p = ok(&call(
        &rig.app,
        sid,
        &rx,
        1,
        json!({"type": "network/import/preview", "document": doc}),
    ))
    .clone();
    let row = &p["devices"][0];
    assert_eq!(
        row["definition"],
        json!({"source": "catalog", "id": "philips/sml001"}),
        "{p}"
    );
    assert!(row["entities"].as_u64().unwrap() >= 3, "{row}");
    assert_eq!(
        (row["model"].as_str(), row["interview"].as_str()),
        (Some("9290012607"), Some("imported")),
        "the definition's model"
    );
    // Records of an interview the source did not finish: interviewed when
    // heard from (Zigbee2MQTT's FAILED interview: endpoints, no model;
    // `interviewed: false`).
    let mut no_model = plug_entry();
    no_model.as_object_mut().unwrap().remove("model");
    let mut unfinished = plug_entry();
    unfinished["ieee"] = json!("5a52530000000002");
    unfinished["interviewed"] = json!(false);
    doc["devices"] = json!([no_model, unfinished]);
    let p = ok(&call(
        &rig.app,
        sid,
        &rx,
        2,
        json!({"type": "network/import/preview", "document": doc}),
    ))
    .clone();
    for row in p["devices"].as_array().unwrap() {
        assert_eq!(row["interview"], "on_first_contact", "{row}");
    }
    rig.finish();
}

/// A hub without an API token never takes network keys.
#[test]
fn an_import_needs_an_api_token() {
    let r = crate::tests::rig(Store::volatile());
    let app = App::start(
        r.ncp.clone(),
        crate::AppConfig {
            api_token: String::new(),
            ..cfg()
        },
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let sid = app.connect(Box::new(tx)).unwrap();
    let _ = rx.recv_timeout(T).unwrap();
    app.text(sid, json!({"type": "auth", "token": ""}).to_string());
    let _ = rx.recv_timeout(T).unwrap();
    for ty in ["network/import/preview", "network/import"] {
        let r = call(
            &app,
            sid,
            &rx,
            1,
            json!({"type": ty, "document": document(sim_ieee(Kind::Zrhp))}),
        );
        assert_eq!(r["error"]["code"], "unauthorized", "{ty}: {r}");
    }
    app.shutdown();
    r.ncp.shutdown();
}

/// Resuming: the network was restored before (a run that ended before its
/// devices, or `network/restore`), and the hub interviews the NCP's devices
/// meanwhile; the import over the running network takes their records
/// instead, and `remove_missing` drops the replaced network's devices.
#[test]
fn an_import_over_the_restored_network_resumes_and_removes_what_it_does_not_list() {
    let mut rig = Rig::new(Kind::Ezsp, true);
    let answered = Arc::new(Mutex::new(Vec::new()));
    let other = SimDevice::new(
        0x5A52_5300_0000_0099,
        0x5A99,
        LogicalType::Router,
        true,
        0x1234,
    )
    .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0006], &[])
    .basic("zigbee-rs", "SIM-PLUG", 1);
    rig.devices(vec![plug(), other], answered.clone());
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    // A device of the network the import replaces.
    rig.link.join(0x5A52_5300_0000_0099, 0x5A99);
    wait("the old network's device", || {
        call(
            &rig.app,
            sid,
            &rx,
            1,
            json!({"type": "devices/get", "device": "zb:5a52530000000099"}),
        )["result"]["interview"]
            == "complete"
    });
    let doc = document(sim_ieee(Kind::Ezsp));
    ok(&call(
        &rig.app,
        sid,
        &rx,
        2,
        json!({"type": "network/restore", "backup": doc["network"], "force": true, "confirm": true}),
    ));
    wait("restored", || {
        info(&rig.app, sid, &rx)["registry"]["state"] == "owned"
    });
    // Its child table makes the plug known to the NCP: the hub interviews it.
    wait("the NCP's device interviewed", || {
        device(&rig.app, sid, &rx)["success"] == true
    });
    let p = ok(&call(
        &rig.app,
        sid,
        &rx,
        3,
        json!({"type": "network/import/preview", "document": doc}),
    ))
    .clone();
    assert_eq!(
        (p["network"]["action"].as_str(), p["restore_check"].as_str()),
        (Some("same"), Some("not_needed")),
        "{p}"
    );
    assert_eq!(p["not_imported"]["count"], 1, "{p}");
    assert_eq!(p["not_imported"]["devices"][0]["id"], "zb:5a52530000000099");
    let res = ok(&call(
        &rig.app,
        sid,
        &rx,
        4,
        json!({"type": "network/import", "document": doc, "remove_missing": true}),
    ))
    .clone();
    assert_eq!(res["network"]["action"], "same", "{res}");
    let d = &res["devices"];
    assert_eq!(
        d["new"].as_u64().unwrap() + d["replace"].as_u64().unwrap() + d["keep"].as_u64().unwrap(),
        1,
        "{res}"
    );
    assert_eq!(res["removed"], 1);
    let gone = call(
        &rig.app,
        sid,
        &rx,
        5,
        json!({"type": "devices/get", "device": "zb:5a52530000000099"}),
    );
    assert_eq!(gone["error"]["code"], "not_found");
    assert_eq!(ok(&device(&rig.app, sid, &rx))["name"], "Desk plug");
    rig.finish();
}

/// Forty devices in batches of ten: the answers carry each batch's rows,
/// the apply takes them all.
#[test]
fn many_devices_go_in_batches() {
    let rig = Rig::new(Kind::Zrhp, true);
    let (sid, rx) = session(&rig.app);
    let entry = |i: u64| {
        let mut e = plug_entry();
        e["ieee"] = json!(format!("{:016x}", 0x5A52_5300_0000_1000 + i));
        e["nwk"] = json!(0x6000 + i);
        e["name"] = json!(format!("Plug {i}"));
        e
    };
    let mut doc = document(sim_ieee(Kind::Zrhp));
    doc["devices"] = json!([]);
    let r = call(
        &rig.app,
        sid,
        &rx,
        1,
        json!({"type": "network/import", "document": doc, "force": true, "more": true}),
    );
    assert_eq!(ok(&r)["network"]["action"], "restore", "{r}");
    for b in 0..4u64 {
        let batch: Vec<J> = (0..10).map(|i| entry(b * 10 + i)).collect();
        let r = call(
            &rig.app,
            sid,
            &rx,
            2 + b,
            json!({"type": "network/import", "devices": batch, "more": b < 3}),
        );
        if b < 3 {
            assert_eq!(ok(&r)["staged_devices"], (b + 1) * 10, "{r}");
            assert_eq!(ok(&r)["devices"].as_array().map(Vec::len), Some(10));
        } else {
            assert_eq!(ok(&r)["devices"]["new"], 40, "{r}");
        }
    }
    let list = call(&rig.app, sid, &rx, 9, json!({"type": "devices/list"}));
    let list = ok(&list).as_array().unwrap().clone();
    assert_eq!(list.len(), 40);
    assert!(
        list.iter()
            .all(|d| d["interview"] == "imported" || d["interview"] == "complete"),
        "{list:?}"
    );
    rig.finish();
}

/// The operator's two confirmations are asked for one at a time: `force`
/// (the NCP runs another network) and `confirm` (the records are another
/// network's); either alone changes nothing.
#[test]
fn force_and_confirm_are_each_required() {
    let rig = Rig::new(Kind::Ezsp, true);
    let (sid, rx) = session(&rig.app);
    wait("owned", || {
        info(&rig.app, sid, &rx)["registry"]["state"] == "owned"
    });
    let doc = document(sim_ieee(Kind::Ezsp));
    let p = ok(&call(
        &rig.app,
        sid,
        &rx,
        1,
        json!({"type": "network/import/preview", "document": doc}),
    ))
    .clone();
    assert_eq!(p["network"]["needs"], json!(["force", "confirm"]), "{p}");
    let r = call(
        &rig.app,
        sid,
        &rx,
        2,
        json!({"type": "network/import", "document": doc, "force": true}),
    );
    assert_eq!(r["error"]["code"], "registry_read_only", "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("set confirm"),
        "{r}"
    );
    let r = call(
        &rig.app,
        sid,
        &rx,
        3,
        json!({"type": "network/import", "document": doc, "confirm": true}),
    );
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("set force"),
        "{r}"
    );
    assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some([0xDD; 8]));
    assert_eq!(device(&rig.app, sid, &rx)["error"]["code"], "not_found");
    rig.finish();
}

/// The NCP runs the imported network, but the records are foreign (theirs
/// has another key): the import refuses (its devices could not be stored)
/// until the operator adopts or clears them.
#[test]
fn foreign_records_on_the_imported_network_are_adopted_first() {
    let flash = SharedFlash::new();
    let rig = Rig::ezsp(ezsp_sim(true, 0xDD), flash.store());
    let (sid, rx) = session(&rig.app);
    wait("owned", || {
        info(&rig.app, sid, &rx)["registry"]["state"] == "owned"
    });
    let doc = document(sim_ieee(Kind::Ezsp));
    ok(&call(
        &rig.app,
        sid,
        &rx,
        1,
        json!({"type": "network/restore", "backup": doc["network"], "force": true, "confirm": true}),
    ));
    wait("restored", || {
        let i = info(&rig.app, sid, &rx);
        i["ext_pan_id"] == "a1a1a1a1a1a1a1a1" && i["registry"]["state"] == "owned"
    });
    let ncp = rig.ezsp.as_ref().unwrap().ncp(|n| n.config().clone());
    rig.finish();
    let mut s = flash.store();
    let tag = rekeyed_tag(&ncp);
    s.kv_put(OWNER_KEY, &tag).unwrap();
    drop(s);

    let rig = Rig::ezsp(ncp, flash.store());
    let (sid, rx) = session(&rig.app);
    wait("foreign", || {
        info(&rig.app, sid, &rx)["registry"]["state"] == "foreign"
    });
    let p = ok(&call(
        &rig.app,
        sid,
        &rx,
        2,
        json!({"type": "network/import/preview", "document": doc}),
    ))
    .clone();
    assert_eq!(p["network"]["action"], "same", "{p}");
    let r = call(
        &rig.app,
        sid,
        &rx,
        3,
        json!({"type": "network/import", "document": doc, "force": true, "confirm": true}),
    );
    assert_eq!(r["error"]["code"], "registry_read_only", "{r}");
    assert!(
        r["error"]["message"].as_str().unwrap().contains("adopt"),
        "{r}"
    );
    assert_eq!(device(&rig.app, sid, &rx)["error"]["code"], "not_found");
    assert_eq!(
        kv::with(&*rig.kv, |s| s.get(OWNER_KEY)),
        Some(tag),
        "the tag kept"
    );
    let a = call(
        &rig.app,
        sid,
        &rx,
        4,
        json!({"type": "network/registry/adopt", "confirm": true}),
    );
    assert_eq!(ok(&a)["registry"]["state"], "owned", "{a}");
    let res = ok(&call(
        &rig.app,
        sid,
        &rx,
        5,
        json!({"type": "network/import", "document": doc}),
    ))
    .clone();
    assert_eq!(
        (res["network"]["action"].as_str(), res["stored"].as_bool()),
        (Some("same"), Some(true)),
        "{res}"
    );
    wait("stored", || {
        kv::with(&*rig.kv, |s| s.get(&format!("dev/{PLUG_ID}")).is_some())
    });
    rig.finish();
}

/// Records closed at the start (another backend's): an import of another
/// network with `force` and `confirm` takes them; its devices go in after
/// the records the restore opened were loaded, and are stored at once
/// with the imported data.
#[test]
fn an_import_over_records_closed_at_the_start_stores_its_devices() {
    let flash = SharedFlash::new();
    let mut s = flash.store();
    s.kv_put(
        OWNER_KEY,
        OwnerTag::new(BackendKind::Zrhp, None).encode().as_bytes(),
    )
    .unwrap();
    drop(s);
    let rig = Rig::ezsp(ezsp_sim(true, 0xDD), flash.store());
    let (sid, rx) = session(&rig.app);
    wait("foreign", || {
        info(&rig.app, sid, &rx)["registry"]["state"] == "foreign"
    });
    let doc = document(sim_ieee(Kind::Ezsp));
    let res = ok(&call(
        &rig.app,
        sid,
        &rx,
        1,
        json!({"type": "network/import", "document": doc, "force": true, "confirm": true}),
    ))
    .clone();
    assert_eq!(
        (res["network"]["action"].as_str(), res["stored"].as_bool()),
        (Some("restored"), Some(true)),
        "{res}"
    );
    let rec = kv::with(&*rig.kv, |s| {
        s.get(&format!("dev/{PLUG_ID}"))
    })
    .expect("stored with the answer");
    assert!(
        String::from_utf8_lossy(&rec).contains("Desk plug"),
        "the imported record"
    );
    assert_eq!(ok(&device(&rig.app, sid, &rx))["name"], "Desk plug");
    rig.finish();
}

/// Holds the app thread (`test/stall`): what it should take waits.
struct Stall;

impl crate::RequestHook for Stall {
    fn prefix(&self) -> &'static str {
        "test/"
    }

    fn request(&mut self, _: &str, _: &J) -> Result<J, ApiError> {
        thread::sleep(Duration::from_secs(5));
        Ok(json!(true))
    }
}

/// ZRHP: a second apply while one runs is refused without ending the
/// first one's hold; an app thread that does not take the devices in time
/// ends the apply with `timeout` after the restore, and the import run
/// again over the restored network finishes it.
#[test]
fn an_apply_that_timed_out_after_the_restore_resumes() {
    let mut rig = Rig::new(Kind::Zrhp, true);
    let answered = Arc::new(Mutex::new(Vec::new()));
    rig.devices(vec![plug()], answered);
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    rig.app.add_hook(Box::new(Stall));
    let doc = document(sim_ieee(Kind::Zrhp));
    let apply = |id: u64| {
        json!({"type": "network/import", "id": id, "document": doc, "force": true, "confirm": true})
            .to_string()
    };
    rig.app.text(sid, apply(1));
    rig.app.text(sid, apply(2));
    rig.app
        .text(sid, json!({"type": "test/stall", "id": 3}).to_string());
    let mut answers = BTreeMap::new();
    while answers.len() < 3 {
        let f: J = serde_json::from_str(&rx.recv_timeout(T * 2).unwrap()).unwrap();
        if f["type"] == "result" {
            answers.insert(f["id"].as_u64().unwrap(), f);
        }
    }
    assert_eq!(answers[&2]["error"]["code"], "busy", "{}", answers[&2]);
    assert!(
        answers[&2]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("an import is being applied"),
        "{}",
        answers[&2]
    );
    assert_eq!(answers[&1]["error"]["code"], "timeout", "{}", answers[&1]);
    assert_eq!(
        answers[&1]["previous_backup"]["ext_pan_id"]
            .as_str()
            .map(str::len),
        Some(16),
        "the replaced network's backup is summarised in the error"
    );
    wait("the restored network owned", || {
        let i = info(&rig.app, sid, &rx);
        i["ext_pan_id"] == "a1a1a1a1a1a1a1a1" && i["registry"]["state"] == "owned"
    });
    let res = ok(&call(
        &rig.app,
        sid,
        &rx,
        4,
        json!({"type": "network/import", "document": doc}),
    ))
    .clone();
    assert_eq!(
        (res["network"]["action"].as_str(), res["stored"].as_bool()),
        (Some("same"), Some(true)),
        "{res}"
    );
    let d = &res["devices"];
    assert_eq!(
        d["new"].as_u64().unwrap() + d["replace"].as_u64().unwrap() + d["keep"].as_u64().unwrap(),
        1,
        "{res}"
    );
    assert_eq!(ok(&device(&rig.app, sid, &rx))["name"], "Desk plug");
    rig.finish();
}

/// A staging ends when its session closes, or after its TTL (3 s in
/// tests) without a request; meanwhile another session is told it runs.
#[test]
fn a_staging_ends_with_its_session_or_its_ttl() {
    let rig = Rig::new(Kind::Zrhp, true);
    let (a, rxa) = session(&rig.app);
    let (b, rxb) = session(&rig.app);
    let mut head = document(sim_ieee(Kind::Zrhp));
    head["devices"] = json!([]);
    let stage = |sid, rx: &Receiver<String>| {
        ok(&call(
            &rig.app,
            sid,
            rx,
            1,
            json!({"type": "network/import/preview", "document": head, "more": true}),
        ));
    };
    let probe = |sid, rx: &Receiver<String>| {
        call(
            &rig.app,
            sid,
            rx,
            2,
            json!({"type": "network/import/preview", "devices": [], "more": true}),
        )["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    stage(a, &rxa);
    let staged = Instant::now();
    assert_eq!(probe(b, &rxb), "busy");
    let r = call(
        &rig.app,
        b,
        &rxb,
        3,
        json!({"type": "network/import/preview", "document": head, "more": true}),
    );
    assert_eq!(
        r["error"]["code"], "busy",
        "not over another session's: {r}"
    );
    rig.app.disconnect(a);
    // Well before the TTL.
    while probe(b, &rxb) != "invalid_value" {
        assert!(
            staged.elapsed() < Duration::from_millis(1500),
            "dropped with its session"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let (c, rxc) = session(&rig.app);
    stage(c, &rxc);
    assert_eq!(probe(b, &rxb), "busy");
    wait("expired", || probe(b, &rxb) == "invalid_value");
    rig.finish();
}

/// The groups count in the staged bytes; at most 256 groups.
#[test]
fn imports_beyond_the_limits_are_refused() {
    let rig = Rig::new(Kind::Zrhp, true);
    let (sid, rx) = session(&rig.app);
    let mut head = document(sim_ieee(Kind::Zrhp));
    head["devices"] = json!([]);
    head["groups"] = json!([]);
    let group = |id: u64, members: u64| {
        json!({"id": id, "name": "Room", "members": (0..members)
            .map(|m| json!({"ieee": format!("{:016x}", 0x5A52_5300_0001_0000 + m), "ep": 1}))
            .collect::<Vec<_>>()})
    };
    let mut many = head.clone();
    many["groups"] = (1..=257).map(|i| group(i, 0)).collect();
    let r = call(
        &rig.app,
        sid,
        &rx,
        1,
        json!({"type": "network/import/preview", "document": many}),
    );
    assert_eq!(r["error"]["code"], "too_large", "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("256 groups"),
        "{r}"
    );
    ok(&call(
        &rig.app,
        sid,
        &rx,
        2,
        json!({"type": "network/import", "document": head, "force": true, "more": true}),
    ));
    let mut refused = None;
    for b in 0..5u64 {
        let groups: Vec<J> = (0..50).map(|i| group(1 + b * 50 + i, 40)).collect();
        let r = call(
            &rig.app,
            sid,
            &rx,
            3 + b,
            json!({"type": "network/import", "groups": groups, "more": true}),
        );
        if r["success"] == false {
            refused = Some((b, r));
            break;
        }
    }
    let (b, r) = refused.expect("refused");
    assert_eq!(r["error"]["code"], "too_large", "{r}");
    assert!(
        r["error"]["message"].as_str().unwrap().contains("KiB"),
        "{r}"
    );
    assert!(b >= 2, "about 140 groups of 40 members fit: {b}");
    assert_ne!(
        info(&rig.app, sid, &rx)["ext_pan_id"],
        "a1a1a1a1a1a1a1a1",
        "nothing changed"
    );
    rig.finish();
}

/// The NCP's child entry for `ieee`: its capability (EZSP: 0x8C rx-on,
/// 0x80 sleepy), or `None` without one.
fn ncp_child(rig: &Rig, ieee: u64) -> Option<u8> {
    if let Some(z) = &rig.zsim {
        return z.with(|s| {
            s.table_devices
                .iter()
                .find(|d| d.0 == ieee.to_le_bytes())
                .and_then(|d| d.2)
        });
    }
    rig.ezsp.as_ref().unwrap().ncp(|n| {
        n.config()
            .children
            .iter()
            .find(|c| c.eui64 == Eui64::from_u64(ieee))
            .map(|c| {
                if c.node_type.0 == hub_ezsp::ezsp::NodeType::END_DEVICE.0 {
                    0x8C
                } else {
                    0x80
                }
            })
    })
}

/// A router that joined through the coordinator, written with
/// `is_child: true` (zigbee-rs-hub 0.4.0 and earlier, Z-Stack files), is
/// restored without a child entry when it is known to be a router: by the
/// import document's device type, and on `network/restore` by the
/// registry. Restored as a sleepy child, its frames would wait for polls it
/// never sends. End devices stay children.
#[test]
fn a_router_marked_as_a_child_is_not_restored_as_one() {
    const SENSOR: u64 = 0x5A52_5300_0000_0002;
    for kind in BOTH {
        let mut rig = Rig::new(kind, true);
        rig.devices(vec![plug()], Arc::new(Mutex::new(Vec::new())));
        let (sid, rx) = session(&rig.app);
        wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
        let mut doc = document(sim_ieee(kind));
        doc["network"]["devices"]
            .as_array_mut()
            .unwrap()
            .push(json!({"nwk_address": "5a02", "ieee_address": "5a52530000000002", "is_child": true}));
        let net = doc["network"].clone();

        // The import: the plug's `type: "router"` wins over `is_child`.
        let r = call(
            &rig.app,
            sid,
            &rx,
            1,
            json!({"type": "network/import", "document": doc, "force": true, "confirm": true}),
        );
        assert_eq!(ok(&r)["network"]["children"], 1, "{kind:?}: {r}");
        assert_eq!(ncp_child(&rig, PLUG), None, "{kind:?}: the router");
        assert_eq!(ncp_child(&rig, SENSOR), Some(0x80), "{kind:?}: the end device");
        wait("the imported network owned", || {
            info(&rig.app, sid, &rx)["registry"]["state"] == "owned"
        });

        // A 0.4.0-style backup of the same network, restored: the registry
        // knows the plug as a router.
        let r = call(
            &rig.app,
            sid,
            &rx,
            2,
            json!({"type": "network/restore", "backup": net, "force": true}),
        );
        assert_eq!(ok(&r)["children"], 1, "{kind:?}: {r}");
        assert_eq!(ncp_child(&rig, PLUG), None, "{kind:?}: the router");
        assert_eq!(ncp_child(&rig, SENSOR), Some(0x80), "{kind:?}: the end device");
        rig.finish();
    }
}

/// An IKEA remote on group-only firmware that Zigbee2MQTT bound to its bind
/// group 901, imported into the running network (`same`: no new NCP
/// session) with the same coordinator IEEE (its configure taken as done):
/// the hub endpoint joins 0x0000 and 901 at once, so the remote's first
/// groupcast is heard.
#[test]
fn an_imported_old_ikea_remote_is_heard_through_its_bind_group() {
    const REMOTE: u64 = 0x5A52_5300_0000_0012;
    let remote = SimDevice::new(REMOTE, 0x5A12, LogicalType::EndDevice, false, 0x117C)
        .endpoint(1, 0x0104, 0x0820, &[0x0000, 0x0001, 0x0003, 0x1000], &[0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0019])
        .basic("IKEA of Sweden", "TRADFRI remote control", 3)
        .attr(1, 0x0000, 0x4000, TypedValue::new(ZclType::CHAR_STR, ZclValue::String("2.3.014".into())));
    let entry = json!({"ieee": "0x5a52530000000012", "nwk": 0x5A12, "name": "Remote", "type": "end_device",
        "manufacturer": "IKEA of Sweden", "model": "TRADFRI remote control", "manufacturer_code": 0x117C,
        "power_source": 3, "sw_build_id": "2.3.014",
        "endpoints": [{"id": 1, "profile": 260, "device_id": 0x0820, "in": [0, 1, 3, 4096], "out": [3, 4, 5, 6, 8, 25]}]});
    for kind in BOTH {
        let mut rig = Rig::new(kind, true);
        rig.devices(vec![plug(), remote.clone()], Arc::new(Mutex::new(Vec::new())));
        let (sid, rx) = session(&rig.app);
        let (esid, erx) = session(&rig.app);
        ok(&call(&rig.app, esid, &erx, 1, json!({"type": "subscribe", "topics": ["events"]})));
        wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
        let mut doc = document(sim_ieee(kind));
        let r = call(&rig.app, sid, &rx, 2, json!({"type": "network/import", "document": doc, "force": true, "confirm": true}));
        assert_eq!(ok(&r)["network"]["action"], "restored", "{kind:?}: {r}");
        wait("the imported network owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
        thread::sleep(Duration::from_millis(300));
        assert!(!rig.link.groups().contains(&901), "{kind:?}");

        doc["devices"].as_array_mut().unwrap().push(entry.clone());
        let r = call(&rig.app, sid, &rx, 3, json!({"type": "network/import", "document": doc, "force": true, "confirm": true}));
        let res = ok(&r).clone();
        assert_eq!((res["network"]["action"].as_str(), res["reconfigure"].as_bool()), (Some("same"), Some(false)), "{kind:?}: {res}");
        wait(&format!("{kind:?}: the hub endpoint in 0x0000 and 901"), || {
            let g = rig.link.groups();
            g.contains(&0) && g.contains(&901)
        });
        rig.link.indicate(&press(&remote, Some(901)));
        assert_eq!(next_event(&erx, "zb:5a52530000000012:1:action"), "toggle", "{kind:?}");
        rig.finish();
    }
}

/// ZRHP: a device imported from the NCP's tables while the records were
/// another backend's (never stored) belongs to the network an import
/// replaces: it is dropped before the import's forced registry flush, so
/// no record of it is written and it is not interviewed on the restored
/// network; the imported devices stay (#303).
#[test]
fn an_import_over_another_network_drops_its_ncp_imported_devices() {
    let r = crate::tests::rig(Store::volatile());
    let start = |r: &crate::tests::Rig| {
        let app = App::start(r.ncp.clone(), cfg());
        assert!(app.wait(T, |s| s.endpoint_registered));
        app
    };
    let app = start(&r);
    let (sid, rx) = session(&app);
    crate::tests::form(&app, sid, &rx, 17);
    app.shutdown();
    // The records became an EZSP stick's, the radio switched back: the
    // NCP still lists a child of its own network.
    r.ncp
        .with_store(|s| s.kv_put(OWNER_KEY, OwnerTag::new(BackendKind::Ezsp, None).encode().as_bytes()))
        .unwrap();
    let old: u64 = 0x00158d0001a2b3c4;
    r.sim.with(|s| s.table_devices = vec![(old.to_le_bytes(), 0x4C21, Some(0x80))]);
    let resumes = r.ncp.status().resumes;
    r.sim.reboot();
    assert!(r.ncp.wait_status(T, |s| s.resumes > resumes));
    let app = start(&r);
    assert!(app.wait(T, |s| s.imported == 1 && s.devices == 1), "{:?}", app.status());
    let (sid, rx) = session(&app);
    assert_eq!(info(&app, sid, &rx)["registry"]["state"], "foreign");
    let doc = document(sim_ieee(Kind::Zrhp));
    let res = ok(&call(
        &app,
        sid,
        &rx,
        1,
        json!({"type": "network/import", "document": doc, "force": true, "confirm": true}),
    ))
    .clone();
    assert_eq!(
        (res["network"]["action"].as_str(), res["stored"].as_bool()),
        (Some("restored"), Some(true)),
        "{res}"
    );
    let old_id = "zb:00158d0001a2b3c4";
    let gone = call(&app, sid, &rx, 2, json!({"type": "devices/get", "device": old_id}));
    assert_eq!(gone["error"]["code"], "not_found", "{gone}");
    assert_eq!(ok(&device(&app, sid, &rx))["name"], "Desk plug");
    thread::sleep(Duration::from_millis(2 * crate::registry::FLUSH_MS));
    assert_eq!(r.ncp.with_store(|s| s.kv_get(&format!("dev/{old_id}"))), None, "no record of it");
    assert!(r.ncp.with_store(|s| s.kv_get(&format!("dev/{PLUG_ID}"))).is_some());
    app.shutdown();
}

/// A client that takes `room` frames and then falls behind.
struct Behind {
    room: usize,
    closed: Arc<AtomicBool>,
}

impl crate::SessionSink for Behind {
    fn send(&mut self, _: &str) -> bool {
        self.room = self.room.saturating_sub(1);
        self.room > 0
    }
    fn close(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

/// Many devices in one import: the event queue stays short, a client gets
/// every device in the document's order, one that falls behind is closed
/// as ever, and the devices are stored.
#[test]
fn importing_many_devices_keeps_the_event_queue_short() {
    const N: u64 = 33;
    let rig = Rig::new(Kind::Zrhp, true);
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    let mut doc = document(sim_ieee(Kind::Zrhp));
    let ids: Vec<String> = (0..N).rev().map(|i| format!("5a525300000001{i:02x}")).collect();
    doc["devices"] = ids
        .iter()
        .enumerate()
        .map(|(i, ieee)| {
            let mut d = plug_entry();
            d["ieee"] = format!("0x{ieee}").into();
            d["nwk"] = (0x2000 + i).into();
            d["endpoints"][0]["in"] = json!([0, 3, 6, 0x0702, 0x0B04]);
            d
        })
        .collect();
    let member = |i: usize| json!({"ieee": ids[i], "ep": 1});
    doc["groups"] = json!([{"id": 4097, "name": "Desk", "members": [member(0), member(32)]}]);
    ok(&call(&rig.app, sid, &rx, 1, json!({"type": "subscribe", "topics": ["devices", "entities", "groups"]})));
    let closed = Arc::new(AtomicBool::new(false));
    let slow = rig.app.connect(Box::new(Behind { room: 20, closed: closed.clone() })).unwrap();
    rig.app.text(slow, json!({"type": "auth", "token": "secret"}).to_string());
    rig.app.text(slow, json!({"id": 1, "type": "subscribe", "topics": ["devices", "entities"]}).to_string());

    rig.app.text(sid, json!({"id": 2, "type": "network/import", "document": doc, "force": true, "confirm": true}).to_string());
    let mut events: Vec<J> = Vec::new();
    let res = loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T * 3).unwrap()).unwrap();
        match f["type"].as_str() {
            Some("result") if f["id"] == 2 => break ok(&f).clone(),
            _ => events.push(f["event"].clone()),
        }
    };
    assert_eq!((res["devices"]["new"].as_u64(), res["stored"].as_bool()), (Some(N), Some(true)), "{res}");
    // The rest of them, up to the answer of a request after the import.
    wait("told", || !rig.app.status().telling);
    rig.app.text(sid, json!({"id": 3, "type": "devices/list"}).to_string());
    let list = loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "result" && f["id"] == 3 {
            break ok(&f).as_array().unwrap().len();
        }
        events.push(f["event"].clone());
    };
    let of = |topic: &str| events.iter().filter(|e| e["topic"] == topic).collect::<Vec<_>>();
    let added: Vec<String> = of("device_added")
        .iter()
        .filter_map(|e| e["device"]["id"].as_str()?.strip_prefix("zb:").map(String::from))
        .collect();
    assert_eq!(added, ids, "in the document's order");
    assert!(list >= ids.len());
    assert!(of("entity_state").len() >= 2 * ids.len());
    let at = |t: &str| events.iter().rposition(|e| e["topic"] == t).unwrap();
    assert!(at("group_updated") > at("device_added"), "the group once its members are there");
    let peak = rig.app.status().events_peak;
    assert!(peak < 48, "{peak} events queued at once");
    assert!(closed.load(Ordering::SeqCst), "the client that fell behind");
    for i in &ids {
        assert!(kv::with(&*rig.kv, |s| s.get(&format!("dev/zb:{i}")).is_some()), "{i}");
    }
    rig.finish();
}

/// A WebSocket client: what it was sent and the network has not taken yet,
/// at most 16 KB, as `firmware/espapp` counts it.
struct Wire {
    frames: std::sync::mpsc::Sender<String>,
    backlog: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
    closed: Arc<AtomicBool>,
}

impl crate::SessionSink for Wire {
    fn send(&mut self, text: &str) -> bool {
        let n = self.backlog.fetch_add(text.len(), Ordering::SeqCst) + text.len();
        self.most.fetch_max(n, Ordering::SeqCst);
        n <= 16 * 1024 && self.frames.send(text.to_string()).is_ok()
    }
    fn pieces(&self) -> Option<crate::Pieces> {
        Some(crate::Pieces { size: 4096, backlog: 4096, held: 16 * 1024 })
    }
    fn backlog(&self) -> usize {
        self.backlog.load(Ordering::SeqCst)
    }
    fn send_piece(&mut self, text: String, _: bool, _: bool) -> bool {
        self.send(&text)
    }
    fn close(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

/// A load is told at the speed of its clients, and the hub goes on
/// meanwhile: requests are answered, an automation's delay ends in time, a
/// new subscription's snapshot follows. A client that reads too slowly is
/// dropped after some seconds, one that reads has never more than a batch
/// queued.
#[test]
fn a_load_is_told_as_fast_as_clients_read_while_the_hub_goes_on() {
    let rig = Rig::new(Kind::Zrhp, true);
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    let rule = json!({"id": "r", "triggers": [], "actions": [{"type": "delay", "s": 1}, {"type": "notify", "message": "x"}]});
    ok(&call(&rig.app, sid, &rx, 1, json!({"type": "automations/create", "rule": rule})));
    let connect = |drain: usize| {
        let (tx, frames) = std::sync::mpsc::channel();
        let (backlog, most, closed) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let id = rig.app.connect(Box::new(Wire { frames: tx, backlog: backlog.clone(), most: most.clone(), closed: closed.clone() })).unwrap();
        let stop = closed.clone();
        thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                backlog.fetch_sub(backlog.load(Ordering::SeqCst).min(drain), Ordering::SeqCst);
                thread::sleep(Duration::from_millis(2));
            }
        });
        rig.app.text(id, json!({"type": "auth", "token": "secret"}).to_string());
        rig.app.text(id, json!({"id": 1, "type": "subscribe", "topics": ["devices", "entities"]}).to_string());
        (frames, most, closed)
    };
    let (frames, most, closed) = connect(1000);
    // Some 6 KB a second of 120.
    let (_slowly, slow_most, slow) = connect(12);
    let mut doc = document(sim_ieee(Kind::Zrhp));
    doc["devices"] = (0..33u64)
        .map(|i| {
            let mut d = plug_entry();
            d["ieee"] = format!("0x5a525300000001{i:02x}").into();
            d["nwk"] = (0x2000 + i).into();
            d["endpoints"][0]["in"] = json!([0, 3, 6, 0x0702, 0x0B04]);
            d
        })
        .collect();
    ok(&call(&rig.app, sid, &rx, 2, json!({"type": "network/import", "document": doc, "force": true, "confirm": true})));
    let t = std::time::Instant::now();
    let telling = || rig.app.status().telling;
    assert!(telling());
    ok(&call(&rig.app, sid, &rx, 3, json!({"type": "automations/run", "automation": "r"})));
    let (late, ..) = connect(1000);
    let mut answers = 0;
    loop {
        let l = ok(&call(&rig.app, sid, &rx, 4, json!({"type": "automations/list"}))).clone();
        answers += 1;
        if l["rules"][0]["runs"] == 1 && l["rules"][0]["running"] == false {
            break;
        }
        assert!(t.elapsed() < T, "{l}");
        thread::sleep(Duration::from_millis(20));
    }
    // Some fifty in its second; one a batch if the hub waited itself.
    assert!(telling() && answers > 8, "{answers} answers in {:?}", t.elapsed());
    assert!(!slow.load(Ordering::SeqCst));
    wait("told", || !telling());
    assert!(slow.load(Ordering::SeqCst), "it is behind: dropped");
    assert!(!closed.load(Ordering::SeqCst));
    let (added, bytes) = frames.try_iter().fold((0, 0), |(n, b), f| {
        (n + usize::from(f.contains("\"device_added\"") && f.contains("Desk plug")), b + f.len())
    });
    assert_eq!(added, 33);
    let (most, slow_most) = (most.load(Ordering::SeqCst), slow_most.load(Ordering::SeqCst));
    assert!(bytes > 60 * 1024 && most.max(slow_most) < 8 * 1024, "{most} and {slow_most} B queued at once of {bytes}");
    // Subscribed meanwhile: the answer at once, then everything, once.
    let late: Vec<String> = std::iter::from_fn(|| late.recv_timeout(Duration::from_secs(1)).ok()).collect();
    let snapshot = late.iter().position(|f| f.contains("\"snapshot\"")).unwrap();
    assert!(late[..snapshot].iter().all(|f| !f.contains("\"event\"")), "{:?}", &late[..snapshot]);
    let text = late[snapshot..].concat();
    assert!(text.matches("5a525300000001").count() > 33, "{} B", text.len());
    assert!(!text.contains("\"device_added\""), "told twice");
    closed.store(true, Ordering::SeqCst);
    rig.finish();
}

/// An import cut after the radio took the imported network's identity
/// (formed, not yet verified): the radio runs that network, but the retry
/// restores it again instead of taking it as the same one, and then the
/// marker is gone.
#[test]
fn ezsp_an_import_after_an_interrupted_one_restores_the_radio_again() {
    // It does not name the plug of the hub's network.
    let mut doc = document(sim_ieee(Kind::Ezsp));
    doc["devices"][0]["ieee"] = json!("0x5a52530000000077");
    (doc["network"]["devices"], doc["groups"]) = (json!([]), json!([]));
    let req = json!({"type": "network/import", "document": doc, "force": true, "confirm": true, "skip_backup": true});
    let whole = {
        let rig = Rig::new(Kind::Ezsp, true);
        let (sid, rx) = session(&rig.app);
        let before = rig.radio_commands();
        ok(&call_long(&rig.app, sid, &rx, 1, req.clone()));
        let n = rig.radio_commands() - before;
        rig.finish();
        n as u32
    };
    // From the end of the radio's part back: the first cut after which the
    // radio runs the imported network.
    let mut seen = false;
    for k in (whole / 2..whole)
        .rev()
        .step_by((whole as usize / 16).max(1))
    {
        let mut rig = Rig::new(Kind::Ezsp, true);
        rig.devices(vec![plug()], Arc::new(Mutex::new(Vec::new())));
        let (sid, rx) = session(&rig.app);
        wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
        rig.link.join(PLUG, PLUG_NWK);
        wait("the plug interviewed", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
        rig.cut_after(k);
        if call_long(&rig.app, sid, &rx, 2, req.clone())["success"] == true {
            rig.finish();
            continue;
        }
        rig.power_cycle();
        let mut i = J::Null;
        let up = (0..100).any(|_| {
            thread::sleep(Duration::from_millis(100));
            i = info(&rig.app, sid, &rx);
            i["state"] == "up" && i["ext_pan_id"] == "a1a1a1a1a1a1a1a1"
        });
        if !up {
            rig.finish();
            continue;
        }
        assert_eq!(i["restore_pending"]["kind"], "import", "cut after {k}: {i}");
        let r = call_long(&rig.app, sid, &rx, 3, req.clone());
        assert_eq!(
            ok(&r)["network"]["action"],
            "restored",
            "cut after {k}: {r}"
        );
        wait("the restored network owned", || {
            info(&rig.app, sid, &rx)["ownership"] == "owned"
        });
        assert!(info(&rig.app, sid, &rx).get("restore_pending").is_none());
        let plug = device(&rig.app, sid, &rx);
        assert!(ok(&plug)["nwk"].is_null(), "not in this network: {plug}");
        rig.finish();
        seen = true;
        break;
    }
    assert!(seen, "no cut left the radio on the imported network");
}

/// A radio that cannot keep a link key: the preview says so, the import (and
/// a restore) wait for `confirm_fewer_keys`, and the answer names the device.
/// The backup that has the key stays beside newer ones without it.
#[test]
fn a_radio_without_room_for_a_key_has_to_be_accepted() {
    let room = |n| move |ncp: &hub_ncp::sim::SimNcp| ncp.with(|s| s.restore_link_keys = Some(n));
    let mut rig = Rig::zrhp_prepared(Store::volatile(), true, room(0));
    rig.devices(vec![plug()], Arc::default());
    let name = plug_entry()["name"].clone();
    let ncp = rig.zsim.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    let ask = |id, req: J| call(&rig.app, sid, &rx, id, req);
    let doc = document(sim_ieee(Kind::Zrhp));
    let refused = |message: &J| {
        let m = message.as_str().unwrap_or("not refused");
        assert!(m.contains("only 0 of the backup's 1 devices") && m.contains("set confirm_fewer_keys ") && !m.contains("0.1.14"), "{m}");
    };
    let p = ask(1, json!({"type": "network/import/preview", "document": doc}));
    refused(&ok(&p)["restore_check"]["message"]);
    let before = ncp.state().ext_pan_id;
    refused(&ask(2, json!({"type": "network/import", "document": doc, "force": true, "confirm": true}))["error"]["message"]);
    assert_eq!(ncp.state().ext_pan_id, before, "nothing was changed");

    let import = json!({"type": "network/import", "document": doc, "force": true, "confirm": true, "confirm_fewer_keys": true});
    let r = ask(3, import);
    let left = &ok(&r)["network"]["devices_without_key"];
    let id = &left["devices"][0]["id"];
    assert_eq!((left["count"].as_u64(), id.as_str()), (Some(1), Some(format!("zb:{PLUG:016x}").as_str())));
    assert_eq!(left["devices"][0]["name"], name, "a device the hub did not know before");
    wait("the imported network owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");

    let last = |id, fuller: bool| ok(&ask(id, json!({"type": "network/backup/last", "fuller": fuller})))["backup"].clone();
    let backup = |id| ok(&ask(id, json!({"type": "network/backup"}))).clone();
    // Paired again, on a radio that has room now.
    ncp.with(|s| {
        s.table_devices = vec![(PLUG.to_le_bytes(), PLUG_NWK, None)];
        s.link_keys = vec![(PLUG.to_le_bytes(), [0x42; 16])];
    });
    let with_key = backup(4);
    assert_eq!(last(5, true), J::Null);
    refused(&ask(6, json!({"type": "network/restore", "backup": with_key, "force": true}))["error"]["message"]);
    let r = ask(7, json!({"type": "network/restore", "backup": with_key, "force": true, "confirm_fewer_keys": true}));
    let left = &ok(&r)["devices_without_key"];
    assert_eq!((left["count"].as_u64(), left["devices"][0]["name"].as_str()), (Some(1), Some("Desk plug")));
    wait("the restored network owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    let without = backup(8);
    assert_eq!(last(9, false), without);
    let key = |b: &J| b["devices"][0]["link_key"]["key"].clone();
    assert_eq!((key(&without), key(&last(10, true))), (J::Null, key(&with_key)));
    rig.finish();
}

/// An EmberZNet network's file has the root its radio makes the link keys
/// from and names no device (Zigbee2MQTT). A Z-Stack radio cannot use the
/// root: the import counts and names the document's devices, a restore those
/// of the registry; a hub that knows none asks all the same.
#[cfg(feature = "znp")]
#[test]
fn an_emberznet_files_link_keys_are_asked_about_on_z_stack() {
    let mut doc = document(sim_ieee(Kind::Znp));
    doc["network"]["stack_specific"] = json!({"ezsp": {"hashed_tclk": "5b".repeat(16)}});
    doc["network"]["devices"] = json!([]);
    let file = doc["network"].clone();
    let asks = |message: &J, says: &str| {
        let m = message.as_str().unwrap_or("not refused");
        assert!(m.contains(says) && m.contains("root key") && m.contains("set confirm_fewer_keys "), "{m}");
    };
    let one = "only 0 of the backup's 1 devices";
    let left = |r: &J| (r["count"].as_u64(), r["devices"][0]["name"].as_str().map(str::to_string));

    let mut rig = Rig::new(Kind::Znp, true);
    rig.devices(vec![plug()], Arc::default());
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    let ask = |id, req: J| call(&rig.app, sid, &rx, id, req);
    let p = ask(1, json!({"type": "network/import/preview", "document": doc}));
    asks(&ok(&p)["restore_check"]["message"], one);
    let mut import = json!({"type": "network/import", "document": doc, "force": true, "confirm": true});
    asks(&ask(2, import.clone())["error"]["message"], one);
    import["confirm_fewer_keys"] = true.into();
    let r = ask(3, import);
    assert_eq!(left(&ok(&r)["network"]["devices_without_key"]), (Some(1), Some("Desk plug".into())));
    wait("the imported network owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    let mut restore = json!({"type": "network/restore", "backup": file, "force": true});
    asks(&ask(4, restore.clone())["error"]["message"], one);
    restore["confirm_fewer_keys"] = true.into();
    let r = ask(5, restore.clone());
    assert_eq!(left(&ok(&r)["devices_without_key"]), (Some(1), Some("Desk plug".into())));
    rig.finish();

    // More devices than the stick has slots for addresses: all are named.
    let mut stick = znp_sim(true, 0xDD);
    stick.addr_mgr = 2;
    let rig = Rig::znp(stick, Store::volatile());
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    for i in 2..=5 {
        let mut d = plug_entry();
        d["ieee"] = format!("0x5a5253000000000{i}").into();
        d["nwk"] = (0x6000 + i).into();
        doc["devices"].as_array_mut().unwrap().push(d);
    }
    let import = json!({"type": "network/import", "document": doc, "force": true, "confirm": true, "confirm_fewer_keys": true});
    let r = call(&rig.app, sid, &rx, 1, import);
    let left = &ok(&r)["network"]["devices_without_key"];
    assert_eq!((left["count"].as_u64(), left["devices"].as_array().map(Vec::len)), (Some(5), Some(5)));
    rig.finish();

    let rig = Rig::new(Kind::Znp, false);
    let (sid, rx) = session(&rig.app);
    wait("ready", || info(&rig.app, sid, &rx)["session"] == "ready");
    let r = call(&rig.app, sid, &rx, 1, json!({"type": "network/restore", "backup": file}));
    asks(&r["error"]["message"], "does not name them");
    rig.finish();
}
