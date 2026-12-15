//! The scenarios of the contract suite; [`contract_suite!`](crate::contract_suite)
//! runs each as a test. Every scenario ends with [`Rig::finish`] where the
//! requests can end in time: one terminal per request, progress before
//! it, `Up` and `Down` alternating ([`log::check`]).

use std::thread;
use std::time::{Duration, Instant};

use super::log::{self, position, progress, terminal};
use super::{
    BusyRefusal, ChildPolls, DEVICE, Harness, HeldNetwork, NetworkSetup, Oversize, Rig, SLEEPY_NWK,
    Setup, T, aps, to_sleepy, unicast,
};
use crate::{
    ApsDst, CoordError, CoordEvent, EVENT_SLOTS, NetChange, NetState, NetworkOwnership,
    OwnershipModel, Request, SessionEvent, SessionState, Terminal,
};

fn is(t: &Terminal, want: &CoordError) -> bool {
    matches!(t, Terminal::Unknown(e) | Terminal::Refused(e) | Terminal::NotDelivered(e)
        if e.meaning() == want)
}

fn network_up<H: Harness>(rig: &mut Rig<H>) {
    let t = Instant::now();
    while rig.h.coordinator().status().network_state != NetState::Up {
        rig.drain();
        assert!(t.elapsed() < T, "network up: {:#?}", rig.log);
        thread::sleep(Duration::from_millis(2));
    }
}

/// Session start: `Up` with an epoch and the capabilities, the snapshot
/// agreeing with it, the profile's backend and ownership model; the
/// capabilities' `max_asdu` is what the backend enforces.
pub fn session_reports_epoch_status_and_capabilities<H: Harness>() {
    let p = H::PROFILE;
    let mut rig = Rig::<H>::start(Setup::default());
    let epoch = rig.next_up();
    let caps = rig
        .log
        .iter()
        .find_map(|e| match e {
            CoordEvent::Session(s) => match &**s {
                SessionEvent::Up { caps, .. } => Some(caps.clone()),
                _ => None,
            },
            _ => None,
        })
        .unwrap();
    assert_eq!(caps.backend, p.backend);
    assert_eq!(caps.ownership, p.ownership);
    assert!(caps.max_in_flight >= 1, "{caps:?}");
    assert!(caps.max_asdu >= 1, "{caps:?}");
    network_up(&mut rig);
    let st = rig.h.coordinator().status();
    assert_eq!(st.session, SessionState::Ready);
    assert_eq!(st.epoch, Some(epoch));
    assert_eq!(st.caps.as_deref(), Some(&*caps));
    assert!(st.ncp.is_some() && st.network.is_some(), "{st:?}");
    assert_eq!(rig.h.coordinator().permit_join_s(), st.permit_join_s);

    let Request::Aps(mut big) = unicast(DEVICE) else {
        unreachable!()
    };
    big.payload = vec![0; usize::from(caps.max_asdu) + 1];
    let n0 = rig.h.aps_taken();
    match p.oversize {
        Oversize::AtSubmit => {
            let r = rig.submit_with(Request::Aps(big), None);
            assert!(r.is_err(), "{r:?}");
            assert_eq!(rig.h.aps_taken(), n0);
        }
        Oversize::ByNcp => {
            let id = rig.submit(Request::Aps(big));
            let t = rig.outcome(id);
            assert!(matches!(t, Terminal::Refused(_)), "{t:?}");
        }
    }
    let Request::Aps(mut fits) = unicast(DEVICE) else {
        unreachable!()
    };
    fits.payload = vec![0; usize::from(caps.max_asdu)];
    let id = rig.submit(Request::Aps(fits));
    assert_eq!(rig.outcome(id), Terminal::Delivered);
    rig.finish();
}

