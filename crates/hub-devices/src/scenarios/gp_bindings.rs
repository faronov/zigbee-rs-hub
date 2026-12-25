//! GP bindings: run by the hub, once no target still executes the GPD
//! itself; what a target holds is taken off through ZRHP remote
//! provisioning.

use serde_json::json;

use super::gp::*;
use super::*;
use crate::gp::bindings::*;
use crate::gp::stored::*;
use crate::gp::types::*;
use crate::testutil::sim::{Sim, SimDevice};
use crate::transport::Sent;
use crate::zcl::frame::Status;
use crate::zcl::{TypedValue, ZclType, ZclValue};
use crate::zdo::LogicalType;

const LIGHT: u64 = 0x6d6b00000000c0b0;
const LIGHT_ID: &str = "zb:6d6b00000000c0b0";
const LIGHT_NWK: u16 = 0x4444;
const OWN_GROUP: u16 = 0x0B84;
const MINUTE: u64 = 60_000;

/// A light with a Green Power sink, or a proxy only.
fn gp_light(sink: bool) -> SimDevice {
    let server: &[u16] = if sink { &[0x0021] } else { &[] };
    SimDevice::new(LIGHT, LIGHT_NWK, LogicalType::Router, true, 0x6D6B)
        .endpoint(
            11,
            0x0104,
            0x0100,
            &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006],
            &[],
        )
        .endpoint(242, 0xA1E0, 0x0066, server, &[0x0021])
        .basic("zigbee-rs", "combo-light", 0x01)
        .attr(
            11,
            0x0006,
            0x0000,
            TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))),
        )
}

/// What the light holds and how it answers.
#[derive(Default)]
struct Table {
    /// Sink Table.
    pairings: Vec<GpSinkRecord>,
    /// It does not answer.
    silent: bool,
    /// A removal changes nothing.
    keeps: bool,
    /// Sink Table indexes the radio cannot read.
    unreadable: Vec<usize>,
    /// Default Response to everything.
    refuses: Option<u8>,
    /// Removals of pairings it was sent.
    removals: Vec<PairingConfiguration>,
    /// Sink Table requests answered.
    asked: usize,
}

/// Records per Sink Table Response.
const PAGE: usize = 3;

impl Table {
    fn answer(&mut self, r: &GpRequest, zcl_tsn: u8) -> Option<GpEvent> {
        let src_nwk = LIGHT_NWK;
        if self.silent {
            return None;
        }
        let status = |zcl_status| GpEvent::RemoteStatus {
            src_nwk,
            zcl_tsn,
            command_id: 0,
            zcl_status,
        };
        if let Some(s) = self.refuses {
            return Some(status(s));
        }
        Some(match r {
            GpRequest::RemoteSinkTableRequest { index, gpd_id, .. } => {
                self.asked += 1;
                let of: Vec<usize> = (0..self.pairings.len())
                    .filter(|i| *index != 0xFF || self.pairings[*i].gpd_id == *gpd_id)
                    .skip(if *index == 0xFF {
                        0
                    } else {
                        usize::from(*index)
                    })
                    .take(PAGE)
                    .collect();
                let clear = of
                    .iter()
                    .take_while(|i| !self.unreadable.contains(i))
                    .count();
                GpEvent::RemoteSinkTable {
                    src_nwk,
                    zcl_tsn,
                    status: if of.is_empty() { 0x8B } else { 0 },
                    total: self.pairings.len() as u8,
                    start_index: *index,
                    incomplete: clear < of.len(),
                    records: of[..clear]
                        .iter()
                        .map(|i| self.pairings[*i].clone())
                        .collect(),
                }
            }
            GpRequest::PairingConfiguration(pc) => {
                assert_eq!(
                    pc.actions & 0x07,
                    pairing_actions::REMOVE_PAIRING,
                    "never programmed"
                );
                self.removals.push(pc.clone());
                let n = self.pairings.len();
                if !self.keeps {
                    self.pairings.retain(|p| {
                        let groups = p.communication_mode != 2 || pc.groups == [(p.group, 0xFFFF)];
                        !(p.gpd_id == pc.gpd_id
                            && p.communication_mode == pc.communication_mode
                            && groups)
                    });
                }
                status(if n == self.pairings.len() { 0x8B } else { 0 })
            }
            GpRequest::TranslationUpdate { action, .. } => {
                assert_eq!(*action, translation_action::REMOVE);
                status(0)
            }
            r => panic!("{r:?}"),
        })
    }
}

struct Bench {
    hub: Hub<MockTransport>,
    sim: Sim,
    sw: GpdId,
    light: Table,
    now: u64,
    /// Remote GP requests the hub sent.
    sent: Vec<GpRequest>,
}

fn bench(sink: bool) -> Bench {
    bench_with(gp_light(sink))
}

fn bench_with(light: SimDevice) -> Bench {
    let mut hub = hub_with(&ALL_GP);
    let mut sim = Sim::default();
    sim.devices.push(light);
    sim.join(&mut hub, LIGHT, T0);
    let sw = GpdId::SrcId(0x00F4_0002);
    let p = payload(
        0x02,
        Some(0x6D6B),
        Some(0xF400),
        &[0x20, 0x21, 0x22],
        &[],
        3,
        None,
    );
    commission(&mut hub, sw, 0x02, p, 3, T0);
    hub.transport.take();
    hub.drain_events();
    Bench {
        hub,
        sim,
        sw,
        light: Table::default(),
        now: T0 + 1000,
        sent: Vec::new(),
    }
}

/// A light that an older hub programmed: it runs the switch itself.
fn programmed() -> Bench {
    let mut b = bench(true);
    b.light.pairings = vec![sink(b.sw, 0x02, 3, 5)];
    b
}

impl Bench {
    fn wish(&self, executor: ExecutorChoice) -> CreateBinding {
        let action = BindAction {
            profile: 0x0104,
            cluster: 6,
            command: 2,
            payload: TranslationPayload::Fixed(vec![]),
        };
        CreateBinding {
            gpd: self.sw.device_id(),
            trigger: BindTrigger {
                command_id: 0x22,
                contact_mask: None,
                contact_value: None,
            },
            target: BindTarget::Device {
                device: LIGHT_ID.into(),
                endpoint: 11,
            },
            action,
            executor,
        }
    }

    fn create(&mut self) -> u32 {
        let r = self
            .hub
            .create_binding(self.wish(ExecutorChoice::Auto), self.now)
            .unwrap();
        r["id"].as_u64().unwrap() as u32
    }

