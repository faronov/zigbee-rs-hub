//! On demand (5.3, 9.3): the interview's configure waits for the device's
//! catalog definition and configures the device by it; a definition's
//! `x-configure` limits the generic configure to what it asks for; the
//! interview's configure never stalls (a sleepy device that ignores its
//! ops still reaches `Done`, with `configure_failed`).

use super::*;
use crate::device::{InterviewStep, Millis};
use crate::hub::{AWAKE_CONFIGURE_MS, CONFIGURE_DEADLINE_MS, DEFINITION_WAIT_MS};
use crate::model::LayerSource;
use crate::testutil::sim::{Sim, SimDevice};
use crate::zcl::{TypedValue, ZclType};
use crate::zdo::LogicalType;

const SENSOR: u64 = 0x00158d0001a2b3c5;
const ID: &str = "zb:00158d0001a2b3c5";

/// A sleepy temperature/humidity sensor (awake after its join).
fn sensor() -> SimDevice {
    SimDevice::new(SENSOR, 0x2345, LogicalType::EndDevice, false, 0x1037)
        .endpoint(
            1,
            0x0104,
            0x0302,
            &[0x0000, 0x0001, 0x0003, 0x0402, 0x0405],
            &[0x0019],
        )
        .basic("ACME", "TH-2", 0x03)
        .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2137))
        .attr(1, 0x0405, 0x0000, TypedValue::uint(ZclType::U16, 4510))
        .attr(1, 0x0001, 0x0021, TypedValue::uint(ZclType::U8, 180))
}

/// On demand, no shard checked: any device may have a definition.
const ON_DEMAND: Option<u64> = Some(1);

fn definition(extra: &str) -> crate::model::Definition {
    let src = format!(
        "zdef: 1\nid: acme/th-2\nrevision: 1\nvendor: ACME\nmodel: TH-2\nmatch: [{{model: TH-2}}]\n{extra}"
    );
    let c = zdefc::compile_str(&src, zdefc::Format::Yaml, &zdefc::Options::default())
        .unwrap_or_else(|e| panic!("{e:?}"));
    crate::zdef_adapter::load_cbor(&c.cbor, LayerSource::Fetched).unwrap()
}

fn catalog(extra: &str) -> Box<MemoryCatalog> {
    let mut c = MemoryCatalog::default();
    c.insert(definition(extra));
    Box::new(c)
}

fn joined(on_demand: Option<u64>) -> (Hub<MockTransport>, Sim) {
    let mut hub = hub_with(&[]);
    hub.catalog_on_demand = on_demand;
    let mut sim = Sim::default();
    sim.devices.push(sensor());
    sim.join(&mut hub, SENSOR, T0);
    (hub, sim)
}

/// Clusters bound and configured for reporting.
fn configured(sim: &mut Sim) -> (Vec<u16>, Vec<u16>) {
    let s = sim.dev(SENSOR);
    let mut b: Vec<u16> = s.binds.iter().map(|x| x.1).collect();
    let mut r: Vec<u16> = s.reporting.iter().map(|x| x.1).collect();
    b.sort();
    b.dedup();
    r.sort();
    r.dedup();
    (b, r)
}

#[test]
fn fingerprint_ready_from_configure_on() {
    use InterviewStep::*;
    for s in [
        NodeDesc,
        ActiveEp,
        SimpleDesc(0),
        Basic(3),
        SchemaHeader,
        SchemaChunk(1),
    ] {
        assert!(!s.fingerprint_ready(), "{s:?}");
    }
    assert!(Configure.fingerprint_ready() && Done.fingerprint_ready());
}

#[test]
fn configure_waits_for_the_definition_and_configures_by_it() {
    let (mut hub, mut sim) = joined(ON_DEMAND);
    let d = hub.device(ID).unwrap();
    assert_eq!(d.interview, InterviewStep::Configure);
    assert!(d.configure.held);
    assert_eq!(
        configured(&mut sim),
        (vec![], vec![]),
        "nothing configured yet"
    );
    // Not done while it waits, whatever else pumps the configure.
    hub.tick(T0 + 1_000);
    assert_eq!(hub.device(ID).unwrap().interview, InterviewStep::Configure);

    // The definition comes (a shard installed): the device is configured
    // by it; `x-configure` asks for the temperature only.
    hub.set_catalog(catalog("x-configure: ['0402/0000']\n"), T0 + 2_000);
    sim.run(&mut hub, T0 + 2_000);
    let d = hub.device(ID).unwrap();
    assert_eq!(
        d.resolution.layers.last().map(|l| l.id.as_str()),
        Some("acme/th-2")
    );
    assert_eq!(d.interview, InterviewStep::Done);
    assert!(!d.cold.warnings.iter().any(|w| w == "configure_failed"));
    assert_eq!(configured(&mut sim), (vec![0x0402], vec![0x0402]));
}