/// APS outcomes: `Delivered` for an acknowledged unicast, `Sent` without
/// positive delivery (no APS ACK, groupcast, broadcast), the NCP's busy
/// refusal ([`BusyRefusal`]), `Unknown(Timeout)` at a deadline,
/// `NotDelivered` without the APS ACK.
pub fn aps_outcomes_follow_the_ncp<H: Harness>() {
    let p = H::PROFILE;
    let mut rig = Rig::<H>::start(Setup::default());
    rig.next_up();
    network_up(&mut rig);
    let acked = rig.submit(unicast(DEVICE));
    let unacked = rig.submit(aps(ApsDst::Nwk(DEVICE), false));
    let group = rig.submit(aps(ApsDst::Group(0x1001), false));
    let bcast = rig.submit(aps(ApsDst::Nwk(0xFFFD), false));
    assert_eq!(rig.outcome(acked), Terminal::Delivered);
    for id in [unacked, group, bcast] {
        assert_eq!(rig.outcome(id), Terminal::Sent);
    }

    rig.h.busy(1);
    let busy = rig.submit(unicast(DEVICE));
    let next = rig.submit(unicast(DEVICE));
    let t = rig.outcome(busy);
    match p.busy {
        BusyRefusal::Reported => assert!(
            matches!(&t, Terminal::Refused(e) if *e.meaning() == CoordError::Busy),
            "{t:?}"
        ),
        BusyRefusal::Retried => assert_eq!(t, Terminal::Delivered),
    }
    assert_eq!(rig.outcome(next), Terminal::Delivered);

    rig.h.hold_confirms(true);
    let late = rig
        .submit_with(unicast(DEVICE), Some(Duration::from_secs(1)))
        .unwrap();
    let t = rig.outcome(late);
    assert!(is(&t, &CoordError::Timeout), "{t:?}");
    // Its late outcome ends nothing else.
    rig.h.hold_confirms(false);
    rig.h.release_confirms();
    let after = rig.submit(unicast(DEVICE));
    assert_eq!(rig.outcome(after), Terminal::Delivered);

    rig.h.unreachable(0x4444);
    let lost = rig.submit(unicast(0x4444));
    let t = rig.outcome(lost);
    assert!(matches!(t, Terminal::NotDelivered(_)), "{t:?}");
    rig.finish();
}

/// Design §2.2: a terminal never precedes an indication the NCP sent
/// before it; a cancellation of a request the NCP took changes nothing.
pub fn a_terminal_never_overtakes_an_indication_sent_before_it<H: Harness>() {
    let mut rig = Rig::<H>::start(Setup::default());
    rig.next_up();
    network_up(&mut rig);
    rig.h.hold_confirms(true);
    let n0 = rig.h.aps_taken();
    let id = rig.submit(unicast(DEVICE));
    rig.wait("on the NCP", |h| h.aps_taken() > n0);
    rig.h.coordinator().cancel(id);
    rig.h.indicate(DEVICE);
    rig.h.hold_confirms(false);
    rig.h.release_confirms();
    assert_eq!(rig.outcome(id), Terminal::Delivered);
    let ind = position(
        &rig.log,
        |e| matches!(e, CoordEvent::Indication(i) if i.src_nwk == DEVICE),
    )
    .expect("the indication");
    assert!(ind < rig.at(id), "{:#?}", rig.log);
    rig.finish();
}

/// Unicasts beyond what the NCP takes at once wait in the backend and go
/// out one after another; their terminals come in submission order.
pub fn requests_to_a_device_end_in_submission_order<H: Harness>() {
    let mut rig = Rig::<H>::start(Setup::default());
    rig.next_up();
    network_up(&mut rig);
    rig.h.hold_confirms(true);
    let n0 = rig.h.aps_taken();
    let ids: Vec<_> = (0..4).map(|_| rig.submit(unicast(DEVICE))).collect();
    for k in 1..=ids.len() {
        rig.wait("the next one on the NCP", |h| h.aps_taken() >= n0 + k);
        rig.idle(Duration::from_millis(50));
        assert_eq!(rig.h.aps_taken(), n0 + k, "one at a time");
        rig.h.release_confirms();
    }
    rig.h.hold_confirms(false);
    let more: Vec<_> = (0..8).map(|_| rig.submit(unicast(DEVICE))).collect();
    let all: Vec<_> = ids.into_iter().chain(more).collect();
    for id in &all {
        assert_eq!(rig.outcome(*id), Terminal::Delivered);
    }
    let at: Vec<usize> = all.iter().map(|id| rig.at(*id)).collect();
    assert!(at.windows(2).all(|w| w[0] < w[1]), "{:#?}", rig.log);
    rig.finish();
}