    /// Serves the hub's remote requests until there are none.
    fn serve(&mut self) {
        loop {
            self.sim.run(&mut self.hub, self.now);
            let log = std::mem::take(&mut self.sim.log);
            let gp: Vec<_> = log
                .into_iter()
                .filter_map(|s| {
                    if let Sent::Gp(r, t) = s {
                        Some((r, t))
                    } else {
                        None
                    }
                })
                .collect();
            if gp.is_empty() {
                return;
            }
            for (r, t) in gp {
                self.sent.push(r.clone());
                if let Some(ev) = self.light.answer(&r, t.unwrap()) {
                    self.hub.on_gp_event(ev, self.now);
                }
            }
        }
    }

    /// Time passes, a second at a time.
    fn wait(&mut self, ms: u64) {
        for _ in 0..ms / 1000 {
            self.now += 1000;
            self.hub.tick(self.now);
            self.serve();
        }
    }

    fn binding(&self, id: u32) -> GpBindingRecord {
        self.hub
            .gp
            .bindings
            .iter()
            .find(|x| x.id == id)
            .unwrap()
            .clone()
    }

    fn state(&self, id: u32) -> (BindState, Option<String>) {
        let b = self.binding(id);
        (b.state, b.targets.first().and_then(|t| t.error.clone()))
    }

    /// Presses the switch: how many commands the hub sends to the light.
    fn press(&mut self, counter: u32) -> usize {
        let sent = |b: &Self| {
            let aps = b.hub.transport.aps();
            aps.iter().filter(|a| a.cluster == 6).count()
        };
        let before = sent(self);
        self.now += 3000;
        self.hub
            .on_gp_event(frame(self.sw, 0x02, 0x22, vec![], counter, 3, 1), self.now);
        sent(self) - before
    }

    /// The hub's process ends; the next one starts on the stored records.
    fn restart(&mut self) {
        let records: Vec<_> = self.hub.gp_export().collect();
        self.hub.gp = Default::default();
        for (k, v) in &records {
            self.hub.gp_reserve(k, v);
            if k != GP_MARK_KEY {
                self.hub.gp_import(k, v).unwrap();
            }
        }
        self.hub.transport.take();
    }
}

fn announce(b: &mut Bench) {
    let s = b.sim.dev(LIGHT).clone();
    let a = crate::zdo::device_annce(9, LIGHT_NWK, LIGHT, 0x8E);
    b.hub.on_aps_indication(s.ind(0, 0, 0x0013, a), b.now);
    b.serve();
}

/// A binding on the light, as a hub that programs targets stores it.
fn on_device(b: &mut Bench, id: u32, command: u8) -> serde_json::Value {
    let mut c = b.wish(ExecutorChoice::Auto);
    c.trigger.command_id = command;
    json!({"id": id, "gpd": c.gpd, "trigger": c.trigger, "target": c.target, "action": c.action,
        "choice": "auto", "executor": "device", "state": "active",
        "targets": [{"device": LIGHT_ID, "endpoint": 11}]})
}

#[test]
fn hub_side_binding_executes_once_and_events_still_fire() {
    let mut b = bench(false);
    let id = b.create();
    assert_eq!(b.binding(id).state, BindState::Active);
    assert_eq!(b.binding(id).executor, Some(Executor::Hub));
    // The same press from two proxies (same frame counter) → one command.
    b.hub.on_gp_event(
        frame(b.sw, 0x02, 0x22, vec![], 9, 3, frame_result::PASSED_THROUGH),
        T0 + 2000,
    );
    let mut dup = frame(b.sw, 0x02, 0x22, vec![], 9, 3, frame_result::PASSED_THROUGH);
    if let GpEvent::Frame(f) = &mut dup {
        f.proxy_nwk = 0x5555;
    }
    b.hub.on_gp_event(dup, T0 + 2030);
    let sent: Vec<_> = b.hub.transport.aps().into_iter().cloned().collect();
    assert_eq!(sent.len(), 1);
    let a = &sent[0];
    assert_eq!(
        (a.dst, a.dst_ep, a.src_ep, a.profile, a.cluster),
        (crate::transport::ApsDst::Nwk(0x4444), 11, 1, 0x0104, 0x0006)
    );
    assert_eq!(
        a.payload[0], 0x01,
        "cluster-specific, client → server, default response allowed"
    );
    assert_eq!(a.payload[2], 0x02);
    b.sim.run(&mut b.hub, T0 + 2000);
    assert_eq!(
        b.sim.dev(LIGHT).attrs[&(11, 6, 0, None)].value,
        ZclValue::Bool(Some(true))
    );
    let ev = b.hub.drain_events();
    let f = fired(&ev, &format!("{}:242:action", b.sw.device_id()));
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].1["bindings"], json!([id]));
    assert_eq!(f[0].1["executor"], "hub");
    // Derived payload: GPD Step Up → Level Step with the GP default derivation.
    let r = b
        .hub
        .create_binding(
            CreateBinding {
                gpd: b.sw.device_id(),
                trigger: BindTrigger {
                    command_id: 0x32,
                    contact_mask: None,
                    contact_value: None,
                },
                target: BindTarget::Group {
                    group: 0x0100,
                    members: vec![],
                },
                action: BindAction {
                    profile: 0x0104,
                    cluster: 0x0008,
                    command: 0x02,
                    payload: TranslationPayload::Derived,
                },
                executor: ExecutorChoice::Auto,
            },
            T0 + 3000,
        )
        .unwrap();
    assert_eq!(
        r["executor"], "hub",
        "a group without known members runs hub-side"
    );
    b.hub
        .on_gp_event(frame(b.sw, 0x02, 0x32, vec![0x20], 10, 3, 1), T0 + 4000);
    let a = b.hub.transport.aps().into_iter().last().unwrap().clone();
    assert_eq!(a.dst, crate::transport::ApsDst::Group(0x0100));
    assert_eq!(a.payload[0], 0x11, "groupcast: default response disabled");
    assert_eq!(&a.payload[2..], &[0x02, 0x00, 0x20, 0xFF, 0xFF]);
}

/// A light that runs the switch itself (an older hub programmed it, or it
/// was paired there): the hub's binding takes effect only once the light
/// said that it no longer has the switch.
#[test]
fn the_hub_runs_a_binding_only_when_the_light_no_longer_does() {
    let mut b = programmed();
    let id = b.create();
    assert_eq!(b.state(id).0, BindState::Pending);
    assert_eq!(b.press(10), 0, "the light still runs it");
    b.serve();
    assert_eq!(b.state(id).0, BindState::Active);
    assert_eq!(
        (
            b.light.removals.len(),
            b.light.pairings.len(),
            b.light.asked
        ),
        (1, 0, 2)
    );
    assert_eq!(b.press(11), 1);
    // A second binding asks once more, a proxy is not asked at all.
    b.create();
    b.serve();
    assert_eq!((b.light.removals.len(), b.light.asked), (1, 3));
    let mut b = bench(false);
    let id = b.create();
    assert_eq!(b.state(id).0, BindState::Active);
    // A light with the GP cluster and no Sink Table.
    let mut b = bench(true);
    b.light.refuses = Some(Status::UNSUP_COMMAND.0);
    let id = b.create();
    b.serve();
    assert_eq!(b.state(id).0, BindState::Active);
}

