use std::collections::BTreeMap;
use std::io;

use hub_coord::gp::{DirectGpdf, GpRequest, GpdId as Id};
use hub_coord::{ApsDst, ApsIndication, GpEvent};
use hub_store::Kv;
use zigbee_crypto::SoftwareAesProvider;
use zigbee_gp::cluster::{
    CommissioningNotification, GppGpdLink, Notification, Pairing, ProxyCommissioningMode, ProxyInfo, Response, client_cmd, server_cmd,
};
use zigbee_gp::commissioning::{CommissioningPayload, CommissioningReply, CommissioningSecurity};
use zigbee_gp::frame::{FrameType, GpdfParams, parse, parse_mac};
use zigbee_gp::security::build_gpdf;
use zigbee_gp::types::{GpdId, KeyType, SecurityLevel, cmd};

use crate::{ENTRIES, HostSink, Network, Out, SHARED_KEY};

const SRC: u32 = 0x0061_7C5E;
const KEY: [u8; 16] = [0x6E; 16];
const GROUP: u16 = 0x0B84;
const PROXY: u16 = 0x2B7A;
const OTHER_PROXY: u16 = 0x93D1;
const TOGGLE: u8 = 0x22;

#[derive(Default)]
pub(crate) struct Mem(BTreeMap<String, Vec<u8>>);

impl Kv for Mem {
    fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.0.get(key).cloned()
    }
    fn keys(&self, prefix: &str) -> Vec<String> {
        self.0.keys().filter(|k| k.starts_with(prefix)).cloned().collect()
    }
    fn put(&mut self, key: &str, value: &[u8]) -> io::Result<()> {
        self.0.insert(key.into(), value.into());
        Ok(())
    }
    fn delete(&mut self, key: &str) -> io::Result<()> {
        self.0.remove(key);
        Ok(())
    }
}

/// A sink, its store and its clock.
struct Bed {
    s: HostSink,
    kv: Mem,
    now: u64,
}

/// A frame of the GPD: level (0 or 3), counter, rxAfterTx, command, payload.
#[derive(Clone, Copy)]
struct F<'a>(u8, u32, bool, u8, &'a [u8]);

impl Bed {
    fn new() -> Self {
        Self::on(Mem::default())
    }

    /// The hub started with the records of `kv`.
    fn on(kv: Mem) -> Self {
        let mut s = HostSink::new(GROUP);
        let net = Network { pan_id: 0x1A62, channel: 20, ieee: [7; 8], bidirectional: true };
        s.set_network(Some(net));
        assert!(s.attach(&kv));
        Self { s, kv, now: 1_000 }
    }

    fn restart(self) -> Self {
        let now = self.now;
        let mut b = Self::on(self.kv);
        b.now = now;
        b
    }

    fn request(&mut self, r: GpRequest) {
        let random = |b: &mut [u8]| b.fill(0x42);
        let r = self.s.request(&r, &mut self.kv, Some(&random), self.now);
        assert_eq!(r, Ok(None));
    }

    fn open(&mut self, flags: u8) {
        self.request(GpRequest::SinkCommissioning { action: 1, flags, window_s: 60 });
        assert_eq!(self.events(), ["open"]);
        self.out();
    }

