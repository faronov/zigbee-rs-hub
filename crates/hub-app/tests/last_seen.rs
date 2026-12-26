//! `last_seen` and the silence of battery devices over restarts of the hub,
//! with a clock of the test's own: days pass in milliseconds. A test binary
//! of its own: it sets the process-wide clock.

use std::sync::{Mutex, MutexGuard, PoisonError};

use hub_app::laststate::{KEY, LastValues, decode};
use hub_devices::device::{set_time_synced, set_wall_offset};
use hub_devices::hub::{Hub, HubConfig};
use hub_devices::persist::DeviceSnapshot;
use hub_devices::record::last;
use hub_devices::resolve::MemoryCatalog;
use hub_devices::testutil::sim::{Sim, SimDevice};
use hub_devices::transport::MockTransport;
use hub_devices::zcl::{TypedValue, ZclType};
use hub_devices::zdo::LogicalType;
use hub_store::{Store, kv};
use serde_json::Value as J;

const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;
/// 2026-11-27 00:00 UTC.
const DAY0: i64 = 1_795_737_600_000;
/// Reports every half hour, once a day, not at all after the first minutes.
const ALIVE: usize = 0;
const DAILY: usize = 1;
const DEAD: usize = 2;

static CLOCK: Mutex<()> = Mutex::new(());

struct World {
    _clock: MutexGuard<'static, ()>,
    /// The true time, Unix ms.
    wall: i64,
    /// It and the hub's own clock when the hub started.
    started: (i64, i64),
    hub: Hub<MockTransport>,
    sim: Sim,
    store: Mutex<Store>,
    last: LastValues,
    /// The true time each was heard last.
    heard: [i64; 3],
}

fn ieee(i: usize) -> u64 {
    0x5A52_5300_0005_0000 | i as u64
}

fn id(i: usize) -> String {
    format!("zb:{:016x}", ieee(i))
}

fn hub() -> Hub<MockTransport> {
    Hub::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()))
}

impl World {
    /// Three battery sensors, paired and heard at [`DAY0`].
    fn new() -> World {
        let clock = CLOCK.lock().unwrap_or_else(PoisonError::into_inner);
        set_wall_offset(0);
        set_time_synced(true);
        let mut w = World {
            _clock: clock,
            wall: DAY0,
            started: (DAY0, DAY0),
            hub: hub(),
            sim: Sim::default(),
            store: Mutex::new(Store::volatile()),
            last: LastValues::default(),
            heard: [DAY0; 3],
        };
        w.last.load(&w.store, &mut w.hub, DAY0 as u64);
        for i in 0..3 {
            let d = SimDevice::new(ieee(i), 0x3000 + i as u16, LogicalType::EndDevice, false, 0x1234);
            w.sim.devices.push(d.endpoint(1, 0x0104, 0x0302, &[0, 1, 3, 0x0402], &[]).basic("ACME", "T1", 1));
            w.sim.join(&mut w.hub, ieee(i), DAY0 as u64);
        }
        for _ in 0..5 {
            (0..3).for_each(|i| w.report(i));
            let now = w.now();
            w.sim.run(&mut w.hub, now);
            w.pass(MIN);
        }
        w
    }

    fn now(&self) -> u64 {
        (self.started.1 + self.wall - self.started.0) as u64
    }

    fn report(&mut self, i: usize) {
        let v = TypedValue::int(ZclType::I16, 2100 + self.wall / HOUR % 50);
        let r = self.sim.dev(ieee(i)).report(1, 0x0402, None, &[(0, v)]);
        self.hub.on_aps_indication(r, self.now());
        self.heard[i] = self.wall;
    }

    fn pass(&mut self, ms: i64) {
        let end = self.wall + ms;
        while self.wall < end {
            self.wall += MIN;
            if (self.wall - self.heard[ALIVE]) >= HOUR / 2 {
                self.report(ALIVE);
            }
            if (self.wall - self.heard[DAILY]) >= 24 * HOUR {
                self.report(DAILY);
            }
            let now = self.now();
            self.hub.tick(now);
            self.hub.transport.take();
            let events = self.hub.drain_events();
            self.last.note(&events, &self.hub);
            self.last.flush(&self.store, &self.hub, now, false);
        }
    }

