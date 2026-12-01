//! The ASH link state machine of the host (`hub-ezsp` `ash::link`) on a
//! virtual clock: hostile NCP bytes and well-formed NCP frames (any control
//! fields, CRC right) between timer ticks, sends and resets. It must never
//! panic, and the poll loops must end.
#![no_main]

use arbitrary::Arbitrary;
use hub_ezsp::ash::codec::Frame;
use hub_ezsp::ash::{Ash, AshConfig, AshEvent};
use libfuzzer_sys::fuzz_target;

#[derive(Arbitrary, Debug)]
enum NcpFrame {
    Data {
        frm_num: u8,
        re_tx: bool,
        ack_num: u8,
        payload: Vec<u8>,
    },
    Ack {
        ack_num: u8,
        not_ready: bool,
    },
    Nak {
        ack_num: u8,
        not_ready: bool,
    },
    Rst,
    RstAck {
        version: u8,
        reset_code: u8,
    },
    Error {
        version: u8,
        code: u8,
    },
}

#[derive(Arbitrary, Debug)]
enum Op {
    /// Raw bytes from the UART.
    Rx(Vec<u8>),
    /// A frame encoded as the NCP would (stuffed, CRC, flag).
    Frame(NcpFrame),
    /// The NCP's RSTACK after our RST (version 2, software reset).
    Connect,
    Advance(u16),
    Timeout,
    Send(Vec<u8>),
    Reset,
    NotReady(bool),
    Transmit,
}

#[derive(Arbitrary, Debug)]
struct Input {
    randomize: bool,
    ops: Vec<Op>,
}

fn encode(f: NcpFrame, randomize: bool) -> Vec<u8> {
    let f = match f {
        NcpFrame::Data {
            frm_num,
            re_tx,
            ack_num,
            mut payload,
        } => {
            payload.truncate(hub_ezsp::ash::codec::MAX_DATA_FIELD);
            while payload.len() < hub_ezsp::ash::codec::MIN_DATA_FIELD {
                payload.push(0);
            }
            Frame::Data {
                frm_num: frm_num & 7,
                re_tx,
                ack_num: ack_num & 7,
                payload,
            }
        }
        NcpFrame::Ack { ack_num, not_ready } => Frame::Ack {
            ack_num: ack_num & 7,
            not_ready,
        },
        NcpFrame::Nak { ack_num, not_ready } => Frame::Nak {
            ack_num: ack_num & 7,
            not_ready,
        },
        NcpFrame::Rst => Frame::Rst,
        NcpFrame::RstAck {
            version,
            reset_code,
        } => Frame::RstAck {
            version,
            reset_code,
        },
        NcpFrame::Error { version, code } => Frame::Error { version, code },
    };
    let mut out = Vec::new();
    f.encode(randomize, &mut out);
    out
}

fn drain(ash: &mut Ash, now: u64) {
    let mut out = Vec::new();
    let mut n = 0;
    while ash.poll_transmit(now, &mut out) {
        n += 1;
        assert!(n < 1000, "poll_transmit does not end");
    }
    let mut n = 0;
    while let Some(ev) = ash.poll_event() {
        if let AshEvent::Data(d) = ev {
            assert!(d.len() <= hub_ezsp::ash::codec::MAX_DATA_FIELD);
        }
        n += 1;
        assert!(n < 1000, "poll_event does not end");
    }
}

fuzz_target!(|input: Input| {
    let cfg = AshConfig {
        randomize: input.randomize,
        ..AshConfig::default()
    };
    let mut ash = Ash::new(cfg).expect("default config");
    let mut now = 0u64;
    ash.reset(now);
    for op in input.ops.into_iter().take(256) {
        match op {
            Op::Rx(b) => ash.handle_rx(&b, now),
            Op::Frame(f) => ash.handle_rx(&encode(f, input.randomize), now),
            Op::Connect => ash.handle_rx(
                &encode(
                    NcpFrame::RstAck {
                        version: 2,
                        reset_code: 0x0B,
                    },
                    false,
                ),
                now,
            ),
            Op::Advance(ms) => now += u64::from(ms),
            Op::Timeout => {
                if let Some(t) = ash.next_timeout() {
                    now = now.max(t);
                }
                ash.handle_timeout(now);
            }
            Op::Send(p) => {
                let _ = ash.send(&p);
            }
            Op::Reset => ash.reset(now),
            Op::NotReady(n) => ash.set_not_ready(n),
            Op::Transmit => {}
        }
        let _ = ash.tx_paused(now);
        drain(&mut ash, now);
    }
});
