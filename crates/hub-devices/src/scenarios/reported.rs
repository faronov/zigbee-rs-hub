//! `attr` triggers: a SONOFF SNZB-01M reports each press as attribute
//! 0x0000 of cluster 0xFC12 from the button's endpoint. Firmware 1.1.0 and
//! later also sends On/Off and Level commands to the hub once these
//! clusters are bound to it.

use super::*;
use crate::testutil::sim::{Sim, SimDevice};
use crate::zdo::LogicalType;

const IEEE: u64 = 0x5A52530000002001;
const ID: &str = "zb:5a52530000002001";
const ACTION: &str = "zb:5a52530000002001:1:action";
const KEYS: u16 = 0xFC12;
const NONE: [&str; 0] = [];

fn button() -> SimDevice {
    let mut d = SimDevice::new(IEEE, 0x7201, LogicalType::EndDevice, false, 0x1286).endpoint(
        1,
        0x0104,
        0x0001,
        &[0x0000, 0x0001, 0x0003, 0x0006, 0x0008, 0x0020, KEYS],
        &[0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0019, 0x1000],
    );
    for ep in 2..=4 {
        d = d.endpoint(ep, 0x0104, 0x0001, &[0x0000, 0x0003, KEYS], &[0x0008]);
    }
    d.basic("SONOFF", "SNZB-01M", 0x03)
}

fn catalog(src: &str) -> Box<MemoryCatalog> {
    let c = zdefc::compile_str(src, zdefc::Format::Yaml, &zdefc::Options::default()).unwrap();
    let def = crate::zdef_adapter::load_cbor(&c.cbor, crate::model::LayerSource::Catalog);
    let mut cat = MemoryCatalog::default();
    cat.insert(def.unwrap());
    Box::new(cat)
}

const SNZB_01M: &str = include_str!("fixtures/sonoff-snzb-01m.yaml");

/// A hub with the button. Time runs in ms after it joined.
struct Button {
    hub: Hub<MockTransport>,
    sim: Sim,
    tsn: u8,
}

impl Button {
    fn new(cat: Box<MemoryCatalog>) -> Self {
        let mut hub = Hub::new(MockTransport::default(), HubConfig::default(), cat);
        let mut sim = Sim::default();
        sim.devices.push(button());
        sim.join(&mut hub, IEEE, T0);
        hub.drain_events();
        Self { hub, sim, tsn: 0 }
    }

    /// The events of a frame of endpoint `ep`: ZCL frame control (and
    /// manufacturer code) `head`, then the command and payload `body`.
    fn raw(&mut self, ep: u8, cluster: u16, head: &[u8], body: &[u8], at: u64) -> Vec<String> {
        let mut zcl = head.to_vec();
        zcl.push(self.tsn);
        zcl.extend(body);
        let ind = self.sim.dev(IEEE).ind(ep, 0x0104, cluster, zcl);
        self.hub.on_aps_indication(ind, T0 + 60_000 + at);
        fired(&self.hub.drain_events(), ACTION)
            .into_iter()
            .map(|e| e.0)
            .collect()
    }

    fn press(&mut self, ep: u8, value: u8, at: u64) -> Vec<String> {
        self.tsn += 1;
        self.raw(ep, KEYS, &[0x18], &[0x0A, 0, 0, 0x20, value], at)
    }

    fn binds(&mut self) -> Vec<(u8, u16)> {
        let mut b = self.sim.dev(IEEE).binds.clone();
        b.sort();
        b
    }
}

#[test]
fn every_press_of_every_button_is_its_event() {
    let mut b = Button::new(catalog(SNZB_01M));
    let mut at = 0;
    for ep in 1..=4 {
        for (value, press) in [(1, "single"), (2, "double"), (3, "long"), (4, "triple")] {
            at += 1000;
            assert_eq!(b.press(ep, value, at), [format!("{press}_button_{ep}")]);
        }
    }
    assert_eq!(b.press(1, 0, at + 1000), NONE);
    assert_eq!(b.press(1, 5, at + 2000), NONE);
}

#[test]
fn an_equal_report_fires_again_a_repeated_frame_does_not() {
    let mut b = Button::new(catalog(SNZB_01M));
    assert_eq!(b.press(1, 1, 0), ["single_button_1"]);
    assert_eq!(b.press(1, 1, 700), ["single_button_1"]);
    // The same frame again (its sequence number).
    let again = b.raw(1, KEYS, &[0x18], &[0x0A, 0, 0, 0x20, 1], 900);
    assert_eq!(again, NONE);
}

