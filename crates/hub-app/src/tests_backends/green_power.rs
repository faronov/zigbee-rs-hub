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
            command_id: 0x22,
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
    wait("the GP group joined", || groups(&rig).contains(&0x0B84));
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
    assert!(groups(&rig).contains(&0x0B84));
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
    let left = || kv::with(&*rig.kv, |s| s.keys("gp/s/").len());
    wait("its record deleted", || left() == 0);
    rig.finish();
}

/// The hub knows the switch, the sink has no pairing with it (it was the
/// zigbee-rs NCP's before, or came with a backup): it says so, does
/// nothing unsecured, and works again after a new commissioning.
#[test]
fn a_switch_the_sink_does_not_know_asks_for_a_new_commissioning() {
    let flash = SharedFlash::new();
    let commission = |rig: &Rig, sid, rx: &_, counter| {
        let open = json!({"type": "gp/commissioning/open", "duration_s": 60});
        ok(&call(&rig.app, sid, rx, 3, open));
        heard(rig, Some(&commissioning()), counter);
    };
    let warned = |rig: &Rig, sid, rx: &_| {
        let l = call(&rig.app, sid, rx, 2, json!({"type": "gp/devices/list"}));
        let w = ok(&l)[0]["warnings"].clone();
        w.as_array().map(|w| w.contains(&json!("gp_commission_again")))
    };
    let rig = start(Kind::Ezsp, &flash);
    let (sid, rx) = session(&rig.app);
    wait("ready", || groups(&rig).contains(&0x0B84));
    commission(&rig, sid, &rx, 1);
    wait("the switch, no warning", || warned(&rig, sid, &rx) == Some(false));
    let key = format!("gp/s/{GPD}");
    let stored = |rig: &Rig| kv::with(&*rig.kv, |s| s.get(&key).is_some());
    wait("its record", || stored(&rig) && kv::with(&*rig.kv, |s| s.get(&format!("dev/{GPD}")).is_some()));
    rig.finish();
    let mut store = flash.store();
    store.kv_delete(&key).unwrap();
    drop(store);

    let rig = start(Kind::Ezsp, &flash);
    let (sid, rx) = session(&rig.app);
    wait("the warning", || warned(&rig, sid, &rx) == Some(true));
    commission(&rig, sid, &rx, 2);
    wait("no warning any more", || warned(&rig, sid, &rx) == Some(false));
    assert!(stored(&rig));
    rig.finish();
}
