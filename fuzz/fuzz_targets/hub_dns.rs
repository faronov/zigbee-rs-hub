//! The hub's own DNS answers (`hub-core` `dns`): the setup access point's
//! captive DNS (anyone who joins the open access point) and the hub's mDNS
//! responder (anyone on the LAN), on any datagram. The first byte picks
//! the room after the query (captive, answered in place), the answer
//! buffer's size and the source port (mDNS). Nothing may panic or loop,
//! an answer fits its buffer and is a response with the query's id (the
//! captive DNS's) or an authoritative one (mDNS), and a record is multicast
//! at most once a second.
#![no_main]

use hub_core::dns::{MDNS_PORT, Mdns, Recent, captive_reply};
use libfuzzer_sys::fuzz_target;

const AP: [u8; 4] = [192, 168, 71, 1];
const LAN: [u8; 4] = [192, 168, 1, 50];

fuzz_target!(|input: &[u8]| {
    let Some((&sel, data)) = input.split_first() else { return };
    let mut buf = data.to_vec();
    buf.resize(data.len() + usize::from(sel), 0);
    if let Some(n) = captive_reply(&mut buf, data.len(), AP) {
        assert!((12..=buf.len()).contains(&n));
        assert!(buf[2] & 0x80 != 0, "a response");
        assert_eq!(buf[..2], data[..2], "the query's id");
    }
    // A length past the buffer.
    let mut short = data.to_vec();
    let _ = captive_reply(&mut short, data.len() + usize::from(sel), AP);

    let hub = Mdns { host: "zrh-avatto-gw90-ab0c", port: 80 };
    let mut out = vec![0u8; usize::from(sel) * 2];
    let mut recent = Recent::default();
    let port = if sel & 1 == 0 { MDNS_PORT } else { 49152 };
    let mut multicast = 0;
    for now in [0, 400, 999, 1000] {
        if let Some(n) = hub.reply(data, port, LAN, &mut out, &mut recent, now) {
            assert!((12..=out.len()).contains(&n));
            assert_eq!(out[2] & 0x84, 0x84, "QR AA");
            multicast += usize::from(port == MDNS_PORT && now < 1000);
        }
    }
    assert!(multicast <= 1, "multicast again within the second");
    let _ = hub.announce(LAN, &mut out, &mut recent, 2000);
});