    /// The hub stops (`clean`: with a last write), is off for `off` ms, and
    /// starts, `clock`: with the time known.
    fn restart(&mut self, clean: bool, off: i64, clock: bool) {
        if clean {
            self.last.flush(&self.store, &self.hub, self.now(), true);
        }
        let devices: Vec<DeviceSnapshot> = (0..3).map(|i| self.hub.snapshot_device(&id(i)).unwrap()).collect();
        self.wall += off;
        self.started = (self.wall, if clock { self.wall } else { 5_000 });
        set_wall_offset(0);
        set_time_synced(clock);
        (self.hub, self.last) = (hub(), LastValues::default());
        let now = self.now();
        for d in devices {
            self.hub.restore_device(d, None, now).unwrap();
        }
        self.last.load(&self.store, &mut self.hub, now);
        self.hub.drain_events();
    }

    fn sntp(&self) {
        set_wall_offset(self.wall - self.now() as i64);
        set_time_synced(true);
    }

    fn available(&self) -> [bool; 3] {
        [ALIVE, DAILY, DEAD].map(|i| self.hub.device(&id(i)).unwrap().available)
    }

    /// `last_seen` of the device record, Unix ms.
    fn seen(&self, i: usize) -> i64 {
        (self.hub.device(&id(i)).unwrap().record()["last_seen"].as_f64().unwrap() * 1000.0).round() as i64
    }

    fn stored(&self, i: usize) -> J {
        decode(&kv::get(&self.store, &format!("{KEY}{}", id(i))).unwrap()).unwrap()
    }
}

const ALL: [bool; 3] = [true; 3];
const NOT_THE_DEAD: [bool; 3] = [true, true, false];

#[test]
fn a_restart_keeps_when_a_device_was_heard() {
    let mut w = World::new();
    w.pass(20 * HOUR);
    w.restart(true, 5_000, true);
    let (dead, daily) = (w.heard[DEAD], w.heard[DAILY]);
    assert_eq!((w.seen(DEAD), w.seen(DAILY)), (dead, daily));
    assert_eq!(w.available(), ALL);
    // What was not heard is not written again.
    let stored = w.stored(DEAD);
    w.pass(10 * HOUR);
    assert_eq!((w.seen(DEAD), w.seen(ALIVE)), (dead, w.heard[ALIVE]));
    assert_eq!(w.seen(DAILY), w.heard[DAILY]);
    assert_ne!(w.heard[DAILY], daily);
    // The 20 h before the restart are not enough, nor are those since: a
    // frame between them may not have been kept.
    assert_eq!(w.available(), ALL);
    w.pass(16 * HOUR);
    assert_eq!(w.available(), NOT_THE_DEAD);
    assert_eq!(w.stored(DEAD), stored);
    // Its next frame brings it back.
    w.report(DEAD);
    assert_eq!((w.available(), w.seen(DEAD)), (ALL, w.wall));
}

#[test]
fn a_power_cut_and_no_clock_at_the_start() {
    let mut w = World::new();
    w.pass(24 * HOUR);
    w.restart(false, HOUR, false);
    // Known before the clock is, and not lost with the next write.
    assert_eq!(w.seen(DEAD), w.heard[DEAD]);
    w.pass(HOUR);
    assert_eq!((w.seen(DEAD), w.available()), (w.heard[DEAD], ALL));
    w.sntp();
    w.pass(2 * MIN);
    assert_eq!((w.seen(DEAD), w.available()), (w.heard[DEAD], ALL));
    assert_eq!(w.seen(ALIVE), w.heard[ALIVE]);
    // Its report just before the cut was not kept.
    assert!(w.seen(DAILY) < w.heard[DAILY]);
    for _ in 0..23 {
        w.pass(HOUR);
        assert_eq!(w.available(), ALL);
    }
    w.pass(2 * HOUR);
    assert_eq!(w.available(), NOT_THE_DEAD);

    // Silent for long: soon after the clock is known.
    w.pass(48 * HOUR);
    w.restart(false, HOUR, false);
    w.pass(5 * MIN);
    assert_eq!(w.available(), ALL);
    w.sntp();
    w.pass(3 * MIN);
    assert_eq!(w.available(), NOT_THE_DEAD);

    // A run that never knows the time writes what it knew.
    w.restart(true, HOUR, false);
    w.pass(24 * HOUR);
    w.restart(true, HOUR, false);
    assert_eq!((w.seen(DEAD), w.stored(DEAD)["seen"].as_i64()), (w.heard[DEAD], Some(w.heard[DEAD])));
}