#[test]
fn a_definition_without_x_configure_configures_the_generic_layer() {
    let (mut hub, mut sim) = joined(ON_DEMAND);
    hub.set_catalog(catalog(""), T0 + 2_000);
    sim.run(&mut hub, T0 + 2_000);
    assert_eq!(hub.device(ID).unwrap().interview, InterviewStep::Done);
    let (b, r) = configured(&mut sim);
    for c in [0x0001, 0x0402, 0x0405] {
        assert!(b.contains(&c) && r.contains(&c), "{c:04x}: {b:x?} {r:x?}");
    }
}

#[test]
fn full_mode_configures_at_once() {
    let (hub, mut sim) = joined(None);
    assert_eq!(hub.device(ID).unwrap().interview, InterviewStep::Done);
    let (_, r) = configured(&mut sim);
    assert!(r.contains(&0x0402) && r.contains(&0x0405), "{r:x?}");
}

#[test]
fn the_wait_ends_with_time_or_with_the_checked_shards() {
    // Nobody fetches: a sleepy device waits while it is awake, and is
    // configured generically before it is taken to sleep.
    let (mut hub, mut sim) = joined(ON_DEMAND);
    let asleep = hub.device(ID).unwrap().awake_until;
    hub.tick(asleep - AWAKE_CONFIGURE_MS - 1);
    assert!(hub.device(ID).unwrap().configure.held);
    hub.tick(asleep - AWAKE_CONFIGURE_MS);
    sim.run(&mut hub, asleep - AWAKE_CONFIGURE_MS);
    assert_eq!(hub.device(ID).unwrap().interview, InterviewStep::Done);
    assert!(configured(&mut sim).1.contains(&0x0405));

    // A mains-powered device waits `DEFINITION_WAIT_MS`.
    let mut hub = hub_with(&[]);
    hub.catalog_on_demand = ON_DEMAND;
    let mut sim = Sim::default();
    let mut plug = sensor();
    plug.node.logical_type = LogicalType::Router;
    plug.node.mac_capabilities |= 0x0E;
    sim.devices.push(plug);
    sim.join(&mut hub, SENSOR, T0);
    hub.tick(T0 + DEFINITION_WAIT_MS - 1_000);
    assert!(hub.device(ID).unwrap().configure.held);
    hub.tick(T0 + DEFINITION_WAIT_MS + 1_000);
    sim.run(&mut hub, T0 + DEFINITION_WAIT_MS + 1_000);
    assert_eq!(hub.device(ID).unwrap().interview, InterviewStep::Done);
    assert!(configured(&mut sim).1.contains(&0x0405));

    // Every shard of its keys checked without a definition: at once.
    let (mut hub, mut sim) = joined(Some(7));
    let keys = crate::bankcat::fingerprint_keys(&hub.device(ID).unwrap().k().fp);
    let mut shards: Vec<u8> = keys.iter().map(|k| zdef::bank::shard_of(*k)).collect();
    shards.sort();
    shards.dedup();
    for n in &shards {
        hub.note_refused(ID, 7, *n, &shards, true, Vec::new());
    }
    hub.tick(T0 + 2_000);
    sim.run(&mut hub, T0 + 2_000);
    assert_eq!(hub.device(ID).unwrap().interview, InterviewStep::Done);
}

