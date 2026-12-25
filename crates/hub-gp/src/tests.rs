use std::collections::BTreeMap;

use hub_coord::gp::{DirectGpdf, GpRequest, GpdId as Id};
use hub_coord::{ApsDst, ApsIndication, GpEvent};
use zigbee_crypto::SoftwareAesProvider;
use zigbee_gp::cluster::{
    CommissioningNotification, GppGpdLink, Notification, Pairing, ProxyCommissioningMode, ProxyInfo, Response, client_cmd, server_cmd,
};
use zigbee_gp::commissioning::{CommissioningPayload, CommissioningReply, CommissioningSecurity};
use zigbee_gp::frame::{FrameType, GpdfParams, parse, parse_mac};
use zigbee_gp::security::build_gpdf;
use zigbee_gp::sink::{MAX_SINK_ENTRY_ENCODED_LEN, SinkEntry};
use zigbee_gp::types::{GpdId, KeyType, SecurityLevel, cmd};

use crate::{Change, HostSink, NOT_STORED, Network, Out, remote_answer, remote_request};

const SRC: u32 = 0x0061_7C5E;
const KEY: [u8; 16] = [0x6E; 16];
const GROUP: u16 = 0x0B84;
const PROXY: u16 = 0x2B7A;
const OTHER_PROXY: u16 = 0x93D1;
const TOGGLE: u8 = 0x22;
const NET: Network = Network { pan_id: 0x1A62, channel: 20, ieee: [7; 8], bidirectional: true };

/// A sink, its store and its clock.
struct Bed {
    s: HostSink,
    /// The stored pairings, by device.
    kv: BTreeMap<String, Vec<u8>>,
    /// The store takes nothing.
    broken: bool,
    now: u64,
    /// How well the proxies hear the GPD.
    link: u8,
    /// Every command comes in a GP Notification.
    notified: bool,
}

/// A frame of the GPD: level (0 or 3), counter, rxAfterTx, command, payload.
#[derive(Clone, Copy)]
struct F<'a>(u8, u32, bool, u8, &'a [u8]);

impl Bed {
    fn new() -> Self {
        Self::on(BTreeMap::new())
    }

    /// The hub started with the pairings of `kv`.
    fn on(kv: BTreeMap<String, Vec<u8>>) -> Self {
        let mut s = HostSink::new(GROUP);
        s.set_network(Some(NET));
        assert!(kv.values().all(|p| s.load(p)));
        assert!(s.unsaved().is_empty(), "a start moves no counter");
        Self { s, kv, broken: false, now: 1_000, link: 0xE0, notified: false }
    }

    /// The power fails: what is stored is there.
    fn restart(self) -> Self {
        let now = self.now;
        let mut b = Self::on(self.kv);
        b.now = now;
        b
    }

    fn request(&mut self, r: GpRequest) {
        // The owner deletes the record first, and refuses if it cannot.
        if let GpRequest::SinkRemove { gpd_id, .. } = &r {
            if self.broken {
                return;
            }
            self.kv.remove(&gpd_id.device_id());
        }
        let r = self.s.request(&r, &|b: &mut [u8]| b.fill(0x42), self.now);
        assert_eq!(r, Ok(()));
        self.store();
    }

    /// What the owner does after each input.
    fn store(&mut self) {
        if let Some(Change { gpd_id, part, .. }) = self.s.change() {
            if !self.broken {
                match part {
                    Some((p, _)) => drop(self.kv.insert(gpd_id.device_id(), p)),
                    None => drop(self.kv.remove(&gpd_id.device_id())),
                }
            }
            self.s.settle_change(if self.broken { Err(NOT_STORED) } else { Ok(()) });
        }
        for (gpd, p) in self.s.unsaved() {
            if !self.broken {
                self.kv.insert(gpd.device_id(), p);
            }
        }
    }

    fn open(&mut self, flags: u8) {
        self.request(GpRequest::SinkCommissioning { action: 1, flags, window_s: 60 });
        assert_eq!(self.events(), ["open"]);
        self.out();
    }

    fn poll(&mut self) {
        self.s.poll(self.now);
        self.store();
    }

    fn events(&mut self) -> Vec<String> {
        let mut v = Vec::new();
        while let Some(e) = self.s.take_event() {
            v.push(match e {
                GpEvent::Frame(f) => format!("frame {:02x} result {}", f.command_id, f.result),
                GpEvent::Commissioning { state: 1, .. } => "open".into(),
                GpEvent::Commissioning { exit_reason, .. } => format!("closed {exit_reason}"),
                GpEvent::Commissioned { record, .. } => {
                    assert_eq!(record.key, None, "the key stays in the sink");
                    format!("commissioned level {}", record.security_level)
                }
                GpEvent::CommissioningFailed { reason, .. } => format!("failed {reason}"),
                GpEvent::Decommissioned { .. } => "decommissioned".into(),
                e => format!("{e:?}"),
            });
        }
        v
    }