/// Removing needs neither the switch's key nor its security data.
#[test]
fn a_removal_carries_no_key() {
    let mut b = programmed();
    b.create();
    b.serve();
    let pc = &b.light.removals[0];
    assert_eq!((pc.key, pc.key_type, pc.security_level), ([0; 16], 0, 0));
    assert_eq!(
        (pc.flags & pairing_config_flags::SECURITY, pc.frame_counter),
        (0, 0)
    );
}

/// The hub's own sink and other targets hear a GPD out of their range
/// through the same proxies and group: taking it off one target must not
/// make the proxies stop. A unicast pairing names the target alone.
#[test]
fn a_removal_leaves_the_proxies_paired() {
    for (mode, tell_proxies) in [(2, false), (1, false), (3, true), (0, true)] {
        let mut b = programmed();
        (
            b.light.pairings[0].communication_mode,
            b.light.pairings[0].group,
        ) = (mode, 0x1234);
        let id = b.create();
        b.serve();
        let pc = &b.light.removals[0];
        assert_eq!(
            pc.actions & pairing_actions::SEND_GP_PAIRING != 0,
            tell_proxies,
            "mode {mode}"
        );
        assert_eq!(
            pc.groups.len(),
            usize::from(mode == 2),
            "the group the light has"
        );
        assert_eq!(b.state(id).0, BindState::Active, "mode {mode}");
    }
}

/// An answer that leaves the switch's entry out does not say that there is
/// none.
#[test]
fn an_incomplete_answer_is_no_proof_that_the_switch_is_gone() {
    let mut b = programmed();
    b.light.pairings[0].group = 0x1234;
    b.light.unreadable = vec![0];
    let id = b.create();
    b.serve();
    let (state, error) = b.state(id);
    assert_eq!((state, b.light.pairings.len()), (BindState::Pending, 1));
    assert!(error.unwrap().contains("could not be read"));
    assert_eq!(b.press(10), 0);
    // The pairing the hub's own sink uses is tried without seeing it.
    let mut b = programmed();
    b.light.unreadable = vec![0];
    let id = b.create();
    b.serve();
    assert_eq!(
        (b.state(id).0, b.light.pairings.len()),
        (BindState::Active, 0)
    );
    assert_eq!(b.light.removals[0].groups, [(OWN_GROUP, 0xFFFF)]);
}

#[test]
fn a_light_that_does_not_answer_is_asked_again() {
    let mut b = programmed();
    b.light.silent = true;
    let id = b.create();
    b.wait(20_000);
    let sent = b.sent.len();
    assert_eq!(sent, 3, "two retries");
    assert_eq!(
        b.state(id),
        (BindState::Pending, Some("it does not answer".into()))
    );
    b.wait(10 * MINUTE);
    assert_eq!(b.sent.len(), sent, "not all the time");
    b.wait(6 * MINUTE);
    assert_eq!(b.sent.len(), 2 * sent);
    // It gets its power back.
    b.light.silent = false;
    announce(&mut b);
    assert_eq!((b.state(id).0, b.press(10)), (BindState::Active, 1));

    // One that keeps the pairing is not asked for ever.
    let mut b = programmed();
    b.light.keeps = true;
    let id = b.create();
    b.serve();
    assert_eq!(b.light.removals.len(), 2);
    assert!(b.state(id).1.unwrap().contains("keeps"));
}

/// The radio did not take the request, or names no TSN: tried again later
/// too, not waited for.
#[test]
fn a_request_without_an_answer_does_not_block_the_binding() {
    use crate::transport::{Progress, Reply, Terminal};
    for accepted in [true, false] {
        let mut b = programmed();
        b.hub.transport.manual = true;
        let id = b.create();
        let rid = b.hub.transport.open.last().unwrap().0;
        if accepted {
            b.hub
                .on_outcome(rid, Progress::Accepted { zcl_tsn: None }.into(), b.now);
        } else {
            b.hub
                .on_outcome(rid, Terminal::Done(Reply::None).into(), b.now);
        }
        b.hub.transport.manual = false;
        b.sim.log.clear();
        b.hub.transport.take();
        assert!(b.state(id).1.is_some());
        b.wait(16 * MINUTE);
        assert_eq!(b.state(id).0, BindState::Active);
    }
}

/// The target answers before the NCP has said which TSN it used.
#[test]
fn an_answer_before_the_acceptance_waits_for_its_tsn() {
    use crate::transport::{Progress, Reply, Terminal};
    let mut b = bench(true);
    b.hub.transport.manual = true;
    let id = b.create();
    let rid = b.hub.transport.open.last().unwrap().0;
    let answer = |src_nwk| GpEvent::RemoteSinkTable {
        src_nwk,
        zcl_tsn: 0x55,
        status: 0x8B,
        total: 0,
        start_index: 0xFF,
        incomplete: false,
        records: vec![],
    };
    b.hub.on_gp_event(answer(LIGHT_NWK), b.now);
    assert_eq!(b.state(id).0, BindState::Pending);
    b.hub.on_outcome(
        rid,
        Progress::Accepted {
            zcl_tsn: Some(0x55),
        }
        .into(),
        b.now,
    );
    assert_eq!(b.state(id).0, BindState::Active);
    b.hub
        .on_outcome(rid, Terminal::Done(Reply::None).into(), b.now);
    // An answer nothing waits for is dropped, not kept.
    b.hub.on_gp_event(answer(LIGHT_NWK), b.now);
    assert!(b.hub.gp.early.is_empty());
}

/// A binding deleted while its light is asked stays deleted, whatever the
/// light still answers; another node's answer counts for nothing.
#[test]
fn a_late_answer_changes_nothing() {
    let mut b = programmed();
    let id = b.create();
    let (tsn, w) = b
        .hub
        .gp
        .remote
        .iter()
        .next()
        .map(|(t, w)| (*t, w.clone()))
        .unwrap();
    let gone = |src_nwk| GpEvent::RemoteStatus {
        src_nwk,
        zcl_tsn: tsn,
        command_id: 0,
        zcl_status: 0x8B,
    };
    b.hub.on_gp_event(gone(0x5555), b.now);
    assert_eq!(b.state(id).0, BindState::Pending);
    b.hub.delete_binding(id, b.now).unwrap();
    let ev = b.light.answer(&w.req, tsn).unwrap();
    b.hub.on_gp_event(ev, b.now);
    b.hub.transport.take();
    b.serve();
    assert!(b.hub.gp.bindings.is_empty() && b.hub.gp.links.is_empty());
    assert!(b.light.removals.is_empty());
    // Nor is the light asked again for it.
    b.light.silent = true;
    let id = b.create();
    b.serve();
    b.hub.delete_binding(id, b.now).unwrap();
    b.sent.clear();
    b.wait(20_000);
    assert!(b.sent.is_empty() && b.hub.gp.remote.is_empty());
}

