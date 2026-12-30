//! Host core against the simulated NCP.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use zigbee_zrhp::codec::Rest;
use zigbee_zrhp::msg::data::{ApsDataRequest, ApsDst};
use zigbee_zrhp::msg::ids;
use zigbee_zrhp::msg::system::SysEcho;
use zigbee_zrhp::types::Status;

use crate::driver::{CallOpts, Error};
use crate::fw::{FwImage, SliceSource, sha256, slot_state};
use crate::lifecycle::{FormRequest, FwState, Hub, HubConfig, Ownership, Rng};
use crate::sim::{STRIDE, SimNcp};
use crate::store::{EndpointRecord, Flash, MemFlash, Store};

use crate::transport::{Line, pipe};

pub(crate) const T: Duration = Duration::from_secs(10);

pub(crate) fn rng() -> Rng {
    let n = Arc::new(AtomicU32::new(0x1234_5678));
    Arc::new(move |buf: &mut [u8]| {
        for b in buf {
            let x = n.fetch_add(0x9E37_79B9, Ordering::Relaxed);
            *b = (x >> 13) as u8 ^ (x >> 24) as u8;
        }
    })
}

pub(crate) fn start(store: Store) -> (Hub, SimNcp) {
    start_with(store, HubConfig::default())
}

fn start_with(store: Store, mut cfg: HubConfig) -> (Hub, SimNcp) {
    let (host, ncp) = pipe::pair();
    let sim = SimNcp::start(ncp);
    let (rx, tx) = host.split();
    cfg.driver.lines = vec![Line::BR_DEFAULT];
    (Hub::start(cfg, rx, tx, None, store, rng()), sim)
}

/// As [`start`], the port without a bell: read by a `zrhp-rx` thread.
fn start_without_bell(store: Store) -> (Hub, SimNcp) {
    let (host, ncp) = pipe::pair();
    let sim = SimNcp::start(ncp);
    let (rx, tx) = host.split();
    let mut cfg = HubConfig::default();
    cfg.driver.lines = vec![Line::BR_DEFAULT];
    (Hub::start(cfg, rx.without_bell(), tx, None, store, rng()), sim)
}

/// Reboot the NCP and wait until the host has noticed (requests issued
/// afterwards are held for the resume instead of racing the reboot).
fn reboot(hub: &Hub, sim: &SimNcp) {
    let boots = sim.state().boots;
    sim.reboot();
    while sim.state().boots == boots {
        std::thread::sleep(Duration::from_millis(1));
    }
    let cookie = sim.state().cookie;
    let t = std::time::Instant::now();
    while t.elapsed() < T {
        match hub.client().session() {
            Some(s) if s.link.peer_cookie != cookie => std::thread::sleep(Duration::from_millis(1)),
            _ => break,
        }
    }
}

fn echo(hub: &Hub, data: &[u8]) -> Result<Vec<u8>, Error> {
    let rsp = hub.client().call(&SysEcho { data: Rest(data) }, CallOpts::default())?;
    Ok(rsp.payload[1..].to_vec())
}

#[test]
fn session_negotiates_and_reports_the_ncp() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    let session = hub.client().session().unwrap();
    assert_eq!(session.negotiated.fw, "sim-ncp 0.1.0");
    assert_eq!(session.info.as_ref().unwrap().flash_size, 4 << 20);
    assert_eq!(echo(&hub, b"hello").unwrap(), b"hello");
    assert!(hub.wait_status(T, |s| s.ownership == Ownership::NoNetwork));
    hub.shutdown();
    sim.stop();
}

#[test]
fn forms_then_resumes_seamlessly_after_an_ncp_reboot() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    let net = hub.form(FormRequest { channel_mask: 1 << 17, ..FormRequest::default() }).unwrap();
    assert_eq!(net.channel, 17);
    assert_eq!(sim.state().pan_id, net.pan_id);
    assert_eq!(sim.state().key, net.network_key);
    hub.add_endpoint(EndpointRecord {
        ep: 1,
        profile: 0x0104,
        device_id: 0x0005,
        version: 0,
        in_clusters: vec![0x0000],
        out_clusters: vec![0x0006],
    })
    .unwrap();
    // The checkpoint the NCP emitted after forming lands in the store.
    assert!(hub.wait_status(T, |_| hub.store_state().fc[0].is_some()));
    let logged = hub.store_state().fc[0].unwrap().limit;

    let resumes = hub.status().resumes;
    reboot(&hub, &sim);
    // A request issued while the NCP reboots is held and then served.
    assert_eq!(echo(&hub, b"during reboot").unwrap(), b"during reboot");
    assert!(hub.wait_status(T, |s| s.resumes > resumes));
    let st = sim.state();
    assert_eq!(st.network_state, 2, "NWK_INIT resumed the network");
    assert_eq!(st.floors.last().copied(), Some((logged + 9 * STRIDE, 0)));
    assert_eq!(st.endpoints, vec![1], "endpoint replayed");
    let status = hub.status();
    assert_eq!(status.ownership, Ownership::Owned);
    assert_eq!(status.ncp_restarts, 1);
    hub.shutdown();
    sim.stop();
}

/// An NCP that reboots with the same cookie looks like a resync of the
/// same instance, but its network came back formed-down: the hub must
/// start it again (`NWK_INIT`) and replay, not report it up.
#[test]
fn a_reboot_that_keeps_the_cookie_restarts_the_network() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    hub.form(FormRequest { channel_mask: 1 << 17, ..FormRequest::default() }).unwrap();
    hub.add_endpoint(EndpointRecord {
        ep: 1,
        profile: 0x0104,
        device_id: 0x0005,
        version: 0,
        in_clusters: vec![0x0000],
        out_clusters: vec![0x0006],
    })
    .unwrap();
    assert!(hub.wait_status(T, |s| s.network_state == 2));
    sim.with(|s| s.same_cookie_reboots = true);
    let cookie = sim.state().cookie;
    let (resumes, restarts) = (hub.status().resumes, hub.status().ncp_restarts);
    let boots = sim.state().boots;
    sim.reboot();
    while sim.state().boots == boots {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(hub.wait_status(T, |s| s.resumes > resumes));
    let st = sim.state();
    assert_eq!(st.cookie, cookie, "the NCP kept its cookie");
    assert_eq!(st.network_state, 2, "NWK_INIT restarted the network");
    assert_eq!(st.endpoints, vec![1], "endpoint replayed");
    let status = hub.status();
    assert_eq!(status.network_state, 2);
    assert_eq!(status.ownership, Ownership::Owned);
    assert_eq!(status.ncp_restarts, restarts + 1);
    // The network answers: a backup works without a hub restart.
    assert!(!hub.backup_export(false).unwrap().is_empty());
    hub.shutdown();
    sim.stop();
}

/// A device that joins or leaves while the NCP is read ends the export with
/// `CONFLICT`: it is started again three times, from the first record.
#[test]
fn an_export_the_ncp_ends_with_conflict_is_started_again() {
    let (hub, sim) = formed(17);
    sim.with(|s| s.table_devices = (1..=40u8).map(|i| ([i; 8], u16::from(i), None)).collect());
    let whole = hub.backup_export(true).unwrap();
    sim.with(|s| s.export_conflicts = 3);
    assert_eq!(hub.backup_export(true).unwrap(), whole);
    sim.with(|s| s.export_conflicts = 4);
    assert_eq!(hub.backup_export(true).unwrap_err(), Error::Status(Status::Conflict));
    assert_eq!(sim.state().export_conflicts, 0);
    hub.shutdown();
    sim.stop();
}

/// A resume that fails half way (the endpoint's replay times out after the
/// same-cookie reboot's `NWK_INIT`) does not count as done: the next
/// session of that NCP, a plain resync with the network up, resumes in
/// full and replays the endpoint.
#[test]
fn a_failed_resume_is_not_taken_for_done_at_the_next_resync() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    hub.form(FormRequest { channel_mask: 1 << 17, ..FormRequest::default() }).unwrap();
    hub.add_endpoint(EndpointRecord {
        ep: 1,
        profile: 0x0104,
        device_id: 0x0005,
        version: 0,
        in_clusters: vec![0x0000],
        out_clusters: vec![0x0006],
    })
    .unwrap();
    assert!(hub.wait_status(T, |s| s.network_state == 2));
    sim.with(|s| {
        s.same_cookie_reboots = true;
        s.stall = Some(ids::NWK_ADD_ENDPOINT);
    });
    let resumes = hub.status().resumes;
    let boots = sim.state().boots;
    sim.reboot();
    while sim.state().boots == boots {
        std::thread::sleep(Duration::from_millis(1));
    }
    // NWK_INIT ran, the endpoint's replay times out: the resume fails.
    assert!(hub.wait_status(T, |s| s.last_error.as_deref().is_some_and(|e| e.starts_with("resume:"))));
    assert_eq!(hub.status().resumes, resumes);
    assert_eq!(sim.state().network_state, 2);
    assert!(sim.state().endpoints.is_empty());
    // The same NCP instance, network up: a plain resync of the link.
    sim.with(|s| s.stall = None);
    hub.client().reopen();
    assert!(hub.wait_status(T, |s| s.resumes > resumes));
    assert_eq!(sim.state().endpoints, vec![1], "endpoint replayed at the next session");
    hub.shutdown();
    sim.stop();
}

/// An update tells the NCP before it takes the reset line, and does not wait
/// for one that hangs or has no session.
#[test]
fn a_reset_is_announced_and_an_ncp_that_hangs_holds_nothing_up() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    let boots = sim.state().boots;
    assert!(hub.announce_reset(T));
    assert_eq!(sim.state().boots, boots + 1, "restarted by itself before the lines are taken");
    assert!(hub.wait_status(T, |s| s.resumes > 1));
    sim.with(|s| s.stall = Some(ids::SYS_RESET));
    let t = Instant::now();
    assert!(!hub.announce_reset(Duration::from_millis(200)));
    assert!(t.elapsed() < T / 2);
    assert_eq!(sim.state().boots, boots + 1);
    hub.shutdown();
    let t = Instant::now();
    assert!(!hub.announce_reset(T));
    assert!(t.elapsed() < Duration::from_millis(500));
    sim.stop();
}

#[test]
fn resync_resends_in_doubt_requests_with_retry() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    sim.with(|s| s.stall = Some(ids::SYS_ECHO));
    let ticket = hub.client().start(ids::SYS_ECHO, b"once".to_vec(), CallOpts::default()).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    sim.with(|s| s.stall = None);
    hub.client().reopen();
    let outcome = ticket.wait().unwrap();
    assert_eq!(&outcome.reply.payload[1..], b"once");
    let echoes: Vec<bool> =
        sim.state().requests.iter().filter(|(id, _)| *id == ids::SYS_ECHO).map(|(_, retry)| *retry).collect();
    assert_eq!(echoes, vec![false, true]);
    hub.shutdown();
    sim.stop();
}

#[test]
fn restart_fails_in_doubt_requests_with_link_reset() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    sim.with(|s| s.stall = Some(ids::SYS_ECHO));
    let ticket = hub.client().start(ids::SYS_ECHO, b"lost".to_vec(), CallOpts::default()).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    sim.with(|s| s.stall = None);
    sim.reboot();
    assert_eq!(ticket.wait().unwrap_err(), Error::LinkReset);
    assert_eq!(echo(&hub, b"after").unwrap(), b"after");
    hub.shutdown();
    sim.stop();
}

/// A request to be sent again after a resync, when the NCP restarts before
/// that session is ready: the new instance never gets it, as the old one may
/// have done it.
#[test]
fn a_request_is_not_sent_again_to_a_restarted_ncp() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    let count = |id: u16| sim.state().requests.iter().filter(|(i, _)| *i == id).count();
    let sent = |id: u16, n: usize| {
        let t = Instant::now();
        while count(id) < n {
            assert!(t.elapsed() < T);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    sim.with(|s| s.stall = Some(ids::SYS_ECHO));
    let opts = CallOpts { session: Some(hub.client().generation()), resync: true, ..CallOpts::default() };
    let ticket = hub.client().start(ids::SYS_ECHO, b"lost".to_vec(), opts).unwrap();
    sent(ids::SYS_ECHO, 1);
    let negotiated = count(ids::SYS_NEGOTIATE);
    sim.with(|s| s.stall = Some(ids::SYS_NEGOTIATE));
    hub.client().reopen();
    sent(ids::SYS_NEGOTIATE, negotiated + 1);
    sim.reboot();
    sim.with(|s| s.stall = None);
    assert_eq!(ticket.wait().unwrap_err(), Error::LinkReset);
    assert_eq!(count(ids::SYS_ECHO), 1);
    hub.shutdown();
    sim.stop();
}

/// The backup of a network with two devices with a link key and
/// EmberZNet's root.
fn keyed_stream(channel: u8) -> Vec<u8> {
    let (hub, sim) = formed(channel);
    sim.with(|s| {
        s.table_devices = vec![([0xA1; 8], 0x1111, Some(0x80)), ([0xB2; 8], 0x2222, None)];
        s.link_keys = vec![([0xA1; 8], [0x42; 16]), ([0xB2; 8], [0x43; 16])];
        s.hashed_root = Some([0x44; 16]);
    });
    let stream = hub.backup_export(true).unwrap();
    hub.shutdown();
    sim.stop();
    stream
}

/// The NCP commits, but its link resets before the answer goes out: the
/// restore goes on in the next session of the same NCP, with the answer the
/// NCP kept, or (up to 0.1.13) when the NCP shows all of the restore: the
/// network that was not there before, both counters, every key and the root.
#[test]
fn a_restore_survives_a_link_reset_during_its_commit() {
    use crate::sim::RestoreFlaw::*;
    let stream = keyed_stream(17);
    for (cached, flaw, there_before) in [
        (true, None, false),
        (true, None, true),
        (false, None, false),
        (false, None, true),
        (false, Some(Key), false),
        (false, Some(NwkCounter), false),
        (false, Some(ApsCounter), false),
        (false, Some(Root), false),
    ] {
        let (hub, sim) = formed(20);
        let restore = |session, revision| hub.backup_restore_in(&stream, crate::lifecycle::RestoreOptions::default(), session, revision);
        // Both test networks are formed with the same random numbers.
        sim.with(|s| s.ext_pan_id = [0x99; 8]);
        if there_before {
            restore(None, None).unwrap();
        }
        let (session, revision) = (hub.client().generation(), hub.network_revision());
        sim.with(|s| (s.lose_commit_answer, s.restore_flaw) = (Some(cached), flaw));
        let r = restore(Some(session), Some(revision));
        let label = format!("cached {cached}, {flaw:?}, there before {there_before}");
        assert_eq!(sim.state().retries_served, u32::from(cached), "{label}");
        if cached || flaw.is_none() && !there_before {
            let r = r.expect(&label);
            assert_ne!(r.session, session);
            assert_eq!(r.session, hub.client().generation());
            assert_eq!((r.children, r.link_keys_on_ncp, r.link_keys_host_backed), (1, 2, 0), "{label}");
            assert!(r.nwk_fc_start > 10_000 && r.aps_fc_start > 10_000);
            assert_eq!((hub.status().ownership, hub.status().last_error), (Ownership::Owned, None));
        } else {
            assert!(matches!(r, Err(Error::RestoreUnknown(_))), "{label}: {r:?}");
        }
        hub.shutdown();
        sim.stop();
    }
}

/// Once the commit was sent, an error is no ordinary failure, neither the
/// NCP's answer to it nor one after it: the NCP may have done it.
#[test]
fn an_error_after_a_sent_commit_leaves_the_restore_unknown() {
    let stream = keyed_stream(17);
    for id in [ids::BKP_RESTORE_COMMIT, ids::NWK_GET_INFO] {
        let (hub, sim) = formed(20);
        sim.with(|s| s.refusals = vec![(id, Status::Busy)]);
        let r = hub.backup_restore(&stream, crate::lifecycle::RestoreOptions::default());
        assert!(matches!(&r, Err(Error::RestoreUnknown(why)) if why.contains("Busy")), "{id:04X}: {r:?}");
        let e = crate::coord::coord_error(r.unwrap_err());
        assert_eq!(e.meaning(), &hub_coord::CoordError::DeliveryUnknown);
        hub.shutdown();
        sim.stop();
    }
}

/// The devices whose key the NCP does not take are named, before and after.
#[test]
fn a_restore_names_the_devices_without_a_key() {
    let stream = keyed_stream(17);
    for (limit, room, left) in [(None, (2, Some(2), true), vec![]), (Some(1), (2, Some(1), false), vec![[0xB2; 8]])] {
        let (hub, sim) = formed_on(|sim| sim.with(|s| s.restore_link_keys = limit));
        assert_eq!(hub.restore_key_room(&stream), room);
        let r = hub.backup_restore(&stream, crate::lifecycle::RestoreOptions::default()).unwrap();
        assert_eq!((r.without_key.clone(), usize::from(r.link_keys_host_backed)), (left.clone(), left.len()));
        hub.shutdown();
        sim.stop();
    }
}

#[test]
fn aps_data_waits_for_the_confirm() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    hub.form(FormRequest::default()).unwrap();
    let req = ApsDataRequest {
        dst: ApsDst::Nwk(0x1234),
        dst_ep: 1,
        src_ep: 1,
        profile: 0x0104,
        cluster: 0x0006,
        tx_options: 0x01,
        radius: 0,
        non_member_radius: 0,
        priority: 1,
        relays: None,
        alias: None,
        asdu: &[0x01, 0x01, 0x02],
    };
    let confirm = hub.send_aps(&req, T).unwrap();
    assert_eq!((confirm.status, confirm.dst_nwk), (0, 0x1234));
    hub.shutdown();
    sim.stop();
}