/// An EFEKTA eAir-like device: sleepy, it reports but never answers its
/// configure (binds, reporting): the interview is done by the deadline at
/// the latest, with `configure_failed`, and its ops are retried with the
/// backoff (1 min doubling to 1 h), not at every wake.
#[test]
fn a_sleepy_device_that_ignores_its_configure_reaches_done() {
    // The interview's reads it answers; its configure it ignores.
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    let mut dev = sensor();
    dev.zdo_silent.insert(crate::zdo::cluster::BIND_REQ);
    dev.silent_configure = true;
    sim.devices.push(dev);
    sim.join(&mut hub, SENSOR, T0);
    let mut t = T0;
    let mut done_at = None;
    // It reports every 5 minutes for a day (a wake each time).
    while t < T0 + 24 * 3_600_000 {
        t += 60_000;
        hub.tick(t);
        if (t - T0).is_multiple_of(300_000) {
            let r = sim.dev(SENSOR).report(
                1,
                0x0402,
                None,
                &[(0x0000, TypedValue::int(ZclType::I16, 2150))],
            );
            hub.on_aps_indication(r, t);
            sim.run(&mut hub, t);
        }
        if done_at.is_none() && hub.device(ID).unwrap().interview == InterviewStep::Done {
            done_at = Some(t);
        }
    }
    let done_at = done_at.expect("the interview is done");
    assert!(
        done_at <= T0 + CONFIGURE_DEADLINE_MS + 300_000,
        "{}",
        done_at - T0
    );
    let d = hub.device(ID).unwrap();
    assert!(
        d.cold.warnings.iter().any(|w| w == "configure_failed"),
        "{:?}",
        d.cold.warnings
    );
    assert!(d.available, "still usable");
    let n = |c: u16| {
        sim.log
            .iter()
            .filter(|s| match s {
                crate::transport::Sent::Aps(a) => {
                    a.profile == 0 && a.cluster == crate::zdo::cluster::BIND_REQ && {
                        a.payload.get(10..12) == Some(&c.to_le_bytes()[..])
                    }
                }
                _ => false,
            })
            .count()
    };
    // The backoff's tries in a day (each sent up to 3 times by the
    // transport): a few dozen sends; at every wake, more.
    assert!(n(0x0402) <= 48, "binds of 0x0402 sent {} times", n(0x0402));
}

/// `x-configure: []` (an EFEKTA eAir-like definition, whose zhc extends
/// configure nothing): no generic binds or reporting, the interview is
/// done at once.
#[test]
fn an_empty_x_configure_configures_no_generic_entity() {
    let (mut hub, mut sim) = joined(ON_DEMAND);
    hub.set_catalog(catalog("x-configure: []\n"), T0 + 2_000);
    sim.run(&mut hub, T0 + 2_000);
    let d = hub.device(ID).unwrap();
    assert_eq!(d.interview, InterviewStep::Done);
    assert_eq!(configured(&mut sim), (vec![], vec![]));
    assert_eq!(d.resolution.generic_configure.as_deref(), Some(""));
}

/// Bind requests the hub sent for `cluster`.
fn bind_reqs(sim: &Sim, cluster: u16) -> usize {
    sim.log
        .iter()
        .filter(|s| match s {
            crate::transport::Sent::Aps(a) => {
                a.profile == 0
                    && a.cluster == crate::zdo::cluster::BIND_REQ
                    && a.payload.get(10..12) == Some(&cluster.to_le_bytes()[..])
            }
            _ => false,
        })
        .count()
}

/// The device wakes (a report).
fn wake(hub: &mut Hub<MockTransport>, sim: &mut Sim, t: Millis) {
    let r = sim.dev(SENSOR).report(
        1,
        0x0402,
        None,
        &[(0x0000, TypedValue::int(ZclType::I16, 2150))],
    );
    hub.on_aps_indication(r, t);
    sim.run(hub, t);
}

/// Configure keys of the requests parked for the sleeping device.
fn parked(hub: &Hub<MockTransport>) -> Vec<String> {
    hub.device(ID)
        .unwrap()
        .wait
        .queue
        .iter()
        .filter_map(|q| match &q.purpose {
            crate::hub::Purpose::Configure(k) => Some(k.clone()),
            _ => None,
        })
        .collect()
}

/// Full mode, a sleepy device that never answers its binds: its interview
/// is done with failed binds and `configure_failed`.
fn binds_fail() -> (Hub<MockTransport>, Sim, Millis) {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    let mut dev = sensor();
    dev.zdo_silent.insert(crate::zdo::cluster::BIND_REQ);
    sim.devices.push(dev);
    sim.join(&mut hub, SENSOR, T0);
    let mut t = T0;
    let failed = |hub: &Hub<MockTransport>| {
        let d = hub.device(ID).unwrap();
        d.interview == InterviewStep::Done && d.k().configure_done.values().any(|ok| !*ok)
    };
    while !failed(&hub) {
        t += 30_000;
        assert!(t < T0 + CONFIGURE_DEADLINE_MS * 2, "no bind failed");
        hub.tick(t);
        wake(&mut hub, &mut sim, t);
    }
    let d = hub.device(ID).unwrap();
    assert!(d.cold.warnings.iter().any(|w| w == "configure_failed"));
    (hub, sim, t)
}