#[test]
fn new_bindings_on_the_target_are_refused() {
    let mut b = bench(true);
    let e = b
        .hub
        .create_binding(b.wish(ExecutorChoice::Device), b.now)
        .unwrap_err();
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("unsupported", NOT_ON_DEVICE)
    );
    let id = b.create();
    b.serve();
    let e = b
        .hub
        .update_binding(id, Some(ExecutorChoice::Device), None, None, b.now)
        .unwrap_err();
    assert_eq!(e.code, "unsupported");
    // Editing one the hub runs does not interrupt it.
    let mut a = b.binding(id).action;
    a.command = 1;
    b.hub
        .update_binding(id, None, Some(a), None, b.now)
        .unwrap();
    assert_eq!((b.state(id).0, b.press(10)), (BindState::Active, 1));
}

/// Bindings that a target runs (made by a hub that offers it) are shown and
/// left alone; they can be moved to the hub or deleted.
#[test]
fn a_binding_on_the_target_is_kept_until_it_is_removed() {
    let mut b = programmed();
    let r = on_device(&mut b, 7, 0x22);
    b.hub.gp_import("gpb/", r.to_string().as_bytes()).unwrap();
    b.hub.gp_resume(b.now);
    b.serve();
    assert!(b.sent.is_empty());
    assert_eq!((b.state(7).0, b.press(10)), (BindState::Active, 0));
    // The same switch and light: not both.
    let mut c = b.wish(ExecutorChoice::Auto);
    c.trigger.command_id = 0x20;
    let id = b.hub.create_binding(c, b.now).unwrap()["id"]
        .as_u64()
        .unwrap() as u32;
    b.serve();
    assert_eq!((id, b.state(id).0), (8, BindState::Pending));
    assert!(b.state(id).1.unwrap().contains("other bindings"));
    assert!(b.light.removals.is_empty());
    // Its content stays what the light runs.
    let mut t = b.binding(7).trigger;
    t.command_id = 0x21;
    let e = b
        .hub
        .update_binding(7, Some(ExecutorChoice::Hub), None, Some(t), b.now)
        .unwrap_err();
    assert_eq!(e.code, "unsupported");
    b.light.silent = true;
    b.hub
        .update_binding(7, Some(ExecutorChoice::Hub), None, None, b.now)
        .unwrap();
    b.wait(20_000);
    assert_eq!((b.state(7).0, b.press(11)), (BindState::Removing, 0));
    b.restart();
    b.light.silent = false;
    b.hub.gp_resume(b.now);
    b.serve();
    assert_eq!(
        (b.state(7).0, b.state(8).0),
        (BindState::Active, BindState::Active)
    );
    assert_eq!(
        (b.binding(7).executor, b.press(12)),
        (Some(Executor::Hub), 1)
    );

    // One of two on the light goes, the pairing stays for the other.
    let mut b = programmed();
    for (id, command) in [(1, 0x22), (2, 0x20)] {
        let r = on_device(&mut b, id, command);
        b.hub.gp_import("gpb/", r.to_string().as_bytes()).unwrap();
    }
    b.hub.delete_binding(1, b.now).unwrap();
    b.serve();
    assert!(
        matches!(&b.sent[..], [GpRequest::TranslationUpdate { translations, .. }]
        if translations.len() == 1 && translations[0].gpd_command == 0x22)
    );
    assert_eq!((b.hub.gp.bindings.len(), b.light.pairings.len()), (1, 1));
    b.hub.delete_binding(2, b.now).unwrap();
    b.serve();
    assert_eq!((b.hub.gp.bindings.len(), b.light.pairings.len()), (0, 0));
}

/// A device the hub does not have now is not a device that is gone.
#[test]
fn only_a_light_that_left_or_was_forgotten_needs_no_answer() {
    for case in ["left", "forgotten", "not loaded"] {
        let mut b = programmed();
        let r = on_device(&mut b, 1, 0x22);
        b.hub.gp_import("gpb/", r.to_string().as_bytes()).unwrap();
        b.hub.gp_resume(b.now);
        match case {
            "left" => b.hub.devices.get_mut(LIGHT_ID).unwrap().left = true,
            "forgotten" => b.hub.forget_device(LIGHT_ID),
            _ => drop(b.hub.devices.remove(LIGHT_ID)),
        }
        b.hub.delete_binding(1, b.now).unwrap();
        b.serve();
        assert_eq!(b.hub.gp.bindings.is_empty(), case != "not loaded", "{case}");
        assert!(b.sent.is_empty());
    }
}

#[test]
fn a_group_binding_waits_for_its_members() {
    let mut b = programmed();
    b.hub.zg_replace_groups(
        &[json!({"id": 0x0100, "name": "Hall", "members": [{"device": LIGHT_ID, "endpoint": 11, "state": "confirmed"}]})],
        b.now,
    );
    let mut c = b.wish(ExecutorChoice::Auto);
    c.target = BindTarget::Group {
        group: 0x0100,
        members: vec![],
    };
    let r = b.hub.create_binding(c, b.now).unwrap();
    assert_eq!(
        (&r["state"], &r["targets"][0]["device"]),
        (&json!("pending"), &json!(LIGHT_ID))
    );
    b.serve();
    assert_eq!(
        (b.state(1).0, b.light.pairings.len()),
        (BindState::Active, 0)
    );
}

/// Restarted while a light had not answered: still not in effect, asked
/// once the network is up.
#[test]
fn a_restart_does_not_put_a_waiting_binding_into_effect() {
    let mut b = programmed();
    b.light.silent = true;
    let id = b.create();
    b.wait(20_000);
    b.restart();
    b.light.silent = false;
    b.sent.clear();
    b.wait(5_000);
    assert!(b.sent.is_empty(), "nothing before the network is up");
    assert_eq!((b.state(id).0, b.press(10)), (BindState::Pending, 0));
    b.hub.gp_resume(b.now);
    b.serve();
    assert_eq!(b.press(11), 1);
    // One in effect is in effect at once.
    b.restart();
    assert_eq!(b.press(12), 1);
    // Records that load later (an adopted network's) wait for it as well.
    b.hub.gp_resume(b.now);
    let mut r: serde_json::Value =
        serde_json::from_slice(&b.hub.gp_export().nth(1).unwrap().1).unwrap();
    (r["id"], r["state"]) = (json!(9), json!("pending"));
    b.hub.gp_import("gpb/", r.to_string().as_bytes()).unwrap();
    b.sent.clear();
    b.wait(65_000);
    assert!(b.sent.is_empty());
}

