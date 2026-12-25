//! The heap that groups, scenes and bindings may take together
//! ([`HubConfig::groups_bytes`], the hubs without PSRAM).

use serde_json::{Value as J, json};

use super::heap::blocks;
use super::*;
use crate::hub::ApiError;
use crate::testutil::sim::{Sim, SimDevice};
use crate::zcl::{TypedValue, ZclType, ZclValue};
use crate::zdo::LogicalType;

fn ieee(i: u64) -> u64 {
    0x5A52_5300_0003_0000 | i
}

fn id(i: u64) -> String {
    format!("zb:{:016x}", ieee(i))
}

/// `n` colour lights.
fn network(n: u64, bytes: Option<usize>) -> (Hub<MockTransport>, Sim) {
    let mut hub = hub_with(&[]);
    hub.cfg.groups_bytes = bytes;
    let mut sim = Sim::default();
    for i in 0..n {
        let mut d = SimDevice::new(
            ieee(i),
            0x1000 + i as u16,
            LogicalType::Router,
            true,
            0x1234,
        )
        .endpoint(1, 0x0104, 0x010D, &[0, 3, 4, 5, 6, 8, 0x0300], &[])
        .basic("ACME", "SIM", 1);
        d.group_capacity = 64;
        sim.devices.push(d);
        sim.join(&mut hub, ieee(i), T0 + i);
    }
    settle(&mut hub, &mut sim, T0 + 1000);
    // A light is there once it reported: its groups have entities.
    for i in 0..n {
        let on = TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(i % 2 == 0)));
        let level = TypedValue::uint(ZclType::U8, 120);
        let d = sim.dev(ieee(i));
        hub.on_aps_indication(d.report(1, 6, None, &[(0, on)]), T0 + 5000);
        let d = sim.dev(ieee(i));
        hub.on_aps_indication(d.report(1, 8, None, &[(0, level)]), T0 + 5000);
    }
    settle(&mut hub, &mut sim, T0 + 6000);
    (hub, sim)
}

fn settle(hub: &mut Hub<MockTransport>, sim: &mut Sim, from: u64) {
    for s in 0..5 {
        hub.tick(from + s * 1000);
        sim.run(hub, from + s * 1000);
    }
    hub.drain_events();
}

fn bind(i: u64, clusters: &[u16], group: u16) -> J {
    json!({"device": id(i), "endpoint": 1, "clusters": clusters, "target": {"group": group}})
}

/// Adds groups of 6 until one is refused: how many members, the refusal.
fn fill(hub: &mut Hub<MockTransport>, sim: &mut Sim) -> (usize, ApiError) {
    let mut members = 0;
    for g in 1..200u16 {
        let now = T0 + 10_000 * u64::from(g);
        let name = format!("Living room {g}");
        let mut added = hub.group_create(&name, Some(g), false, now);
        for i in 0..6 {
            if added.is_ok() {
                added = hub.group_add_member(g, &id(i), 1, now);
                members += usize::from(added.is_ok());
            }
        }
        settle(hub, sim, now);
        if let Err(e) = added {
            return (members, e);
        }
    }
    panic!("never refused");
}

#[test]
fn what_is_counted_is_what_the_heap_holds() {
    let (mut hub, mut sim) = network(12, Some(1 << 20));
    for g in 1..=6u16 {
        let now = T0 + 10_000 * u64::from(g);
        hub.group_create("Living room", Some(g), false, now)
            .unwrap();
        for i in 0..u64::from(g) * 2 {
            hub.group_add_member(g, &id(i), 1, now).unwrap();
        }
        settle(&mut hub, &mut sim, now);
        for s in 0..g % 3 {
            let name = format!("Evening {s}");
            hub.scene_store(g, None, Some(&name), now + 5000).unwrap();
            settle(&mut hub, &mut sim, now + 5000);
        }
        hub.binding_change(&bind(u64::from(g), &[6, 8], g), false, now)
            .unwrap();
        settle(&mut hub, &mut sim, now + 7000);
    }
    let counted = hub.zg.ram() as isize;
    let before = blocks();
    drop(std::mem::take(&mut hub.zg.groups));
    drop(std::mem::take(&mut hub.zg.bindings));
    let held = before - blocks();
    println!("counted {counted} B, held {held} B");
    assert!((held - counted).abs() * 20 <= held, "{counted} of {held}");
}

#[test]
fn an_addition_over_the_limit_is_refused_and_says_what_fits() {
    let max = 16 * 1024;
    let (mut hub, mut sim) = network(12, Some(max));
    let (members, e) = fill(&mut hub, &mut sim);
    assert_eq!(e.code, "no_space");
    for text in ["no PSRAM", "keeps 16.0 KB", "member", "fit", "delete"] {
        assert!(e.message.contains(text), "{}", e.message);
    }
    println!("{members} members: {}", e.message);
    assert!(hub.zg.ram() <= max && members > 40, "{members}");
    // Nothing of a refused request stays.
    let groups = hub.groups_list();
    let last = groups[groups.len() - 2]["id"].as_u64().unwrap() as u16;
    let now = T0 + 9_000_000;
    let r = hub.scene_store(last, None, Some("Evening"), now);
    assert_eq!(r.unwrap_err().code, "no_space");
    assert_eq!(hub.groups_list(), groups);
    let mut refused = None;
    for i in 0..12 {
        let r = hub.binding_change(&bind(i, &[6, 8, 3], 77), false, now);
        refused = refused.or(r.err());
    }
    assert_eq!(refused.unwrap().code, "no_space");
    assert!(hub.zg.ram() <= max);
    // A group less, and there is room again.
    hub.group_delete(1, true, now).unwrap();
    hub.group_create("Kitchen", None, false, now).unwrap();
}

