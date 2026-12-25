//! The hub's own Green Power sink (`host-gp`) on EZSP and ZNP NCPs, from
//! the frames on the air to the API.

use zigbee_gp::cluster::{CommissioningNotification, GppGpdLink, Notification, ProxyInfo, client_cmd, server_cmd};
use zigbee_gp::commissioning::{CommissioningPayload, CommissioningSecurity};
use zigbee_gp::types::{GpdId, KeyType, SecurityLevel};

use super::*;

const SRC: u32 = 0x0061_7C5E;
const GPD: &str = "gp:00617c5e";
const PROXY: u16 = 0x2B7A;
const GROUP: u16 = 0x0123;

/// A level 3 switch's frame through a proxy: the commissioning command,
/// else a press (Toggle).
fn heard(rig: &Rig, commissioning: Option<&[u8]>, frame_counter: u32) {
    command(rig, commissioning, frame_counter, 0x22);
}

fn command(rig: &Rig, commissioning: Option<&[u8]>, frame_counter: u32, command_id: u8) {
    let (gpd_id, mut b) = (GpdId::SrcId(SRC), [0; 128]);
    let proxy_info = ProxyInfo::Link { gpp_short: PROXY, link: GppGpdLink(0xE0) };
    let (id, n) = if let Some(payload) = commissioning {
        let n = CommissioningNotification {
            gpd_id,
            rx_after_tx: false,
            security_level: SecurityLevel::None,
            key_type: KeyType::NoKey,
            security_failed: None,
            bidirectional_cap: true,
            frame_counter,
            command_id: 0xE0,
            payload: Some(payload),
            proxy_info,
        };
        (server_cmd::COMMISSIONING_NOTIFICATION, n.encode(&mut b))
    } else {
        let n = Notification {
            gpd_id,
            also_unicast: false,
            also_derived_group: false,
            also_commissioned_group: true,
            security_level: SecurityLevel::Encrypted,
            key_type: KeyType::IndividualKey,
            rx_after_tx: false,
            tx_queue_full: false,
            bidirectional_cap: true,
            frame_counter,
            command_id,
            payload: Some(&[]),
            proxy_info,
        };
        (server_cmd::NOTIFICATION, n.encode(&mut b))
    };
    rig.link.indicate(&ApsIndication {
        src_nwk: PROXY,
        src_ieee: None,
        src_ep: 242,
        dst_ep: 242,
        group: commissioning.is_none().then_some(0x0B84),
        profile: 0xA1E0,
        cluster: 0x0021,
        payload: [&[0x11, 9, id][..], &b[..n.unwrap()]].concat(),
        lqi: 180,
        rssi: -50,
        last_hop: None,
        broadcast: false,
    });
}

fn commissioning() -> Vec<u8> {
    let p = CommissioningPayload {
        device_id: 0x02,
        mac_seq_num_capability: true,
        rx_on_capability: false,
        pan_id_request: false,
        security_key_request: false,
        fixed_location: false,
        security: Some(CommissioningSecurity {
            level: SecurityLevel::Encrypted,
            key_type: KeyType::IndividualKey,
            key: Some(([0x6E; 16], None)),
            outgoing_counter: Some(10),
        }),
        app_info: None,
    };
    let mut b = [0; 64];
    let n = p.encode(&mut b).unwrap();
    b[..n].to_vec()
}

/// GP commands broadcast, and On/Off commands to [`GROUP`], so far.
fn sent(rig: &Rig) -> (Vec<u8>, usize) {
    #[cfg(feature = "znp")]
    if let Some(sim) = &rig.znp {
        use hub_znp::types::addr_mode;
        return sim.ncp(|n| {
            let gp = n.sent().iter().filter(|d| d.cluster == 0x0021 && d.mode != addr_mode::GROUP);
            let presses = n.sent().iter().filter(|d| d.mode == addr_mode::GROUP && d.nwk == GROUP);
            (gp.map(|d| d.data[2]).collect(), presses.count())
        });
    }
    rig.ezsp.as_ref().unwrap().ncp(|n| {
        let (mut gp, mut presses) = (Vec::new(), 0);
        for m in n.sent() {
            match &m.command {
                Command::SendBroadcast { aps, message, .. } if aps.cluster_id == 0x0021 => gp.push(message[2]),
                Command::SendMulticast { aps, .. } if aps.group_id == GROUP => presses += 1,
                _ => {}
            }
        }
        (gp, presses)
    })
}