const HALL: u16 = 0x0100;

/// The group has these lights (each on endpoint 11).
fn hall(b: &mut Bench, lights: &[&str]) {
    let m = |d: &&str| json!({"device": d, "endpoint": 11, "state": "confirmed"});
    let members: Vec<_> = lights.iter().map(m).collect();
    let group = json!({"id": HALL, "name": "Hall", "members": members});
    b.hub.zg_replace_groups(&[group], b.now);
}

fn to_hall(b: &mut Bench) -> u32 {
    let mut c = b.wish(ExecutorChoice::Auto);
    c.target = BindTarget::Group {
        group: HALL,
        members: vec![],
    };
    b.hub.create_binding(c, b.now).unwrap()["id"]
        .as_u64()
        .unwrap() as u32
}

/// Another light, without a sink.
fn plain_light(b: &mut Bench) -> String {
    const PLAIN: u64 = 0x6d6b00000000c0b1;
    let light = SimDevice::new(PLAIN, 0x5555, LogicalType::Router, true, 0x6D6B)
        .endpoint(11, 0x0104, 0x0100, &[0x0000, 0x0003, 0x0004, 0x0006], &[])
        .basic("zigbee-rs", "plain", 0x01);
    b.sim.devices.push(light);
    b.sim.join(&mut b.hub, PLAIN, b.now);
    format!("zb:{PLAIN:016x}")
}

/// A light that comes into the group may run the switch itself: no press
/// for the group before it was asked, not even the next one.
#[test]
fn a_new_member_is_checked_before_the_next_press() {
    let mut b = programmed();
    let plain = plain_light(&mut b);
    hall(&mut b, &[&plain]);
    let id = to_hall(&mut b);
    assert_eq!(b.press(10), 1);
    hall(&mut b, &[&plain, LIGHT_ID]);
    assert_eq!(b.press(11), 0);
    b.light.silent = true;
    b.wait(20_000);
    assert_eq!((b.state(id).0, b.press(12)), (BindState::Pending, 0));
    b.light.silent = false;
    announce(&mut b);
    assert_eq!((b.press(13), b.light.pairings.len()), (1, 0));
    // One that leaves the group holds nobody up.
    hall(&mut b, &[&plain]);
    assert_eq!(b.press(14), 1);
}

/// A member whose record cannot be read is out of the hub's group, but the
/// light still hears the group.
#[test]
fn a_member_the_hub_does_not_know_now_is_waited_for() {
    for others in [false, true] {
        let mut b = programmed();
        let plain = plain_light(&mut b);
        let left: &[&str] = if others { &[&plain] } else { &[] };
        hall(&mut b, &[left, &[LIGHT_ID]].concat());
        b.light.silent = true;
        let id = to_hall(&mut b);
        b.wait(1_000);
        b.hub.devices.remove(LIGHT_ID);
        hall(&mut b, left);
        b.restart();
        b.hub.gp_resume(b.now);
        b.wait(61_000);
        assert_eq!(
            (b.state(id).0, b.press(10)),
            (BindState::Pending, 0),
            "{others}"
        );
        let why = |t: &TargetState| t.error.as_ref().is_some_and(|e| e.contains("not known"));
        assert!(b.binding(id).targets.iter().any(why));
    }
}

/// Only a whole interview shows that there is no sink. Routers of an older
/// zigbee-rs do not list theirs: they are asked.
#[test]
fn what_an_interview_does_not_tell_is_no_answer() {
    type Edit = fn(&mut crate::device::Device);
    let edits: [(&str, Edit); 2] = [
        ("partial", |d| d.interview_partial = true),
        ("imported", |d| d.imported = 1),
    ];
    for (what, edit) in edits {
        let mut b = bench(false);
        edit(b.hub.devices.get_mut(LIGHT_ID).unwrap());
        let id = b.create();
        assert_eq!(
            (b.state(id).0, b.press(10)),
            (BindState::Pending, 0),
            "{what}"
        );
    }
    #[cfg(feature = "cold-data")]
    {
        let mut b = bench(false);
        let mut k = b.hub.devices.get_mut(LIGHT_ID).unwrap().k_mut();
        k.degraded = true;
        drop(k);
        let id = b.create();
        assert_eq!((b.state(id).0, b.press(10)), (BindState::Pending, 0));
    }

    let old = SimDevice::new(LIGHT, LIGHT_NWK, LogicalType::Router, true, 0x6D6B)
        .endpoint(11, 0x0104, 0x0100, &[0x0000, 0x0003, 0x0004, 0x0006], &[])
        .basic("Zigbee-RS", "ESP32-H2-Router", 0x01);
    let mut b = bench_with(old);
    b.light.pairings = vec![sink(b.sw, 0x02, 3, 5)];
    let id = b.create();
    assert_eq!((b.state(id).0, b.press(10)), (BindState::Pending, 0));
    b.serve();
    assert_eq!((b.press(11), b.light.pairings.len()), (1, 0));
}

/// A frame that waited in the hub does nothing any more; what goes out
/// for a press carries the time it was heard.
#[test]
fn an_old_press_is_dropped() {
    use hub_coord::Heard;
    use std::time::Duration;
    let mut b = bench(false);
    b.create();
    let heard = Heard::now(1).earlier(Duration::from_secs(4));
    let press = |c| frame(b.sw, 0x02, 0x22, vec![], c, 3, 1);
    assert!(!b.hub.on_gp_heard(press(10), heard, b.now));
    assert!(b.hub.transport.aps().is_empty());
    let heard = Heard::now(1).earlier(Duration::from_secs(1));
    assert!(b.hub.on_gp_heard(press(11), heard, b.now));
    assert_eq!(b.hub.transport.aps()[0].options.heard, Some(heard));
}

/// Nothing is known yet of a light whose interview has not come to its
/// endpoints.
#[test]
fn a_light_without_its_interview_is_waited_for() {
    let mut b = programmed();
    let d = b.hub.devices.get_mut(LIGHT_ID).unwrap();
    d.interview = crate::device::InterviewStep::ActiveEp;
    let (fp, eps) = {
        let mut k = d.k_mut();
        (
            std::mem::take(&mut k.fp.endpoints),
            std::mem::take(&mut k.active_eps),
        )
    };
    let id = b.create();
    let (state, why) = b.state(id);
    assert_eq!(state, BindState::Pending);
    assert!(why.unwrap().contains("interview"));
    let d = b.hub.devices.get_mut(LIGHT_ID).unwrap();
    d.interview = crate::device::InterviewStep::Done;
    (d.k_mut().fp.endpoints, d.k_mut().active_eps) = (fp, eps);
    b.wait(61_000);
    assert_eq!(b.state(id).0, BindState::Active);
    assert_eq!(b.light.removals.len(), 1);
}