#[test]
fn a_hub_with_psram_has_no_limit() {
    let (mut hub, _sim) = network(12, None);
    for g in 1..=60 {
        hub.group_create("Living room", Some(g), false, T0).unwrap();
        for i in 0..12 {
            hub.group_add_member(g, &id(i), 1, T0).unwrap();
        }
    }
}

#[test]
fn stored_groups_are_loaded_whatever_they_take() {
    let (mut hub, mut sim) = network(12, Some(16 * 1024));
    fill(&mut hub, &mut sim);
    let records: Vec<_> = hub.zg_export().collect();
    let mut again = hub_with(&[]);
    again.cfg.groups_bytes = Some(4 * 1024);
    for i in 0..12 {
        let s = hub.snapshot_device(&id(i)).unwrap();
        again.restore_device(s, None, T0).unwrap();
    }
    for (k, v) in &records {
        again.zg_import(k, v).unwrap();
    }
    assert_eq!(again.groups_list().len(), hub.groups_list().len());
    let r = again.group_add_member(1, &id(11), 1, T0);
    assert!(r.unwrap_err().message.contains("no more group member fits"));
    // Fewer is always possible.
    again.group_remove_member(1, &id(0), 1, false, T0).unwrap();
}

#[test]
fn a_stored_scene_keeps_only_the_failures() {
    let (mut hub, mut sim) = network(12, Some(16 * 1024));
    hub.group_create("Living room", Some(1), false, T0).unwrap();
    for i in 0..12 {
        hub.group_add_member(1, &id(i), 1, T0).unwrap();
    }
    settle(&mut hub, &mut sim, T0 + 10_000);
    let results = |hub: &Hub<MockTransport>| hub.groups_list()[0]["scenes"][0]["results"].clone();
    let before = hub.zg.ram();
    let now = T0 + 20_000;
    hub.scene_store(1, None, Some("Evening"), now).unwrap();
    assert_eq!(results(&hub).as_object().unwrap().len(), 12);
    settle(&mut hub, &mut sim, now);
    assert_eq!(results(&hub), json!({}));
    assert!(hub.zg.ram() - before < 400, "{}", hub.zg.ram() - before);
    // One that forgot the group refuses.
    sim.dev(ieee(3)).groups.clear();
    hub.scene_store(1, Some(1), None, now + 10_000).unwrap();
    settle(&mut hub, &mut sim, now + 10_000);
    let failed = results(&hub);
    let failed = failed.as_object().unwrap();
    assert_eq!(failed.keys().collect::<Vec<_>>(), [&format!("{}/1", id(3))]);
}

/// A group as a backup and an import have it.
fn stored(id: u16, members: u64) -> J {
    let members: Vec<J> = (0..members)
        .map(|i| json!({"device": self::id(i), "endpoint": 1, "state": "ok"}))
        .collect();
    json!({"id": id, "name": format!("Room {id}"), "members": members, "scenes": [], "hub_member": false})
}

fn rooms(n: u16) -> Vec<J> {
    (1..=n).map(|g| stored(g, 12)).collect()
}

#[test]
fn a_restore_and_an_import_name_the_groups_with_no_room() {
    let (mut hub, mut sim) = network(12, Some(6 * 1024));
    let taken = hub.zg_merge_groups(&rooms(8), T0);
    let n = hub.groups_list().len();
    assert_eq!((taken.taken, taken.left_out.len()), (n, 8 - n));
    assert!((2..8).contains(&n), "{n}");
    assert_eq!(taken.left_out.last().unwrap(), "Room 8");
    for g in hub.groups_list() {
        assert_eq!(g["members"].as_array().unwrap().len(), 12);
    }

    // A hub that holds more than the limit may go on holding that much: its
    // own backup is restored whole, of a larger one only the first groups.
    hub.cfg.groups_bytes = Some(64 * 1024);
    hub.zg_replace_groups(&rooms(8), T0);
    settle(&mut hub, &mut sim, T0 + 60_000);
    hub.cfg.groups_bytes = Some(6 * 1024);
    let own: Vec<J> = hub
        .zg_export()
        .filter(|(k, _)| k.starts_with("grp/"))
        .map(|(_, v)| serde_json::from_slice(&v).unwrap())
        .collect();
    assert!(hub.zg_replace_groups(&own, T0).left_out.is_empty());
    assert_eq!(hub.groups_list().len(), 8);
    let taken = hub.zg_replace_groups(&rooms(16), T0);
    let n = hub.groups_list().len();
    assert!((7..=9).contains(&n), "{n}");
    assert_eq!(n + taken.left_out.len(), 16);
}

#[test]
fn a_binding_table_with_no_room_is_kept_in_part() {
    let (mut hub, mut sim) = network(2, Some(2 * 1024));
    hub.binding_change(&bind(0, &[8], 9), false, T0).unwrap();
    settle(&mut hub, &mut sim, T0 + 10_000);
    for g in 0..200u16 {
        let entry = (1, 6, crate::zdo::BindDst::Group(g + 100));
        sim.dev(ieee(0)).bind_table.push(entry);
    }
    hub.bindings_read(&id(0), T0 + 20_000).unwrap();
    settle(&mut hub, &mut sim, T0 + 20_000);
    let b = &hub.bindings_list(Some(&id(0)))[0];
    let kept = b["table"].as_array().unwrap();
    assert!((50..200).contains(&kept.len()), "{}", kept.len());
    let total = sim.dev(ieee(0)).bind_table.len();
    assert_eq!(b["total"], total);
    let error = b["error"].as_str().unwrap();
    let text = format!("of {total} bindings kept");
    assert!(error.contains(&text), "{error}");
    // The hub's own is among them.
    assert!(kept.iter().any(|e| e["cluster"] == 8), "{b}");
}
