//! EZSP frames from the NCP (`hub-ezsp` `ezsp::frame`, `ezsp::command`,
//! `ezsp::session`): the header (legacy and extended format), then the
//! parameters as the response, the callback and the command of the frame ID,
//! in the layout of the EZSP version the first byte names (13–18 verified;
//! any other byte as an unverified version).
#![no_main]

use hub_ezsp::ezsp::command::{Callback, Command, Response};
use hub_ezsp::ezsp::frame;
use hub_ezsp::ezsp::{EzspVersion, Session};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&v, bytes)) = data.split_first() else {
        return;
    };
    let v = EzspVersion::new(v);
    let _ = (
        v.uses_sl_status(),
        v.wide_message_tag(),
        v.alias_fields(),
        v.simplicity_layout(),
    );

    if let Ok((h, params)) = frame::parse(bytes) {
        let id = h.frame_id;
        let _ = (
            h.is_legacy(),
            h.control.callback_type(),
            h.control.network_index(),
        );
        if let Ok(r) = Response::decode(id, v, params) {
            let _ = r.has_secret();
            let _ = r.encode_params(v);
        }
        if let Ok((cb, trailing)) = Callback::decode_with_trailing(id, v, params) {
            assert!(trailing <= params.len());
            let _ = cb.encode_params(v);
        }
        if let Ok(Some(c)) = Command::decode(id, v, params) {
            let _ = c.encode_params(v);
        }
    }

    // The session's classification, before and after version negotiation.
    let mut s = Session::new();
    let _ = s.on_frame(bytes);
    s.set_version(v);
    let _ = s.on_frame(bytes);
});