#[test]
fn a_read_and_a_restart_fire_nothing() {
    let mut b = Button::new(catalog(SNZB_01M));
    b.press(1, 1, 0);
    b.tsn += 1;
    let answer = b.raw(1, KEYS, &[0x18], &[0x01, 0, 0, 0, 0x20, 1], 5_000);
    assert_eq!(answer, NONE);

    let snap = b.hub.snapshot_device(ID).unwrap();
    let mut hub = Hub::new(
        MockTransport::default(),
        HubConfig::default(),
        catalog(SNZB_01M),
    );
    hub.restore_device(snap, None, T0 + 90_000).unwrap();
    hub.tick(T0 + 95_000);
    b.sim.run(&mut hub, T0 + 95_000);
    assert_eq!(fired(&hub.drain_events(), ACTION), []);
    b.hub = hub;
    assert_eq!(b.press(1, 1, 40_000), ["single_button_1"]);
}

/// The definition's `action` stands for the generic one: On/Off and Level
/// are not bound, and a button bound before the definition came fires its
/// press only.
#[test]
fn on_off_and_level_commands_are_no_events() {
    let mut b = Button::new(catalog(SNZB_01M));
    assert!(!b.binds().iter().any(|x| matches!(x.1, 6 | 8)));

    let mut b = Button::new(Box::default());
    assert!(b.binds().contains(&(1, 6)) && b.binds().contains(&(1, 8)));
    b.tsn = 1;
    assert_eq!(b.raw(1, 6, &[0x01], &[1], 0), ["on"]);
    b.hub.set_catalog(catalog(SNZB_01M), T0 + 61_000);
    b.sim.run(&mut b.hub, T0 + 61_000);
    b.hub.drain_events();
    assert_eq!(b.press(1, 3, 5_000), ["long_button_1"]);
    for (cluster, cmd) in [(6, &[1][..]), (6, &[0]), (8, &[2, 0, 30, 10, 0]), (8, &[3])] {
        b.tsn += 1;
        assert_eq!(b.raw(1, cluster, &[0x01], cmd, 6_000), NONE);
    }
}

#[test]
fn a_manufacturer_code_filters_reports() {
    let src = SNZB_01M.replace("attr: 0x0000}", "attr: 0x0000, mfr: 0x1286}");
    let mut b = Button::new(catalog(&src));
    assert_eq!(b.press(1, 1, 0), NONE);
    let report = [0x0A, 0, 0, 0x20, 1];
    b.tsn += 1;
    assert_eq!(b.raw(1, KEYS, &[0x1C, 0x5F, 0x11], &report, 1_000), NONE);
    b.tsn += 1;
    let ours = b.raw(1, KEYS, &[0x1C, 0x86, 0x12], &report, 2_000);
    assert_eq!(ours, ["single_button_1"]);
}

/// A hub before `attr` triggers recorded that it lacks `feature 13`: this
/// one checks the device's shards again.
#[test]
fn an_updated_hub_looks_for_the_definition_again() {
    let b = Button::new(Box::default());
    let mut snap = b.hub.snapshot_device(ID).unwrap();
    snap.refused = vec![crate::device::Refused {
        id: "sonoff/snzb-01m".into(),
        vendor: "SONOFF".into(),
        model: "SNZB-01M".into(),
        requires: vec!["feature 13".into()],
        score: 100,
        priority: 0,
        shard: 3,
        templates: crate::templates::REVISION,
    }];
    snap.refused_version = 8;
    snap.refused_checked = vec![3];
    let mut hub = hub_with(&[]);
    hub.restore_device(snap, None, T0).unwrap();
    let d = hub.device(ID).unwrap();
    assert_eq!((d.cold.refused.len(), d.refused_version), (0, 0));
    assert!(d.cold.refused_recheck);
}

/// A button that is an IAS zone (SONOFF SNZB-01-KF): its Zone Status Change
/// Notifications are reports of ZoneStatus.
#[test]
fn zone_status_notifications_are_reports() {
    let src = "zdef: 1\nid: t/zone\nrevision: 1\nvendor: V\nmodel: SNZB-01M\n\
        match: [{model: SNZB-01M}]\nentities:\n  - key: action\n    platform: event\n    \
        event_types: [single, double]\n    triggers:\n      \
        - {attr: {cluster: 0x0500, attr: 0x0002}, event: 'lookup(x, {1: \"single\", 2: \"double\"})'}\n";
    let mut b = Button::new(catalog(src));
    let mut notify = |status: u8, at| {
        b.tsn += 1;
        let body = [0x00, status, 0, 0, 0xFF, 0, 0];
        let first = b.raw(1, 0x0500, &[0x09], &body, at);
        assert_eq!(b.raw(1, 0x0500, &[0x09], &body, at + 100), NONE);
        first
    };
    assert_eq!(notify(1, 0), ["single"]);
    assert_eq!(notify(1, 1_000), ["single"]);
    assert_eq!(notify(2, 2_000), ["double"]);
    assert_eq!(notify(4, 3_000), NONE);
}