    fn out(&mut self) -> Vec<Out> {
        std::iter::from_fn(|| self.s.take_out()).collect()
    }

    /// GP commands sent: destination, command, payload.
    fn sent(&mut self) -> Vec<(ApsDst, u8, Vec<u8>)> {
        let gp = |o| match o {
            Out::Aps(a) => Some((a.dst, a.payload[2], a.payload[3..].to_vec())),
            _ => None,
        };
        self.out().into_iter().filter_map(gp).collect()
    }

    /// `f` through `proxy`, in the notification it uses for it.
    fn via(&mut self, proxy: u16, f: F<'_>) -> Vec<String> {
        let F(level, frame_counter, rx_after_tx, command_id, payload) = f;
        let security_level = SecurityLevel::from_bits(level);
        let key_type = if level == 0 { KeyType::NoKey } else { KeyType::IndividualKey };
        let proxy_info = ProxyInfo::Link { gpp_short: proxy, link: GppGpdLink(self.link) };
        let (gpd_id, payload) = (GpdId::SrcId(SRC), Some(payload));
        let mut b = [0; 128];
        let (id, n) = if command_id >= 0xE0 && !self.notified {
            let n = CommissioningNotification {
                gpd_id,
                rx_after_tx,
                security_level,
                key_type,
                security_failed: None,
                bidirectional_cap: true,
                frame_counter,
                command_id,
                payload,
                proxy_info,
            };
            (server_cmd::COMMISSIONING_NOTIFICATION, n.encode(&mut b))
        } else {
            let n = Notification {
                gpd_id,
                also_unicast: false,
                also_derived_group: false,
                also_commissioned_group: true,
                security_level,
                key_type,
                rx_after_tx,
                tx_queue_full: false,
                bidirectional_cap: true,
                frame_counter,
                command_id,
                payload,
                proxy_info,
            };
            (server_cmd::NOTIFICATION, n.encode(&mut b))
        };
        let zcl = [&[0x11, 9, id][..], &b[..n.unwrap()]].concat();
        let group = (command_id < 0xE0).then_some(GROUP);
        self.s.indication(&gp_frame(proxy, group, zcl), self.now);
        self.store();
        self.events()
    }

    /// `f` as the NCP's radio hears it; `opened`: the NCP decrypted it.
    fn direct(&mut self, f: F<'_>, key: [u8; 16], opened: bool) -> Vec<String> {
        let F(level, frame_counter, rx_after_tx, command, payload) = f;
        let params = GpdfParams {
            frame_type: FrameType::Data,
            auto_commissioning: false,
            src_id: Some(SRC),
            security_level: SecurityLevel::from_bits(level),
            individual_key: level != 0,
            rx_after_tx,
            to_gpd: false,
            frame_counter,
        };
        let (mut raw, seq) = ([0; 127], frame_counter as u8);
        let key = (level != 0).then_some(&key);
        let aes = &mut SoftwareAesProvider;
        let n = build_gpdf(aes, key, &params, seq, command, payload, &mut raw).unwrap();
        let mac = parse_mac(&raw[..n]).unwrap();
        let g = parse(&raw[mac.payload_offset..n], mac.seq, None).unwrap();
        let d = DirectGpdf {
            gpd_id: Id::SrcId(SRC),
            mac_seq: seq,
            security_level: level,
            individual_key: level != 0,
            auto_commissioning: false,
            rx_after_tx,
            frame_counter,
            command_id: if opened { command } else { g.payload[0] },
            payload: if opened { payload.to_vec() } else { g.payload[1..].to_vec() },
            mic: g.mic.unwrap_or_default(),
            opened,
            link: 0xE0,
            lqi: 200,
        };
        self.s.gpdf(&d, self.now);
        self.store();
        self.events()
    }
}

fn gp_frame(src_nwk: u16, group: Option<u16>, payload: Vec<u8>) -> ApsIndication {
    ApsIndication {
        src_nwk,
        src_ieee: None,
        src_ep: 242,
        dst_ep: 242,
        group,
        profile: 0xA1E0,
        cluster: 0x0021,
        payload,
        lqi: 180,
        rssi: -50,
        last_hop: None,
        broadcast: group.is_none(),
    }
}