fn start(kind: Kind, flash: &SharedFlash) -> Rig {
    match kind {
        #[cfg(feature = "znp")]
        Kind::Znp => Rig::znp(znp_sim(true, 0xDD), flash.store()),
        _ => Rig::ezsp(ezsp_sim(true, 0xDD), flash.store()),
    }
}

/// The groups of the GP endpoint.
fn groups(rig: &Rig) -> Vec<u16> {
    #[cfg(feature = "znp")]
    if let Some(sim) = &rig.znp {
        return sim.ncp(|n| if n.running() { n.groups(242) } else { Vec::new() });
    }
    rig.link.groups()
}

#[test]
fn a_switch_pairs_with_the_hubs_sink_and_survives_a_restart_and_an_ncp_reset() {
    for kind in ALL.iter().copied().filter(|k| *k != Kind::Zrhp) {
        pairs_and_survives(kind);
    }
}

fn pairs_and_survives(kind: Kind) {
    let flash = SharedFlash::new();
    let rig = start(kind, &flash);
    let (sid, rx) = session(&rig.app);
    wait("Green Power offered", || {
        let hub = call(&rig.app, sid, &rx, 1, json!({"type": "hub/info"}));
        ok(&hub)["maintenance"].as_array().is_some_and(|m| m.contains(&json!("green_power")))
    });
    let devices = |app: &App, sid, rx: &_| {
        ok(&call(app, sid, rx, 2, json!({"type": "gp/devices/list"}))).as_array().unwrap().clone()
    };
    // Not with the window closed.
    heard(&rig, Some(&commissioning()), 1);
    // A round trip to the radio: the hub has the frame before the window
    // opens.
    ok(&call(&rig.app, sid, &rx, 5, json!({"type": "network/permit_join", "duration_s": 0})));
    ok(&call(&rig.app, sid, &rx, 3, json!({"type": "gp/commissioning/open", "duration_s": 60, "involve_proxies": true})));
    assert!(devices(&rig.app, sid, &rx).is_empty());
    heard(&rig, Some(&commissioning()), 2);
    wait("the switch", || devices(&rig.app, sid, &rx).len() == 1);
    // The radio is in the sink's group while there is something to hear.
    wait("the GP group joined", || groups(&rig).contains(&0x0B84));
    let d = &devices(&rig.app, sid, &rx)[0];
    assert_eq!((&d["id"], &d["security_level"]), (&json!(GPD), &json!(3)));
    assert!(d["sink"]["key"].is_null());
    wait("commissioning mode and the pairing broadcast", || {
        let gp = sent(&rig).0;
        gp.contains(&client_cmd::PROXY_COMMISSIONING_MODE) && gp.contains(&client_cmd::PAIRING)
    });
    let create = json!({"type": "gp/bindings/create", "gpd": GPD, "trigger": {"command_id": 0x22},
        "target": {"group": GROUP}, "action": {"cluster": 6, "command": 2, "payload": {"mode": "derived"}}});
    assert_eq!(ok(&call(&rig.app, sid, &rx, 4, create))["state"], "active");
    let press = |rig: &Rig, counter, runs| {
        let before = sent(rig).1;
        heard(rig, None, counter);
        if runs {
            wait("the press", || sent(rig).1 == before + 1);
        } else {
            thread::sleep(Duration::from_millis(300));
            assert_eq!(sent(rig).1, before, "counter {counter}");
        }
    };
    press(&rig, 11, true);
    press(&rig, 11, false);
    // The radio restarts: endpoint and group are set again.
    rig.link.reset_ncp();
    // Presses before the session is up again are lost.
    let (before, mut counter) = (sent(&rig).1, 11);
    wait(&format!("{kind:?}: a press after the reset"), || {
        counter += 1;
        heard(&rig, None, counter);
        thread::sleep(Duration::from_millis(100));
        sent(&rig).1 > before
    });
    wait("the GP group joined again", || groups(&rig).contains(&0x0B84));
    rig.finish();

    // The hub restarts, on the same radio network.
    let rig = start(kind, &flash);
    wait("the GP group joined", || groups(&rig).contains(&0x0B84));
    let (sid, rx) = session(&rig.app);
    wait("ready", || rig.app.status().network_up);
    press(&rig, counter, false);
    press(&rig, counter + 1, true);
    // Removed for good.
    ok(&call(&rig.app, sid, &rx, 5, json!({"type": "gp/devices/remove", "device": GPD, "send_remove": true})));
    wait("gone", || devices(&rig.app, sid, &rx).is_empty());
    press(&rig, counter + 2, false);
    assert!(!stored(&rig), "deleted before the answer");
    ok(&call(&rig.app, sid, &rx, 6, json!({"type": "gp/commissioning/close"})));
    wait("the group left", || !groups(&rig).contains(&0x0B84));
    rig.finish();
}