fn image(version: u32, len: usize) -> (FwImage, Vec<u8>) {
    let data: Vec<u8> = (0..len).map(|i| (i * 7 + version as usize) as u8).collect();
    (FwImage { size: len as u32, sha256: sha256(&data), version, format: 1, flags: 0 }, data)
}

#[test]
fn firmware_update_is_staged_activated_and_confirmed() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    hub.form(FormRequest::default()).unwrap();
    let (img, data) = image(0x0001_0100, 5000);
    let slot = hub.fw_update(&img, &mut SliceSource(data)).unwrap();
    assert_eq!(slot, 1);
    assert!(hub.wait_status(T, |s| s.fw == FwState::Confirmed { version: 0x0001_0100 }), "{:?}", hub.status().fw);
    let st = sim.state();
    assert_eq!((st.running, st.trial), (1, false));
    assert!(hub.store_state().fw_pending.is_none());
    let slots = hub.fw_slots().unwrap();
    assert_eq!(slots[1].state, slot_state::RUNNING);
    // Confirmed images survive a reboot.
    reboot(&hub, &sim);
    assert!(hub.wait_ready(T));
    assert_eq!(echo(&hub, b"x").unwrap(), b"x");
    assert_eq!(sim.state().running, 1);
    hub.shutdown();
    sim.stop();
}

#[test]
fn rolled_back_update_is_reported() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    hub.form(FormRequest::default()).unwrap();
    sim.with(|s| s.crash_trial = true);
    let (img, data) = image(0x0002_0000, 1500);
    hub.fw_update(&img, &mut SliceSource(data)).unwrap();
    assert!(
        hub.wait_status(T, |s| s.fw == FwState::RolledBack { expected: 0x0002_0000, running: 0x0001_0000 }),
        "{:?}",
        hub.status().fw
    );
    assert_eq!(sim.state().running, 0);
    assert!(hub.store_state().fw_pending.is_none());
    // Larger than the 4 MB layout's slot: refused before FW_BEGIN.
    let big = FwImage { size: 0x1E_0001, ..img };
    let begins = sim.state().requests.iter().filter(|(id, _)| *id == ids::FW_BEGIN).count();
    assert_eq!(hub.fw_update(&big, &mut SliceSource(Vec::new())), Err(Error::Status(Status::TooLarge)));
    assert_eq!(sim.state().requests.iter().filter(|(id, _)| *id == ids::FW_BEGIN).count(), begins);
    hub.shutdown();
    sim.stop();
}

/// The trial image runs the network with an NWK frame counter below the
/// one before the activation: not confirmed (it rolls back at its next
/// reset), and the update says why.
#[test]
fn trial_with_a_lower_frame_counter_is_not_confirmed() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    hub.form(FormRequest::default()).unwrap();
    let (img, data) = image(0x0001_0100, 3000);
    hub.fw_update(&img, &mut SliceSource(data)).unwrap();
    sim.with(|s| s.fc_back = 3 * 0x1000);
    assert!(hub.wait_status(T, |s| matches!(&s.fw, FwState::Failed(w) if w.contains("frame counter"))), "{:?}", hub.status().fw);
    assert!(sim.state().trial, "left unconfirmed");
    assert!(!sim.state().requests.iter().any(|(id, _)| *id == ids::FW_CONFIRM));
    // A reset rolls it back.
    sim.with(|s| s.fc_back = 0);
    reboot(&hub, &sim);
    assert!(hub.wait_status(T, |s| matches!(s.fw, FwState::RolledBack { .. })), "{:?}", hub.status().fw);
    assert_eq!(sim.state().running, 0);
    hub.shutdown();
    sim.stop();
}

/// The trial image boots without a network while the hub owns one (the
/// store holds it): the NCP itself would confirm, but the hub does not. The
/// update fails with the reason, and the hub resets the NCP at once (one
/// `SYS_RESET`, no factory reset): the trial rolls back to the previous
/// image, which still has the network, and the next session reports it.
#[test]
fn trial_without_the_hubs_network_is_not_confirmed() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    hub.form(FormRequest::default()).unwrap();
    assert!(hub.store_state().network.is_some());
    sim.with(|s| s.trial_without_network = true);
    let resets = |sim: &SimNcp| sim.state().requests.iter().filter(|(id, _)| *id == ids::SYS_RESET).count();
    let before = resets(&sim);
    let boots = sim.state().boots;
    let (img, data) = image(0x0001_0100, 3000);
    hub.fw_update(&img, &mut SliceSource(data)).unwrap();
    // No manual reboot: the hub's own reset rolls the trial back.
    assert!(
        hub.wait_status(T, |s| s.fw == FwState::RolledBack { expected: 0x0001_0100, running: 0x0001_0000 }),
        "{:?}",
        hub.status().fw
    );
    assert!(hub.wait_status(T, |s| s.ownership == Ownership::Owned), "{:?}", hub.status().ownership);
    let st = sim.state();
    assert_eq!((st.running, st.trial), (0, false));
    assert!(!st.requests.iter().any(|(id, _)| *id == ids::FW_CONFIRM), "never confirmed");
    assert_eq!(resets(&sim) - before, 1, "one SYS_RESET");
    // The activation's reboot and the rollback's: no factory reset, no more.
    assert_eq!(st.boots - boots, 2);
    assert!(hub.store_state().fw_pending.is_none());
    assert!(hub.status().last_error.as_deref().is_some_and(|e| e.contains("rolled back")), "{:?}", hub.status().last_error);
    hub.shutdown();
    sim.stop();
}

/// A refused image (`FW_FINISH`: a bad signature) fails the update, the
/// transaction is aborted and nothing is activated; the timings are kept.
#[test]
fn refused_image_is_aborted_and_not_activated() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    sim.with(|s| s.finish_refusal = Some(Status::SecurityError));
    let (img, data) = image(0x0001_0100, 3000);
    assert_eq!(hub.fw_update(&img, &mut SliceSource(data)), Err(Error::Status(Status::SecurityError)));
    assert!(matches!(&hub.status().fw, FwState::Failed(w) if w.starts_with("FW_FINISH")), "{:?}", hub.status().fw);
    let st = sim.state();
    assert!(st.requests.iter().any(|(id, _)| *id == ids::FW_ABORT));
    assert!(!st.requests.iter().any(|(id, _)| *id == ids::FW_ACTIVATE));
    assert!(hub.store_state().fw_pending.is_none());
    assert!(hub.fw_timings().transfer_ms > 0 || st.requests.iter().any(|(id, _)| *id == ids::FW_WRITE));
    hub.shutdown();
    sim.stop();
}

#[test]
fn held_trial_rolls_back_on_reset() {
    let mut cfg = HubConfig::default();
    cfg.resume.hold_trial = true;
    let (hub, sim) = start_with(Store::volatile(), cfg);
    assert!(hub.wait_ready(T));
    hub.form(FormRequest::default()).unwrap();
    // Same version as the running image: only the slot tells them apart.
    let (img, data) = image(0x0001_0000, 1500);
    assert_eq!(hub.fw_update(&img, &mut SliceSource(data)).unwrap(), 1);
    assert!(hub.wait_status(T, |s| s.slots.iter().any(|x| x.slot == 1 && x.state == slot_state::RUNNING_TRIAL)));
    assert!(sim.state().trial, "held, not confirmed");
    reboot(&hub, &sim);
    assert!(
        hub.wait_status(T, |s| s.fw == FwState::RolledBack { expected: 0x0001_0000, running: 0x0001_0000 }),
        "{:?}",
        hub.status().fw
    );
    assert_eq!(sim.state().running, 0);
    assert!(hub.store_state().fw_pending.is_none());
    hub.shutdown();
    sim.stop();
}

#[test]
fn store_survives_a_hub_restart() {
    let flash = Arc::new(std::sync::Mutex::new(MemFlash::new(32, 4096)));
    struct Shared(Arc<std::sync::Mutex<MemFlash>>);
    impl Flash for Shared {
        fn sector_size(&self) -> u32 {
            self.0.lock().unwrap().sector_size()
        }
        fn sectors(&self) -> u32 {
            self.0.lock().unwrap().sectors()
        }
        fn read(&mut self, o: u32, b: &mut [u8]) -> std::io::Result<()> {
            self.0.lock().unwrap().read(o, b)
        }
        fn write(&mut self, o: u32, d: &[u8]) -> std::io::Result<()> {
            self.0.lock().unwrap().write(o, d)
        }
        fn erase(&mut self, s: u32) -> std::io::Result<()> {
            self.0.lock().unwrap().erase(s)
        }
    }
    let (host, ncp) = pipe::pair();
    let sim = SimNcp::start(ncp);
    let (rx, tx) = host.split();
    let mut cfg = HubConfig::default();
    cfg.driver.lines = vec![Line::BR_DEFAULT];
    let hub = Hub::start(cfg.clone(), rx, tx, None, Store::open(Box::new(Shared(flash.clone()))).unwrap(), rng());
    assert!(hub.wait_ready(T));
    let net = hub.form(FormRequest::default()).unwrap();
    hub.shutdown();
    sim.stop();

    // New hub process, same NCP state (formed-down after its reboot).
    let (host, ncp) = pipe::pair();
    let sim2 = SimNcp::start(ncp);
    let st = sim.state();
    sim2.with(|s| {
        s.network_state = 1;
        s.pan_id = st.pan_id;
        s.ext_pan_id = st.ext_pan_id;
        s.channel = st.channel;
        s.key = st.key;
    });
    let (rx, tx) = host.split();
    let store = Store::open(Box::new(Shared(flash))).unwrap();
    assert_eq!(store.state().network.map(|n| n.pan_id), Some(net.pan_id));
    let hub = Hub::start(cfg, rx, tx, None, store, rng());
    assert!(hub.wait_status(T, |s| s.resumes > 0));
    assert_eq!(hub.status().ownership, Ownership::Owned);
    assert_eq!(sim2.state().network_state, 2);
    hub.shutdown();
    sim2.stop();
}

#[test]
fn inventory_merges_ncp_table_children_and_neighbors() {
    use crate::inventory::source;
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    let (a, b, c, d, e) = ([0xA1; 8], [0xB2; 8], [0xC3; 8], [0xD4; 8], [0xE5; 8]);
    sim.with(|s| s.table_devices = vec![(a, 0x1111, Some(0x80)), (b, 0x2222, None), (c, 0x3333, None)]);
    // The master NCP image answers DIAG_GET_CHILDREN/NEIGHBORS UNSUPPORTED.
    let inv = hub.ncp_devices().unwrap();
    assert_eq!(inv.unsupported, vec![ids::DIAG_GET_CHILDREN, ids::DIAG_GET_NEIGHBORS]);
    assert_eq!(inv.devices.iter().map(|x| (x.ieee, x.nwk)).collect::<Vec<_>>(), vec![(a, 0x1111), (b, 0x2222), (c, 0x3333)]);

    let own = hub.client().session().unwrap().info.as_ref().unwrap().ieee_active;
    sim.with(|s| {
        s.children = Some(vec![(a, 0x1112, 0x8C), (d, 0x4444, 0x80)]);
        s.neighbors = Some(vec![(own, 0x0000, 0, 3), (d, 0x4444, 2, 1), (e, 0x5555, 1, 4)]);
    });
    let inv = hub.ncp_devices().unwrap();
    assert!(inv.unsupported.is_empty());
    let got: Vec<_> = inv.devices.iter().map(|x| (x.ieee, x.nwk, x.capability, x.sources)).collect();
    assert_eq!(
        got,
        vec![
            // A child's live address and capability win over the table's.
            (a, 0x1112, Some(0x8C), source::TABLE | source::CHILD),
            (b, 0x2222, None, source::TABLE),
            (c, 0x3333, None, source::TABLE),
            (d, 0x4444, Some(0x80), source::CHILD | source::NEIGHBOR),
        ],
        "the coordinator and a previous child are left out"
    );
    hub.shutdown();
    sim.stop();
}

fn formed(channel: u8) -> (Hub, SimNcp) {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    hub.form(FormRequest { channel_mask: 1 << channel, ..FormRequest::default() }).unwrap();
    (hub, sim)
}