/// A backup may be older than what the light holds now; the switch itself
/// may be missing on this hub.
#[test]
fn restored_bindings_wait_for_their_lights_and_program_nothing() {
    for known in [true, false] {
        let mut b = programmed();
        b.create();
        let v: serde_json::Value =
            serde_json::from_slice(&b.hub.gp_export().nth(1).unwrap().1).unwrap();
        if !known {
            b.hub.devices.remove(&b.sw.device_id());
        }
        let mut list = Vec::new();
        check_bindings(&json!([v]), &mut list).unwrap();
        b.hub.gp_replace_bindings(list);
        b.hub.transport.take();
        b.serve();
        assert_eq!((b.state(1).0, b.sent.len()), (BindState::Pending, 0));
        b.hub.gp_resume(b.now);
        b.serve();
        assert_eq!(
            (b.state(1).0, b.light.pairings.len()),
            (BindState::Active, 0),
            "known {known}"
        );
    }
}

/// `gp/targets/cleanup`: every page of the light's table is read; GPDs the
/// hub knows go, unknown ones and its own bindings there stay.
#[test]
fn leftovers_of_a_lost_binding_are_cleaned_up() {
    let events = |b: &mut Bench| -> Vec<(serde_json::Value, bool)> {
        let ev = b.hub.drain_events();
        ev.into_iter()
            .filter_map(|e| match e {
                HubEvent::Gp { kind, body } if kind == "gp/cleanup" => {
                    Some((body["gpd"].clone(), body["cleaned"] == true))
                }
                _ => None,
            })
            .collect()
    };
    let other = |i: u32| sink(GpdId::SrcId(0x0BAD_CA00 + i), 0x02, 3, 5);
    let mut b = bench(true);
    b.light.pairings = (0..7).map(other).collect();
    b.light.pairings.push(sink(b.sw, 0x02, 3, 5));
    b.light.unreadable = vec![1];
    b.hub.cleanup_target(LIGHT_ID, b.now);
    b.serve();
    assert_eq!(
        b.light.pairings.len(),
        7,
        "the last entry, on the third page"
    );
    let sw = json!(b.sw.device_id());
    assert_eq!(
        events(&mut b),
        [(json!(null), false), (sw.clone(), true)],
        "one entry was not read"
    );
    // Nothing of ours.
    b.light.unreadable.clear();
    b.hub.cleanup_target(LIGHT_ID, b.now);
    b.serve();
    assert_eq!(events(&mut b), [(json!(null), true)]);
    // It does not answer, or refuses the removal.
    b.light.silent = true;
    b.hub.cleanup_target(LIGHT_ID, b.now);
    b.wait(20_000);
    assert_eq!(events(&mut b), [(json!(null), false)]);
    b.light = Table {
        pairings: vec![sink(b.sw, 0x02, 3, 5)],
        keeps: true,
        ..Table::default()
    };
    b.hub.cleanup_target(LIGHT_ID, b.now);
    b.serve();
    assert_eq!(events(&mut b), [(sw, false)]);
    assert!(b.hub.gp.inventories.is_empty());
    // A binding the light runs stays.
    let mut b = programmed();
    let r = on_device(&mut b, 1, 0x22);
    b.hub.gp_import("gpb/", r.to_string().as_bytes()).unwrap();
    b.hub.cleanup_target(LIGHT_ID, b.now);
    b.serve();
    assert_eq!(b.light.pairings.len(), 1);
}

/// Sixty lights without power do not fill the radio's request table.
#[test]
fn few_requests_are_under_way_at_once() {
    let mut b = bench(true);
    b.light.silent = true;
    let id = b.create();
    let r: serde_json::Value =
        serde_json::from_slice(&b.hub.gp_export().nth(1).unwrap().1).unwrap();
    for i in 1..20u32 {
        let mut r = r.clone();
        r["id"] = json!(id + i);
        r["gpd"] = json!(format!("gp:{i:08x}"));
        b.hub.gp_import("gpb/", r.to_string().as_bytes()).unwrap();
    }
    b.hub.gp_resume(b.now);
    assert_eq!(b.hub.gp.remote.len(), 4);
    b.light.silent = false;
    b.wait(120_000);
    assert!(
        b.hub
            .gp
            .bindings
            .iter()
            .all(|b| b.state == BindState::Active)
    );
}

/// IDs are not given out twice: not after a deletion and a restart, not
/// when a stored record cannot be read; the last one ends it.
#[test]
fn a_binding_id_is_never_used_twice() {
    let mut b = bench(false);
    assert_eq!((b.create(), b.create()), (1, 2));
    b.hub.delete_binding(2, b.now).unwrap();
    b.restart();
    assert_eq!(b.create(), 3);
    b.hub.gp_reserve("gpb/00000009", &[]);
    assert_eq!(b.create(), 10);
    // A cleared registry starts again.
    b.hub.gp_forget();
    assert_eq!(b.create(), 1);
    b.hub.gp.next_id = u32::MAX;
    let e = b
        .hub
        .create_binding(b.wish(ExecutorChoice::Auto), b.now)
        .unwrap_err();
    assert_eq!(e.code, "failed");
    assert_eq!(b.hub.gp.next_id, u32::MAX);
}

#[test]
fn a_hub_holds_64_bindings() {
    let mut b = bench(false);
    for _ in 0..MAX_BINDINGS {
        b.create();
    }
    let e = b
        .hub
        .create_binding(b.wish(ExecutorChoice::Auto), b.now)
        .unwrap_err();
    assert!(e.message.contains("64"));
}

/// The event attributes name the bindings a press runs.
#[test]
fn events_name_the_bindings_in_effect() {
    let mut b = programmed();
    let r = on_device(&mut b, 1, 0x22);
    b.hub.gp_import("gpb/", r.to_string().as_bytes()).unwrap();
    let id = b.create();
    let attrs = |b: &mut Bench, counter| {
        b.hub.drain_events();
        b.press(counter);
        fired(
            &b.hub.drain_events(),
            &format!("{}:242:action", b.sw.device_id()),
        )[0]
        .1
        .clone()
    };
    let a = attrs(&mut b, 9);
    assert_eq!(
        (&a["bindings"], &a["executor"]),
        (&json!([1]), &json!("device"))
    );
    b.serve();
    b.hub.delete_binding(1, b.now).unwrap();
    b.serve();
    let a = attrs(&mut b, 10);
    assert_eq!(
        (&a["bindings"], &a["executor"]),
        (&json!([id]), &json!("hub"))
    );
}