/// A Commissioning command; `key`: level 3 with this key and counter.
fn commissioning(key: Option<([u8; 16], u32)>, asks_for_key: bool) -> Vec<u8> {
    let p = CommissioningPayload {
        device_id: 0x02,
        mac_seq_num_capability: true,
        rx_on_capability: asks_for_key,
        pan_id_request: false,
        security_key_request: asks_for_key,
        fixed_location: false,
        security: key.map(|(key, counter)| CommissioningSecurity {
            level: SecurityLevel::Encrypted,
            key_type: KeyType::IndividualKey,
            key: Some((key, None)),
            outgoing_counter: Some(counter),
        }),
        app_info: None,
    };
    let mut b = [0; 64];
    let n = p.encode(&mut b).unwrap();
    b[..n].to_vec()
}

const PRESSED: &str = "frame 22 result 1";

fn paired(key: Option<([u8; 16], u32)>) -> Bed {
    let mut b = Bed::new();
    b.open(0x01);
    let c = commissioning(key, false);
    let level = if key.is_some() { 3 } else { 0 };
    let commissioned = format!("commissioned level {level}");
    assert_eq!(b.via(PROXY, F(0, 1, false, 0xE0, &c)), ["frame e0 result 2", &commissioned]);
    b
}

#[test]
fn a_switch_pairs_and_works_through_proxies() {
    for key in [None, Some((KEY, 10))] {
        let mut b = Bed::new();
        let c = commissioning(key, false);
        // Not before the window is open.
        assert!(b.via(PROXY, F(0, 1, false, 0xE0, &c)).is_empty());
        assert!(b.sent().is_empty() && b.s.idle());

        let mut b = paired(key);
        let sent = b.sent();
        let (dst, id, p) = &sent[0];
        assert_eq!((*dst, *id), (ApsDst::Nwk(0xFFFD), client_cmd::PAIRING));
        let p = Pairing::decode(p).unwrap();
        assert_eq!((p.add_sink, p.key), (true, key.map(|(k, _)| k)));

        let level = if key.is_some() { 3 } else { 0 };
        let press = |n: u32| F(level, 10 + n, false, TOGGLE, &[]);
        assert_eq!(b.via(PROXY, press(1)), [PRESSED]);
        // The same press through another proxy, at once and minutes later,
        // when the window has ended.
        assert!(b.via(OTHER_PROXY, press(1)).is_empty());
        b.now += 137_000;
        assert_eq!(b.via(OTHER_PROXY, press(1)), ["closed 3"]);
        assert_eq!(b.via(OTHER_PROXY, press(2)), [PRESSED]);
        assert_eq!(b.s.stats().dropped.iter().sum::<u32>(), 2);
    }
}

#[test]
fn pairings_and_counters_survive_a_restart() {
    let mut b = paired(Some((KEY, 10)));
    b.via(PROXY, F(3, 11, false, TOGGLE, &[]));
    let mut b = b.restart();
    assert_eq!((b.s.paired(), b.out().len()), (1, 0), "nothing is announced");
    assert!(b.via(PROXY, F(3, 11, false, TOGGLE, &[])).is_empty(), "a replay");
    assert_eq!(b.via(PROXY, F(3, 12, false, TOGGLE, &[])), [PRESSED]);
    // An NCP reset, or a network that is not the pairings': nothing works.
    b.s.set_network(None);
    assert!(b.via(PROXY, F(3, 13, false, TOGGLE, &[])).is_empty());
    assert_eq!(b.s.next_due(b.now), None);
    b.s.set_network(Some(NET));
    assert_eq!(b.via(PROXY, F(3, 14, false, TOGGLE, &[])), [PRESSED]);
    // Garbage is no pairing.
    let part = b.kv.values().next().unwrap().clone();
    for bad in [&[][..], &part[..part.len() - 1], &[&[9], &part[1..]].concat()] {
        assert!(!HostSink::new(GROUP).load(bad));
    }
}