/// `submit` never waits; a control request is a barrier (nothing submitted
/// later reaches the NCP before it ends); a request cancelled before it
/// reached the NCP ends `Cancelled` and is never sent.
pub fn control_requests_are_barriers_and_queued_requests_can_be_cancelled<H: Harness>() {
    let mut rig = Rig::<H>::start(Setup::default());
    rig.next_up();
    network_up(&mut rig);
    let n0 = rig.h.aps_taken();
    let barrier = rig.h.stall_control();
    let t = Instant::now();
    let b = rig
        .submit_with(barrier, Some(Duration::from_secs(1)))
        .unwrap();
    let first = rig.submit(unicast(DEVICE));
    let cancelled = rig.submit(unicast(DEVICE));
    rig.h.coordinator().cancel(cancelled);
    assert!(
        t.elapsed() < Duration::from_millis(100),
        "{:?}",
        t.elapsed()
    );
    rig.idle(Duration::from_millis(100));
    assert_eq!(rig.h.aps_taken(), n0, "nothing passes the barrier");
    let bt = rig.outcome(b);
    assert!(matches!(bt, Terminal::Unknown(_)), "{bt:?}");
    rig.h.unstall();
    assert_eq!(rig.outcome(first), Terminal::Delivered);
    assert_eq!(rig.outcome(cancelled), Terminal::Cancelled);
    assert!(rig.at(b) < rig.at(first) && rig.at(b) < rig.at(cancelled));
    assert_eq!(rig.h.aps_taken(), n0 + 1, "the cancelled one never went");
    rig.finish();
}

/// `submit` refuses at once with `Busy` beyond [`Profile::command_cap`](super::Profile::command_cap)
/// queued requests (here behind a control request the NCP does not
/// answer).
pub fn submissions_beyond_the_command_cap_are_refused_busy<H: Harness>() {
    let cap = H::PROFILE.command_cap;
    let mut rig = Rig::<H>::start(Setup::default());
    rig.next_up();
    network_up(&mut rig);
    let barrier = rig.h.stall_control();
    rig.submit_with(barrier, Some(T)).unwrap();
    let mut taken = 0;
    let refused = loop {
        let t = Instant::now();
        match rig.h.coordinator().submit(unicast(DEVICE), None) {
            Ok(_) => taken += 1,
            Err(e) => break (e, t.elapsed()),
        }
        assert!(taken <= cap, "more than the cap queued");
    };
    assert_eq!(refused.0, CoordError::Busy);
    assert!(refused.1 < Duration::from_millis(50), "{:?}", refused.1);
    // The barrier itself was queued until the backend took it.
    assert!(taken + 1 >= cap, "{taken} of {cap}");
    // Thousands of requests behind a stalled NCP: not waited for.
    rig.h.shutdown();
}

/// An NCP restart: `Down`, then `Up` with another epoch; the request on
/// the NCP ends `Unknown(DeliveryUnknown)` between them (EZSP and ZNP lose
/// it with the session; ZRHP, which keeps requests across a link resync,
/// learns of the restart from the new link session, before its resume),
/// the one queued behind it goes out after the new `Up`.
pub fn an_ncp_restart_changes_the_epoch_and_ends_requests_on_the_ncp_unknown<H: Harness>() {
    let mut rig = Rig::<H>::start(Setup::default());
    let first = rig.next_up();
    network_up(&mut rig);
    rig.h.hold_confirms(true);
    let n0 = rig.h.aps_taken();
    let a = rig.submit(unicast(DEVICE));
    let b = rig.submit(unicast(DEVICE));
    rig.wait("a on the NCP", |h| h.aps_taken() > n0);
    rig.h.hold_confirms(false);
    let from = rig.log.len();
    rig.h.restart_ncp();
    let second = rig.next_up();
    assert_ne!(second, first);
    assert_eq!(rig.outcome(b), Terminal::Delivered);
    let ta = rig.outcome(a);
    assert!(is(&ta, &CoordError::DeliveryUnknown), "{ta:?}");
    let down = from + position(&rig.log[from..], log::down).expect("down");
    let up = from + position(&rig.log[from..], |e| log::up(e).is_some()).unwrap();
    assert!(down < rig.at(a) && rig.at(a) < up, "{:#?}", rig.log);
    assert!(up < rig.at(b), "{:#?}", rig.log);
    network_up(&mut rig);
    assert_eq!(rig.h.coordinator().status().epoch, Some(second));
    rig.finish();
}

