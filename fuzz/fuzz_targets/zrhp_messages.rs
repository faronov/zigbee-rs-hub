//! ZRHP DATA payloads from the NCP (`zigbee-zrhp` batches, `hub-ncp`
//! decoders): batch validation and every message through the decoders the
//! hub uses (coordinator events, responses, events, backup records).
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    hub_fuzz::zrhp::payload(data);
    hub_fuzz::zrhp::record_stream(data);
});
