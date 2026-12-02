//! The WebSocket JSON API (`hub-app`, network input): frames of a session
//! that never authenticated (anyone who reaches the hub's port) and of one
//! that did (a client with the token), raw text or requests of the API's
//! types with fields of any JSON value, to a running hub on the simulated
//! NCP (`hub_fuzz::ws`). Nothing may panic, and the app thread must go on
//! answering.
#![no_main]

use arbitrary::Arbitrary;
use hub_fuzz::ws::{Frame, session};
use libfuzzer_sys::fuzz_target;

#[derive(Arbitrary, Debug)]
struct Input {
    authed: bool,
    frames: Vec<Frame>,
}

fuzz_target!(|input: Input| {
    let frames: Vec<String> = input.frames.iter().map(Frame::text).collect();
    // A new token would lock the next inputs out (not a finding).
    if frames.iter().any(|f| f.contains("rotate")) {
        return;
    }
    session(input.authed, &frames);
});