/// `NcpNv` backends ([`Profile::traffic_gate`](super::Profile::traffic_gate)):
/// device traffic goes out only for the session the application vouched
/// for; each new session closes the gate again, and a late decision about
/// an earlier one opens nothing. Requests meanwhile end
/// `Refused(LinkDown)`, unsent. The host store's backend has no gate:
/// a request submitted at once is delivered.
pub fn device_traffic_waits_for_the_applications_decision<H: Harness>() {
    let p = H::PROFILE;
    if !p.traffic_gate {
        assert_eq!(p.ownership, OwnershipModel::HostStore);
        let mut rig = Rig::<H>::start(Setup::default());
        let a = rig.submit(unicast(DEVICE));
        assert_eq!(rig.outcome(a), Terminal::Delivered);
        rig.finish();
        return;
    }
    let mut rig = Rig::<H>::start(Setup {
        traffic_gate: true,
        ..Setup::default()
    });
    let first = rig.next_up();
    network_up(&mut rig);
    assert!(rig.h.traffic_closed(first), "closed until the decision");
    let n0 = rig.h.aps_taken();
    let a = rig.submit(unicast(DEVICE));
    let t = rig.outcome(a);
    assert!(is(&t, &CoordError::LinkDown), "{t:?}");
    assert_eq!(rig.h.aps_taken(), n0, "never sent");
    assert!(rig.h.open_traffic(first));
    let b = rig.submit(unicast(DEVICE));
    assert_eq!(rig.outcome(b), Terminal::Delivered);

    rig.h.restart_ncp();
    let second = rig.next_up();
    assert_ne!(second, first);
    network_up(&mut rig);
    assert!(rig.h.traffic_closed(second));
    assert!(!rig.h.open_traffic(first), "a late decision opens nothing");
    let n1 = rig.h.aps_taken();
    let c = rig.submit(unicast(DEVICE));
    let t = rig.outcome(c);
    assert!(is(&t, &CoordError::LinkDown), "{t:?}");
    assert_eq!(rig.h.aps_taken(), n1, "never sent");
    assert!(rig.h.open_traffic(second));
    let d = rig.submit(unicast(DEVICE));
    assert_eq!(rig.outcome(d), Terminal::Delivered);
    rig.finish();
}

/// A network the NCP stores that the hub does not own ([`HeldNetwork`]):
/// with a gate before the network starts it stays down (no network, its
/// ownership unknown); without one the session brings it up and only
/// device traffic waits; the host store's backend has none.
pub fn a_network_the_hub_does_not_own_is_not_brought_up<H: Harness>() {
    let p = H::PROFILE;
    match p.held_network {
        HeldNetwork::HostStore => {
            assert_eq!(p.ownership, OwnershipModel::HostStore);
            let mut rig = Rig::<H>::start(Setup::default());
            rig.next_up();
            network_up(&mut rig);
            assert!(rig.h.network_brought_up());
            rig.finish();
        }
        HeldNetwork::GateBeforeInit => {
            let mut rig = Rig::<H>::start(Setup {
                network: NetworkSetup::Held,
                ..Setup::default()
            });
            let epoch = rig.next_up();
            rig.idle(Duration::from_millis(200));
            assert!(!rig.h.network_brought_up());
            let st = rig.h.coordinator().status();
            assert_eq!(st.epoch, Some(epoch));
            assert_eq!(st.network_state, NetState::None);
            assert_eq!(st.network, None);
            assert_eq!(st.ownership, NetworkOwnership::Unknown);
            assert!(
                !rig.log.contains(&CoordEvent::NetworkState(NetChange::Up)),
                "{:#?}",
                rig.log
            );
            rig.finish();
        }
        HeldNetwork::UpTrafficGated => {
            assert!(p.traffic_gate, "the only guard");
            let mut rig = Rig::<H>::start(Setup {
                network: NetworkSetup::Held,
                traffic_gate: true,
                ..Setup::default()
            });
            let epoch = rig.next_up();
            network_up(&mut rig);
            assert!(rig.h.network_brought_up());
            assert!(rig.h.traffic_closed(epoch));
            let n0 = rig.h.aps_taken();
            let a = rig.submit(unicast(DEVICE));
            let t = rig.outcome(a);
            assert!(is(&t, &CoordError::LinkDown), "{t:?}");
            assert_eq!(rig.h.aps_taken(), n0, "never sent");
            rig.finish();
        }
    }
}