#[test]
fn energy_scan_reports_every_channel_of_the_mask() {
    let (hub, sim) = formed(15);
    let scan = hub.energy_scan(0x07FF_F800, 3, 1).unwrap();
    assert_eq!(scan.iter().map(|c| c.channel).collect::<Vec<_>>(), (11..=26).collect::<Vec<_>>());
    assert_eq!(scan[5].energy, sim.state().energy[5]);
    let two = hub.energy_scan((1 << 15) | (1 << 25), 2, 1).unwrap();
    assert_eq!(two.iter().map(|c| c.channel).collect::<Vec<_>>(), vec![15, 25]);
    // An NCP image without it answers UNSUPPORTED_COMMAND.
    sim.with(|s| s.unsupported.push(ids::NWK_ENERGY_SCAN));
    assert_eq!(hub.energy_scan(0x07FF_F800, 3, 1), Err(Error::Status(Status::UnsupportedCommand)));
    hub.shutdown();
    sim.stop();
}

#[test]
fn channel_change_moves_the_network_and_the_store() {
    let (hub, sim) = formed(15);
    let done = hub.change_channel(20).unwrap();
    assert_eq!((done.channel, done.nwk_update_id), (20, 1));
    assert_eq!(sim.state().channel, 20);
    let stored = hub.store_state().network.unwrap();
    assert_eq!((stored.channel, stored.nwk_update_id), (20, 1));
    let st = hub.status().network.unwrap();
    assert_eq!((st.channel, st.nwk_update_id), (20, 1));
    assert_eq!(hub.change_channel(27), Err(Error::Status(Status::InvalidParameter)));
    // The current channel completes without a new update ID.
    assert_eq!(hub.change_channel(20).unwrap().nwk_update_id, 1);
    // A resume after an NCP reboot keeps it.
    let resumes = hub.status().resumes;
    reboot(&hub, &sim);
    assert!(hub.wait_status(T, |s| s.resumes > resumes));
    assert_eq!(hub.status().ownership, Ownership::Owned);
    assert_eq!(hub.store_state().network.unwrap().channel, 20);
    hub.shutdown();
    sim.stop();
}

#[test]
fn tx_power_is_applied_persisted_and_replayed() {
    let (hub, sim) = formed(15);
    assert_eq!(hub.stored_tx_power(), None);
    assert_eq!(hub.set_tx_power(30).unwrap(), 20, "the NCP clamps to its limit");
    assert_eq!(hub.set_tx_power(-4).unwrap(), -4);
    assert_eq!(hub.stored_tx_power(), Some(-4));
    assert_eq!(hub.status().network.unwrap().tx_power, -4);
    sim.with(|s| s.tx_power = 8);
    let resumes = hub.status().resumes;
    reboot(&hub, &sim);
    assert!(hub.wait_status(T, |s| s.resumes > resumes));
    assert_eq!(sim.state().tx_power, -4, "replayed in the resume");
    hub.shutdown();
    sim.stop();
}

#[test]
fn zrhp_admin_zdo_requests_and_coordinator_tables() {
    use hub_coord::{CoordError, NetworkAdmin};

    use crate::coord::ZrhpAdmin;
    use crate::sim::SimRemote;

    let (hub, sim) = formed(15);
    let admin = ZrhpAdmin::new(hub.clone());
    sim.with(|s| {
        s.remotes = vec![SimRemote { nwk: 0x1111, ieee: [0x11; 8], neighbors: vec![([0x22; 8], 0x2222, 1, 2, 150)], routes: vec![] }];
        s.undeliverable = vec![(0x3333, 0xA7)];
    });
    let t = Duration::from_millis(500);
    // Mgmt_Lqi_req with TSN 0xA1: the response after its TSN.
    let rsp = admin.zdo_request(0x1111, 0x0031, &[0xA1, 0], t).unwrap();
    assert_eq!(&rsp[..4], &[0, 1, 0, 1], "status, total, start, count");
    assert_eq!(sim.state().aps.last().map(|p| p.ends_with(&[0xA1, 0])), Some(true), "the caller's TSN");
    assert_eq!(admin.zdo_request(0x2222, 0x0031, &[0xA2, 0], t), Err(CoordError::Timeout), "no response");
    match admin.zdo_request(0x3333, 0x0031, &[0xA3, 0], t) {
        Err(CoordError::NoAck(c)) => assert_eq!(c.value, 0xA7),
        r => panic!("{r:?}"),
    }
    let tables = admin.coordinator_tables(false);
    assert!(tables.routes.is_none());
    let e = tables.children.unwrap_err();
    assert_eq!((e.meaning(), e.to_string().as_str()), (&CoordError::Unsupported, "NCP status UnsupportedCommand"));
    hub.shutdown();
    sim.stop();
}

#[test]
fn diagnostics_counters_status_and_tables() {
    let (hub, sim) = formed(15);
    let link = hub.diag_counters(0x01).unwrap();
    assert!(link.iter().all(|(id, _)| id >> 8 == 1) && link.contains(&(0x0101, 120)));
    let all = hub.diag_counters(0xFF).unwrap();
    assert!(all.iter().any(|(id, _)| *id == 0x0701));
    hub.diag_reset_counters(0x01).unwrap();
    assert!(hub.diag_counters(0x01).unwrap().iter().all(|(_, v)| *v == 0));
    let st = hub.ncp_status().unwrap();
    assert_eq!((st.network_state, st.uptime_s), (2, 3600));
    let fc = hub.frame_counters().unwrap();
    assert_eq!(fc.stride, STRIDE);
    let (a, b, c, d, e) = ([0xA1; 8], [0xB2; 8], [0xC3; 8], [0xD4; 8], [0xE5; 8]);
    sim.with(|s| {
        s.neighbors = Some(vec![(a, 0x1111, 1, 2), (b, 0x2222, 1, 2), (c, 0x3333, 2, 1), (d, 0x4444, 2, 1), (e, 0x5555, 1, 4)]);
        s.routes = vec![(0x1111, 0x1111, 0), (0x6666, 0x2222, 0), (0x7777, 0x1111, 1)];
        s.children = Some(vec![(c, 0x3333, 0x80), (d, 0x4444, 0x80)]);
    });
    let n = hub.coordinator_neighbors().unwrap();
    assert_eq!(n.iter().map(|x| x.nwk).collect::<Vec<_>>(), vec![0x1111, 0x2222, 0x3333, 0x4444, 0x5555], "all pages");
    let r = hub.coordinator_routes().unwrap();
    assert_eq!(r.iter().map(|x| (x.dst, x.next_hop)).collect::<Vec<_>>(), vec![(0x1111, 0x1111), (0x6666, 0x2222), (0x7777, 0x1111)]);
    assert_eq!(hub.coordinator_children().unwrap().len(), 2);
    assert!(hub.maintenance_caps().contains(&"energy_scan"));
    hub.shutdown();
    sim.stop();
}

#[test]
fn backup_exports_and_restores_onto_a_fresh_ncp() {
    use zigbee_zrhp::records::{RawRecords, Record, verify_stream};
    let (hub, sim) = formed(17);
    let (a, b) = ([0xA1; 8], [0xB2; 8]);
    sim.with(|s| {
        s.table_devices = vec![(a, 0x1111, Some(0x80)), (b, 0x2222, None)];
        s.link_keys = vec![(a, [0x42; 16])];
    });
    let net = hub.store_state().network.unwrap();
    let stream = hub.backup_export(true).unwrap();
    assert_eq!(verify_stream(&stream).unwrap(), 7, "node, network, key, TCLK, 2 devices, RS_PARAMS");
    let has_key = RawRecords::new(&stream)
        .flatten()
        .any(|(_, tlv)| matches!(zigbee_zrhp::codec::Reader::new(tlv).read::<Record>(), Ok(Record::NetworkKey(k)) if k.key == net.network_key));
    assert!(has_key);
    let without = hub.backup_export(false).unwrap();
    assert_eq!(verify_stream(&without).unwrap(), 5, "no key records");
    let limit = sim.state().nwk_limit;
    hub.shutdown();
    sim.stop();

    // A fresh NCP and an empty store.
    let (hub2, sim2) = start(Store::volatile());
    assert!(hub2.wait_ready(T));
    assert!(hub2.wait_status(T, |s| s.ownership == Ownership::NoNetwork));
    let report = hub2.backup_restore(&stream, crate::lifecycle::RestoreOptions::default()).unwrap();
    let st = sim2.state();
    assert_eq!((st.network_state, st.pan_id, st.channel, st.key), (2, net.pan_id, 17, net.network_key));
    assert_eq!(st.table_devices.len(), 2);
    assert!(report.nwk_fc_start >= limit + 10_000, "start above the exported limit plus the margin");
    assert_eq!((report.children, report.link_keys_on_ncp), (1, 1));
    let stored = hub2.store_state().network.unwrap();
    assert_eq!((stored.pan_id, stored.ext_pan_id, stored.network_key), (net.pan_id, net.ext_pan_id, net.network_key));
    assert!(hub2.store_state().fc[0].unwrap().limit >= report.nwk_fc_start);
    assert_eq!(hub2.status().ownership, Ownership::Owned);
    // Survives an NCP reboot as the owned network.
    let resumes = hub2.status().resumes;
    reboot(&hub2, &sim2);
    assert!(hub2.wait_status(T, |s| s.resumes > resumes));
    assert_eq!(hub2.status().ownership, Ownership::Owned);
    hub2.shutdown();
    sim2.stop();
}

/// A store whose network the NCP lost reports "restore needed"; a restore
/// that brings the network back up clears it (it stayed until a restart).
#[test]
fn a_restore_clears_restore_needed() {
    let (hub, sim) = formed(17);
    let stream = hub.backup_export(true).unwrap();
    let mut store = Store::volatile();
    store.commit(crate::store::Change::Network(hub.store_state().network.unwrap())).unwrap();
    hub.shutdown();
    sim.stop();
    let (hub2, sim2) = start(store);
    assert!(hub2.wait_status(T, |s| s.ownership == Ownership::Lost));
    assert!(hub2.status().last_error.as_deref().is_some_and(|e| e.contains("restore needed")), "{:?}", hub2.status().last_error);
    hub2.backup_restore(&stream, crate::lifecycle::RestoreOptions::default()).unwrap();
    assert_eq!(hub2.status().ownership, Ownership::Owned);
    assert_eq!(hub2.status().last_error, None);
    hub2.shutdown();
    sim2.stop();
}

#[test]
fn leave_reset_then_form_a_new_network() {
    let (hub, sim) = formed(15);
    let old = hub.store_state().network.unwrap();
    assert_eq!(hub.form(FormRequest::default()).unwrap_err(), Error::Status(Status::AlreadyExists));
    hub.leave_reset(false).unwrap();
    assert!(hub.store_state().network.is_none());
    assert_eq!(hub.status().ownership, Ownership::NoNetwork);
    assert_eq!(sim.state().network_state, 0);
    let flags = || sim.state().log.iter().filter(|(id, _)| *id == ids::NWK_LEAVE_RESET).map(|(_, p)| p.clone()).collect::<Vec<_>>();
    assert_eq!(flags(), [vec![0x03]], "keep the IEEE override and the host endpoints; a local wipe, no Leave on air");
    let new = hub.form(FormRequest { channel_mask: 1 << 25, pan_id: Some(0x1A2B), ..FormRequest::default() }).unwrap();
    assert_eq!((new.pan_id, new.channel), (0x1A2B, 25));
    assert_ne!(new.network_key, old.network_key);
    assert_eq!(hub.status().ownership, Ownership::Owned);
    // An explicit "leave network": the Leave is broadcast first (bit2).
    hub.leave_reset(true).unwrap();
    assert_eq!(flags(), [vec![0x03], vec![0x07]]);
    hub.shutdown();
    sim.stop();
}