/// The switch's record is in the store.
fn stored(rig: &Rig) -> bool {
    kv::with(&*rig.kv, |s| s.get(&format!("dev/{GPD}")).is_some())
}

/// The switch as the API lists it.
fn listed(rig: &Rig, sid: u64, rx: &Receiver<String>) -> Option<J> {
    ok(&call(&rig.app, sid, rx, 2, json!({"type": "gp/devices/list"})))[0].as_object().map(|o| J::Object(o.clone()))
}

fn commission(rig: &Rig, sid: u64, rx: &Receiver<String>, counter: u32) {
    ok(&call(&rig.app, sid, rx, 3, json!({"type": "gp/commissioning/open", "duration_s": 60})));
    heard(rig, Some(&commissioning()), counter);
}

/// A press with this counter is accepted (`works`), or does nothing.
fn press(rig: &Rig, sid: u64, rx: &Receiver<String>, counter: u32, works: bool, at: &str) {
    if works {
        // Proxies send to the group, which the radio hears once it is in it.
        wait(&format!("{at}: the group"), || groups(rig).contains(&0x0B84));
    }
    heard(rig, None, counter);
    let taken = || listed(rig, sid, rx).is_some_and(|d| d["frame_counter"] == counter);
    if works {
        return wait(&format!("{at}: press {counter}"), taken);
    }
    thread::sleep(Duration::from_millis(300));
    assert!(!taken(), "{at}: press {counter}");
}

/// The power fails after `cut` more bytes were written to the flash, or the
/// store takes nothing any more (0): what was announced or answered is
/// there after the restart, what was not stored has not happened, and the
/// device and its pairing are both there or both gone.
#[test]
fn nothing_is_announced_before_it_is_stored() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Do {
        Pair,
        Remove,
        Leave,
        Clear,
    }
    let mut seen = [[0; 2]; 4];
    for what in [Do::Pair, Do::Remove, Do::Leave, Do::Clear] {
        for cut in [0, 5, 60, 200, 1_000] {
            let flash = SharedFlash::new();
            let rig = start(Kind::Ezsp, &flash);
            let (sid, rx) = session(&rig.app);
            wait("ready", || rig.app.status().network_up);
            let at = format!("{what:?} cut after {cut} bytes");
            if what != Do::Pair {
                commission(&rig, sid, &rx, 1);
                wait("paired", || listed(&rig, sid, &rx).is_some());
                press(&rig, sid, &rx, 11, true, &at);
                ok(&call(&rig.app, sid, &rx, 4, json!({"type": "gp/commissioning/close"})));
            } else {
                ok(&call(&rig.app, sid, &rx, 4, json!({"type": "gp/commissioning/open", "duration_s": 60})));
            }
            thread::sleep(Duration::from_millis(100));
            let pairings = |rig: &Rig| sent(rig).0.iter().filter(|c| **c == client_cmd::PAIRING).count();
            let before = pairings(&rig);
            flash.0.lock().unwrap().budget = Some(cut);
            let answered = |r: J| r["success"] == true;
            // The routers are told what the user is told.
            let announced = |told: bool| {
                if told {
                    return wait(&format!("{at}: announced"), || pairings(&rig) > before);
                }
                thread::sleep(Duration::from_millis(100));
                assert_eq!(pairings(&rig), before, "{at}: announced, and not so");
            };
            let told = match what {
                Do::Pair => {
                    heard(&rig, Some(&commissioning()), 1);
                    thread::sleep(Duration::from_millis(300));
                    let told = listed(&rig, sid, &rx).is_some();
                    announced(told);
                    told
                }
                Do::Remove => {
                    let told = answered(call(&rig.app, sid, &rx, 5, json!({"type": "devices/remove", "device": GPD})));
                    announced(told);
                    told
                }
                Do::Leave => {
                    command(&rig, None, 12, 0xE1);
                    thread::sleep(Duration::from_millis(300));
                    listed(&rig, sid, &rx).is_none()
                }
                Do::Clear => answered(call(&rig.app, sid, &rx, 5, json!({"type": "network/registry/clear", "confirm": true}))),
            };
            // A clear that stops half way has forgotten the devices here.
            if !told && matches!(what, Do::Remove | Do::Leave) {
                assert!(listed(&rig, sid, &rx).is_some(), "{at}: refused, and nothing changed");
            }
            rig.finish();
            flash.0.lock().unwrap().budget = None;

            let rig = start(Kind::Ezsp, &flash);
            let (sid, rx) = session(&rig.app);
            wait("ready again", || rig.app.status().network_up);
            thread::sleep(Duration::from_millis(100));
            let there = listed(&rig, sid, &rx);
            if told {
                assert_eq!(there.is_some(), what == Do::Pair, "{at}: told, so it is so");
            }
            if let Some(d) = &there {
                assert_eq!(d["warnings"], json!([]), "{at}");
            }
            // The device and its pairing.
            press(&rig, sid, &rx, 40, there.is_some(), &at);
            assert_eq!(stored(&rig), there.is_some(), "{at}");
            rig.finish();
            seen[what as usize][usize::from(told)] += 1;
        }
    }
    assert!(seen.iter().all(|s| s[0] > 0 && s[1] > 0), "each both ways: {seen:?}");
}