/// A frame for a sleepy child waits in the NCP's indirect queue until the
/// child polls and is delivered then; meanwhile a unicast to another
/// device goes out (the NCP holds the child's frame only); the poll
/// reaches the engine ([`ChildPolls`]); a deadline bounds the wait for a
/// child that does not poll.
pub fn a_sleepy_childs_frame_waits_for_its_poll<H: Harness>() {
    let p = H::PROFILE;
    let mut rig = Rig::<H>::start(Setup {
        sleepy_child: true,
        ..Setup::default()
    });
    rig.next_up();
    network_up(&mut rig);
    let n0 = rig.h.aps_taken();
    let id = rig.submit(to_sleepy());
    rig.wait("taken by the NCP", |h| h.aps_taken() > n0);
    let other = rig.submit(unicast(DEVICE));
    assert_eq!(rig.outcome(other), Terminal::Delivered);
    rig.idle(Duration::from_millis(300));
    assert!(terminal(&rig.log, id).is_none(), "{:#?}", rig.log);
    rig.h.child_polls(SLEEPY_NWK);
    assert_eq!(rig.outcome(id), Terminal::Delivered);
    let polled = |l: &[CoordEvent]| {
        l.iter()
            .any(|e| matches!(e, CoordEvent::ChildPoll { nwk, .. } if *nwk == SLEEPY_NWK))
    };
    match p.child_polls {
        ChildPolls::Reported => rig.until("the poll reported", polled),
        ChildPolls::NotReported => {
            rig.idle(Duration::from_millis(300));
            assert!(!polled(&rig.log), "{:#?}", rig.log);
        }
    }
    let late = rig
        .submit_with(to_sleepy(), Some(Duration::from_secs(2)))
        .unwrap();
    let t = rig.outcome(late);
    assert!(is(&t, &CoordError::Timeout), "{t:?}");
    if let Some((i, _)) = progress(&rig.log, late) {
        assert!(i < rig.at(late));
    }
    rig.finish();
}

/// The application's event queue ([`EVENT_SLOTS`]) full: the backend holds
/// its events back, drops none, and hands them over in order once the
/// application drains it.
pub fn a_full_event_queue_holds_the_backends_events_in_order<H: Harness>() {
    let mut rig = Rig::<H>::start(Setup::default());
    rig.next_up();
    network_up(&mut rig);
    rig.drain();
    let ids: Vec<_> = (0..EVENT_SLOTS + 16)
        .map(|_| rig.submit(unicast(DEVICE)))
        .collect();
    let t = Instant::now();
    while rig.h.events().len() < EVENT_SLOTS {
        assert!(t.elapsed() < T, "the queue fills");
        thread::sleep(Duration::from_millis(2));
    }
    thread::sleep(Duration::from_millis(100));
    assert_eq!(rig.h.events().len(), EVENT_SLOTS);
    for id in &ids {
        assert_eq!(rig.outcome(*id), Terminal::Delivered);
    }
    let at: Vec<usize> = ids.iter().map(|id| rig.at(*id)).collect();
    assert!(at.windows(2).all(|w| w[0] < w[1]), "in order");
    assert!(
        !rig.log
            .iter()
            .any(|e| matches!(e, CoordEvent::Dropped { .. })),
        "{:#?}",
        rig.log
    );
    rig.finish();
}