/// What the store does not take has not happened: no pairing, new or
/// again, and no removal; nothing is announced and a restart finds the same.
#[test]
fn what_cannot_be_stored_does_not_happen() {
    let ask = |b: &mut Bed, key, counter| b.via(PROXY, F(0, 1, false, 0xE0, &commissioning(Some((key, counter)), false)));
    let pairings = |b: &mut Bed| b.sent().iter().filter(|s| s.1 == client_cmd::PAIRING).count();
    let failed = format!("failed {NOT_STORED}");
    let mut b = Bed::new();
    b.open(0x03);
    b.broken = true;
    assert_eq!(ask(&mut b, KEY, 10), ["closed 2", &failed]);
    assert_eq!((pairings(&mut b), b.s.paired(), b.kv.len()), (0, 0, 0));
    assert!(b.s.idle());

    // Paired again: the pairing before stays, with its newest counter.
    let mut b = paired(Some((KEY, 10)));
    b.via(PROXY, F(3, 11, false, TOGGLE, &[]));
    b.out();
    let was = b.kv.clone();
    b.broken = true;
    b.now += 5_000;
    assert_eq!(b.via(PROXY, F(3, 12, false, TOGGLE, &[])), [PRESSED], "a press acts all the same");
    assert_eq!(ask(&mut b, KEY, 20), [&failed[..]]);
    assert_eq!(pairings(&mut b), 0);
    assert!(b.via(PROXY, F(3, 12, false, TOGGLE, &[])).is_empty(), "no replay without a restart");
    assert_eq!(b.via(PROXY, F(3, 13, false, TOGGLE, &[])), [PRESSED]);

    // Removed by the user, or by the switch itself.
    b.request(GpRequest::SinkRemove { gpd_id: Id::SrcId(SRC), flags: 1 });
    assert!(b.events().is_empty());
    assert!(b.via(PROXY, F(3, 14, false, cmd::DECOMMISSIONING, &[])).is_empty());
    assert_eq!((pairings(&mut b), b.s.paired()), (0, 1));
    assert_eq!(b.via(PROXY, F(3, 15, false, TOGGLE, &[])), [PRESSED]);
    assert_eq!(b.kv, was);
    // The store works again: the next press brings it up to date.
    b.broken = false;
    b.via(PROXY, F(3, 16, false, TOGGLE, &[]));
    let mut b = b.restart();
    assert!(b.via(PROXY, F(3, 16, false, TOGGLE, &[])).is_empty());
    assert_eq!(b.via(PROXY, F(3, 17, false, TOGGLE, &[])), [PRESSED]);
}

/// A router that joins later, or a network formed again, has proxies that
/// know no GPD: they get the GP Pairings as they went out at first, one at
/// a time, with the present counters.
#[test]
fn a_new_proxy_is_told_the_pairings() {
    let mut b = Bed::new();
    b.s.new_proxy(PROXY, b.now);
    assert_eq!(b.s.next_due(b.now), None, "nothing to tell");
    let mut b = paired(Some((KEY, 10)));
    let sent = b.sent();
    let first = sent.iter().find(|s| s.1 == client_cmd::PAIRING).unwrap();
    let first = Pairing::decode(&first.2).unwrap();
    b.via(PROXY, F(3, 11, false, TOGGLE, &[]));
    b.out();
    for nwk in [PROXY, PROXY, 0x2222] {
        b.s.new_proxy(nwk, b.now);
    }
    let mut told = Vec::new();
    while let Some(due) = b.s.next_due(b.now).filter(|_| told.len() < 9) {
        b.now = due;
        b.poll();
        b.events();
        told.extend(b.out().into_iter().filter_map(|o| match o {
            Out::Aps(a) if a.payload[2] == client_cmd::PAIRING => {
                Some((a.dst, Pairing::decode(&a.payload[3..]).unwrap()))
            }
            _ => None,
        }));
    }
    let expected = Pairing { frame_counter: Some(11), ..first };
    let to = |nwk| (ApsDst::Nwk(nwk), expected);
    assert_eq!(told, [to(PROXY), to(0x2222)]);
}

#[test]
fn a_removed_gpd_stays_gone() {
    let mut b = paired(Some((KEY, 10)));
    b.out();
    b.request(GpRequest::SinkRemove { gpd_id: Id::SrcId(SRC), flags: 1 });
    assert_eq!(b.events(), ["decommissioned"]);
    let sent = b.sent();
    assert!(Pairing::decode(&sent[0].2).unwrap().remove_gpd);
    assert!(b.kv.is_empty() && !b.s.idle(), "the window is still open");
    let mut b = b.restart();
    assert!(b.via(PROXY, F(3, 11, false, TOGGLE, &[])).is_empty());
    assert_eq!(b.s.paired(), 0);
    // By the GPD's own command.
    let mut b = paired(None);
    assert_eq!(b.via(PROXY, F(0, 2, false, cmd::DECOMMISSIONING, &[])), ["frame e1 result 4", "decommissioned"]);
}

#[test]
fn the_window_closes_in_time_and_on_the_first_pairing() {
    let mut b = Bed::new();
    b.open(0x01);
    assert_eq!(b.s.next_due(b.now), Some(b.now + 60_000));
    b.now += 60_000;
    b.poll();
    assert_eq!(b.events(), ["closed 3"]);
    assert!(b.via(PROXY, F(0, 1, false, 0xE0, &commissioning(None, false))).is_empty());
    b.open(0x03);
    let c = commissioning(None, false);
    assert_eq!(b.via(PROXY, F(0, 2, false, 0xE0, &c)).last().unwrap(), "closed 2");
    // By request; the proxies are told.
    b.open(0x01);
    b.request(GpRequest::SinkCommissioning { action: 0, flags: 0, window_s: 0 });
    assert_eq!(b.events(), ["closed 1"]);
    assert_eq!(b.sent()[0].1, client_cmd::PROXY_COMMISSIONING_MODE);
}