/// The settings are stored before the answer, and stay as they were when
/// they cannot be.
#[test]
fn settings_that_cannot_be_stored_are_refused() {
    let flash = SharedFlash::new();
    let rig = start(Kind::Ezsp, &flash);
    let (sid, rx) = session(&rig.app);
    wait("ready", || rig.app.status().network_up);
    let level = |rig: &Rig, sid, rx: &_| ok(&call(&rig.app, sid, rx, 2, json!({"type": "gp/config/get"})))["security_level"].clone();
    let set = |rig: &Rig, sid, rx: &_, n: u8| call(&rig.app, sid, rx, 3, json!({"type": "gp/config", "security_level": n}));
    assert_eq!(ok(&set(&rig, sid, &rx, 2))["security_level"], 2);
    flash.0.lock().unwrap().budget = Some(0);
    assert_eq!(set(&rig, sid, &rx, 0)["success"], false);
    assert_eq!(level(&rig, sid, &rx), 2);
    rig.finish();
    flash.0.lock().unwrap().budget = None;
    let rig = start(Kind::Ezsp, &flash);
    let (sid, rx) = session(&rig.app);
    assert_eq!(level(&rig, sid, &rx), 2);
    rig.finish();
}

/// The hub knows the switch, the sink has no pairing with it (it was the
/// zigbee-rs NCP's before, or came with a backup): it says so, does
/// nothing unsecured, and works again after a new commissioning.
#[test]
fn a_switch_the_sink_does_not_know_asks_for_a_new_commissioning() {
    let flash = SharedFlash::new();
    let warned = |rig: &Rig, sid, rx: &_| {
        let d = listed(rig, sid, rx)?;
        d["warnings"].as_array().map(|w| w.contains(&json!("gp_commission_again")))
    };
    let rig = start(Kind::Ezsp, &flash);
    let (sid, rx) = session(&rig.app);
    wait("ready", || rig.app.status().network_up);
    commission(&rig, sid, &rx, 1);
    wait("the switch, no warning", || warned(&rig, sid, &rx) == Some(false));
    rig.finish();
    // As a hub with a radio that has its own sink stores it.
    let key = format!("dev/{GPD}");
    let mut store = flash.store();
    let mut snapshot = hub_devices::record::decode(&store.kv_get(&key).unwrap()).unwrap();
    assert!(snapshot.gp.as_mut().unwrap().pairing.take().is_some());
    store.kv_put(&key, &hub_devices::record::encode(&snapshot)).unwrap();
    drop(store);

    let rig = start(Kind::Ezsp, &flash);
    let (sid, rx) = session(&rig.app);
    wait("the warning", || warned(&rig, sid, &rx) == Some(true));
    press(&rig, sid, &rx, 11, false, "no pairing");
    commission(&rig, sid, &rx, 2);
    wait("no warning any more", || warned(&rig, sid, &rx) == Some(false));
    press(&rig, sid, &rx, 12, true, "paired again");
    rig.finish();
}