/// The hub keeps no key of a Green Power device: not from the radio, not
/// from a record of an older hub.
#[test]
fn the_hub_keeps_no_green_power_key() {
    let mut b = bench(false);
    let id = b.sw.device_id();
    let none = |b: &Bench| {
        b.hub
            .device(&id)
            .unwrap()
            .gp
            .as_ref()
            .unwrap()
            .sink
            .as_ref()
            .unwrap()
            .key
            .is_none()
    };
    assert!(none(&b));
    let mut s = b.hub.snapshot_device(&id).unwrap();
    s.gp.as_mut().unwrap().sink.as_mut().unwrap().key = Some([0xAB; 16]);
    let bytes = crate::record::encode(&s);
    assert!(!bytes.windows(16).any(|w| w == [0xAB; 16]));
    b.hub.restore_device(s, None, b.now).unwrap();
    assert!(none(&b));
}

/// Z-Stack does not hear Green Power devices: the window says that a proxy
/// is needed, and whether the hub knows one.
#[test]
fn a_coordinator_that_hears_no_gpd_says_what_is_needed() {
    let warning = |b: &mut Bench, direct| {
        b.hub.cfg.gp_direct = direct;
        b.hub.gp_commissioning_status(T0)["warning"].clone()
    };
    let mut b = bench(false);
    assert_eq!(warning(&mut b, None), json!(null));
    assert_eq!(warning(&mut b, Some(true)), json!(null));
    let one = warning(&mut b, Some(false));
    assert!(
        one.as_str().unwrap().ends_with("(1 known in this network)"),
        "{one}"
    );
    b.hub
        .remove_device("zb:6d6b00000000c0b0", true, T0)
        .unwrap();
    let none = warning(&mut b, Some(false));
    assert!(
        none.as_str().unwrap().contains("no router of this network"),
        "{none}"
    );
}

/// A router's Green Power proxy gets the pairings of the hub's sink when
/// the hub learns of its endpoint, and again when it comes back.
#[test]
fn a_router_with_a_proxy_is_told_the_pairings() {
    let mut b = bench(false);
    let nwk = b.hub.device("zb:6d6b00000000c0b0").unwrap().nwk().unwrap();
    assert_eq!(b.hub.transport.new_proxies, [nwk], "the interview");
    b.hub.gp_target_announced("zb:6d6b00000000c0b0", T0);
    assert_eq!(b.hub.transport.new_proxies, [nwk, nwk]);
    b.hub.gp_target_announced(&b.sw.device_id(), T0);
    assert_eq!(b.hub.transport.new_proxies.len(), 2, "no proxy");
}

