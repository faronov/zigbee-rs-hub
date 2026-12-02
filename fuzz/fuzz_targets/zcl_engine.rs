//! Frames from devices through the whole device engine (`hub-devices`
//! `Hub::on_aps_indication`): ZCL (raw, or a header the input describes
//! and the harness encodes) and ZDO from interviewed devices that resolved
//! to the example definitions, from unknown senders and to groups; GP
//! frames; ticks and the engine's own traffic answered by the simulated
//! devices. Nothing may panic.
#![no_main]

use arbitrary::Arbitrary;
use hub_fuzz::engine::Engine;
use libfuzzer_sys::fuzz_target;

#[derive(Arbitrary, Debug)]
struct Zcl {
    specific: bool,
    mfr: Option<u16>,
    to_client: bool,
    no_default_rsp: bool,
    tsn: u8,
    cmd: u8,
    payload: Vec<u8>,
}

impl Zcl {
    fn encode(&self) -> Vec<u8> {
        let fc = u8::from(self.specific)
            | if self.mfr.is_some() { 0x04 } else { 0 }
            | if self.to_client { 0x08 } else { 0 }
            | if self.no_default_rsp { 0x10 } else { 0 };
        let mut out = vec![fc];
        if let Some(m) = self.mfr {
            out.extend(m.to_le_bytes());
        }
        out.push(self.tsn);
        out.push(self.cmd);
        out.extend(&self.payload);
        out
    }
}

#[derive(Arbitrary, Debug)]
enum Body {
    Raw(Vec<u8>),
    Zcl(Zcl),
}

#[derive(Arbitrary, Debug)]
enum Op {
    Aps {
        dev: u8,
        src_ep: u8,
        profile: u8,
        cluster: u16,
        group: Option<u16>,
        body: Body,
    },
    Gp {
        src_id: u32,
        origin: u8,
        device_id: u8,
        command_id: u8,
        payload: Vec<u8>,
    },
    GpWindow(bool),
    Joined(u8),
    Left(u8),
    ChildPoll(u8),
    Tick(u16),
}

const PROFILES: [u16; 4] = [0x0104, 0x0000, 0xA1E0, 0xC05E];

fuzz_target!(|ops: Vec<Op>| {
    let mut e = Engine::new();
    for op in ops.into_iter().take(64) {
        match op {
            Op::Aps {
                dev,
                src_ep,
                profile,
                cluster,
                group,
                body,
            } => {
                let payload = match body {
                    Body::Raw(b) => b,
                    Body::Zcl(z) => z.encode(),
                };
                let profile = PROFILES
                    .get(usize::from(profile))
                    .copied()
                    .unwrap_or(u16::from(profile) << 8);
                let mut ind =
                    e.indication(usize::from(dev % 8), src_ep, 1, profile, cluster, payload);
                ind.group = group;
                let now = e.now;
                e.hub.on_aps_indication(ind, now);
            }
            Op::Gp {
                src_id,
                origin,
                device_id,
                command_id,
                payload,
            } => {
                e.gp_frame(src_id, origin % 4, device_id, command_id, payload);
            }
            Op::GpWindow(open) => {
                let now = e.now;
                if open {
                    let _ = e.hub.gp_commissioning_open(60, false, false, now);
                } else {
                    let _ = e.hub.gp_commissioning_close(now);
                }
            }
            Op::Joined(i) => {
                if let Some(d) = e.sim.devices.get(usize::from(i % 8)) {
                    let (ieee, nwk) = (d.ieee, d.nwk);
                    e.hub.on_device_joined(ieee, nwk, e.now);
                }
            }
            Op::Left(i) => {
                if let Some(d) = e.sim.devices.get(usize::from(i % 8)) {
                    let ieee = d.ieee;
                    e.hub.on_device_left(ieee, e.now);
                }
            }
            Op::ChildPoll(i) => {
                let d = e
                    .sim
                    .devices
                    .get(usize::from(i % 8))
                    .map(|d| (d.ieee, d.nwk));
                let (ieee, nwk) = d.map_or((None, 0x7777), |(i, n)| (Some(i), n));
                e.hub.on_child_poll(ieee, nwk, true, e.now);
            }
            Op::Tick(s) => {
                e.now += u64::from(s) * 1000;
                let now = e.now;
                e.hub.tick(now);
            }
        }
        e.settle();
        let _ = e.hub.drain_events();
    }
});