/// A definition that configures nothing (`x-configure: []`) arriving while
/// a failed generic bind is parked for the sleeping device: the bind is
/// not sent at its next wake, the obsolete failures are forgotten and
/// `configure_failed` goes with them.
#[test]
fn a_new_plan_drops_parked_requests_and_obsolete_failures() {
    let (mut hub, mut sim, mut t) = binds_fail();
    // Asleep; the retry parks the bind until the device is heard from.
    while parked(&hub).is_empty() {
        t += 60_000;
        assert!(t < T0 + 4 * 3_600_000, "nothing parked");
        hub.tick(t);
        sim.run(&mut hub, t);
    }
    hub.set_catalog(catalog("x-configure: []\n"), t + 1_000);
    sim.run(&mut hub, t + 1_000);
    assert!(parked(&hub).is_empty(), "{:?}", parked(&hub));
    let d = hub.device(ID).unwrap();
    assert!(d.k().configure_done.values().all(|ok| *ok));
    assert!(!d.cold.warnings.iter().any(|w| w == "configure_failed"));
    let before = bind_reqs(&sim, 0x0402);
    wake(&mut hub, &mut sim, t + 2_000);
    hub.tick(t + 3_600_000);
    wake(&mut hub, &mut sim, t + 3_600_000);
    assert_eq!(bind_reqs(&sim, 0x0402), before, "an obsolete bind went out");
}

/// A shard arriving while a bind is outstanding does not queue it again;
/// after the interview a rebuild (any reresolve) does not resend a failed
/// op before its retry is due.
#[test]
fn outstanding_and_failed_ops_are_not_queued_again() {
    let mut hub = hub_with(&[]);
    hub.catalog_on_demand = ON_DEMAND;
    let mut sim = Sim::default();
    let mut dev = sensor();
    dev.zdo_silent.insert(crate::zdo::cluster::BIND_REQ);
    sim.devices.push(dev);
    sim.join(&mut hub, SENSOR, T0);
    // The wait ends; the first bind goes out and is not answered.
    let asleep = hub.device(ID).unwrap().awake_until;
    hub.tick(asleep - AWAKE_CONFIGURE_MS);
    sim.run(&mut hub, asleep - AWAKE_CONFIGURE_MS);
    let d = hub.device(ID).unwrap();
    assert!(d.configure.in_flight);
    let pending: Vec<String> = hub
        .pending
        .values()
        .filter_map(|p| match &p.purpose {
            crate::hub::Purpose::Configure(k) => Some(k.clone()),
            _ => None,
        })
        .chain(parked(&hub))
        .collect();
    assert_eq!(pending.len(), 1, "{pending:?}");
    // The definition comes (its plan has the same generic binds).
    hub.set_catalog(catalog(""), asleep);
    let d = hub.device(ID).unwrap();
    assert!(
        !d.configure.queue.iter().any(|o| o.key == pending[0]),
        "{} queued again",
        pending[0]
    );

    // After the interview, failed binds wait for their retry.
    let (mut hub, mut sim, t) = binds_fail();
    let before = bind_reqs(&sim, 0x0402);
    hub.redo_configure(ID, t + 1_000);
    let d = hub.device(ID).unwrap();
    assert!(
        d.configure.queue.is_empty() && !d.configure.in_flight,
        "{:?}",
        d.configure.queue
    );
    wake(&mut hub, &mut sim, t + 1_000);
    assert_eq!(bind_reqs(&sim, 0x0402), before, "resent before its retry");
}

/// A restart while the interview's configure goes on (a sleepy device that
/// ignores its binds): the device is restored done, so it stays a catalog
/// fetch target, and its first frame retries the failed ops.
#[test]
fn a_restart_keeps_the_configure_going() {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    let mut dev = sensor();
    dev.zdo_silent.insert(crate::zdo::cluster::BIND_REQ);
    sim.devices.push(dev);
    sim.join(&mut hub, SENSOR, T0);
    wake(&mut hub, &mut sim, T0 + 60_000);
    assert_eq!(hub.device(ID).unwrap().interview, InterviewStep::Configure);
    let snap = hub.snapshot_device(ID).unwrap();

    let mut hub = hub_with(&[]);
    hub.restore_device(snap, None, T0 + 120_000).unwrap();
    let d = hub.device(ID).unwrap();
    assert_eq!(d.interview, InterviewStep::Done);
    assert!(d.interview.fingerprint_ready());
    let before = bind_reqs(&sim, 0x0402);
    wake(&mut hub, &mut sim, T0 + 180_000);
    assert!(
        bind_reqs(&sim, 0x0402) > before,
        "no retry after the restart"
    );
}