/// `gp/config` is what the sink works with: once the user set it, stored and
/// written in every session, again until it is confirmed; always written
/// before a window opens.
#[test]
fn the_sink_settings_are_written_in_every_session() {
    let written = |b: &mut Bench| {
        b.hub.gp_session();
        b.hub.gp_resume(T0);
        let sent = b.hub.transport.take();
        sent.iter()
            .filter_map(|s| match s {
                Sent::Gp(
                    GpRequest::SinkConfig {
                        communication_mode,
                        security_level,
                        ..
                    },
                    _,
                ) => Some((*communication_mode, *security_level)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut b = bench(false);
    assert!(written(&mut b).is_empty(), "no sink");
    b.hub.cfg.gp_direct = Some(true);
    assert!(written(&mut b).is_empty(), "the sink's own default");
    assert_eq!(b.hub.gp_config()["applied"], true);
    b.hub.cfg.gp_own_sink = true;
    assert_eq!(b.hub.gp_config()["communication_mode"], 2);
    let key = crate::gp::stored::GP_CONFIG_KEY;
    let stored = |b: &Bench| b.hub.gp_export().into_iter().find(|(k, _)| k == key);
    assert!(stored(&b).is_none(), "the default");
    b.hub.gp_set_config(Some(2), None).unwrap();
    assert_eq!(
        b.hub.gp_set_config(None, Some(1)).unwrap_err().code,
        "unsupported"
    );
    let (_, v) = stored(&b).unwrap();
    let mut b = bench(false);
    b.hub.cfg.gp_direct = Some(true);
    b.hub.gp_import(key, &v).unwrap();
    assert_eq!(written(&mut b), [(2, 2)]);
    assert_eq!(b.hub.gp_config()["source"], "api");
    assert!(b.hub.gp_import(key, b"{}").is_err());
    b.hub.gp_forget();
    assert_eq!(written(&mut b), [(1, 0)], "the default over the old ones");
    assert!(written(&mut b).is_empty());

    // Refused: written again, and no window opens before it is confirmed.
    let gp = |b: &mut Bench| -> Vec<&str> {
        let sent = b.hub.transport.take();
        let what = |s: &Sent| match s {
            Sent::Gp(GpRequest::SinkConfig { .. }, _) => Some("config"),
            Sent::Gp(GpRequest::SinkCommissioning { .. }, _) => Some("window"),
            _ => None,
        };
        sent.iter().filter_map(what).collect()
    };
    b.hub.gp_set_config(Some(1), None).unwrap();
    b.hub.gp_session();
    b.hub.transport.fail = Some(hub_coord::CoordError::Busy);
    b.hub.gp_resume(T0);
    assert!(b.hub.gp_commissioning_open(60, true, false, T0).is_err());
    assert!(!b.hub.gp.window.open && b.hub.gp_config()["applied"] == false);
    b.hub.transport.fail = None;
    b.hub.tick(T0 + 4_000);
    assert!(gp(&mut b).is_empty());
    b.hub.tick(T0 + 11_000);
    assert_eq!(gp(&mut b), ["config"]);
    assert_eq!(b.hub.gp_config()["applied"], true);
    b.hub
        .gp_commissioning_open(60, true, true, T0 + 12_000)
        .unwrap();
    assert_eq!(gp(&mut b), ["window"]);
    // New settings wait for the end of the window: it keeps the way it ends.
    b.hub.gp_set_config(Some(2), None).unwrap();
    b.hub.gp_apply_config(T0 + 13_000);
    b.hub.tick(T0 + 20_000);
    assert!(gp(&mut b).is_empty());
    b.hub.tick(T0 + 73_000);
    b.hub.tick(T0 + 80_000);
    assert_eq!(gp(&mut b), ["config"]);
}

/// One write of settings at a time. What was asked for meanwhile is written
/// at its end, and a window waits until the sink has the settings asked for
/// last.
#[test]
fn settings_changed_during_a_write_are_written_after_it() {
    use crate::transport::{Reply, Request, Terminal};
    let what = |r: &Request| match r {
        Request::Gp(GpRequest::SinkConfig { security_level, .. }) => {
            format!("level {security_level}")
        }
        Request::Gp(GpRequest::SinkCommissioning { action, .. }) => format!("window {action}"),
        r => format!("{r:?}"),
    };
    let open =
        |b: &Bench| -> Vec<String> { b.hub.transport.open.iter().map(|(_, r)| what(r)).collect() };
    let end = |b: &mut Bench, t: Terminal| {
        let (id, _) = b.hub.transport.open.remove(0);
        b.hub.on_outcome(id, t.into(), T0);
    };
    let done = || Terminal::Done(Reply::None);
    let set = |b: &mut Bench, level| {
        b.hub.gp_set_config(Some(level), None).unwrap();
        b.hub.gp_apply_config(T0);
    };
    let mut b = bench(false);
    b.hub.cfg.gp_direct = Some(true);
    b.hub.transport.manual = true;
    set(&mut b, 1);
    end(&mut b, done());
    assert!(open(&b).is_empty() && b.hub.gp_config()["applied"] == true);
    // 2, and back to 1 before the sink has it.
    set(&mut b, 2);
    set(&mut b, 1);
    b.hub.gp_commissioning_open(60, true, false, T0).unwrap();
    assert_eq!(open(&b), ["level 2"]);
    end(&mut b, done());
    assert_eq!(open(&b), ["level 1"], "no window with the wrong level");
    assert_eq!(b.hub.gp_config()["applied"], false);
    end(&mut b, done());
    assert_eq!(open(&b), ["window 1"]);
    end(&mut b, done());
    assert!(b.hub.gp_window_open() && b.hub.gp_config()["applied"] == true);
    b.hub.gp_commissioning_close(T0).unwrap();
    end(&mut b, done());
    // The sink refuses: the window is refused too, and the write tried again.
    b.hub.drain_events();
    set(&mut b, 3);
    b.hub.gp_commissioning_open(60, true, false, T0).unwrap();
    end(&mut b, Terminal::Refused(hub_coord::CoordError::Busy));
    let refused = b
        .hub
        .drain_events()
        .into_iter()
        .any(|e| matches!(e, HubEvent::Answer { result: Err(_), .. }));
    assert!(refused && open(&b).is_empty());
    b.hub.tick(T0 + 10_000);
    assert_eq!(open(&b), ["level 3"]);
}

/// Another sink's Green Power commands may carry a device's key: the frame
/// history and its subscribers learn which command it was and its length.
#[test]
fn raw_green_power_commands_show_no_key() {
    let mut b = bench(true);
    #[cfg(feature = "advanced")]
    {
        b.hub.frame_tap = true;
    }
    b.hub.drain_events();
    let key = [0x6E; 16];
    let mut heard = |cluster, src_ep, profile, zcl: &[u8]| {
        b.hub.on_aps_indication(
            crate::transport::ApsIndication {
                src_nwk: LIGHT_NWK,
                src_ieee: None,
                src_ep,
                dst_ep: 242,
                group: None,
                profile,
                cluster,
                payload: [zcl, &key].concat(),
                lqi: 100,
                rssi: -50,
                last_hop: None,
                broadcast: false,
            },
            T0 + 5_000,
        );
        let events = b.hub.drain_events();
        #[cfg(feature = "advanced")]
        let texts = events.into_iter().filter_map(|e| match e {
            HubEvent::Frame(f) => Some(f.to_string()),
            _ => None,
        });
        #[cfg(not(feature = "advanced"))]
        let texts = events.into_iter().filter_map(|_| None::<String>);
        let texts: String = texts.collect();
        let d = b.hub.device(LIGHT_ID).unwrap();
        let (_, c, p, len) = d.diag.frames.iter().last().unwrap();
        (texts, c, p.to_vec(), len)
    };
    for command in [0x01, 0x0A] {
        let (told, cluster, kept, len) = heard(0x0021, 242, 0xA1E0, &[0x19, 7, command]);
        assert!(!told.contains("6e6e"), "{told}");
        assert_eq!(
            (cluster, kept, len),
            (0x0021, vec![0x19, 7, command], Some(19))
        );
        #[cfg(feature = "advanced")]
        assert!(told.contains("\"length\":19"), "{told}");
    }
    // Any other frame is there as it came.
    let (_, _, kept, len) = heard(0x0006, 11, 0x0104, &[0x19, 8, 0x01]);
    assert_eq!((kept.len(), len), (19, None));
}

/// What is stored first of a switch is all that its commissioning told, and
/// at a start the pairing says which level and counter it has.
#[test]
fn the_first_record_of_a_switch_is_complete() {
    let gpd_id = GpdId::SrcId(0x0061_7C5E);
    let p = payload(0x02, Some(0x6D6B), Some(0xF400), &[0x20], &[], 0, None);
    let record = |security_level, frame_counter| GpSinkRecord {
        gpd_id,
        security_level,
        frame_counter,
        ..sink(gpd_id, 0x02, security_level, frame_counter)
    };
    let mut hub = hub_with(&ALL_GP);
    let first = hub.gp_first_record(&record(3, 10), Some(&p));
    let first = crate::record::decode(&crate::record::encode(&first)).unwrap();
    hub.restore_device(first, None, T0).unwrap();
    let id = gpd_id.device_id();
    let warned = |hub: &Hub<crate::transport::MockTransport>| {
        hub.device(&id).unwrap().record()["warnings"]
            .to_string()
            .contains("gp_unsecured")
    };
    let d = hub.device(&id).unwrap();
    let g = d.gp.as_ref().unwrap();
    assert_eq!((g.security_level, g.frame_counter), (3, 10));
    assert_eq!(g.sink.as_ref().unwrap().device_id, 0x02);
    let fp = d.ident().gp().cloned().unwrap();
    assert_eq!(
        (fp.manufacturer_id, fp.model_id, fp.commands.len()),
        (Some(0x6D6B), Some(0xF400), 1)
    );
    // Its presses went on since.
    hub.gp_loaded(record(3, 77), T0);
    assert_eq!(
        hub.device(&id).unwrap().gp.as_ref().unwrap().frame_counter,
        77
    );
    assert!(!warned(&hub));
    // Paired again without security, and the rest was not written.
    hub.gp_loaded(record(0, 0), T0);
    assert_eq!(
        hub.device(&id).unwrap().gp.as_ref().unwrap().security_level,
        0
    );
    assert!(warned(&hub));
}
