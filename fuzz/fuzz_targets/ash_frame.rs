//! ASH byte unstuffing and frame decoding (`hub-ezsp` `ash::codec`, UG101
//! §2–§4): bytes from the NCP's UART. Every frame the deframer closes is
//! decoded with and without data randomization; a frame that decodes
//! encodes back to the same frame.
#![no_main]

use hub_ezsp::ash::codec::{Control, Deframed, Deframer, Frame};
use libfuzzer_sys::fuzz_target;

fn deframe_one(wire: &[u8]) -> Option<Vec<u8>> {
    let mut d = Deframer::new();
    let mut out = None;
    for &b in wire {
        if d.push(b) == Some(Deframed::Frame) {
            assert!(out.is_none(), "one encoded frame, one frame");
            out = Some(d.frame().to_vec());
        }
    }
    out
}

fuzz_target!(|data: &[u8]| {
    let mut d = Deframer::new();
    for &b in data {
        let _ = Control::decode(b);
        if d.push(b) != Some(Deframed::Frame) {
            continue;
        }
        let raw = d.frame().to_vec();
        assert!(raw.len() <= hub_ezsp::ash::codec::MAX_FRAME);
        for randomize in [true, false] {
            let Ok(f) = Frame::decode(&raw, randomize) else {
                continue;
            };
            let mut wire = Vec::new();
            f.encode(randomize, &mut wire);
            let back = deframe_one(&wire).expect("an encoded frame deframes");
            assert_eq!(Frame::decode(&back, randomize), Ok(f));
        }
    }
});