/// `x-configure: []` leaves a generic entity unconfigured, but a reporting
/// setting the user made for it still goes out.
#[test]
fn x_configure_keeps_a_users_reporting_setting() {
    let (mut hub, mut sim) = joined(ON_DEMAND);
    hub.set_catalog(catalog("x-configure: []\n"), T0 + 2_000);
    sim.run(&mut hub, T0 + 2_000);
    assert_eq!(configured(&mut sim), (vec![], vec![]));
    let uid = format!("{ID}:1:temperature");
    hub.set_entity_report(&uid, None, &serde_json::json!([60, 3600, 50]), T0 + 3_000)
        .unwrap();
    sim.run(&mut hub, T0 + 3_000);
    assert_eq!(configured(&mut sim).1, vec![0x0402]);
}

/// The keys of the configure requests the hub waits for an answer to.
fn pending_keys(hub: &Hub<MockTransport>) -> Vec<String> {
    hub.pending
        .values()
        .filter_map(|p| match &p.purpose {
            crate::hub::Purpose::Configure(k) => Some(k.clone()),
            _ => None,
        })
        .collect()
}

/// A definition that configures nothing arriving while a generic bind is
/// outstanding: the bind is retired (not parked again at its timeout, not
/// sent again), and the device's configure goes on.
#[test]
fn an_outstanding_obsolete_op_is_retired() {
    let mut hub = hub_with(&[]);
    hub.catalog_on_demand = ON_DEMAND;
    let mut sim = Sim::default();
    let mut dev = sensor();
    dev.zdo_silent.insert(crate::zdo::cluster::BIND_REQ);
    sim.devices.push(dev);
    sim.join(&mut hub, SENSOR, T0);
    let asleep = hub.device(ID).unwrap().awake_until;
    let t = asleep - AWAKE_CONFIGURE_MS;
    hub.tick(t);
    sim.run(&mut hub, t);
    let out = pending_keys(&hub);
    assert!(out.iter().any(|k| k.starts_with("bind:")), "{out:?}");
    hub.set_catalog(catalog("x-configure: []\n"), t + 1_000);
    sim.run(&mut hub, t + 1_000);
    assert!(pending_keys(&hub).is_empty(), "{:?}", pending_keys(&hub));
    assert!(!hub.device(ID).unwrap().configure.in_flight);
    // Past the request's timeout: nothing parked, nothing sent at the wake.
    let before = bind_reqs(&sim, 0x0402) + bind_reqs(&sim, 0x0405) + bind_reqs(&sim, 0x0001);
    hub.tick(t + 60_000);
    assert!(parked(&hub).is_empty(), "{:?}", parked(&hub));
    wake(&mut hub, &mut sim, t + 61_000);
    let after = bind_reqs(&sim, 0x0402) + bind_reqs(&sim, 0x0405) + bind_reqs(&sim, 0x0001);
    assert_eq!(after, before);
    assert_eq!(hub.device(ID).unwrap().interview, InterviewStep::Done);
}

/// Clearing a reporting setting the user made for an attribute
/// `x-configure` leaves out sends the device's own default back (min
/// 0xFFFF, max 0): nothing else configures that attribute.
#[test]
fn clearing_a_users_setting_under_x_configure_reverts_it() {
    let (mut hub, mut sim) = joined(ON_DEMAND);
    hub.set_catalog(catalog("x-configure: []\n"), T0 + 2_000);
    sim.run(&mut hub, T0 + 2_000);
    let uid = format!("{ID}:1:temperature");
    hub.set_entity_report(&uid, None, &serde_json::json!([60, 3600, 50]), T0 + 3_000)
        .unwrap();
    sim.run(&mut hub, T0 + 3_000);
    hub.set_entity_report(&uid, None, &serde_json::Value::Null, T0 + 4_000)
        .unwrap();
    sim.run(&mut hub, T0 + 4_000);
    let last = sim
        .dev(SENSOR)
        .reporting
        .iter()
        .rfind(|r| r.1 == 0x0402)
        .unwrap()
        .2
        .clone();
    assert_eq!((last.min, last.max), (0xFFFF, 0));
}