/// Only the hub opens its window: not a device that asks for it.
#[test]
fn a_router_cannot_open_the_window() {
    let mut b = Bed::new();
    let zcl = vec![0x01, 9, server_cmd::SINK_COMMISSIONING_MODE, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
    b.s.indication(&ApsIndication { broadcast: false, ..gp_frame(PROXY, None, zcl) }, b.now);
    assert!(b.events().is_empty());
    b.out();
    assert!(b.s.idle());
}

/// The GPD asks for a key: it gets one of its own, derived from the
/// window's shared GPD key, and is paired once its Success proves it.
#[test]
fn a_gpd_gets_its_key_through_a_proxy() {
    let mut b = Bed::new();
    b.open(0x01);
    let c = commissioning(Some((KEY, 10)), true);
    assert_eq!(b.via(PROXY, F(0, 1, true, 0xE0, &c)), ["frame e0 result 3"]);
    let out = b.out();
    assert!(!out.iter().any(|o| matches!(o, Out::Gpdf(_))));
    let Out::Aps(a) = &out[0] else { panic!("{out:?}") };
    assert_eq!((a.dst, a.payload[2]), (ApsDst::Nwk(0xFFFD), client_cmd::RESPONSE));
    let r = Response::decode(&a.payload[3..]).unwrap();
    assert_eq!(r.temp_master_short, PROXY);
    let reply = CommissioningReply::decode(r.payload).unwrap();
    assert_eq!(reply.key_type, KeyType::DerivedIndividualKey);
    let key = reply.key.unwrap().0;
    assert!(key != KEY && key != [0x42; 16]);
    assert_eq!(b.s.paired(), 0);
    // Heard by the coordinator, verified with the new key.
    assert!(b.direct(F(3, 11, false, cmd::SUCCESS, &[]), KEY, false).is_empty(), "the wrong key");
    assert_eq!(b.direct(F(3, 12, false, cmd::SUCCESS, &[]), key, false).last().unwrap(), "commissioned level 3");
}

/// Proxies that answered a GPD let go of their reply when their
/// commissioning mode closes: it is opened again for the rest of the
/// window, so that the next two-way GPD gets its reply.
#[test]
fn the_proxies_window_opens_again_after_a_two_way_pairing() {
    let modes = |b: &mut Bed| -> Vec<(bool, Option<u16>)> {
        let sent = b.sent().into_iter().filter(|s| s.1 == client_cmd::PROXY_COMMISSIONING_MODE);
        sent.map(|(dst, _, p)| {
            assert_eq!(dst, ApsDst::Nwk(0xFFFD));
            let m = ProxyCommissioningMode::decode(&p).unwrap();
            (m.enter, m.window_s)
        })
        .collect()
    };
    let ask = commissioning(Some((KEY, 10)), true);
    let asked = || {
        let mut b = Bed::new();
        b.open(0x01);
        b.via(PROXY, F(0, 1, true, 0xE0, &ask));
        b
    };
    // The reply waits there for the GPD's next frame: 30 s, if it does not
    // come, else until the GPD is done with.
    for (removed, after) in [(false, 30), (true, 5)] {
        let mut b = asked();
        b.now += 5_000;
        b.poll();
        assert!(modes(&mut b).is_empty());
        if removed {
            b.request(GpRequest::SinkRemove { gpd_id: Id::SrcId(SRC), flags: 0 });
        } else {
            b.now += 25_000;
            b.poll();
        }
        assert_eq!(modes(&mut b), [(false, None)]);
        assert_eq!(b.s.next_due(b.now), Some(b.now + 1_000));
        b.now += 1_000;
        b.poll();
        assert_eq!(modes(&mut b), [(true, Some(60 - after - 1))]);
        b.now += 2_000;
        b.poll();
        assert!(modes(&mut b).is_empty() && b.events().is_empty(), "once, and the hub's window stayed open");
    }

    // Closed by the user in between: it stays closed.
    let mut b = asked();
    b.request(GpRequest::SinkCommissioning { action: 0, flags: 0, window_s: 0 });
    b.now += 10_000;
    b.poll();
    assert_eq!(modes(&mut b), [(false, None)]);
}

/// A GPD the coordinator hears is answered by its own radio, unless that
/// does not reach it: then by a proxy, and the first reply is taken back.
#[test]
fn a_gpd_in_range_is_answered_by_the_coordinator() {
    let mut b = Bed::new();
    b.open(0x01);
    let c = commissioning(Some((KEY, 10)), false);
    let mut replies = Vec::new();
    for i in 0..3 {
        b.direct(F(0, 1 + i, true, 0xE0, &c), KEY, false);
        b.via(PROXY, F(0, 1 + i, true, 0xE0, &c));
        b.now += 100;
        b.poll();
        replies.extend(b.out().into_iter().filter_map(|o| match o {
            Out::Gpdf(g) => Some((g.command_id, g.until.is_some())),
            _ => None,
        }));
        b.now += 400;
    }
    let reply = cmd::COMMISSIONING_REPLY;
    assert_eq!(replies, [(reply, true), (reply, true), (reply, false)]);
    // One that the GPD never fetches does not wait in the NCP for good.
    let mut never = Bed::new();
    never.open(0x01);
    never.direct(F(0, 1, true, 0xE0, &c), KEY, false);
    never.out();
    never.now = never.s.next_due(never.now).unwrap();
    never.poll();
    let out = never.out();
    assert!(matches!(&out[..], [Out::Gpdf(g)] if g.until.is_none()), "{out:?}");
    assert_eq!(b.direct(F(3, 11, false, cmd::SUCCESS, &[]), KEY, false).last().unwrap(), "commissioned level 3");
    // Nor one of a commissioning that was ended.
    let end = [
        GpRequest::SinkRemove { gpd_id: Id::SrcId(SRC), flags: 1 },
        GpRequest::SinkCommissioning { action: 0, flags: 0, window_s: 0 },
    ];
    for r in end {
        let mut b = Bed::new();
        b.open(0x01);
        b.direct(F(0, 1, true, 0xE0, &c), KEY, false);
        b.out();
        b.request(r);
        assert!(b.out().iter().any(|o| matches!(o, Out::Gpdf(g) if g.until.is_none())));
    }
}

#[test]
fn a_gpd_in_range_works_whether_the_ncp_opens_its_frames_or_not() {
    let mut b = paired(Some((KEY, 10)));
    assert_eq!(b.direct(F(3, 11, false, TOGGLE, &[]), KEY, false), [PRESSED]);
    // The proxy's copy of the same press.
    assert!(b.via(PROXY, F(3, 11, false, TOGGLE, &[])).is_empty());
    assert_eq!(b.direct(F(3, 12, false, TOGGLE, &[]), KEY, true), [PRESSED]);
    assert!(b.direct(F(3, 12, false, TOGGLE, &[]), KEY, true).is_empty());
    assert!(b.direct(F(3, 13, false, TOGGLE, &[]), [1; 16], false).is_empty(), "a forged one");
    let mut b = paired(None);
    assert_eq!(b.direct(F(0, 20, false, TOGGLE, &[]), KEY, false), [PRESSED]);
}

/// Another GPD's Commissioning command through a proxy.
fn other(b: &mut Bed, rx: bool) -> Vec<String> {
    let n = CommissioningNotification {
        gpd_id: GpdId::SrcId(SRC + 1),
        rx_after_tx: rx,
        security_level: SecurityLevel::None,
        key_type: KeyType::NoKey,
        security_failed: None,
        bidirectional_cap: true,
        frame_counter: 1,
        command_id: 0xE0,
        payload: Some(&commissioning(Some((KEY, 10)), rx)),
        proxy_info: ProxyInfo::Link { gpp_short: PROXY, link: GppGpdLink(b.link) },
    };
    let mut buf = [0; 128];
    let n = n.encode(&mut buf).unwrap();
    let zcl = [&[0x11, 9, server_cmd::COMMISSIONING_NOTIFICATION][..], &buf[..n]].concat();
    b.s.indication(&gp_frame(PROXY, None, zcl), b.now);
    b.store();
    b.events()
}

/// One device is answered at a time, for 30 s from its first frame: another
/// waits, and one that never fetches its reply does not hold it up for good.
#[test]
fn one_device_is_answered_at_a_time() {
    let ask = commissioning(Some((KEY, 10)), true);
    let mut b = Bed::new();
    b.open(0x01);
    // The switch keeps asking and never fetches the reply.
    for i in 0..4 {
        b.via(PROXY, F(0, 1 + i, true, 0xE0, &ask));
        assert!(other(&mut b, true).is_empty(), "{i}");
        b.now += 9_000;
    }
    b.poll();
    assert_eq!(other(&mut b, true), ["frame e0 result 3"]);
    // One that asks for nothing pairs at any time.
    let mut b = Bed::new();
    b.open(0x01);
    b.via(PROXY, F(0, 1, true, 0xE0, &ask));
    assert_eq!(other(&mut b, false).last().unwrap(), "commissioned level 3");
}

/// A switch signs off, the store refuses to delete it: whatever brought the
/// command, the pairing is there again as it was. It works without a
/// restart, no old counter does, and what is stored next is the pairing.
#[test]
fn a_refused_sign_off_leaves_the_pairing_as_it_was() {
    const REPORT: u8 = 0xA0;
    let report = [0x02, 0x04, 0x00, 0x00, 0x29, 0x10, 0x09];
    let sent = |b: &mut Bed, how, counter, command: u8, payload: &[u8]| {
        b.notified = how == 1;
        let f = F(3, counter, false, command, payload);
        let mut events = match how {
            0 | 1 => b.via(PROXY, f),
            // Its command is encrypted.
            2 => b.direct(f, KEY, false),
            _ => b.direct(f, KEY, true),
        };
        // The window ends meanwhile.
        events.retain(|e| e != "closed 3");
        events
    };
    for how in 0..4 {
        let mut b = paired(Some((KEY, 10)));
        // Reports: their counters are stored in strides.
        for counter in 11..=40 {
            b.now += 1_000;
            assert_eq!(sent(&mut b, 2, counter, REPORT, &report).len(), 1, "{counter}");
        }
        let stored = b.kv.clone();
        b.broken = true;
        b.now += 1_000;
        assert!(sent(&mut b, how, 41, cmd::DECOMMISSIONING, &[]).is_empty(), "{how}");
        assert_eq!(b.s.paired(), 1);
        for old in [11, 39, 40] {
            b.now += 10_000;
            assert!(sent(&mut b, how, old, TOGGLE, &[]).is_empty(), "{how}: {old}");
        }
        assert_eq!(sent(&mut b, how, 42, TOGGLE, &[]), [PRESSED], "{how}");
        // What the registry's sweep writes now.
        b.broken = false;
        let part = b.s.part(&Id::SrcId(SRC)).unwrap();
        assert_ne!(Some(&part), stored.values().next());
        b.kv.insert("swept".into(), part);
        let mut b = Bed::on(b.kv.split_off("swept"));
        assert!(sent(&mut b, how, 42, TOGGLE, &[]).is_empty());
        assert_eq!(b.s.paired(), 1);
        assert_eq!(sent(&mut b, how, 43 + 64, TOGGLE, &[]), [PRESSED]);
        assert_eq!(sent(&mut b, how, 44 + 64, cmd::DECOMMISSIONING, &[]).last().unwrap(), "decommissioned");
        assert_eq!(b.s.paired(), 0);
    }
}

/// The slot for the one two-way commissioning is taken before the proxy
/// that answers is elected.
#[test]
fn another_device_waits_while_a_proxy_is_elected() {
    let mut b = Bed::new();
    b.open(0x01);
    b.link = 0x05;
    let ask = commissioning(Some((KEY, 10)), true);
    b.via(PROXY, F(0, 1, true, 0xE0, &ask));
    let replies = |b: &mut Bed| b.sent().iter().filter(|s| s.1 == client_cmd::RESPONSE).count();
    assert_eq!(replies(&mut b), 0, "a better proxy may come");
    assert!(other(&mut b, true).is_empty());
    b.now += 200;
    b.poll();
    let sent = b.sent();
    let r = sent.iter().filter(|s| s.1 == client_cmd::RESPONSE).map(|s| Response::decode(&s.2).unwrap().gpd_id);
    assert_eq!(r.collect::<Vec<_>>(), [GpdId::SrcId(SRC)]);
}

/// After 30 s a two-way commissioning is over: the next frame does not
/// complete it. A switch that was paired before works as before.
#[test]
fn a_two_way_commissioning_ends_after_30_s() {
    let ask = commissioning(Some((KEY, 20)), false);
    for before in [false, true] {
        let mut b = if before { paired(Some((KEY, 10))) } else { Bed::new() };
        if !before {
            b.open(0x01);
        }
        assert_eq!(b.via(PROXY, F(0, 2, true, 0xE0, &ask)), ["frame e0 result 3"]);
        b.now += 30_000;
        let press = b.via(PROXY, F(3, 21, false, TOGGLE, &[]));
        assert_eq!((press.is_empty(), b.s.paired()), (!before, usize::from(before)));
        assert_eq!(press.first().is_some_and(|p| p == PRESSED), before);
        b.direct(F(3, 22, false, cmd::SUCCESS, &[]), KEY, false);
        assert_eq!(b.s.paired(), usize::from(before));
        // And another one may start.
        assert_eq!(other(&mut b, true), ["frame e0 result 3"]);
    }
}

/// The network's records are deleted: nothing of a commissioning under way
/// is left, on the radio and the proxies too.
#[test]
fn a_cleared_sink_forgets_the_commissioning_under_way() {
    let mut b = paired(Some((KEY, 10)));
    b.s.new_proxy(PROXY, b.now);
    b.out();
    let ask = commissioning(Some((KEY, 20)), false);
    b.direct(F(0, 2, true, 0xE0, &ask), KEY, false);
    b.now += 200;
    b.poll();
    assert!(b.out().iter().any(|o| matches!(o, Out::Gpdf(g) if g.until.is_some())));
    b.events();
    b.s.clear(b.now);
    assert!(b.s.change().is_none() && b.s.unsaved().is_empty());
    assert_eq!(b.events(), ["closed 1"]);
    let out = b.out();
    assert!(out.iter().any(|o| matches!(o, Out::Gpdf(g) if g.until.is_none())), "{out:?}");
    let closes = |o: &Out| matches!(o, Out::Aps(a) if a.payload[2] == client_cmd::PROXY_COMMISSIONING_MODE && a.payload[3] & 1 == 0);
    assert!(out.iter().any(closes), "{out:?}");
    assert!(b.s.idle() && b.s.next_due(b.now).is_none());
    assert!(b.direct(F(3, 21, false, cmd::SUCCESS, &[]), KEY, false).is_empty());
    assert_eq!(b.s.paired(), 0);
}

/// After a start all proxies are told the pairings: once, by broadcast.
#[test]
fn all_proxies_are_told_the_pairings_after_a_start() {
    let mut b = paired(Some((KEY, 10))).restart();
    b.s.tell_all(b.now);
    b.s.tell_all(b.now);
    let mut told = Vec::new();
    while let Some(due) = b.s.next_due(b.now).filter(|_| told.len() < 9) {
        b.now = due;
        b.poll();
        told.extend(b.sent().into_iter().map(|(dst, command, _)| (dst, command)));
    }
    assert_eq!(told, [(ApsDst::Nwk(0xFFFD), client_cmd::PAIRING)]);
}

/// A light's Sink Table is read with a request of the hub's own. Its key
/// stays out of the answer, and other sinks' commands to proxies, which
/// carry keys too, go nowhere.
#[test]
fn a_lights_sink_table_is_read_without_its_keys() {
    let index = |index| GpRequest::RemoteSinkTableRequest { dst: PROXY, index, gpd_id: Id::SrcId(SRC) };
    let ask = remote_request(&index(0xFF), 7).unwrap();
    let src = SRC.to_le_bytes();
    assert_eq!((ask.dst, ask.dst_ep, ask.src_ep, ask.profile), (ApsDst::Nwk(PROXY), 242, 242, 0xA1E0));
    assert_eq!(ask.payload, [&[0x11, 7, server_cmd::SINK_TABLE_REQUEST, 0x00][..], &src].concat());
    assert_eq!(remote_request(&index(3), 8).unwrap().payload, [0x11, 8, server_cmd::SINK_TABLE_REQUEST, 0x08, 3]);

    // The table of a sink that has the switch.
    let mut e = SinkEntry::new(GpdId::SrcId(SRC));
    (e.security_level, e.key_type, e.key) = (SecurityLevel::Encrypted, KeyType::IndividualKey, Some(KEY));
    let mut entry = [0; MAX_SINK_ENTRY_ENCODED_LEN];
    let n = e.encode(&mut entry).unwrap();
    let answer = |payload: Vec<u8>| remote_answer(&gp_frame(PROXY, None, payload));
    let table = |entries: &[u8]| [&[0x19, 7, client_cmd::SINK_TABLE_RESPONSE, 0, 1, 0xFF, 1][..], entries].concat();
    let Some(Some(GpEvent::RemoteSinkTable { src_nwk, zcl_tsn, status, total, incomplete, records, .. })) = answer(table(&entry[..n]))
    else {
        panic!("no table")
    };
    assert_eq!((src_nwk, zcl_tsn, status, total, incomplete), (PROXY, 7, 0, 1, false));
    assert_eq!((records.len(), records[0].gpd_id, records[0].key), (1, Id::SrcId(SRC), None));
    // Cut short: it may hold what was asked for.
    let cut = answer(table(&entry[..n - 1]));
    assert!(matches!(cut, Some(Some(GpEvent::RemoteSinkTable { incomplete: true, .. }))), "{cut:?}");
    let refused = answer(vec![0x18, 7, 0x0B, server_cmd::SINK_TABLE_REQUEST, 0x81]);
    assert!(matches!(refused, Some(Some(GpEvent::RemoteStatus { zcl_tsn: 7, zcl_status: 0x81, .. }))), "{refused:?}");
    assert_eq!(answer(vec![0x19, 7, client_cmd::PAIRING, 0]), Some(None));
    // The answer to a read of its attributes is the engine's.
    assert_eq!(answer(vec![0x18, 7, 0x01, 0x10, 0, 0, 0x20, 5]), None);
}