#[test]
fn ownership_tag_follows_the_owned_network() {
    use hub_coord::{NetworkIdentity, OwnerTag, RegistryState};
    use hub_store::{KvStore, OWNER_KEY, kv};
    let tag = |hub: &Hub| hub.with_store(|s| s.kv_get(OWNER_KEY).map(|t| OwnerTag::decode(&t).unwrap()));
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    assert_eq!((hub.registry(), tag(&hub)), (RegistryState::Untagged, None), "nothing stored, nothing tagged");

    // Forming tags the records with the network.
    hub.form(FormRequest { channel_mask: 1 << 15, ..FormRequest::default() }).unwrap();
    let net = hub.store_state().network.unwrap();
    let t = tag(&hub).unwrap();
    assert_eq!((t.backend.as_str(), hub.registry()), ("zrhp", RegistryState::Owned));
    let id = t.identity.unwrap();
    assert_eq!((id.ext_pan_id, id.pan_id, id.channel), (net.ext_pan_id, net.pan_id, 15));
    assert_eq!(id.key_id, Some(NetworkIdentity::key_id_for(&net.network_key)));

    // A channel change rewrites the informative channel.
    hub.change_channel(20).unwrap();
    assert_eq!(tag(&hub).unwrap().identity.unwrap().channel, 20);

    // The NCP left its network and runs another one the hub adopts: the
    // records are not that network's.
    hub.leave_reset(false).unwrap();
    sim.with(|s| (s.network_state, s.pan_id, s.ext_pan_id, s.channel, s.key) = (2, 0x5555, [9; 8], 11, [7; 16]));
    let resumes = hub.status().resumes;
    reboot(&hub, &sim);
    assert!(hub.wait_status(T, |s| s.resumes > resumes));
    assert_eq!(hub.status().ownership, Ownership::Owned, "the lifecycle adopted the NCP's network");
    assert_eq!(hub.registry().as_str(), "foreign");
    assert_eq!(tag(&hub).unwrap().identity.unwrap().ext_pan_id, net.ext_pan_id, "the tag is kept");
    let denied = kv::with(&hub, |s| s.put("dev/zb:1", b"{}"));
    assert_eq!(denied.unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
    kv::with(&hub, |s| s.put("udef/a", b"x")).unwrap();
    assert_eq!(hub.stats(), hub.status().journal);

    // The operator adopts them for the running network.
    assert_eq!(hub.registry_adopt().unwrap(), RegistryState::Owned);
    assert_eq!(tag(&hub).unwrap().identity.unwrap().ext_pan_id, [9; 8]);
    kv::with(&hub, |s| s.put("dev/zb:1", b"{}")).unwrap();
    hub.shutdown();
    sim.stop();
}

#[test]
fn a_refused_formation_leaves_the_store_and_the_records_as_they_were() {
    use hub_coord::RegistryState;
    use hub_store::OWNER_KEY;
    let (hub, sim) = formed(15);
    hub.with_store(|s| s.kv_put("dev/zb:1", b"{}")).unwrap();
    hub.leave_reset(false).unwrap();
    let tag = hub.with_store(|s| s.kv_get(OWNER_KEY));
    // The NCP refuses NWK_FORM (a layout-mismatch NCP: INVALID_STATE).
    sim.with(|s| s.form_refusal = Some(Status::InvalidState));
    let e = hub.form(FormRequest { channel_mask: 1 << 20, ..FormRequest::default() }).unwrap_err();
    assert_eq!(e, Error::Status(Status::InvalidState));
    assert_eq!(hub.store_state().network, None, "no network the NCP never had");
    assert_eq!(hub.with_store(|s| s.kv_get(OWNER_KEY)), tag, "the tag as before");
    assert_eq!(hub.registry(), RegistryState::Owned);
    assert_eq!(hub.with_store(|s| crate::coord::owner::open(s, true)), RegistryState::Owned);
    // The next session finds nothing to restore.
    let resumes = hub.status().resumes;
    reboot(&hub, &sim);
    assert!(hub.wait_status(T, |s| s.resumes > resumes));
    assert_eq!(hub.status().ownership, Ownership::NoNetwork);
    // Once the NCP takes it, the formation goes through.
    sim.with(|s| s.form_refusal = None);
    hub.form(FormRequest { channel_mask: 1 << 20, ..FormRequest::default() }).unwrap();
    assert_eq!(hub.store_state().network.map(|n| n.channel), Some(20));
    assert_eq!(hub.status().ownership, Ownership::Owned);
    hub.shutdown();
    sim.stop();
}

#[test]
fn a_refused_first_formation_leaves_the_hub_untagged() {
    use hub_coord::RegistryState;
    use hub_store::OWNER_KEY;
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    sim.with(|s| s.form_refusal = Some(Status::InvalidState));
    assert!(hub.form(FormRequest::default()).is_err());
    assert_eq!(hub.store_state().network, None);
    assert_eq!(hub.with_store(|s| s.kv_get(OWNER_KEY)), None);
    assert_eq!(hub.registry(), RegistryState::Untagged);
    assert_eq!(hub.status().ownership, Ownership::NoNetwork);
    hub.shutdown();
    sim.stop();
}

/// A store a hub without the fix left behind: the network of a refused
/// formation, never confirmed (channel 0), on an NCP without a network.
#[test]
fn an_unconfirmed_stored_network_is_dropped_when_the_ncp_has_none() {
    use crate::store::{Change, NetworkRecord};
    let mut store = Store::volatile();
    let n = NetworkRecord {
        pan_id: 0x1A2B,
        ext_pan_id: [8, 7, 6, 5, 4, 3, 2, 1],
        channel: 0,
        channel_mask: 1 << 13,
        network_key: [0x11; 16],
        key_seq: 0,
        nwk_update_id: 0,
        tx_power: 0,
        nwk_manager: 0,
    };
    store.commit(Change::Network(n)).unwrap();
    let (hub, sim) = start(store);
    assert!(hub.wait_status(T, |s| s.ownership != Ownership::Unknown));
    assert_eq!(hub.status().ownership, Ownership::NoNetwork, "not lost: nothing to restore");
    assert_eq!(hub.store_state().network, None);
    hub.form(FormRequest { channel_mask: 1 << 13, ..FormRequest::default() }).unwrap();
    assert_eq!(hub.status().ownership, Ownership::Owned);
    hub.shutdown();
    sim.stop();

    // A confirmed network (its channel known) the NCP lost still needs a
    // restore.
    let mut store = Store::volatile();
    store.commit(Change::Network(NetworkRecord { channel: 13, ..n })).unwrap();
    let (hub, sim) = start(store);
    assert!(hub.wait_status(T, |s| s.ownership != Ownership::Unknown));
    assert_eq!(hub.status().ownership, Ownership::Lost);
    assert!(hub.store_state().network.is_some());
    hub.shutdown();
    sim.stop();
}

fn unconfirmed_record() -> crate::store::NetworkRecord {
    crate::store::NetworkRecord {
        pan_id: 0x1A2B,
        ext_pan_id: [8, 7, 6, 5, 4, 3, 2, 1],
        channel: 0,
        channel_mask: 1 << 13,
        network_key: [0x11; 16],
        key_seq: 0,
        nwk_update_id: 0,
        tx_power: 0,
        nwk_manager: 0,
    }
}

/// A stored network whose formation's outcome was never confirmed (its
/// channel still 0) but that devices or frame counters used, or that an
/// NCP confirmed, is kept when the NCP has no network: a restore needs its
/// key.
#[test]
fn a_stored_network_that_may_have_run_is_kept() {
    use crate::lifecycle::CONFIRMED_KEY;
    use crate::store::{Change, DeviceRecord, FcRecord};
    let n = unconfirmed_record();
    let used: [&dyn Fn(&mut Store); 4] = [
        &|s| s.commit(Change::Device(DeviceRecord { ieee: [1, 2, 3, 4, 5, 6, 7, 8], nwk: 0x1234, capability: 0x8E, flags: 0, last_seen: 0 })).unwrap(),
        &|s| s.commit(Change::Fc(1, FcRecord { key_seq: 0, limit: 0x400, generation: 1 })).unwrap(),
        &|s| s.kv_put("dev/zb:0102030405060708", b"{}").unwrap(),
        &|s| s.kv_put(CONFIRMED_KEY, &n.ext_pan_id).unwrap(),
    ];
    for (i, use_it) in used.iter().enumerate() {
        let mut store = Store::volatile();
        store.commit(Change::Network(n)).unwrap();
        use_it(&mut store);
        let (hub, sim) = start(store);
        assert!(hub.wait_status(T, |s| s.ownership != Ownership::Unknown));
        assert_eq!(hub.status().ownership, Ownership::Lost, "case {i}");
        assert_eq!(hub.store_state().network, Some(n), "case {i}: kept");
        hub.shutdown();
        sim.stop();
    }
}

/// The NCP reports the stored network up after a formation whose outcome
/// was unknown: the hub fills in its channel and confirms it.
#[test]
fn a_late_confirmation_makes_the_stored_network_the_hubs() {
    use crate::lifecycle::CONFIRMED_KEY;
    use crate::store::{Change, FcRecord};
    use zigbee_zrhp::msg::network::EvtNetworkState;
    let n = unconfirmed_record();
    let mut store = Store::volatile();
    store.commit(Change::Network(n)).unwrap();
    store.commit(Change::Fc(1, FcRecord { key_seq: 0, limit: 0x400, generation: 1 })).unwrap();
    let (hub, sim) = start(store);
    assert!(hub.wait_status(T, |s| s.ownership != Ownership::Unknown));
    assert_eq!(hub.status().ownership, Ownership::Lost);
    // The NCP finished forming it after all.
    sim.with(|s| (s.network_state, s.pan_id, s.ext_pan_id, s.channel, s.key) = (2, n.pan_id, n.ext_pan_id, 13, n.network_key));
    let ev = crate::driver::encode_body(&EvtNetworkState { state: 2, reason: 0, zb_status: 0, req_tid: 0 }).unwrap();
    sim.inject_event(ids::EVT_NETWORK_STATE, ev);
    until("confirmed", || hub.store_state().network.is_some_and(|r| r.channel == 13));
    assert_eq!(hub.status().ownership, Ownership::Owned);
    assert_eq!(hub.with_store(|s| s.kv_get(CONFIRMED_KEY)), Some(n.ext_pan_id.to_vec()));
    hub.shutdown();
    sim.stop();
}

#[test]
fn a_layout_mismatch_fatal_is_the_running_ncps_until_its_stack_runs() {
    use crate::lifecycle::FATAL_LAYOUT_MISMATCH;
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    assert_eq!(hub.fatal(), None);
    // A 4 MB image on a 2 MB H2.
    sim.with(|s| s.layout_mismatch = true);
    reboot(&hub, &sim);
    until("the fatal", || hub.fatal().is_some());
    let f = hub.fatal().unwrap();
    assert_eq!((f.kind, f.code, f.text.as_str()), (FATAL_LAYOUT_MISMATCH, 2 << 20, "layout mismatch"));
    assert_eq!(hub.status().ownership, Ownership::NoNetwork);
    // Forming is refused before anything is stored or sent.
    let forms = || sim.state().requests.iter().filter(|(id, _)| *id == ids::NWK_FORM).count();
    let e = hub.form(FormRequest::default()).unwrap_err();
    assert!(e.to_string().contains("runs no Zigbee stack"), "{e}");
    assert_eq!((hub.store_state().network, forms()), (None, 0));
    // Other firmware (a new boot without the fatal): no fault, forming works.
    sim.with(|s| s.layout_mismatch = false);
    reboot(&hub, &sim);
    until("no fatal", || hub.fatal().is_none() && hub.status().ownership == Ownership::NoNetwork);
    hub.form(FormRequest::default()).unwrap();
    assert_eq!(hub.status().ownership, Ownership::Owned);
    hub.shutdown();
    sim.stop();
}

/// A stack that keeps failing: known until the NCP's next boot, or until it
/// should have restarted long ago; its restart is counted, is no fatal that
/// other firmware has to fix, and the network stays.
#[test]
fn a_failing_stack_is_reported_until_the_ncp_restarts_or_recovers() {
    let (hub, sim) = formed(17);
    assert_eq!(hub.stack_report(), None);
    for n in 1..=2 {
        sim.stack_failing(1234, 50_000);
        until("failing", || hub.stack_report().is_some_and(|r| r.failing.is_some()));
        let f = hub.stack_report().unwrap().failing.unwrap();
        assert!(f.failures == 1234 && (10..20).contains(&f.for_s) && (40..=50).contains(&f.restart_in_s), "{f:?}");
        sim.stack_fatal(6000);
        until("counted", || hub.stack_report().is_some_and(|r| r.restarts == n));
        assert_eq!((hub.fatal(), hub.status().last_error), (None, None));
        reboot(&hub, &sim);
        until("the next boot", || hub.stack_report().unwrap().failing.is_none() && hub.status().network_state == 2);
        assert_eq!(hub.status().ownership, Ownership::Owned);
    }
    let r = hub.stack_report().unwrap();
    assert!(r.last_restart_s <= r.previous_restart_s && r.previous_restart_s.is_some(), "{r:?}");
    // It recovered: nothing tells, only the restart does not come.
    sim.stack_failing(7, 0);
    until("failing", || hub.stack_report().unwrap().failing.is_some());
    std::thread::sleep(Duration::from_secs(5));
    until("recovered", || hub.stack_report().unwrap().failing.is_none());
    assert_eq!(hub.stack_report().unwrap().restarts, 2);
    hub.shutdown();
    sim.stop();
}

fn until(what: &str, f: impl Fn() -> bool) {
    let t = std::time::Instant::now();
    while !f() {
        assert!(t.elapsed() < T, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A port that rings its bell is read by the driver's own thread; one
/// that cannot gets the reader thread. Both carry a session through an NCP
/// reboot, and a shutdown waits until nothing reads the port any more.
#[test]
fn the_port_is_read_by_the_driver_or_a_reader_thread() {
    for bell in [true, false] {
        let (hub, sim) = if bell { start(Store::volatile()) } else { start_without_bell(Store::volatile()) };
        assert!(hub.wait_ready(T));
        assert_eq!(hub.client().has_reader(), !bell);
        let big = vec![0xA5; 600];
        for _ in 0..20 {
            assert_eq!(echo(&hub, &big).unwrap(), big, "bell {bell}");
        }
        reboot(&hub, &sim);
        assert!(hub.wait_ready(T));
        assert_eq!(echo(&hub, b"after").unwrap(), b"after", "bell {bell}");
        assert!(hub.client().shutdown_and_wait(T), "bell {bell}");
        hub.shutdown();
        sim.stop();
    }
}

/// The process's CPU time (user + system).
fn cpu_time() -> Duration {
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
    let t = |tv: libc::timeval| Duration::from_secs(tv.tv_sec as u64) + Duration::from_micros(tv.tv_usec as u64);
    t(u.ru_utime) + t(u.ru_stime)
}

/// The port read by the driver (a bell) or by a reader thread: echo
/// round trips and CPU time, idle and under load (with the simulated NCP
/// in the same process). `cargo test -p hub-ncp --release --lib
/// port_reading_latency_and_cpu -- --ignored --nocapture`.
#[test]
#[ignore = "a benchmark: run it alone, with --nocapture"]
fn port_reading_latency_and_cpu() {
    for bell in [true, false] {
        let (hub, sim) = if bell { start(Store::volatile()) } else { start_without_bell(Store::volatile()) };
        assert!(hub.wait_ready(T));
        for _ in 0..200 {
            echo(&hub, b"warm").unwrap();
        }
        let (cpu, at) = (cpu_time(), std::time::Instant::now());
        hub.client().take_latency();
        std::thread::sleep(Duration::from_secs(5));
        let idle_cpu = cpu_time() - cpu;
        let idle_passes = hub.client().take_latency().passes;
        let idle = at.elapsed();
        let mut rtts = Vec::new();
        let (cpu, at) = (cpu_time(), std::time::Instant::now());
        for i in 0..5000u32 {
            let t = std::time::Instant::now();
            echo(&hub, &i.to_le_bytes().repeat(16)).unwrap();
            rtts.push(t.elapsed());
        }
        let (busy_cpu, busy) = (cpu_time() - cpu, at.elapsed());
        rtts.sort();
        let mean = rtts.iter().sum::<Duration>() / rtts.len() as u32;
        let pct = |p: usize| rtts[rtts.len() * p / 100];
        eprintln!(
            "{}: echo of 64 B x{}: mean {:?}, p50 {:?}, p99 {:?}, max {:?}; CPU {:.1} % busy ({:?} in {:?}), {:.2} % idle ({:?} in {:?}, {} driver passes/s)",
            if bell { "bell (driver reads)" } else { "reader thread" },
            rtts.len(),
            mean,
            pct(50),
            pct(99),
            rtts.last().unwrap(),
            100.0 * busy_cpu.as_secs_f64() / busy.as_secs_f64(),
            busy_cpu,
            busy,
            100.0 * idle_cpu.as_secs_f64() / idle.as_secs_f64(),
            idle_cpu,
            idle,
            idle_passes as f64 / idle.as_secs_f64(),
        );
        hub.shutdown();
        sim.stop();
    }
}

/// A burst of outstanding requests (here held by the NCP until they time
/// out) does not keep its room in the driver's table once answered.
#[test]
fn a_burst_of_requests_gives_its_room_back() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    sim.with(|s| s.stall = Some(ids::SYS_ECHO));
    let opts = CallOpts::timeout(Duration::from_millis(500));
    let tickets: Vec<_> = (0..16).map(|_| hub.client().start(ids::SYS_ECHO, b"x".to_vec(), opts).unwrap()).collect();
    until("the burst outstanding at once", || hub.client().pending_room() >= 16);
    for t in tickets {
        assert!(matches!(t.wait(), Err(Error::Timeout)));
    }
    sim.with(|s| s.stall = None);
    until("its room given back", || hub.client().pending_room() <= 4);
    assert_eq!(echo(&hub, b"after").unwrap(), b"after");
    hub.shutdown();
    sim.stop();
}

/// zrh-lite's link (`minimal-link`): the minimal host's receive window of
/// 4 (spec 3.3), so the NCP sends at most 4 frames unacknowledged; a burst
/// of large indications still arrives whole and in order.
#[cfg(feature = "minimal-link")]
#[test]
fn the_minimal_link_runs_a_window_of_four() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    assert_eq!(sim.state().link_tx_window, 4);
    let got = Arc::new(std::sync::Mutex::new(Vec::new()));
    let g = got.clone();
    hub.subscribe_into(Box::new(move |m, _| {
        if m.msg_id == ids::EVT_APS_DATA_INDICATION {
            g.lock().unwrap().push(m.payload.clone());
        }
        true
    }));
    let sent: Vec<Vec<u8>> = (0..64u8).map(|i| crate::sim::indication(0x1000, 0, 1, 1, 0x0104, 6, &[i; 500])).collect();
    // Six at a time: the simulated NCP's queue holds 4 KiB per endpoint.
    for (i, chunk) in sent.chunks(6).enumerate() {
        for p in chunk {
            sim.inject_event(ids::EVT_APS_DATA_INDICATION, p.clone());
        }
        until("the burst delivered", || got.lock().unwrap().len() == (i * 6 + chunk.len()));
    }
    assert!(got.lock().unwrap().iter().zip(&sent).all(|(g, s)| g[g.len() - 500..] == s[s.len() - 500..]));
    hub.shutdown();
    sim.stop();
}

/// The NCP's log reaches the hub's: the hub grants the LOG endpoint
/// credit, so the records the NCP kept from its reset arrive (with the
/// embedded profile's zero credit they never did), then the ones after,
/// up to the hub's level; a level set goes to the NCP, into the store and
/// into every later session.
#[test]
fn the_ncps_log_reaches_the_hubs() {
    use zigbee_zrhp::msg::log::EvtLogDropped;
    crate::sim::install_logger();
    let (host, ncp) = pipe::pair();
    let sim = SimNcp::start(ncp);
    for text in ["CTUNE 0x78 from MFG_CTUNE", "IEEE from DEVINFO", "foreign NVM3 found: wiped", "NV journals ok"] {
        sim.log_record(3, text);
    }
    let (rx, tx) = host.split();
    let mut cfg = HubConfig::default();
    cfg.driver.lines = vec![Line::BR_DEFAULT];
    let hub = Hub::start(cfg, rx, tx, None, Store::volatile(), rng());
    until("the boot records", || hub.ncp_log().forwarded == 4);
    assert_eq!(hub.ncp_log().level, 3, "info by default");
    assert_eq!(sim.state().log_level, None, "no LOG_CONFIG without a level set");
    sim.log_record(4, "debug: not shown at info");
    sim.log_record(2, "a warning");
    until("the warning", || hub.ncp_log().forwarded == 5);

    hub.set_ncp_log(1).unwrap();
    assert_eq!(sim.state().log_level, Some(1));
    assert_eq!(hub.with_store(|s| s.kv_get(crate::lifecycle::LOG_KEY)), Some(vec![1]));
    sim.log_record(2, "a warning, not shown at error");
    sim.log_record(1, "an error");
    until("the error", || hub.ncp_log().forwarded == 6);
    let mut b = vec![0u8; 16];
    let n = zigbee_zrhp::codec::encode_into(&EvtLogDropped { count: 7, first_seq: 40 }, &mut b).unwrap();
    sim.inject_event(ids::EVT_LOG_DROPPED, b[..n].to_vec());
    until("the drop report", || hub.ncp_log().dropped == 7);

    sim.with(|s| s.log_level = None);
    let resumes = hub.status().resumes;
    reboot(&hub, &sim);
    assert!(hub.wait_status(T, |s| s.resumes > resumes));
    assert_eq!(sim.state().log_level, Some(1), "replayed in the resume");
    assert_eq!(hub.ncp_log().forwarded, 6);
    hub.shutdown();
    sim.stop();
}

/// LOG credit is the driver's choice: without it (the backend probe's) the
/// NCP keeps its log, so the records it kept since its reset are left to
/// the hub's session, which grants it ([`the_ncps_log_reaches_the_hubs`]).
#[test]
fn a_driver_without_log_credit_leaves_the_ncps_log() {
    use crate::driver::{self, DriverConfig, DriverEvent};
    let (host, ncp) = pipe::pair();
    let sim = SimNcp::start(ncp);
    sim.log_record(3, "CTUNE 0x78 from MFG_CTUNE");
    let (rx, tx) = host.split();
    let cfg = DriverConfig { lines: vec![Line::BR_DEFAULT], auto_ready: true, log_credits: 0, ..DriverConfig::default() };
    let (client, events) = driver::start(cfg, rx, tx, 0x5EED_0012);
    assert!(client.wait_state(T, |s| s == crate::SessionState::Ready).is_some());
    assert_eq!(echo_on(&client, b"x").unwrap(), b"x", "the session works");
    // Three keepalive intervals (a late grant travels with the next ACK).
    let t = std::time::Instant::now();
    while let Some(left) = Duration::from_millis(1500).checked_sub(t.elapsed()) {
        if let Ok(DriverEvent::Event(m)) = events.recv_timeout(left) {
            assert_ne!(m.msg_id, ids::EVT_LOG_RECORD, "a log record without LOG credit");
        }
    }
    assert!(client.shutdown_and_wait(T));
    sim.stop();
}

fn echo_on(c: &crate::Client, data: &[u8]) -> Result<Vec<u8>, Error> {
    let rsp = c.call(&SysEcho { data: Rest(data) }, CallOpts::default())?;
    Ok(rsp.payload[1..].to_vec())
}

/// `host_caps` bit 4 (`CHILD_POLL_EVENTS`) goes only to an NCP that
/// advertises capability bit 25: one without it (NCP 0.1.3) negotiates
/// once, without the bit, as before; with it a second `SYS_NEGOTIATE`
/// opts in, and the next session opts in at once.
#[test]
fn child_poll_events_are_asked_only_of_an_ncp_that_has_them() {
    use zigbee_zrhp::msg::system::host_caps::CHILD_POLL_EVENTS;
    // The sim NCP advertises no `ROUTE_RECORD_EVENTS` here.
    let base = HubConfig::default().driver.host_caps & !(CHILD_POLL_EVENTS | crate::driver::HOST_ROUTE_RECORD_EVENTS);
    for child_polls in [false, true] {
        let (host, ncp) = pipe::pair();
        let sim = SimNcp::start(ncp);
        sim.with(|s| s.child_polls = child_polls);
        let (rx, tx) = host.split();
        let mut cfg = HubConfig::default();
        cfg.driver.lines = vec![Line::BR_DEFAULT];
        let hub = Hub::start(cfg, rx, tx, None, Store::volatile(), rng());
        assert!(hub.wait_ready(T));
        let negotiated = hub.client().session().unwrap().negotiated.host_caps;
        if child_polls {
            assert_eq!(sim.state().negotiations, [base, base | CHILD_POLL_EVENTS]);
            assert_eq!(negotiated, base | CHILD_POLL_EVENTS);
            reboot(&hub, &sim);
            // The new session's `SYS_NEGOTIATE`: `wait_ready` alone may
            // still see the old session's `Ready` (#229).
            until("the new session's negotiation", || sim.state().negotiations.len() > 2);
            assert!(hub.wait_ready(T));
            assert_eq!(sim.state().negotiations[2..], [base | CHILD_POLL_EVENTS]);
        } else {
            assert_eq!(sim.state().negotiations, [base]);
            assert_eq!(negotiated, base);
        }
        hub.shutdown();
        sim.stop();
    }
}

/// `host_caps` bit5 (`ROUTE_RECORD_EVENTS`) is in the hub's default and
/// goes only to an NCP with capability bit 26, independently of bit 4.
#[test]
fn route_record_events_are_asked_only_of_an_ncp_that_has_them() {
    use crate::driver::{HOST_ROUTE_RECORD_EVENTS, NCP_ROUTE_RECORD_EVENTS, host_caps_for};
    use zigbee_zrhp::msg::system::{caps, host_caps};
    let wanted = HubConfig::default().driver.host_caps;
    assert_ne!(wanted & HOST_ROUTE_RECORD_EVENTS, 0, "the hub wants them");
    let base = wanted & !(HOST_ROUTE_RECORD_EVENTS | host_caps::CHILD_POLL_EVENTS);
    assert_eq!(host_caps_for(wanted, 0), base);
    assert_eq!(host_caps_for(wanted, NCP_ROUTE_RECORD_EVENTS), base | HOST_ROUTE_RECORD_EVENTS);
    assert_eq!(
        host_caps_for(wanted, NCP_ROUTE_RECORD_EVENTS | caps::CHILD_POLL_EVENTS),
        wanted
    );
    assert_eq!(host_caps_for(wanted, caps::CHILD_POLL_EVENTS), base | host_caps::CHILD_POLL_EVENTS);
    // The spec's bits (zigbee-rs 7.2, 8.8).
    assert_eq!((HOST_ROUTE_RECORD_EVENTS, NCP_ROUTE_RECORD_EVENTS), (0x20, 0x0400_0000));
}

/// The coordinator capability `route_records` (whole paths in the passive
/// map, `network/paths` notes) needs the NCP's bit 26 and the session's
/// opt-in both.
#[test]
fn the_route_records_capability_needs_the_ncp_bit_and_the_opt_in() {
    use crate::driver::{HOST_ROUTE_RECORD_EVENTS, NCP_ROUTE_RECORD_EVENTS, Negotiated};
    let session = |ncp_caps, host_caps| Negotiated {
        major: 1,
        minor: 0,
        ncp_caps,
        capacities: Vec::new(),
        fw: String::new(),
        build_id: [0; 8],
        chip: 0,
        host_caps,
        tx_power_range: None,
    };
    let records = |ncp, host| crate::coord::capabilities(&session(ncp, host)).route_records;
    assert!(records(NCP_ROUTE_RECORD_EVENTS, HOST_ROUTE_RECORD_EVENTS));
    assert!(!records(NCP_ROUTE_RECORD_EVENTS, 0), "not opted in");
    assert!(!records(0, HOST_ROUTE_RECORD_EVENTS), "an NCP without bit 26");
}

/// An NCP that never answers after the hub's start (an H2 left in its ROM
/// loader) is reset once through its EN line, and then comes up; one that
/// answers, or a stopped hub, is not reset.
#[test]
fn a_silent_ncp_is_reset_once_at_the_start() {
    use std::sync::Mutex;
    #[derive(Clone, Default)]
    struct Lines {
        resets: Arc<AtomicU32>,
        ncp: Arc<Mutex<Option<pipe::End>>>,
        sim: Arc<Mutex<Option<SimNcp>>>,
    }
    impl crate::transport::NcpControl for Lines {
        fn reset(&mut self) -> std::io::Result<()> {
            self.resets.fetch_add(1, Ordering::SeqCst);
            // Out of the ROM loader: the NCP's application answers.
            if let Some(end) = self.ncp.lock().unwrap().take() {
                *self.sim.lock().unwrap() = Some(SimNcp::start(end));
            }
            Ok(())
        }
        fn enter_rom_loader(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let (host, ncp) = pipe::pair();
    let lines = Lines::default();
    *lines.ncp.lock().unwrap() = Some(ncp);
    let (rx, tx) = host.split();
    let mut cfg = HubConfig::default();
    cfg.driver.lines = vec![Line::BR_DEFAULT];
    let hub = Hub::start(cfg, rx, tx, Some(Box::new(lines.clone())), Store::volatile(), rng());
    assert!(hub.reset_if_silent(Duration::from_millis(300)));
    assert!(hub.wait_ready(T));
    assert!(!hub.reset_if_silent(Duration::ZERO), "it answers");
    assert_eq!(lines.resets.load(Ordering::SeqCst), 1);
    hub.shutdown();
    lines.sim.lock().unwrap().take().unwrap().stop();

    // `hub rom` stops the hub first: a stopped hub resets nothing.
    let (host, _ncp) = pipe::pair();
    let lines = Lines::default();
    let (rx, tx) = host.split();
    let mut cfg = HubConfig::default();
    cfg.driver.lines = vec![Line::BR_DEFAULT];
    let hub = Hub::start(cfg, rx, tx, Some(Box::new(lines.clone())), Store::volatile(), rng());
    hub.shutdown();
    assert!(hub.client().wait_state(T, |s| s == crate::SessionState::Stopped).is_some());
    assert!(!hub.reset_if_silent(Duration::ZERO));
    assert_eq!(lines.resets.load(Ordering::SeqCst), 0);
}

/// A hub whose NCP never answers, its resets limited to `limit`; `fail`:
/// how many of them the reset line refuses first.
fn never_answering(limit: Option<u32>, fail: u32) -> (Hub, WdLines, pipe::End) {
    let (host, ncp) = pipe::pair();
    let lines = WdLines::default();
    lines.fail.store(fail, Ordering::SeqCst);
    let (rx, tx) = host.split();
    let mut cfg = HubConfig::default();
    cfg.driver.lines = vec![Line::BR_DEFAULT];
    cfg.silent_resets = limit;
    cfg.watchdog =
        Some(hub_coord::watchdog::WatchdogConfig { backoff_min: Duration::from_secs(1), backoff_max: Duration::from_secs(1), ..fast_watchdog() });
    (Hub::start(cfg, rx, tx, Some(Box::new(lines.clone())), Store::volatile(), rng()), lines, ncp)
}

/// A chip that never answers (no firmware) on a board that says so
/// (`silent_resets`) is reset twice, by the start's recovery and the
/// watchdog, then left alone: its owner may be flashing it over its own USB
/// port. A reset that did not work does not count, and without the limit
/// (every other hub) they go on.
#[test]
fn an_ncp_that_never_answers_is_reset_as_often_as_its_board_says() {
    let hubs = [never_answering(Some(2), 0), never_answering(Some(2), 2), never_answering(None, 0)];
    for (hub, ..) in &hubs {
        assert_eq!(hub.outage().map(|o| o.0), Some(0));
    }
    assert!(hubs[0].0.reset_if_silent(Duration::from_millis(100)));
    std::thread::sleep(Duration::from_secs(12));
    let made = |i: usize| hubs[i].1.resets.lock().unwrap().len();
    assert_eq!(made(0), 2, "{:?}", hubs[0].0.watchdog_report());
    assert_eq!(made(1), 2, "the two that failed are not among them: {:?}", hubs[1].0.watchdog_report());
    assert!(made(2) > 2, "{:?}", hubs[2].0.watchdog_report());
    assert!(hubs[0].0.outage().is_some_and(|(n, d)| n == 0 && d >= Duration::from_secs(12)));
    for (hub, ..) in &hubs {
        hub.shutdown();
    }
}

/// Every session makes the next outage another one, and it is timed from
/// the session's end.
#[test]
fn an_outage_has_the_number_of_its_last_session() {
    let (hub, sim, _lines) = start_watched();
    assert_eq!(hub.outage(), None, "it answers");
    let first = hub.client().generation();
    let wait = |what: &str, f: &dyn Fn() -> bool| {
        let t = std::time::Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(30), "{what}: {:?}", hub.outage());
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    sim.reboot();
    wait("another session", &|| hub.client().generation() > first);
    assert!(hub.wait_ready(T));
    std::thread::sleep(Duration::from_secs(3));
    sim.stop();
    wait("an outage", &|| hub.outage().is_some());
    let (n, since) = hub.outage().unwrap();
    assert!(n > first && since < Duration::from_secs(1), "{first} {n} {since:?}");
    hub.shutdown();
}

/// The watchdog tests' thresholds: seconds instead of minutes (the
/// lifecycle runs it once a second).
fn fast_watchdog() -> hub_coord::watchdog::WatchdogConfig {
    hub_coord::watchdog::WatchdogConfig {
        timeouts: 5,
        timeout_window: Duration::from_secs(30),
        probe_every: Duration::from_millis(200),
        probe_timeout: Duration::from_secs(1),
        probe_misses: 3,
        not_ready: Duration::from_secs(1),
        grace: Duration::from_millis(500),
        backoff_min: Duration::from_secs(5),
        backoff_max: Duration::from_secs(10),
        stable: Duration::from_secs(3600),
    }
}

/// The reset line of the watchdog tests: counts the resets (when) and
/// reboots the simulated NCP; `busy` as the Dongle Max's while its NCP
/// updater has the UART, `hold` as the S3's H2 updater's.
#[derive(Clone, Default)]
struct WdLines {
    resets: Arc<std::sync::Mutex<Vec<std::time::Instant>>>,
    sim: Arc<std::sync::Mutex<Option<SimNcp>>>,
    busy: Arc<std::sync::atomic::AtomicBool>,
    hold: Arc<crate::transport::UpdaterHold>,
    /// Resets that fail first (not counted).
    fail: Arc<AtomicU32>,
}

impl crate::transport::NcpControl for WdLines {
    fn reset(&mut self) -> std::io::Result<()> {
        if self.fail.load(Ordering::SeqCst) > 0 {
            self.fail.fetch_sub(1, Ordering::SeqCst);
            return Err(std::io::Error::other("no line"));
        }
        self.resets.lock().unwrap().push(std::time::Instant::now());
        if let Some(sim) = self.sim.lock().unwrap().as_ref() {
            sim.reboot();
        }
        Ok(())
    }
    fn enter_rom_loader(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn busy(&self) -> Option<&'static str> {
        self.busy.load(Ordering::SeqCst).then_some("ncp update").or_else(|| self.hold.busy())
    }
}

fn start_watched() -> (Hub, SimNcp, WdLines) {
    let (hub, sim, lines) = start_watched_on(Store::volatile(), fast_watchdog(), false);
    assert!(hub.wait_ready(T));
    (hub, sim, lines)
}

/// The S3's H2 update (`ncp/update/start`, firmware/hub `ncpflash`), its
/// hold on the watchdog through `UpdaterHold` (the S3's `H2Lines::busy`):
/// the H2 silent for longer than every threshold while the updater has its
/// UART and its ROM loader, then rebooted into the new firmware, then the
/// kept network restored onto it after the hub's restart: no reset. The
/// same silence once the hold ends resets it.
#[test]
fn watchdog_holds_during_an_h2_update_session() {
    let (hub, sim, lines) = start_watched();
    hub.form(FormRequest::default()).unwrap();
    lines.hold.set_update(true);
    sim.with(|s| s.stuck = true);
    std::thread::sleep(Duration::from_secs(5));
    let r = hub.watchdog_report().unwrap();
    assert_eq!((r.held, r.resets), (Some("ncp update"), 0), "{r:?}");
    // The new firmware boots and answers.
    sim.with(|s| s.stuck = false);
    sim.reboot();
    std::thread::sleep(Duration::from_secs(2));
    assert!(hub.wait_ready(T));
    // The hub restarted on it: the kept network's restore.
    lines.hold.set_update(false);
    lines.hold.set_restore(true);
    sim.with(|s| s.stuck = true);
    std::thread::sleep(Duration::from_secs(5));
    let r = hub.watchdog_report().unwrap();
    assert_eq!((r.held, r.resets), (Some("restore"), 0), "{r:?}");
    assert!(lines.resets.lock().unwrap().is_empty());
    // Released, the NCP still silent: the hold was what kept it.
    lines.hold.set_restore(false);
    let t = std::time::Instant::now();
    while lines.resets.lock().unwrap().is_empty() && t.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(lines.resets.lock().unwrap().len(), 1, "{:?}", hub.watchdog_report());
    hub.shutdown();
    sim.stop();
}

/// A hub on `store` with `wd`, its NCP `stuck` from the start.
fn start_watched_on(store: Store, wd: hub_coord::watchdog::WatchdogConfig, stuck: bool) -> (Hub, SimNcp, WdLines) {
    let (host, ncp) = pipe::pair();
    let sim = SimNcp::start(ncp);
    sim.with(|s| s.stuck = stuck);
    let lines = WdLines::default();
    *lines.sim.lock().unwrap() = Some(sim.clone());
    let (rx, tx) = host.split();
    let mut cfg = HubConfig::default();
    cfg.driver.lines = vec![Line::BR_DEFAULT];
    cfg.watchdog = Some(wd);
    let hub = Hub::start(cfg, rx, tx, Some(Box::new(lines.clone())), store, rng());
    (hub, sim, lines)
}

/// The watchdog's memory in the host store.
fn kept_watchdog(hub: &Hub) -> Option<hub_coord::watchdog::WatchdogMemory> {
    hub.with_store(|s| s.kv_get(crate::lifecycle::WATCHDOG_KEY).and_then(|m| hub_coord::watchdog::WatchdogMemory::decode(&m)))
}

/// A store as a restarted hub finds it: the watchdog's memory `kept`.
fn store_with(kept: hub_coord::watchdog::WatchdogMemory) -> Store {
    let mut store = Store::volatile();
    store.kv_put(crate::lifecycle::WATCHDOG_KEY, &kept.encode()).unwrap();
    store
}

/// The backoff survives hub restarts (a crash loop with a stuck NCP): the
/// reset is kept in the host store, and a hub started on it waits the
/// backoff before its first reset instead of resetting at once; a stable
/// NCP ends the streak, kept once.
#[test]
fn watchdog_backoff_survives_a_hub_restart() {
    let (hub, sim, lines) = start_watched();
    assert_eq!(kept_watchdog(&hub), None);
    sim.with(|s| s.stuck = true);
    let t = std::time::Instant::now();
    while lines.resets.lock().unwrap().is_empty() && t.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let kept = kept_watchdog(&hub).expect("kept at the reset");
    assert_eq!((kept.level, kept.resets), (1, 1));
    hub.shutdown();
    sim.stop();

    // Restarted, the NCP still stuck: not ready after 1 s, but the first
    // reset waits the backoff (5 s), as the next one would have.
    let (hub, sim, lines) = start_watched_on(store_with(kept), fast_watchdog(), true);
    let t = std::time::Instant::now();
    std::thread::sleep(Duration::from_secs(4));
    let r = hub.watchdog_report().unwrap();
    assert!(lines.resets.lock().unwrap().is_empty(), "{r:?}");
    assert!(r.resets == 1 && r.deferred >= 1 && r.backoff_s > 0, "{r:?}");
    while lines.resets.lock().unwrap().is_empty() && t.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let after = lines.resets.lock().unwrap()[0] - t;
    assert!(after >= Duration::from_millis(4900), "{after:?}");
    let kept = kept_watchdog(&hub).unwrap();
    assert_eq!((kept.level, kept.resets), (2, 2));
    hub.shutdown();
    sim.stop();

    // Restarted with a healthy NCP: after the stable period the streak
    // ends and the backoff starts from the minimum again.
    let wd = hub_coord::watchdog::WatchdogConfig { stable: Duration::from_secs(2), ..fast_watchdog() };
    let (hub, sim, lines) = start_watched_on(store_with(kept), wd, false);
    assert!(hub.wait_ready(T));
    let t = std::time::Instant::now();
    while kept_watchdog(&hub).is_some_and(|m| m.level > 0) && t.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(kept_watchdog(&hub).map(|m| (m.level, m.resets)), Some((0, 2)));
    assert_eq!(hub.watchdog_report().unwrap().backoff_s, 0);
    assert!(lines.resets.lock().unwrap().is_empty());
    hub.shutdown();
    sim.stop();
}

/// A stuck NCP (the link acknowledges, nothing answers): missed
/// keepalives reset it once through its reset line; still stuck after it,
/// the next reset waits for the backoff.
#[test]
fn watchdog_resets_a_stuck_ncp_once_then_backs_off() {
    use hub_coord::watchdog::Stuck;
    let (hub, sim, lines) = start_watched();
    hub.form(FormRequest::default()).unwrap();
    sim.with(|s| s.stuck = true);
    let t = std::time::Instant::now();
    while lines.resets.lock().unwrap().len() < 2 && t.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let resets = lines.resets.lock().unwrap().clone();
    assert_eq!(resets.len(), 2, "{:?}", hub.watchdog_report());
    // Three missed keepalives (1 s each).
    assert!(resets[0] - t < Duration::from_secs(12), "{:?}", resets[0] - t);
    assert!(resets[1] - resets[0] >= Duration::from_millis(4900), "{:?}", resets[1] - resets[0]);
    let r = hub.watchdog_report().unwrap();
    assert_eq!(r.resets, 2);
    assert!(r.reset_line);
    // Rebooted and still stuck: no session, held back by the backoff.
    assert_eq!(r.last_reason, Some(Stuck::NotReady));
    assert!(r.deferred >= 1, "{r:?}");
    assert!(r.backoff_s > 0, "{r:?}");
    hub.shutdown();
    sim.stop();
}

/// A healthy network without traffic answers the keepalives: never reset.
#[test]
fn watchdog_never_resets_a_quiet_healthy_ncp() {
    let (hub, sim, lines) = start_watched();
    hub.form(FormRequest::default()).unwrap();
    // A keepalive every other second (its answer counts as one).
    std::thread::sleep(Duration::from_secs(7));
    let r = hub.watchdog_report().unwrap();
    assert!(r.probes >= 2, "{r:?}");
    assert_eq!((r.resets, r.probe_misses, r.timeouts, r.deferred), (0, 0, 0, 0), "{r:?}");
    assert!(lines.resets.lock().unwrap().is_empty());
    assert!(sim.state().requests.iter().any(|(id, _)| *id == ids::SYS_GET_STATUS));
    hub.shutdown();
    sim.stop();
}

/// While an NCP image is staged (the S3's H2), or while an NCP updater
/// has the NCP's lines (the Dongle Max's Gecko bootloader), a silent NCP
/// is not reset.
#[test]
fn watchdog_holds_during_an_ncp_update() {
    let (hub, sim, lines) = start_watched();
    sim.with(|s| s.stuck = true);
    let h = hub.clone();
    std::thread::spawn(move || {
        let (img, data) = image(0x0001_0100, 5000);
        let _ = h.fw_update(&img, &mut SliceSource(data));
    });
    std::thread::sleep(Duration::from_secs(5));
    let r = hub.watchdog_report().unwrap();
    assert_eq!(r.held, Some("ncp update"), "{r:?}");
    assert!(matches!(hub.status().fw, FwState::Staging { .. }), "{:?}", hub.status().fw);
    assert_eq!(r.resets, 0);
    assert!(lines.resets.lock().unwrap().is_empty());
    hub.shutdown();
    sim.stop();

    let (hub, sim, lines) = start_watched();
    lines.busy.store(true, Ordering::SeqCst);
    sim.with(|s| s.stuck = true);
    std::thread::sleep(Duration::from_secs(5));
    let r = hub.watchdog_report().unwrap();
    assert_eq!((r.held, r.resets), (Some("ncp update"), 0), "{r:?}");
    assert!(lines.resets.lock().unwrap().is_empty());
    hub.shutdown();
    sim.stop();
}

/// An NCP that is not the store's (a remote radio with a network of its
/// own, a swapped NCP): the resume stops at the mismatch, the records are
/// read-only, and what the NCP reports of its network (joins, frame
/// counter checkpoints) is not written into the store.
#[test]
fn another_ncps_events_leave_the_store_alone() {
    use hub_coord::RegistryState;
    use zigbee_zrhp::msg::network::EvtDeviceJoined;
    use zigbee_zrhp::msg::security::EvtFcCheckpoint;
    use zigbee_zrhp::types::Ieee;

    let mut store = Store::volatile();
    store.commit(crate::store::Change::Meta(crate::store::Meta { ncp_ieee: [9; 8], ..Default::default() })).unwrap();
    let (hub, sim) = start(store);
    assert!(hub.wait_status(T, |s| matches!(s.ownership, Ownership::Mismatch(_))));
    assert!(hub.ncp_mismatch());
    assert_eq!(hub.registry(), RegistryState::Unverified);
    let mut b = vec![0u8; 64];
    let ev = EvtDeviceJoined { nwk: 0x1234, ieee: Ieee::from_u64(0x00158d0001a2b3c4), parent_nwk: 0, join_type: 0, capability: 0x80, decision: 0 };
    let n = zigbee_zrhp::codec::encode_into(&ev, &mut b).unwrap();
    sim.inject_event(ids::EVT_DEVICE_JOINED, b[..n].to_vec());
    let n = zigbee_zrhp::codec::encode_into(&EvtFcCheckpoint { domain: 1, key_seq: 0, durable_limit: 0x1000, generation: 1 }, &mut b).unwrap();
    sim.inject_event(ids::EVT_FC_CHECKPOINT, b[..n].to_vec());
    // Both reached the hub (after the echo, in order) and were dropped.
    echo(&hub, b"after").unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let st = hub.store_state();
    assert!(st.devices.is_empty(), "{:?}", st.devices);
    assert_eq!(st.fc, [None, None]);
    assert_eq!(st.meta.ncp_ieee, [9; 8]);
    hub.shutdown();
    sim.stop();
}

// ── Install codes (`docs/install-codes.md`) ─────────────────────────

/// Made-up devices and key.
const IC_DEV: u64 = 0x5A52_5300_0000_00C1;
const OTHER_DEV: u64 = 0x5A52_5300_0000_00C2;
const IC_KEY: [u8; 16] = [0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xAB, 0xAC, 0xAD, 0xAE, 0xAF];
const ZA09: [u8; 16] = *b"ZigBeeAlliance09";

/// `(ieee, ttl_s)` of every `SEC_SET_INSTALL_KEY` the NCP took.
fn install_key_requests(sim: &SimNcp) -> Vec<(u64, u32)> {
    use crate::install_key::{SEC_SET_INSTALL_KEY, SecSetInstallKey};
    use zigbee_zrhp::codec::{Reader, Wire};
    sim.state()
        .log
        .iter()
        .filter(|(id, _)| *id == SEC_SET_INSTALL_KEY)
        .map(|(_, p)| {
            let r = SecSetInstallKey::read(&mut Reader::new(p)).unwrap();
            (r.ieee.to_u64(), r.ttl_s)
        })
        .collect()
}

/// `(duration_s, target, flags)` of every `NWK_PERMIT_JOIN` (the trace).
fn permit_requests(sim: &SimNcp) -> Vec<(u8, u16, u8)> {
    sim.with(|s| {
        s.trace
            .iter()
            .flatten()
            .filter(|(id, _)| *id == ids::NWK_PERMIT_JOIN)
            .map(|(_, p)| (p[0], u16::from_le_bytes([p[1], p[2]]), p[3]))
            .collect()
    })
}

/// A Device_annce of `ieee` as `nwk` reaches the NCP.
fn announce(sim: &SimNcp, ieee: u64, nwk: u16) {
    let mut zdp = vec![0x01];
    zdp.extend(nwk.to_le_bytes());
    zdp.extend(ieee.to_le_bytes());
    zdp.push(0x8E);
    sim.inject_event(ids::EVT_APS_DATA_INDICATION, crate::sim::indication(nwk, ieee, 0, 0, 0x0000, 0x0013, &zdp));
}

/// A formed network on a simulated NCP set up by `prepare` first.
fn formed_on(prepare: impl FnOnce(&SimNcp)) -> (Hub, SimNcp) {
    let (host, ncp) = pipe::pair();
    let sim = SimNcp::start(ncp);
    prepare(&sim);
    let (rx, tx) = host.split();
    let mut cfg = HubConfig::default();
    cfg.driver.lines = vec![Line::BR_DEFAULT];
    let hub = Hub::start(cfg, rx, tx, None, Store::volatile(), rng());
    assert!(hub.wait_ready(T));
    hub.form(FormRequest { channel_mask: 1 << 15, ..FormRequest::default() }).unwrap();
    sim.with(|s| s.trace = Some(Vec::new()));
    (hub, sim)
}

/// The derived key reaches the NCP's trust center (`SEC_SET_INSTALL_KEY`);
/// joining opens to install codes only (flags bit 1): the device with the
/// code reads the network key under its key only, another one is refused;
/// the admission marks the code; an NCP restart drops the NCP's table and
/// the resume replays the code (its remaining time) and the window (still
/// to install codes only); the device's Device_annce uses the code up and
/// removes the NCP's entry (`ttl_s` 0); a network reset drops them all.
#[test]
fn install_codes_reach_the_trust_center_and_come_back_after_an_ncp_restart() {
    let (hub, sim) = formed_on(|_| {});
    let caps = crate::coord::capabilities(&hub.client().session().unwrap().negotiated);
    assert!(caps.install_codes.keys && caps.install_codes.only_policy);
    assert_eq!(hub.install_code_capacity(), 8);
    assert!(hub.maintenance_caps().contains(&"install_codes"));

    hub.install_code_add(IC_DEV, IC_KEY, Duration::from_secs(600)).unwrap();
    assert_eq!(sim.install_keys(), [(IC_DEV, IC_KEY)]);
    assert_eq!(install_key_requests(&sim), [(IC_DEV, 600)]);
    let listed = hub.install_codes();
    assert_eq!((listed.len(), listed[0].ieee, listed[0].admitted), (1, IC_DEV, false));
    assert!((599..=600).contains(&listed[0].expires_in_s), "{listed:?}");

    hub.permit_join_with(60, None, true).unwrap();
    assert_eq!(permit_requests(&sim), [(60, 0xFFFC, 0x03)]);
    assert_eq!(sim.tc_admits(IC_DEV, IC_KEY), Some(true));
    assert_eq!(sim.tc_admits(IC_DEV, ZA09), Some(false), "the well-known key does not read it");
    assert_eq!(sim.tc_admits(OTHER_DEV, ZA09), None, "install codes only");
    assert!(!sim.associate(OTHER_DEV, 0x5A02));
    assert!(sim.associate(IC_DEV, 0x5A01));
    until("admitted", || hub.install_codes().first().is_some_and(|c| c.admitted));

    // The NCP restarts: its table is gone, the resume fills it again.
    let resumes = hub.status().resumes;
    reboot(&hub, &sim);
    assert!(hub.wait_status(T, |s| s.resumes > resumes));
    assert_eq!(sim.install_keys(), [(IC_DEV, IC_KEY)], "replayed");
    let (ieee, ttl) = *install_key_requests(&sim).last().unwrap();
    assert!(ieee == IC_DEV && (590..=600).contains(&ttl), "the remaining time: {ttl}");
    let (secs, target, flags) = *permit_requests(&sim).last().unwrap();
    assert!((55..=60).contains(&secs) && target == 0xFFFC && flags == 0x03, "{:?}", permit_requests(&sim));
    assert_eq!(sim.tc_admits(OTHER_DEV, ZA09), None, "still to install codes only");
    assert!(hub.install_codes()[0].admitted, "the hub's mark stays");

    // The device announces itself: the code is used up, on both sides.
    announce(&sim, IC_DEV, 0x5A01);
    until("used up", || hub.install_codes().is_empty());
    until("the NCP's entry removed", || sim.install_keys().is_empty());
    assert_eq!(install_key_requests(&sim).last(), Some(&(IC_DEV, 0)));
    assert_eq!(hub.install_code_remove(IC_DEV), Ok(false), "nothing left to remove");

    // Open to everyone again: flags bit 1 off.
    hub.permit_join_with(60, None, false).unwrap();
    assert_eq!(permit_requests(&sim).last(), Some(&(60, 0xFFFC, 0x01)));
    assert_eq!(sim.tc_admits(OTHER_DEV, ZA09), Some(true));

    // A network reset drops every code, on the NCP and in the hub.
    hub.install_code_add(OTHER_DEV, [7; 16], Duration::from_secs(600)).unwrap();
    hub.leave_reset(false).unwrap();
    assert!(hub.install_codes().is_empty());
    assert!(sim.install_keys().is_empty());
    hub.shutdown();
    sim.stop();
}

/// The table holds 8 codes (the hub refuses the ninth without asking the
/// NCP; a code of a device already there is replaced); a removal goes to
/// the NCP (`ttl_s` 0); a code expires on both sides at its time; the
/// NCP's `NO_SPACE` for codes of an earlier hub run is reported as such.
#[test]
fn install_code_table_removal_and_expiry() {
    use crate::coord::ZrhpAdmin;
    use hub_coord::{CoordError, Kind, NetworkAdmin};

    let (hub, sim) = formed_on(|_| {});
    for n in 1..=8u64 {
        hub.install_code_add(n, [n as u8; 16], Duration::from_secs(600)).unwrap();
    }
    assert_eq!(hub.install_code_add(9, [9; 16], Duration::from_secs(600)), Err(Error::Status(Status::NoSpace)));
    assert_eq!(install_key_requests(&sim).len(), 8, "the ninth is not sent");
    let admin = ZrhpAdmin::new(hub.clone());
    let e = admin.install_code_add(9, [9; 16], Duration::from_secs(600)).unwrap_err();
    assert!(matches!(e.meaning(), CoordError::Backend { kind: Kind::TableFull, .. }), "{e:?}");
    assert!(e.to_string().contains("8 install codes wait"), "{e}");
    // Replaced: the same place.
    hub.install_code_add(1, [0x11; 16], Duration::from_secs(900)).unwrap();
    assert_eq!(sim.install_keys()[0], (1, [0x11; 16]));
    assert_eq!(hub.install_code_remove(2), Ok(true));
    assert_eq!(install_key_requests(&sim).last(), Some(&(2, 0)));
    assert_eq!(sim.install_keys().len(), 7);
    assert_eq!(hub.install_code_remove(2), Ok(false));
    assert_eq!(admin.install_codes().unwrap().len(), 7);

    // Codes the NCP still holds from an earlier hub run fill its table.
    for n in 3..=8u64 {
        assert_eq!(hub.install_code_remove(n), Ok(true));
    }
    sim.with(|s| {
        for n in 20..27u64 {
            s.install_keys.push(crate::sim::SimInstallKey {
                ieee: n,
                key: [n as u8; 16],
                until: std::time::Instant::now() + Duration::from_secs(600),
                admitted: false,
            })
        }
    });
    let e = admin.install_code_add(9, [9; 16], Duration::from_secs(600)).unwrap_err();
    assert!(matches!(e.meaning(), CoordError::Backend { kind: Kind::TableFull, .. }), "{e:?}");
    assert!(e.to_string().contains("earlier hub run"), "{e}");
    assert_eq!(hub.install_codes().len(), 1, "the refused code is not kept");
    sim.with(|s| s.install_keys.retain(|k| k.ieee < 20));

    // A short code expires in the hub and in the NCP by its own ttl_s.
    hub.install_code_add(9, [9; 16], Duration::from_secs(1)).unwrap();
    assert_eq!(hub.install_codes().len(), 2);
    until("expired in the hub", || hub.install_codes().len() == 1);
    until("expired in the NCP", || sim.install_keys().len() == 1);
    assert_eq!(install_key_requests(&sim).last(), Some(&(9, 1)), "no removal sent: the NCP's own expiry");
    hub.shutdown();
    sim.stop();
}

/// A removal the NCP did not confirm keeps the hub's copy, so a retry
/// reaches the NCP; one of a code the hub holds no copy of (an earlier
/// hub run, the NCP not restarted since) still goes to the NCP.
#[test]
fn install_code_removal_always_reaches_the_ncp() {
    let (hub, sim) = formed_on(|_| {});
    hub.install_code_add(IC_DEV, IC_KEY, Duration::from_secs(600)).unwrap();
    assert_eq!(sim.install_keys(), [(IC_DEV, IC_KEY)]);

    // The NCP refuses the removal: both still hold the code.
    sim.with(|s| s.install_key_refusals = 1);
    assert_eq!(hub.install_code_remove(IC_DEV), Err(Error::Status(Status::InvalidState)));
    assert_eq!(install_key_requests(&sim).last(), Some(&(IC_DEV, 0)));
    assert_eq!(hub.install_codes().len(), 1, "the hub's copy stays");
    assert_eq!(sim.install_keys(), [(IC_DEV, IC_KEY)]);
    // The retry reaches the NCP.
    let sent = install_key_requests(&sim).len();
    assert_eq!(hub.install_code_remove(IC_DEV), Ok(true));
    assert_eq!(install_key_requests(&sim).len(), sent + 1);
    assert_eq!(install_key_requests(&sim).last(), Some(&(IC_DEV, 0)));
    assert!(hub.install_codes().is_empty());
    assert!(sim.install_keys().is_empty());

    // An NCP entry the hub has no copy of.
    sim.with(|s| {
        s.install_keys.push(crate::sim::SimInstallKey {
            ieee: OTHER_DEV,
            key: [7; 16],
            until: std::time::Instant::now() + Duration::from_secs(600),
            admitted: false,
        })
    });
    assert_eq!(hub.install_code_remove(OTHER_DEV), Ok(false), "the hub held none");
    assert_eq!(install_key_requests(&sim).last(), Some(&(OTHER_DEV, 0)));
    assert!(sim.install_keys().is_empty(), "the NCP's entry removed");
    // Again: an absent entry is no error.
    assert_eq!(hub.install_code_remove(OTHER_DEV), Ok(false));
    assert_eq!(install_key_requests(&sim).last(), Some(&(OTHER_DEV, 0)));

    // A refused removal of a code the hub never held is reported.
    sim.with(|s| s.install_key_refusals = 1);
    assert_eq!(hub.install_code_remove(OTHER_DEV), Err(Error::Status(Status::InvalidState)));
    hub.shutdown();
    sim.stop();
}

/// An NCP without `INSTALL_KEYS` (capability bit 27) gets no install keys
/// and never `NWK_PERMIT_JOIN` flags bit 1, which it would ignore (joining
/// open to everyone); one that restarts as such an image drops the codes
/// that waited and does not reopen a window that was open to install
/// codes only.
#[test]
fn an_ncp_without_install_keys_gets_neither_keys_nor_the_policy() {
    use crate::coord::ZrhpAdmin;
    use hub_coord::{CoordError, NetworkAdmin};

    let (hub, sim) = formed_on(|s| s.with(|s| s.install_codes = false));
    let caps = crate::coord::capabilities(&hub.client().session().unwrap().negotiated);
    assert!(!caps.install_codes.keys && !caps.install_codes.only_policy);
    assert_eq!(hub.install_code_capacity(), 0);
    assert!(!hub.maintenance_caps().contains(&"install_codes"));
    assert_eq!(hub.install_code_add(IC_DEV, IC_KEY, Duration::from_secs(600)), Err(Error::Status(Status::UnsupportedCommand)));
    assert_eq!(hub.permit_join_with(60, None, true), Err(Error::Status(Status::UnsupportedCommand)));
    let admin = ZrhpAdmin::new(hub.clone());
    assert_eq!(admin.install_codes(), Err(CoordError::Unsupported));
    assert!(matches!(admin.install_code_add(IC_DEV, IC_KEY, Duration::from_secs(600)).unwrap_err().meaning(), CoordError::Unsupported));
    assert!(sim.state().requests.iter().all(|(id, _)| *id != crate::install_key::SEC_SET_INSTALL_KEY));
    assert!(permit_requests(&sim).is_empty(), "nothing sent");
    hub.permit_join_with(60, None, false).unwrap();
    assert_eq!(permit_requests(&sim), [(60, 0xFFFC, 0x01)]);
    hub.shutdown();
    sim.stop();

    // A code waits and joining is open to install codes only; the NCP
    // restarts as an image without them.
    let (hub, sim) = formed_on(|_| {});
    hub.install_code_add(IC_DEV, IC_KEY, Duration::from_secs(600)).unwrap();
    hub.permit_join_with(60, None, true).unwrap();
    assert!(hub.wait_status(T, |s| s.permit_join_s == 60), "the NCP's window reported");
    sim.with(|s| s.install_codes = false);
    let resumes = hub.status().resumes;
    reboot(&hub, &sim);
    assert!(hub.wait_status(T, |s| s.resumes > resumes));
    assert!(hub.install_codes().is_empty(), "dropped");
    assert_eq!(install_key_requests(&sim), [(IC_DEV, 600)], "not replayed");
    assert_eq!(hub.install_code_remove(IC_DEV), Ok(false), "nothing to remove");
    assert_eq!(install_key_requests(&sim), [(IC_DEV, 600)], "an NCP without install keys is not asked");
    assert_eq!(permit_requests(&sim), [(60, 0xFFFC, 0x03)], "the window not reopened");
    assert_eq!(hub.permit_join_remaining(), 0);
    hub.shutdown();
    sim.stop();
}

/// The ZBBridge-PR2's lines: 921 600 with RTS/CTS, then 460 800 without;
/// the boost 2 Mbaud with RTS/CTS. The host's ends go through the
/// simulated UART, which carries bytes only while both sides agree.
fn start_boosted(prepare: impl FnOnce(&mut crate::sim::SimState)) -> (Hub, SimNcp, Arc<crate::sim::SimLine>) {
    let (host, ncp) = pipe::pair();
    let sim = SimNcp::start(ncp);
    sim.with(prepare);
    let line = sim.state().line;
    let (rx, tx) = host.split();
    let mut cfg = HubConfig::default();
    cfg.driver.lines = vec![Line::BR_DEFAULT, Line::BR_FALLBACK];
    cfg.driver.boost = Some(BOOST);
    cfg.driver.hunt_after = Duration::from_millis(600);
    let hub = Hub::start(
        cfg,
        crate::sim::GatedRx(rx, line.clone()),
        crate::sim::GatedTx(tx, line.clone()),
        None,
        Store::volatile(),
        rng(),
    );
    (hub, sim, line)
}

const BOOST: Line = Line { baud: 2_000_000, flow: true };

fn session_line(hub: &Hub) -> Option<Line> {
    hub.client().session().map(|s| s.line)
}

#[test]
fn a_session_moves_to_the_boost_line_with_sys_set_uart() {
    let (hub, sim, line) = start_boosted(|_| {});
    assert!(hub.wait_ready(T));
    assert_eq!(session_line(&hub), Some(BOOST));
    assert_eq!(line.ncp.load(Ordering::SeqCst), 2_000_000);
    assert_eq!(sim.state().set_uart, [(2_000_000, 1)]);
    // The NCP instance is the same (a resync), and the line carries calls.
    assert_eq!(sim.state().boots, 1);
    assert_eq!(echo(&hub, b"at 2 Mbaud").unwrap(), b"at 2 Mbaud");
    hub.shutdown();
    sim.stop();
}

#[test]
fn a_boost_line_that_carries_nothing_reverts_both_sides_once() {
    let (hub, sim, line) = start_boosted(|s| s.line.dead.lock().unwrap().push(2_000_000));
    assert!(hub.wait_ready(T));
    assert_eq!(session_line(&hub), Some(Line::BR_DEFAULT));
    assert_eq!(line.ncp.load(Ordering::SeqCst), 921_600, "the NCP reverted by itself");
    assert_eq!(echo(&hub, b"back at 921600").unwrap(), b"back at 921600");
    // Not tried again with this NCP instance.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(sim.state().set_uart, [(2_000_000, 1)]);
    hub.shutdown();
    sim.stop();
}

#[test]
fn after_an_ncp_restart_the_host_finds_it_at_its_default_and_boosts_again() {
    let (hub, sim, line) = start_boosted(|_| {});
    assert!(hub.wait_ready(T));
    assert_eq!(session_line(&hub), Some(BOOST));
    let boots = sim.state().boots;
    sim.reboot();
    let t = std::time::Instant::now();
    while sim.state().set_uart.len() < 2 && t.elapsed() < T {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(sim.state().boots > boots);
    assert!(hub.client().wait_state(T, |s| s == crate::SessionState::Ready).is_some());
    assert_eq!(sim.state().set_uart, [(2_000_000, 1), (2_000_000, 1)]);
    assert_eq!(session_line(&hub), Some(BOOST));
    assert_eq!(line.ncp.load(Ordering::SeqCst), 2_000_000);
    hub.shutdown();
    sim.stop();
}

#[test]
fn a_host_restarted_under_a_boosted_ncp_finds_it_without_switching() {
    // The S3 restarted while the H2 stayed at 2 Mbaud: the boost is the
    // second line tried, before the 460 800 fallback.
    let (hub, sim, _line) = start_boosted(|s| s.line.ncp.store(2_000_000, Ordering::SeqCst));
    assert!(hub.wait_ready(T));
    assert_eq!(session_line(&hub), Some(BOOST));
    assert!(sim.state().set_uart.is_empty());
    hub.shutdown();
    sim.stop();
}

#[test]
fn ncps_without_flow_control_or_the_rate_stay_on_their_line() {
    // An image from before the flow-control lines: 460 800, no RTS/CTS.
    let (hub, sim, _line) = start_boosted(|s| {
        s.uart_flow = 0;
        s.line.ncp.store(460_800, Ordering::SeqCst);
    });
    assert!(hub.wait_ready(T));
    assert_eq!(session_line(&hub), Some(Line::BR_FALLBACK));
    assert!(sim.state().set_uart.is_empty());
    hub.shutdown();
    sim.stop();
    // An NCP that refuses the rate (INVALID_PARAMETER): asked once.
    let (hub, sim, line) = start_boosted(|s| s.uart_rates = vec![460_800, 921_600]);
    assert!(hub.wait_ready(T));
    assert_eq!(session_line(&hub), Some(Line::BR_DEFAULT));
    assert_eq!(line.ncp.load(Ordering::SeqCst), 921_600);
    assert_eq!(sim.state().set_uart, [(2_000_000, 1)]);
    hub.shutdown();
    sim.stop();
}

#[test]
fn set_boost_moves_a_running_session_to_another_rate() {
    let (hub, sim, line) = start_boosted(|_| {});
    assert!(hub.wait_ready(T));
    assert_eq!(session_line(&hub), Some(BOOST));
    let to = Line { baud: 1_500_000, flow: true };
    hub.client().set_boost(Some(to));
    let t = std::time::Instant::now();
    while session_line(&hub) != Some(to) && t.elapsed() < T {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(session_line(&hub), Some(to));
    assert_eq!(line.ncp.load(Ordering::SeqCst), 1_500_000);
    assert!(hub.wait_ready(T));
    assert_eq!(echo(&hub, b"at 1.5 Mbaud").unwrap(), b"at 1.5 Mbaud");
    hub.shutdown();
    sim.stop();
}

/// A network reset or formation checked in one NCP session runs in no
/// other: the host refuses it, and the driver refuses any call bound to the
/// old cookie ([`CallOpts::session`]) at the moment it would send it.
#[test]
fn mutations_bound_to_a_session_are_refused_after_a_reboot() {
    let (hub, sim) = formed(15);
    let old = hub.session_generation().unwrap();
    reboot(&hub, &sim);
    assert!(hub.wait_ready(T));
    let new = hub.session_generation().unwrap();
    assert_ne!(old, new);
    let bound = |c| CallOpts { session: Some(c), ..CallOpts::default() };
    assert_eq!(hub.client().call(&SysEcho { data: Rest(b"x") }, bound(old)).unwrap_err(), Error::SessionChanged);
    assert!(hub.client().call(&SysEcho { data: Rest(b"x") }, bound(new)).is_ok());
    assert_eq!(hub.leave_reset_in(false, Some(old)).unwrap_err(), Error::SessionChanged);
    assert_eq!(hub.form_in(FormRequest::default(), Some(old)).unwrap_err(), Error::SessionChanged);
    assert!(!sim.state().log.iter().any(|(id, _)| *id == ids::NWK_LEAVE_RESET));
    assert!(hub.store_state().network.is_some(), "nothing was erased");
    hub.leave_reset_in(false, Some(new)).unwrap();
    assert!(hub.store_state().network.is_none());
    hub.shutdown();
    sim.stop();
}

/// An NCP that reboots keeping its cookie is another session: a call bound
/// to the session before the reboot, waiting while it reboots, is refused,
/// and so is a network reset bound to it.
#[test]
fn a_same_cookie_reboot_is_another_session_for_bound_calls() {
    let (hub, sim) = formed(15);
    let generation = hub.session_generation().unwrap();
    sim.with(|s| s.same_cookie_reboots = true);
    let cookie = sim.state().cookie;
    let boots = sim.state().boots;
    sim.reboot();
    while sim.state().boots == boots {
        std::thread::sleep(Duration::from_millis(1));
    }
    // Issued while the NCP reboots: held, then refused at release.
    let c = hub.client().clone();
    let waiting = std::thread::spawn(move || {
        c.call(&SysEcho { data: Rest(b"x") }, CallOpts { session: Some(generation), ..CallOpts::default() })
    });
    assert!(hub.wait_ready(T));
    assert_eq!(sim.state().cookie, cookie, "the NCP kept its cookie");
    assert_eq!(waiting.join().unwrap().unwrap_err(), Error::SessionChanged);
    assert_eq!(hub.leave_reset_in(false, Some(generation)).unwrap_err(), Error::SessionChanged);
    let stream = hub.backup_export(true).unwrap();
    assert_eq!(
        hub.backup_restore_in(&stream, crate::lifecycle::RestoreOptions::default(), Some(generation), None).unwrap_err(),
        Error::SessionChanged
    );
    assert!(hub.store_state().network.is_some(), "nothing was erased");
    hub.shutdown();
    sim.stop();
}

/// A network reset decided on another network than the NCP's is refused
/// before the call goes to the link.
#[test]
fn a_leave_decided_on_another_network_is_refused() {
    use crate::coord::ZrhpAdmin;
    use hub_coord::{NetState, NetworkAdmin};

    let (hub, sim) = formed(15);
    let admin = ZrhpAdmin::new(hub.clone());
    let st = admin.status().unwrap();
    assert_eq!(st.network_state, NetState::Up);
    let generation = admin.admin_generation().unwrap();
    let seen = hub_coord::Expected::of(&st);
    let down = hub_coord::Expected { state: NetState::FormedDown, ..seen };
    let other = hub_coord::Expected { network: seen.network.map(|(e, p, c)| (e, p ^ 1, c)), ..seen };
    for e in [down, other] {
        let r = admin.leave_reset_in(generation, false, Some(e));
        assert!(r.as_ref().is_err_and(hub_coord::is_network_changed), "{r:?}");
    }
    assert!(hub.store_state().network.is_some(), "nothing was erased");
    admin.leave_reset_in(generation, false, Some(seen)).unwrap();
    assert!(hub.store_state().network.is_none());
    hub.shutdown();
    sim.stop();
}

/// Every credit of the ZIGBEE endpoint used up, none coming back: what
/// the host sends there next waits in its queue, unsent.
fn exhaust_zigbee_credit(hub: &Hub, sim: &SimNcp) {
    use zigbee_zrhp::types::Endpoint;
    sim.with(|s| s.withhold_credit = Some(Endpoint::Zigbee));
    // The NCP grants 8 (`LinkConfig::ncp`); one call a frame.
    for _ in 0..8 {
        hub.client().call_empty(ids::NWK_GET_INFO, CallOpts::default()).unwrap();
    }
}

fn leaves_on_wire(sim: &SimNcp) -> usize {
    sim.state().requests.iter().filter(|(id, _)| *id == ids::NWK_LEAVE_RESET).count()
}

/// A leave bound to a network revision that waits for transmit credit is
/// compared again when the driver takes it for the wire: an
/// `EVT_NETWORK_STATE` received meanwhile (the same session, the same
/// state) refuses it, nothing sent.
#[test]
fn a_leave_queued_without_credit_is_refused_after_a_network_event() {
    let (hub, sim) = formed(15);
    let generation = hub.session_generation().unwrap();
    let rev = hub.network_revision();
    exhaust_zigbee_credit(&hub, &sim);
    let h = hub.clone();
    let leave = std::thread::spawn(move || h.leave_reset_bound(false, Some(generation), Some(rev)));
    std::thread::sleep(Duration::from_millis(200));
    assert!(!leave.is_finished());
    assert_eq!(leaves_on_wire(&sim), 0, "sent without credit");
    let ev = zigbee_zrhp::msg::network::EvtNetworkState { state: 2, reason: 0, zb_status: 0, req_tid: 0 };
    let mut b = vec![0u8; 16];
    let n = zigbee_zrhp::codec::encode_into(&ev, &mut b).unwrap();
    b.truncate(n);
    sim.inject_event(ids::EVT_NETWORK_STATE, b);
    let t = std::time::Instant::now();
    while hub.network_revision() == rev && t.elapsed() < T {
        std::thread::sleep(Duration::from_millis(5));
    }
    sim.with(|s| s.withhold_credit = None);
    assert_eq!(leave.join().unwrap().unwrap_err(), Error::NetworkChanged);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(leaves_on_wire(&sim), 0, "sent after the network event");
    assert!(hub.store_state().network.is_some(), "nothing was erased");
    hub.shutdown();
    sim.stop();
}

/// A channel change the host made raises the network revision itself
/// (the NCP reports it with no `EVT_NETWORK_STATE`): a leave bound to the
/// revision before it is refused, nothing sent.
#[test]
fn a_channel_change_raises_the_network_revision() {
    let (hub, sim) = formed(15);
    let generation = hub.session_generation().unwrap();
    let rev = hub.network_revision();
    hub.change_channel(20).unwrap();
    assert_ne!(hub.network_revision(), rev);
    assert_eq!(hub.leave_reset_bound(false, Some(generation), Some(rev)).unwrap_err(), Error::NetworkChanged);
    assert_eq!(leaves_on_wire(&sim), 0);
    hub.shutdown();
    sim.stop();
}

/// A request that timed out unsent (no transmit credit) leaves the
/// driver's outgoing queue too: it never goes out later, when credit comes
/// back without any change of session or network.
#[test]
fn a_request_that_timed_out_unsent_is_never_sent() {
    use zigbee_zrhp::msg::network::NwkLeaveReset;
    let (hub, sim) = formed(15);
    exhaust_zigbee_credit(&hub, &sim);
    let r = hub.client().call(&NwkLeaveReset { flags: 0 }, CallOpts::timeout(Duration::from_millis(300)));
    assert_eq!(r.unwrap_err(), Error::Timeout);
    sim.with(|s| s.withhold_credit = None);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(leaves_on_wire(&sim), 0, "the timed-out leave went out later");
    hub.client().call_empty(ids::NWK_GET_INFO, CallOpts::default()).unwrap();
    assert_eq!(sim.state().network_state, 2, "the network is intact");
    hub.shutdown();
    sim.stop();
}

/// The network read after a bound formation's confirmation is bound to
/// that session too: a restart while it is out (a reconnect, maybe another
/// radio) publishes nothing as formed; the formation is in doubt.
#[test]
fn a_formations_network_read_is_bound_to_its_session() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    let generation = hub.session_generation().unwrap();
    let reads = |sim: &SimNcp| sim.state().requests.iter().filter(|(id, _)| *id == ids::NWK_GET_INFO).count();
    let before = reads(&sim);
    // A reboot that keeps the cookie: an unbound read would be sent again.
    sim.with(|s| {
        s.same_cookie_reboots = true;
        s.hold = Some(ids::NWK_GET_INFO);
    });
    let h = hub.clone();
    let req = FormRequest { channel_mask: 1 << 15, ..FormRequest::default() };
    let forming = std::thread::spawn(move || h.form_in(req, Some(generation)));
    let t = std::time::Instant::now();
    while reads(&sim) == before || !sim.state().requests.iter().any(|(id, _)| *id == ids::NWK_FORM) {
        assert!(t.elapsed() < T, "no network read after the formation");
        std::thread::sleep(Duration::from_millis(1));
    }
    sim.reboot();
    while hub.session_generation().is_none_or(|g| g == generation) {
        assert!(t.elapsed() < 2 * T, "no new session");
        std::thread::sleep(Duration::from_millis(1));
    }
    sim.with(|s| s.hold = None);
    let r = forming.join().unwrap();
    assert!(r.is_err(), "published from another session: {r:?}");
    hub.shutdown();
    sim.stop();
}

/// A bound formation the NCP already received is not "never sent" after a
/// same-cookie reboot: its outcome is unknown, and the store keeps the
/// network being formed (unconfirmed) instead of going back.
#[test]
fn a_transmitted_bound_formation_is_in_doubt_not_unsent() {
    let (hub, sim) = start(Store::volatile());
    assert!(hub.wait_ready(T));
    let generation = hub.session_generation().unwrap();
    sim.with(|s| {
        s.same_cookie_reboots = true;
        s.hold = Some(ids::NWK_FORM);
    });
    let h = hub.clone();
    let req = FormRequest { channel_mask: 1 << 15, ..FormRequest::default() };
    let forming = std::thread::spawn(move || h.form_in(req, Some(generation)));
    while !sim.state().requests.iter().any(|(id, _)| *id == ids::NWK_FORM) {
        std::thread::sleep(Duration::from_millis(1));
    }
    sim.with(|s| s.hold = None);
    sim.reboot();
    let e = forming.join().unwrap().unwrap_err();
    assert_eq!(e, Error::LinkReset, "transmitted, then the session changed: outcome unknown");
    assert!(hub.store_state().network.is_some(), "the network being formed stays stored, unconfirmed");
    hub.shutdown();
    sim.stop();
}
