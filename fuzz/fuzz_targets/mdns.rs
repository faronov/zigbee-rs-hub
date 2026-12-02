//! Multicast DNS responses (`hub-host` `mdns`, the resolver of a remote
//! radio's `….local` name): anyone on the LAN can answer. Names with
//! compression pointers (loops included), the four sections, A records
//! of the asked name. Nothing may panic or loop.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let found = hub_host::mdns::fuzz_addresses(data, "radio.local");
    assert!(found.len() <= data.len() / 14 + 1);
    let _ = hub_host::mdns::fuzz_addresses(data, "");
});