    /// Writes the records, as the owner does after it sent what is due.
    fn save(&mut self) {
        self.s.save(&mut self.kv).unwrap();
        assert!(!self.s.dirty());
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
        let proxy_info = ProxyInfo::Link { gpp_short: proxy, link: GppGpdLink(0xE0) };
        let (gpd_id, payload) = (GpdId::SrcId(SRC), Some(payload));
        let mut b = [0; 128];
        let (id, n) = if command_id >= 0xE0 {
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
        assert!(b.sent().is_empty() && !b.s.dirty());

        let mut b = paired(key);
        let sent = b.sent();
        let (dst, id, p) = &sent[0];
        assert_eq!((*dst, *id), (ApsDst::Nwk(0xFFFD), client_cmd::PAIRING));
        let p = Pairing::decode(p).unwrap();
        assert_eq!((p.add_sink, p.key), (true, key.map(|(k, _)| k)));

        let level = if key.is_some() { 3 } else { 0 };
        let press = |n: u32| F(level, 10 + n, false, TOGGLE, &[]);
        assert_eq!(b.via(PROXY, press(1)), [PRESSED]);
        // The same press through another proxy, at once and minutes later.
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
    b.save();
    let mut b = b.restart();
    assert_eq!(b.s.paired(), 1);
    // Nothing is announced; the group is joined again.
    assert_eq!(b.out(), [Out::Group { group: GROUP, add: true }]);
    assert!(b.via(PROXY, F(3, 11, false, TOGGLE, &[])).is_empty(), "a replay");
    assert_eq!(b.via(PROXY, F(3, 12, false, TOGGLE, &[])), [PRESSED]);

    // The records of another network, or hidden ones: nothing works, and
    // nothing is written over them.
    b.s.detach();
    assert!(b.via(PROXY, F(3, 13, false, TOGGLE, &[])).is_empty());
    b.save();
    assert_eq!(b.kv.keys(ENTRIES).len(), 1);
    // An NCP reset: the network is gone for a while.
    let mut b = b.restart();
    b.s.set_network(None);
    assert!(b.via(PROXY, F(3, 80, false, TOGGLE, &[])).is_empty());
    assert_eq!(b.s.next_due(b.now), None);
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
        b.s.poll(b.now);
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

/// Mode 1, as zigbee-rs radios pair by default: proxies send to a group per
/// GPD, which the radio has to be in, also after a restart.
#[test]
fn a_gpd_with_its_own_group_has_the_radio_in_it() {
    let mut b = Bed::new();
    b.request(GpRequest::SinkConfig {
        mode: 1,
        communication_mode: 1,
        group: GROUP,
        exit_mode: 2,
        window_s: 180,
        security_level: 0,
        groupcast_radius: 0,
    });
    b.open(0x01);
    b.via(PROXY, F(0, 1, false, 0xE0, &commissioning(Some((KEY, 10)), false)));
    let own = Out::Group { group: SRC as u16, add: true };
    assert!(b.out().contains(&own));
    b.save();
    assert!(b.restart().out().contains(&own));
}

#[test]
fn a_removed_gpd_stays_gone() {
    let mut b = paired(Some((KEY, 10)));
    b.save();
    b.out();
    b.request(GpRequest::SinkRemove { gpd_id: Id::SrcId(SRC), flags: 1 });
    assert_eq!(b.events(), ["decommissioned"]);
    let sent = b.sent();
    assert!(Pairing::decode(&sent[0].2).unwrap().remove_gpd);
    b.save();
    assert!(b.kv.keys(ENTRIES).is_empty());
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
    b.s.poll(b.now);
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

/// An older hub on the same store deletes the mark, not the pairings: they
/// are gone, also from the store, with the network's GPD key.
#[test]
fn pairings_do_not_come_back_after_an_older_hub_ran() {
    use hub_store::kv::GP_SINK_MARK;
    let mut b = Bed::new();
    b.open(0x01);
    let c = commissioning(Some((KEY, 10)), false);
    b.via(PROXY, F(0, 1, false, 0xE0, &c));
    b.save();
    let mut b = b.restart();
    assert_eq!((b.s.paired(), b.kv.keys(ENTRIES).len()), (1, 1));
    b.kv.delete(GP_SINK_MARK).unwrap();
    let mut b = b.restart();
    assert_eq!(b.s.paired(), 0);
    assert!(b.s.dirty());
    b.save();
    assert!(b.kv.keys(ENTRIES).is_empty() && b.kv.get(SHARED_KEY).is_none());
}

/// The GPD asks for a key: it gets one of its own, derived from the
/// network's shared GPD key, and is paired once its Success proves it.
#[test]
fn a_gpd_gets_its_key_through_a_proxy() {
    let mut b = Bed::new();
    b.open(0x01);
    assert_eq!(b.kv.get(SHARED_KEY), Some(vec![0x42; 16]));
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
        b.s.poll(b.now);
        assert!(modes(&mut b).is_empty());
        if removed {
            b.request(GpRequest::SinkRemove { gpd_id: Id::SrcId(SRC), flags: 0 });
        } else {
            b.now += 25_000;
            b.s.poll(b.now);
        }
        assert_eq!(modes(&mut b), [(false, None)]);
        assert_eq!(b.s.next_due(b.now), Some(b.now + 1_000));
        b.now += 1_000;
        b.s.poll(b.now);
        assert_eq!(modes(&mut b), [(true, Some(60 - after - 1))]);
        b.now += 2_000;
        b.s.poll(b.now);
        assert!(modes(&mut b).is_empty() && b.events().is_empty(), "once, and the hub's window stayed open");
    }

    // Closed by the user in between: it stays closed.
    let mut b = asked();
    b.request(GpRequest::SinkCommissioning { action: 0, flags: 0, window_s: 0 });
    b.now += 10_000;
    b.s.poll(b.now);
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
        b.s.poll(b.now);
        replies.extend(b.out().into_iter().filter_map(|o| match o {
            Out::Gpdf(g) => Some((g.command_id, g.lifetime_ms != 0)),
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
    never.s.poll(never.now);
    let out = never.out();
    assert!(matches!(&out[..], [Out::Gpdf(g)] if g.lifetime_ms == 0), "{out:?}");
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
        assert!(b.out().iter().any(|o| matches!(o, Out::Gpdf(g) if g.lifetime_ms == 0)));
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

#[test]
fn a_remote_answer_is_taken_once_and_only_from_its_device() {
    let mut b = Bed::new();
    b.out();
    let r = GpRequest::TranslationRequest { dst: PROXY, start_index: 0 };
    let tsn = b.s.request(&r, &mut b.kv, None, b.now).unwrap().unwrap();
    assert_eq!(b.sent()[0].0, ApsDst::Nwk(PROXY));
    let answer = |src| gp_frame(src, None, vec![0x08, tsn, 0x0B, server_cmd::TRANSLATION_TABLE_REQUEST, 0x81]);
    for (src, events) in [(OTHER_PROXY, 0), (PROXY, 1), (PROXY, 0)] {
        b.s.indication(&answer(src), b.now);
        assert_eq!(b.events().len(), events);
    }
}
