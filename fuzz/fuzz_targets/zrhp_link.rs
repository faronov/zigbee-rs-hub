//! The ZRHP link of the hub (`zigbee-zrhp` `Link`, embedded host profile, as
//! `hub-ncp`'s driver runs it) against an NCP link on a virtual clock: the
//! NCP sends DATA payloads the input chooses (they go through the hub's
//! message decoders, `hub_fuzz::zrhp`), and hostile bytes or well-formed
//! frames with any header fields (COBS and CRC right) are put on the wire
//! between them. Nothing may panic, and the poll loops must end.
#![no_main]

use std::collections::VecDeque;

use arbitrary::Arbitrary;
use hub_ncp::zrhp::frame::{FrameType, Header, ResetReason, TX_BUFFER_LEN, encode_wire};
use hub_ncp::zrhp::link::{Link, LinkConfig, LinkEvent};
use hub_ncp::zrhp::queue::{NoSource, TxSource};
use hub_ncp::zrhp::types::Endpoint;
use libfuzzer_sys::fuzz_target;

type NcpLink = Link<4, 4>;

#[derive(Default)]
struct Queues([VecDeque<Vec<u8>>; 6]);

impl TxSource for Queues {
    fn ready(&self, endpoint: Endpoint) -> bool {
        !self.0[endpoint as usize].is_empty()
    }
    fn fill(&mut self, endpoint: Endpoint, buf: &mut [u8]) -> usize {
        let q = &mut self.0[endpoint as usize];
        match q.front() {
            Some(p) if p.len() <= buf.len() => {
                let p = q.pop_front().unwrap();
                buf[..p.len()].copy_from_slice(&p);
                p.len()
            }
            // Too long for the peer's MTU: dropped.
            Some(_) => {
                q.pop_front();
                0
            }
            None => 0,
        }
    }
}

#[derive(Arbitrary, Debug)]
struct WireFrame {
    ftype: u8,
    poll: bool,
    retx: bool,
    epoch: u8,
    endpoint: u8,
    seq: u8,
    ack: u8,
    ep_seq: u8,
    lead_zero: bool,
    payload: Vec<u8>,
}

#[derive(Arbitrary, Debug)]
enum Op {
    /// A DATA payload the NCP queues on an endpoint.
    NcpData {
        endpoint: u8,
        payload: Vec<u8>,
    },
    /// Raw bytes to the host.
    Raw(Vec<u8>),
    /// A frame with any header, encoded right, to the host.
    Frame(WireFrame),
    /// Bytes of the NCP to the host are dropped (a lossy line).
    Drop(u8),
    Advance(u16),
    HostReopen,
    NcpReopen,
    LineError,
}

fn endpoint(e: u8) -> Endpoint {
    match e % 5 {
        0 => Endpoint::System,
        1 => Endpoint::Zigbee,
        2 => Endpoint::Tables,
        3 => Endpoint::Bulk,
        _ => Endpoint::Log,
    }
}

fn frame_bytes(f: &WireFrame) -> Option<Vec<u8>> {
    let ftype = FrameType::from_u8(f.ftype % 6)?;
    let h = Header {
        ftype,
        poll: f.poll,
        retx: f.retx,
        epoch: f.epoch,
        endpoint: f.endpoint,
        seq: f.seq,
        ack: f.ack,
        ep_seq: f.ep_seq,
    };
    let mut out = [0u8; TX_BUFFER_LEN];
    let n = encode_wire(&h, &[&f.payload], f.lead_zero, &mut out).ok()?;
    Some(out[..n].to_vec())
}

fn host_rx(host: &mut hub_ncp::driver::HostLink, bytes: &[u8], now: u64) {
    let mut off = 0;
    let mut rounds = 0;
    while off < bytes.len() {
        off += host.push_rx(&bytes[off..], now);
        drain_host(host);
        rounds += 1;
        assert!(rounds <= bytes.len() + 1, "push_rx makes no progress");
    }
}

fn drain_host(host: &mut hub_ncp::driver::HostLink) {
    let mut n = 0;
    while let Some(ev) = host.poll_event() {
        if let LinkEvent::Data { payload, .. } = ev {
            let p = payload.to_vec();
            hub_fuzz::zrhp::payload(&p);
        }
        n += 1;
        assert!(n < 1000, "poll_event does not end");
    }
}

fn ncp_rx(ncp: &mut NcpLink, bytes: &[u8], now: u64) {
    let mut off = 0;
    let mut rounds = 0;
    while off < bytes.len() {
        off += ncp.push_rx(&bytes[off..], now);
        while ncp.poll_event().is_some() {}
        rounds += 1;
        assert!(rounds <= bytes.len() + 1, "push_rx makes no progress");
    }
}

fuzz_target!(|ops: Vec<Op>| {
    let mut host = hub_ncp::driver::boxed_link(LinkConfig::embedded_host(), 0x1111_1111);
    let mut ncp = Box::new(NcpLink::new(LinkConfig::ncp(), 0x2222_2222));
    let mut q = Queues::default();
    let mut now = 1_000_000u64;
    host.open(now, ResetReason::HostOpen);
    ncp.open(now, ResetReason::PowerOn);
    let mut drop_next = 0usize;
    let mut buf = [0u8; TX_BUFFER_LEN];
    for op in ops.into_iter().take(128) {
        match op {
            Op::NcpData {
                endpoint: e,
                payload,
            } => q.0[endpoint(e) as usize].push_back(payload),
            Op::Raw(b) => host_rx(&mut host, &b, now),
            Op::Frame(f) => {
                if let Some(b) = frame_bytes(&f) {
                    host_rx(&mut host, &b, now);
                }
            }
            Op::Drop(n) => drop_next = usize::from(n),
            Op::Advance(ms) => now += u64::from(ms) * 1000,
            Op::HostReopen => host.reopen(now, 0x3333_3333, ResetReason::HostOpen),
            Op::NcpReopen => ncp.reopen(now, 0x4444_4444, ResetReason::Watchdog),
            Op::LineError => host.on_line_error(now, false),
        }
        // Both sides transmit until quiet; what one sends the other reads.
        for _ in 0..16 {
            let mut moved = false;
            let mut n = 0;
            while let Some(len) = ncp.poll_transmit(now, &mut q, &mut buf) {
                moved = true;
                let skip = drop_next.min(len);
                drop_next -= skip;
                let bytes = buf[skip..len].to_vec();
                host_rx(&mut host, &bytes, now);
                n += 1;
                assert!(n < 1000, "NCP poll_transmit does not end");
            }
            let mut n = 0;
            while let Some(len) = host.poll_transmit(now, &mut NoSource, &mut buf) {
                moved = true;
                let bytes = buf[..len].to_vec();
                ncp_rx(&mut ncp, &bytes, now);
                n += 1;
                assert!(n < 1000, "host poll_transmit does not end");
            }
            if !moved {
                break;
            }
        }
        let _ = (host.state(), host.next_deadline(), host.counters());
    }
});