#[test]
fn a_hub_that_was_off_blames_nobody() {
    for clock in [true, false] {
        let mut w = World::new();
        w.pass(12 * HOUR);
        w.restart(clock, 48 * HOUR, clock);
        // It reports once a day, by its own clock, also while the hub is off.
        w.heard[DAILY] += 48 * HOUR;
        w.sntp();
        w.pass(5 * MIN);
        assert_eq!(w.available(), ALL);
        for _ in 0..24 {
            w.pass(HOUR);
            assert_eq!(w.available(), ALL);
        }
        w.pass(8 * HOUR);
        assert_eq!(w.available(), NOT_THE_DEAD);
    }
}

#[test]
fn daily_restarts_do_not_hide_a_dead_sensor() {
    let mut w = World::new();
    let mut offline = Vec::new();
    for _ in 0..5 {
        w.pass(3 * MIN);
        offline.push(!w.available()[DEAD]);
        w.pass(24 * HOUR - 3 * MIN);
        w.restart(true, 10_000, true);
        assert_eq!(w.seen(DEAD), w.heard[DEAD]);
    }
    // From the third start on, which is after more than a day of silence.
    assert_eq!(offline, [false, false, true, true, true]);
}

#[test]
fn a_sensor_that_reports_once_a_day_stays_available() {
    for clean in [true, false] {
        let mut w = World::new();
        for day in 0..12 {
            for _ in 0..23 {
                w.pass(HOUR);
                assert!(w.available()[DAILY], "day {day}");
            }
            w.restart(clean, 10_000, true);
        }
    }
}

/// After a restore, an import or an adoption it counts from there, also
/// after the next restart.
#[test]
fn restored_records_count_from_the_restore() {
    let mut w = World::new();
    w.pass(72 * HOUR);
    w.restart(true, 10_000, true);
    let at = w.wall;
    let ids = w.hub.count_silence_anew(w.now());
    assert_eq!(ids.len(), 3);
    w.last.counted_anew(ids);
    w.pass(HOUR);
    assert_eq!((w.available(), w.seen(DEAD)), (ALL, at));
    w.restart(false, 10_000, true);
    w.pass(17 * HOUR);
    assert_eq!((w.available(), w.seen(DEAD)), (ALL, at));
}

/// A time kept while the hub's clock was wrong, ahead by a year.
#[test]
fn a_time_of_the_future_makes_nobody_silent() {
    for clock in [true, false] {
        let mut w = World::new();
        w.pass(12 * HOUR);
        w.restart(true, 0, true);
        let mut v = w.stored(ALIVE);
        v["seen"] = (w.wall + 365 * 24 * HOUR).into();
        kv::with(&w.store, |s| s.put(&format!("{KEY}{}", id(ALIVE)), &last::encode(&v))).unwrap();
        // Read as it is stored.
        w.restart(false, 10_000, clock);
        w.pass(10 * MIN);
        assert_eq!(w.available(), ALL);
        w.sntp();
        assert!(w.seen(ALIVE) <= w.wall);
        w.pass(10 * MIN);
        assert_eq!(w.available(), ALL);
        assert_eq!(w.seen(DEAD), w.heard[DEAD]);
    }
}
