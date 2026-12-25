//! `x-mute` of a trigger: an IKEA STYRBAR opens every arrow hold with an
//! `on` that no button press caused, 0.4 to 0.5 s after a Scenes command
//! 0x09 with value 0.

use super::*;
use crate::testutil::sim::{Sim, SimDevice};
use crate::zdo::LogicalType;

const A: u64 = 0x5A52530000001001;
const B: u64 = 0x5A52530000001002;

fn styrbar(ieee: u64, nwk: u16) -> SimDevice {
    SimDevice::new(ieee, nwk, LogicalType::EndDevice, false, 0x117C)
        .endpoint(
            1,
            0x0104,
            0x0820,
            &[0x0000, 0x0001, 0x0003],
            &[0x0003, 0x0005, 0x0006, 0x0008],
        )
        .basic("IKEA of Sweden", "Remote Control N2", 0x03)
}

/// A hub with two STYRBARs. Time runs in ms after both joined.
struct Remotes {
    hub: Hub<MockTransport>,
    sim: Sim,
    tsn: u8,
}

const OPENS: (u16, &[u8]) = (0x0005, &[0x09, 0, 0]);
const ON: (u16, &[u8]) = (0x0006, &[0x01]);
const OFF: (u16, &[u8]) = (0x0006, &[0x00]);
const HOLD: (u16, &[u8]) = (0x0005, &[0x08, 0x00, 0x0D]);
const RELEASE: (u16, &[u8]) = (0x0005, &[0x09, 0xE8, 0x03]);

impl Remotes {
    fn new() -> Self {
        let src = include_str!("fixtures/ikea-styrbar.yaml");
        let c = zdefc::compile_str(src, zdefc::Format::Yaml, &zdefc::Options::default()).unwrap();
        let def = crate::zdef_adapter::load_cbor(&c.cbor, crate::model::LayerSource::Catalog);
        let mut cat = MemoryCatalog::default();
        cat.insert(def.unwrap());
        let mut hub = Hub::new(
            MockTransport::default(),
            HubConfig::default(),
            Box::new(cat),
        );
        let mut sim = Sim::default();
        for (ieee, nwk) in [(A, 0x7101), (B, 0x7102)] {
            sim.devices.push(styrbar(ieee, nwk));
            sim.join(&mut hub, ieee, T0);
        }
        hub.drain_events();
        Self { hub, sim, tsn: 0 }
    }

    /// A new frame of `ieee`, received at `heard` and handled at `at`; its
    /// events.
    fn late(&mut self, ieee: u64, f: (u16, &[u8]), heard: u64, at: u64) -> Vec<String> {
        self.tsn += 1;
        self.frame(ieee, f, None, heard, at)
    }

    /// A new frame, handled at once.
    fn new_frame(&mut self, ieee: u64, f: (u16, &[u8]), at: u64) -> Vec<String> {
        self.late(ieee, f, at, at)
    }

    /// A frame with the last TSN.
    fn frame(
        &mut self,
        ieee: u64,
        (cluster, cmd): (u16, &[u8]),
        group: Option<u16>,
        heard: u64,
        at: u64,
    ) -> Vec<String> {
        let mut zcl = match cluster {
            0x0005 => vec![0x15, 0x7C, 0x11, self.tsn],
            _ => vec![0x11, self.tsn],
        };
        zcl.extend(cmd);
        let mut ind = self.sim.dev(ieee).ind(1, 0x0104, cluster, zcl);
        ind.group = group;
        self.hub.rx_waited = at - heard;
        self.hub.on_aps_indication(ind, T0 + 60_000 + at);
        let uid = format!("zb:{ieee:016x}:1:action");
        fired(&self.hub.drain_events(), &uid)
            .into_iter()
            .map(|e| e.0)
            .collect()
    }
}

const NONE: [&str; 0] = [];

#[test]
fn an_arrow_hold_fires_no_on() {
    let mut r = Remotes::new();
    for t in [0, 10_000] {
        assert_eq!(r.new_frame(A, OPENS, t), NONE);
        assert_eq!(r.new_frame(A, ON, t + 450), NONE);
        assert_eq!(r.new_frame(A, HOLD, t + 2000), ["arrow_right_hold"]);
        assert_eq!(r.new_frame(A, RELEASE, t + 3000), ["arrow_right_release"]);
        // The release's own 0x09 mutes nothing.
        assert_eq!(r.new_frame(A, ON, t + 3100), ["on"]);
    }
}

/// One event, within its time, and only the next one.
#[test]
fn a_mute_takes_one_on_within_its_time() {
    let mut r = Remotes::new();
    r.new_frame(A, OPENS, 0);
    assert_eq!(r.new_frame(A, ON, 700), NONE);
    assert_eq!(r.new_frame(A, ON, 701), ["on"], "one event");
    r.new_frame(A, OPENS, 5000);
    assert_eq!(r.new_frame(A, ON, 5701), ["on"], "too late");
    r.new_frame(A, OPENS, 10_000);
    assert_eq!(r.new_frame(A, OFF, 10_100), ["off"]);
    assert_eq!(r.new_frame(A, ON, 10_200), ["on"], "another event ended it");
}

/// The time between the frames is that between their reception, however
/// late a busy hub handles them.
#[test]
fn a_mute_counts_from_when_the_frames_were_received() {
    let mut r = Remotes::new();
    // Received 450 ms apart, the second handled 3 s later.
    r.late(A, OPENS, 0, 0);
    assert_eq!(r.late(A, ON, 450, 3450), NONE);
    // Received 900 ms apart, handled together.
    r.late(A, OPENS, 10_000, 12_000);
    assert_eq!(r.late(A, ON, 10_900, 12_000), ["on"]);
}

#[test]
fn a_frame_received_twice_mutes_once() {
    let mut r = Remotes::new();
    r.new_frame(A, OPENS, 0);
    let first = r.tsn;
    assert_eq!(r.new_frame(A, ON, 450), NONE);
    let on = std::mem::replace(&mut r.tsn, first);
    assert_eq!(r.frame(A, OPENS, None, 460, 460), NONE);
    r.tsn = on;
    assert_eq!(r.new_frame(A, ON, 600), ["on"]);
}

#[test]
fn a_mute_ignores_how_the_frames_were_addressed() {
    let mut r = Remotes::new();
    for (t, opens, on) in [(0, None, Some(901)), (5000, Some(901), None)] {
        r.tsn += 1;
        assert_eq!(r.frame(A, OPENS, opens, t, t), NONE);
        r.tsn += 1;
        assert_eq!(r.frame(A, ON, on, t + 450, t + 450), NONE);
    }
}

#[test]
fn a_remote_does_not_mute_another() {
    let mut r = Remotes::new();
    r.new_frame(A, OPENS, 0);
    assert_eq!(r.new_frame(B, ON, 100), ["on"]);
    assert_eq!(r.new_frame(A, ON, 450), NONE);
}