/// Between radios without a sink the pairing goes with the hub's records. A
/// zigbee-rs radio has a sink of its own that does not know the switch: the
/// hub says so, and keeps its pairing for the way back.
#[test]
#[cfg(feature = "znp")]
fn the_pairing_stays_when_the_radio_changes() {
    let flash = SharedFlash::new();
    let rig = start(Kind::Ezsp, &flash);
    let (sid, rx) = session(&rig.app);
    wait("ready", || rig.app.status().network_up);
    commission(&rig, sid, &rx, 1);
    wait("paired", || listed(&rig, sid, &rx).is_some());
    press(&rig, sid, &rx, 11, true, "EZSP");
    rig.finish();
    let again = |rig: &Rig, sid, rx: &_| listed(rig, sid, rx).map(|d| d["warnings"].to_string().contains("gp_commission_again"));
    for (kind, counter) in [(Kind::Znp, 20), (Kind::Zrhp, 0), (Kind::Ezsp, 30)] {
        let rig = match kind {
            Kind::Zrhp => Rig::zrhp_with(flash.store(), true),
            k => start(k, &flash),
        };
        let (sid, rx) = session(&rig.app);
        ok(&call(&rig.app, sid, &rx, 4, json!({"type": "network/registry/adopt", "confirm": true})));
        let held = || !ok(&call(&rig.app, sid, &rx, 6, json!({"type": "network/info"})))["held"].is_null();
        wait(&format!("{kind:?} decided"), || rig.app.status().network_up || held());
        if !rig.app.status().network_up {
            ok(&call(&rig.app, sid, &rx, 5, json!({"type": "network/adopt", "confirm": "ADOPT"})));
        }
        wait(&format!("{kind:?} up"), || rig.app.status().network_up);
        wait(&format!("{kind:?}: the warning"), || again(&rig, sid, &rx) == Some(kind == Kind::Zrhp));
        if kind != Kind::Zrhp {
            press(&rig, sid, &rx, counter, true, &format!("{kind:?}"));
        }
        rig.finish();
    }
}

/// The sink takes the proxies' commands only: what a device answers to a
/// read of its Green Power cluster is the engine's.
#[test]
#[cfg(feature = "advanced")]
fn an_answer_from_the_green_power_endpoint_reaches_the_request() {
    let flash = SharedFlash::new();
    let mut rig = start(Kind::Ezsp, &flash);
    let devs = Arc::new(Mutex::new(vec![plug()]));
    rig.devices_shared(devs.clone(), Arc::new(Mutex::new(Vec::new())));
    let (sid, rx) = session(&rig.app);
    wait("ready", || rig.app.status().network_up);
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    ok(&call(&rig.app, sid, &rx, 3, json!({"type": "gp/commissioning/open", "duration_s": 60})));
    // Its answer comes from here, with the Green Power profile.
    devs.lock().unwrap().clear();
    let read = json!({"type": "zcl/read", "device": "zb:5a52530000000001", "endpoint": 242, "cluster": 0x21, "attributes": [0x10], "id": 4});
    rig.app.text(sid, read.to_string());
    let sent = || {
        rig.ezsp.as_ref().unwrap().ncp(|n| {
            n.sent().iter().find_map(|m| match &m.command {
                Command::SendUnicast { aps, message, .. } if aps.profile_id != 0 && aps.cluster_id == 0x0021 => Some(message[1]),
                _ => None,
            })
        })
    };
    wait("the read", || sent().is_some());
    rig.link.indicate(&ApsIndication {
        src_nwk: PLUG_NWK,
        src_ieee: None,
        src_ep: 242,
        dst_ep: 242,
        group: None,
        profile: 0xA1E0,
        cluster: 0x0021,
        payload: vec![0x18, sent().unwrap(), 0x01, 0x10, 0x00, 0x00, 0x20, 0x05],
        lqi: 180,
        rssi: -50,
        last_hop: None,
        broadcast: false,
    });
    let answer = loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).expect("the answer")).unwrap();
        if f["type"] == "result" && f["id"] == 4 {
            break f;
        }
    };
    assert_eq!(ok(&answer)["records"][0]["value"], 5, "{answer}");
    rig.finish();
}
