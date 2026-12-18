//! The hub's own DNS answers (`hub-core` `dns`): the setup access point's
//! captive DNS (anyone who joins the open access point) and the hub's mDNS
//! responder (anyone on the LAN), on any datagram. The first byte picks
//! the room after the query (captive, answered in place), the answer
//! buffer's size, the source port and whether the hub offers its API
//! (mDNS). Nothing may panic or loop, an answer fits its buffer and is a
//! response with the query's id (the captive DNS's) or an authoritative
//! one of whole records (mDNS), and a record is multicast at most once a
//! second.
#![no_main]

use hub_core::dns::{ANNOUNCEMENTS, MDNS_PORT, Mdns, Recent, captive_reply};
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

    let txt = b"\x13id=0123456789abcdef\x08api=1.13\x09path=/api";
    let hub = Mdns { host: "zrh-avatto-gw90-ab0c", port: 80, hub: (sel & 2 == 0).then_some(&txt[..]) };
    let mut out = vec![0u8; usize::from(sel) * 2];
    let mut recent = Recent::default();
    let port = if sel & 1 == 0 { MDNS_PORT } else { 49152 };
    let mut multicast: Vec<Vec<u8>> = Vec::new();
    for now in [0, 400, 999, 1000] {
        if let Some(n) = hub.reply(data, port, LAN, &mut out, &mut recent, now) {
            assert!((12..=out.len()).contains(&n));
            assert_eq!(out[2] & 0x84, 0x84, "QR AA");
            if port == MDNS_PORT && now < 1000 {
                for r in records(&out[..n]) {
                    assert!(!multicast.contains(&r), "a record multicast again within the second");
                    multicast.push(r);
                }
            }
        }
    }
    for part in 0..=ANNOUNCEMENTS {
        if let Some(n) = hub.announce(part, LAN, &mut out, &mut recent, 2000) {
            assert!(!records(&out[..n]).is_empty());
        }
    }
});

/// The records of a multicast answer (no questions, names never
/// compressed), each as its bytes; every count is right and nothing
/// follows them.
fn records(m: &[u8]) -> Vec<Vec<u8>> {
    assert_eq!(m[4..6], [0, 0], "no questions");
    let count = |i: usize| usize::from(u16::from_be_bytes([m[i], m[i + 1]]));
    let mut at = 12;
    let mut out = Vec::new();
    for _ in 0..count(6) + count(8) + count(10) {
        let start = at;
        while m[at] != 0 {
            assert!(m[at] < 64, "an uncompressed label");
            at += 1 + usize::from(m[at]);
        }
        let rdlen = count(at + 9);
        at += 11 + rdlen;
        out.push(m[start..at].to_vec());
    }
    assert_eq!(at, m.len(), "nothing after the records");
    out
}
