//! DNS on the hub's own interfaces, as bytes (the firmware owns the
//! sockets: `zrh_espapp::names`):
//!
//! - the setup access point's **captive DNS** ([`captive_reply`]): every
//!   name is the access point's address, so a phone's connectivity check
//!   (`connectivitycheck.gstatic.com`, `captive.apple.com`, …) reaches the
//!   hub, whose HTTP server sends it to the setup page
//!   ([`crate::setup::probe`]): the phone shows its "sign in to network"
//!   notification. IPv4 only: an AAAA (or any other type) question gets an
//!   empty answer, not NXDOMAIN (which would deny the A record too);
//! - the hub's **own name on the LAN** by multicast DNS ([`Mdns`], RFC 6762):
//!   `<host>.local` (the address of the interface the query came in on)
//!   and its web UI as the DNS-SD service `<host>._http._tcp.local`
//!   (RFC 6763: port 80, `path=/`). The host label ends with the hub's MAC
//!   ([`host_label`]), so the hub announces without probing for a
//!   conflict; no AAAA, no goodbye packets.

const QR: u16 = 0x8000;
const AA: u16 = 0x0400;
const RD: u16 = 0x0100;
const RA: u16 = 0x0080;
const FORMERR: u16 = 1;
const NOTIMP: u16 = 4;

const TYPE_A: u16 = 1;
const TYPE_PTR: u16 = 12;
const TYPE_TXT: u16 = 16;
const TYPE_SRV: u16 = 33;
const TYPE_ANY: u16 = 255;
const CLASS_IN: u16 = 1;
const CLASS_ANY: u16 = 255;
/// mDNS: the top bit of a record's class (a unique record: caches drop
/// what they had for its name and type), of a question's (a unicast answer
/// is asked for).
const CACHE_FLUSH: u16 = 0x8000;

/// The captive DNS's TTL: the names are the access point's only while it
/// runs.
pub const CAPTIVE_TTL_S: u32 = 10;

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

/// Where the name at `at` in `msg` ends (after its zero, or after a
/// pointer when `pointers`): None for a malformed one (a label over 63
/// bytes, a name over 255, past the end).
fn name_end(msg: &[u8], mut at: usize, pointers: bool) -> Option<usize> {
    let mut total = 1;
    loop {
        let len = usize::from(*msg.get(at)?);
        match len {
            0 => return Some(at + 1),
            1..=63 => {
                total += len + 1;
                if total > 255 {
                    return None;
                }
                at += 1 + len;
            }
            _ if pointers && len & 0xC0 == 0xC0 => {
                msg.get(at + 1)?;
                return Some(at + 2);
            }
            _ => return None,
        }
    }
}

/// Whether the name at `at` in `msg` is `labels` (ASCII case-insensitive;
/// pointers followed, at most 16 of them).
fn name_is(msg: &[u8], mut at: usize, labels: &[&str]) -> bool {
    let (mut i, mut hops) = (0, 0);
    loop {
        let Some(&len) = msg.get(at) else { return false };
        let len = usize::from(len);
        if len & 0xC0 == 0xC0 {
            let Some(&lo) = msg.get(at + 1) else { return false };
            hops += 1;
            if hops > 16 {
                return false;
            }
            at = (len & 0x3F) << 8 | usize::from(lo);
            continue;
        }
        if len > 63 {
            return false;
        }
        if len == 0 {
            return i == labels.len();
        }
        let (Some(want), Some(got)) = (labels.get(i), msg.get(at + 1..at + 1 + len)) else { return false };
        if !got.eq_ignore_ascii_case(want.as_bytes()) {
            return false;
        }
        i += 1;
        at += 1 + len;
    }
}

/// The captive DNS's answer to the query in `buf[..len]`, written over it
/// (`buf` is at least 16 bytes longer than the query's question); its
/// length. One question of type A (or ANY) gets `ip` with
/// [`CAPTIVE_TTL_S`]; any other type an empty answer (NOERROR, no
/// records); a query of another opcode NOTIMP and a malformed one FORMERR
/// (the header only). Nothing for a response or a runt (dropped). The
/// query's additional records (EDNS) are not answered.
pub fn captive_reply(buf: &mut [u8], len: usize, ip: [u8; 4]) -> Option<usize> {
    let len = len.min(buf.len());
    if len < 12 {
        return None;
    }
    let flags = be16(buf, 2)?;
    if flags & QR != 0 {
        return None;
    }
    let (rcode, question_end, answer) = if (flags >> 11) & 0xF != 0 {
        (NOTIMP, 12, false)
    } else if be16(buf, 4)? != 1 {
        (FORMERR, 12, false)
    } else {
        match name_end(&buf[..len], 12, false).filter(|e| e + 4 <= len) {
            None => (FORMERR, 12, false),
            Some(e) => {
                let (ty, class) = (be16(buf, e)?, be16(buf, e + 2)? & !CACHE_FLUSH);
                (0, e + 4, (ty == TYPE_A || ty == TYPE_ANY) && (class == CLASS_IN || class == CLASS_ANY))
            }
        }
    };
    let n = question_end + if answer { 16 } else { 0 };
    let out = buf.get_mut(..n)?;
    if answer {
        let ttl = CAPTIVE_TTL_S.to_be_bytes();
        let rr = [0xC0, 12, 0, 1, 0, 1, ttl[0], ttl[1], ttl[2], ttl[3], 0, 4, ip[0], ip[1], ip[2], ip[3]];
        out[question_end..].copy_from_slice(&rr);
    }
    let flags = QR | AA | RA | (flags & RD) | rcode;
    out[2..4].copy_from_slice(&flags.to_be_bytes());
    out[4..6].copy_from_slice(&u16::from(question_end > 12).to_be_bytes());
    out[6..8].copy_from_slice(&u16::from(answer).to_be_bytes());
    out[8..12].fill(0);
    Some(n)
}

/// The hub's host label: `zrh-<board id>-xxxx`, the last two bytes of its
/// MAC in lower-case hex (the setup access point's SSID in lower case),
/// at most 63 bytes.
pub fn host_label<'a>(board_id: &str, mac: [u8; 6], out: &'a mut [u8; 63]) -> &'a str {
    let mut ssid = [0u8; 32];
    let s = crate::setup::ap_ssid(board_id, mac, &mut ssid);
    let n = s.len();
    for (o, b) in out.iter_mut().zip(s.bytes()) {
        *o = b.to_ascii_lowercase();
    }
    core::str::from_utf8(&out[..n]).unwrap_or("zrh-hub")
}

/// The address of the interface (address, prefix length) whose subnet
/// `peer` is on: the hub's address in an answer to it, and none for a
/// peer on no LAN interface's subnet (the setup access point's clients).
pub fn on_link(ifaces: &[([u8; 4], u8)], peer: [u8; 4]) -> Option<[u8; 4]> {
    let p = u32::from_be_bytes(peer);
    let mask = |len: u8| u32::MAX.checked_shl(32 - u32::from(len.min(32))).unwrap_or(0);
    ifaces.iter().find(|(ip, len)| (u32::from_be_bytes(*ip) ^ p) & mask(*len) == 0).map(|(ip, _)| *ip)
}

/// The mDNS port and group.
pub const MDNS_PORT: u16 = 5353;
pub const MDNS_GROUP: [u8; 4] = [224, 0, 0, 251];
/// TTLs: the host's address and the service's location (RFC 6762 10: 120
/// s), the others 75 min; 10 s in a legacy unicast answer (6.7).
const HOST_TTL_S: u32 = 120;
const OTHER_TTL_S: u32 = 4500;
const LEGACY_TTL_S: u32 = 10;

const LOCAL: &str = "local";
const SERVICE: [&str; 3] = ["_http", "_tcp", LOCAL];
const SERVICES: [&str; 4] = ["_services", "_dns-sd", "_udp", LOCAL];

/// The records of the hub's names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Rec {
    /// `<host>.local` A.
    A = 1,
    /// `_http._tcp.local` PTR `<host>._http._tcp.local`.
    Ptr = 2,
    /// `<host>._http._tcp.local` SRV 0 0 `port` `<host>.local`.
    Srv = 4,
    /// `<host>._http._tcp.local` TXT `path=/`.
    Txt = 8,
    /// `_services._dns-sd._udp.local` PTR `_http._tcp.local`.
    Services = 16,
}

const ALL: [Rec; 5] = [Rec::A, Rec::Ptr, Rec::Srv, Rec::Txt, Rec::Services];

/// A message being written: stops at the end of `out` (`ok` false).
struct W<'a> {
    out: &'a mut [u8],
    n: usize,
    ok: bool,
}

impl W<'_> {
    fn put(&mut self, b: &[u8]) {
        match self.out.get_mut(self.n..self.n + b.len()) {
            Some(o) if self.ok => {
                o.copy_from_slice(b);
                self.n += b.len();
            }
            _ => self.ok = false,
        }
    }

    fn name(&mut self, labels: &[&str]) {
        for l in labels {
            self.put(&[l.len() as u8]);
            self.put(l.as_bytes());
        }
        self.put(&[0]);
    }
}

fn name_len(labels: &[&str]) -> usize {
    labels.iter().map(|l| l.len() + 1).sum::<usize>() + 1
}

/// The hub's names on the LAN (module docs): `<host>.local` and the web UI
/// as `<host>._http._tcp.local` on `port`.
#[derive(Debug, Clone, Copy)]
pub struct Mdns<'a> {
    /// The host label ([`host_label`]).
    pub host: &'a str,
    /// The web UI's TCP port.
    pub port: u16,
}

impl Mdns<'_> {
    fn host(&self) -> [&str; 2] {
        [self.host, LOCAL]
    }

    fn instance(&self) -> [&str; 4] {
        [self.host, SERVICE[0], SERVICE[1], LOCAL]
    }

    /// What a question for `name` of `ty` asks of the hub (a set of
    /// [`Rec`]).
    fn asked(&self, msg: &[u8], at: usize, ty: u16) -> u8 {
        let any = ty == TYPE_ANY;
        let mut set = 0;
        if name_is(msg, at, &self.host()) && (any || ty == TYPE_A) {
            set |= Rec::A as u8;
        }
        if name_is(msg, at, &SERVICE) && (any || ty == TYPE_PTR) {
            set |= Rec::Ptr as u8;
        }
        if name_is(msg, at, &self.instance()) {
            if any || ty == TYPE_SRV {
                set |= Rec::Srv as u8;
            }
            if any || ty == TYPE_TXT {
                set |= Rec::Txt as u8;
            }
        }
        if name_is(msg, at, &SERVICES) && (any || ty == TYPE_PTR) {
            set |= Rec::Services as u8;
        }
        set
    }

    fn record(&self, w: &mut W, r: Rec, ip: [u8; 4], legacy: bool) {
        let (unique, ttl) = match r {
            Rec::A | Rec::Srv => (true, HOST_TTL_S),
            Rec::Txt => (true, OTHER_TTL_S),
            Rec::Ptr | Rec::Services => (false, OTHER_TTL_S),
        };
        let ttl = if legacy { LEGACY_TTL_S } else { ttl };
        let class = if unique && !legacy { CLASS_IN | CACHE_FLUSH } else { CLASS_IN };
        let head = |w: &mut W, name: &[&str], ty: u16, rdlen: usize| {
            w.name(name);
            w.put(&ty.to_be_bytes());
            w.put(&class.to_be_bytes());
            w.put(&ttl.to_be_bytes());
            w.put(&(rdlen as u16).to_be_bytes());
        };
        match r {
            Rec::A => {
                head(w, &self.host(), TYPE_A, 4);
                w.put(&ip);
            }
            Rec::Ptr => {
                head(w, &SERVICE, TYPE_PTR, name_len(&self.instance()));
                w.name(&self.instance());
            }
            Rec::Srv => {
                head(w, &self.instance(), TYPE_SRV, 6 + name_len(&self.host()));
                w.put(&[0, 0, 0, 0]);
                w.put(&self.port.to_be_bytes());
                w.name(&self.host());
            }
            Rec::Txt => {
                head(w, &self.instance(), TYPE_TXT, 7);
                w.put(b"\x06path=/");
            }
            Rec::Services => {
                head(w, &SERVICES, TYPE_PTR, name_len(&SERVICE));
                w.name(&SERVICE);
            }
        }
    }

    /// Answers and additional records in `w` (the header's counts after
    /// `w`'s first 12 bytes).
    fn records(&self, w: &mut W, answers: u8, extra: u8, ip: [u8; 4], legacy: bool) {
        let (mut an, mut ar) = (0u16, 0u16);
        for r in ALL.iter().filter(|r| answers & (**r as u8) != 0) {
            self.record(w, *r, ip, legacy);
            an += 1;
        }
        for r in ALL.iter().filter(|r| extra & (**r as u8) != 0) {
            self.record(w, *r, ip, legacy);
            ar += 1;
        }
        if w.ok {
            w.out[6..8].copy_from_slice(&an.to_be_bytes());
            w.out[10..12].copy_from_slice(&ar.to_be_bytes());
        }
    }

    /// The answer to `query` (from UDP port `port`) on the interface whose
    /// address is `ip`, written in `out`: its length, or None (a response,
    /// another opcode, nothing of the hub's asked, or `out` too short).
    /// From port 5353 a multicast answer (id 0, no questions, the
    /// cache-flush bit on the hub's unique records) without the records
    /// that interface's `recent` says were multicast within the last second
    /// (RFC 6762 6: none at all when every one asked was), and `recent`
    /// notes what it multicasts at `now_ms`; from another port a legacy
    /// unicast query's (RFC 6762 6.7), for its sender: the query's id and
    /// questions, TTLs of 10 s, no cache-flush bit.
    pub fn reply(&self, query: &[u8], port: u16, ip: [u8; 4], out: &mut [u8], recent: &mut Recent, now_ms: u64) -> Option<usize> {
        let flags = be16(query, 2)?;
        if flags & QR != 0 || (flags >> 11) & 0xF != 0 {
            return None;
        }
        let qd = be16(query, 4)?;
        if qd > 16 {
            return None;
        }
        let (mut at, mut answers) = (12, 0u8);
        for _ in 0..qd {
            let end = name_end(query, at, true)?;
            let ty = be16(query, end)?;
            be16(query, end + 2)?;
            answers |= self.asked(query, at, ty);
            at = end + 4;
        }
        let legacy = port != MDNS_PORT;
        let (answers, extra) = if legacy {
            (answers, 0)
        } else {
            let fresh = recent.fresh(now_ms);
            (answers & !fresh, extras(answers) & !answers & !fresh)
        };
        if answers == 0 {
            return None;
        }
        let mut w = W { out, n: 0, ok: true };
        let id = if legacy { [query[0], query[1]] } else { [0, 0] };
        w.put(&id);
        w.put(&(QR | AA).to_be_bytes());
        w.put(&(if legacy { qd } else { 0 }).to_be_bytes());
        w.put(&[0; 6]);
        if legacy {
            // At offset 12 as in the query: its pointers stay valid.
            w.put(&query[12..at]);
        }
        self.records(&mut w, answers, extra, ip, legacy);
        if w.ok && !legacy {
            recent.sent(answers | extra, now_ms);
        }
        w.ok.then_some(w.n)
    }

    /// An unsolicited announcement of all the hub's records for the
    /// interface `ip` (RFC 6762 8.3; sent twice, a second apart, when it
    /// gets an address), in `out`: its length; `recent` notes them.
    pub fn announce(&self, ip: [u8; 4], out: &mut [u8], recent: &mut Recent, now_ms: u64) -> Option<usize> {
        let mut w = W { out, n: 0, ok: true };
        w.put(&[0, 0]);
        w.put(&(QR | AA).to_be_bytes());
        w.put(&[0; 8]);
        let all = ALL.iter().fold(0, |s, r| s | *r as u8);
        self.records(&mut w, all, 0, ip, false);
        if w.ok {
            recent.sent(all, now_ms);
        }
        w.ok.then_some(w.n)
    }
}

/// The additional records of `answers`: the service's location and address
/// with its PTR, the address with the SRV (RFC 6763 12).
fn extras(answers: u8) -> u8 {
    let mut extra = 0;
    if answers & (Rec::Ptr as u8) != 0 {
        extra |= Rec::Srv as u8 | Rec::Txt as u8 | Rec::A as u8;
    }
    if answers & (Rec::Srv as u8) != 0 {
        extra |= Rec::A as u8;
    }
    extra
}

/// When each of the hub's records was last multicast on one interface: at
/// most once a second (RFC 6762 6), whatever floods the interface with
/// queries.
#[derive(Debug, Clone, Copy, Default)]
pub struct Recent {
    at: [Option<u64>; 5],
}

impl Recent {
    /// The records multicast within the last second.
    fn fresh(&self, now_ms: u64) -> u8 {
        ALL.iter().zip(self.at).filter(|(_, t)| t.is_some_and(|t| now_ms < t + 1000)).fold(0, |s, (r, _)| s | *r as u8)
    }

    fn sent(&mut self, set: u8, now_ms: u64) {
        for (r, t) in ALL.iter().zip(self.at.iter_mut()) {
            if set & *r as u8 != 0 {
                *t = Some(now_ms);
            }
        }
    }
}

/// The DNS server the access point's DHCP server offers, from what the
/// firmware reads back: `dns_option`, the byte `esp_netif_dhcps_option(GET,
/// ESP_NETIF_DOMAIN_NAME_SERVER)` writes (ESP-IDF v5.5.1 decodes the
/// server's `OFFER_DNS` flag (0x02) into 1 when it is on, 0 when off: any
/// value but 0 is on), `server` its DNS server (`esp_netif_get_dns_info`),
/// `add_own` whether ESP-IDF adds its own address without one
/// (`CONFIG_LWIP_DHCPS_ADD_DNS`), as `dhcpserver.c` offers them: the server
/// when the offer is on, else its own address when added, else none. The
/// captive portal needs the access point's own address (the firmware
/// checks it when the access point opens, `zrh_espapp::setup`): a netif
/// built with embedded-svc's default router configuration offers 8.8.8.8,
/// and phones never ask the captive DNS.
pub fn dhcp_dns(dns_option: u8, server: [u8; 4], add_own: bool, ap: [u8; 4]) -> Option<[u8; 4]> {
    match (dns_option != 0, add_own) {
        (true, _) => Some(server),
        (false, true) => Some(ap),
        (false, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    const AP: [u8; 4] = [192, 168, 71, 1];

    /// A query for `name` of type `ty` (id 0x1234, RD).
    fn query(name: &str, ty: u16) -> Vec<u8> {
        let mut q = std::vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
        for l in name.split('.') {
            q.push(l.len() as u8);
            q.extend_from_slice(l.as_bytes());
        }
        q.push(0);
        q.extend_from_slice(&ty.to_be_bytes());
        q.extend_from_slice(&[0, 1]);
        q
    }

    fn captive(q: &[u8]) -> Option<Vec<u8>> {
        let mut buf = [0u8; 512];
        buf[..q.len()].copy_from_slice(q);
        captive_reply(&mut buf, q.len(), AP).map(|n| buf[..n].to_vec())
    }

    #[test]
    fn every_a_question_is_the_access_point() {
        for name in ["connectivitycheck.gstatic.com", "captive.apple.com", "www.msftconnecttest.com", "a"] {
            let q = query(name, TYPE_A);
            let r = captive(&q).unwrap();
            // Id kept, QR AA RD RA, NOERROR; one question, one answer.
            assert_eq!(&r[..12], &[0x12, 0x34, 0x85, 0x80, 0, 1, 0, 1, 0, 0, 0, 0], "{name}");
            assert_eq!(&r[12..q.len()], &q[12..], "the question as asked");
            let ttl = CAPTIVE_TTL_S.to_be_bytes();
            assert_eq!(&r[q.len()..], &[0xC0, 12, 0, 1, 0, 1, ttl[0], ttl[1], ttl[2], ttl[3], 0, 4, 192, 168, 71, 1]);
        }
        // ANY too; RD not set in the query: not in the answer.
        let mut q = query("example.org", TYPE_ANY);
        q[2] = 0;
        let r = captive(&q).unwrap();
        assert_eq!((r[2], r[7]), (0x84, 1));
    }

    #[test]
    fn other_types_get_an_empty_answer_not_nxdomain() {
        for ty in [28, TYPE_TXT, TYPE_SRV, 65] {
            let q = query("connectivitycheck.gstatic.com", ty);
            let r = captive(&q).unwrap();
            assert_eq!(r.len(), q.len(), "type {ty}: the question only");
            assert_eq!(&r[2..12], &[0x85, 0x80, 0, 1, 0, 0, 0, 0, 0, 0], "type {ty}: NOERROR, no records");
        }
    }

    #[test]
    fn edns_is_dropped_and_odd_queries_refused() {
        // An EDNS OPT record after the question: not answered.
        let mut q = query("example.org", TYPE_A);
        let n = q.len();
        q[11] = 1;
        q.extend_from_slice(&[0, 0, 41, 4, 0xD0, 0, 0, 0, 0, 0, 0]);
        let r = captive(&q).unwrap();
        assert_eq!((r.len(), r[11]), (n + 16, 0));
        // Another opcode (status): NOTIMP, the header only.
        let mut q = query("example.org", TYPE_A);
        q[2] = 0x10;
        assert_eq!(captive(&q).unwrap(), [0x12, 0x34, 0x84, 0x84, 0, 0, 0, 0, 0, 0, 0, 0]);
        // Two questions, a cut name, a pointer in the question, a label
        // over 63: FORMERR.
        let mut two = query("example.org", TYPE_A);
        two[5] = 2;
        let cut = &query("example.org", TYPE_A)[..20];
        let mut ptr = query("example.org", TYPE_A);
        ptr[12] = 0xC0;
        let mut long = std::vec![0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 64];
        long.extend_from_slice(&[b'a'; 64]);
        long.extend_from_slice(&[0, 0, 1, 0, 1]);
        for q in [&two[..], cut, &ptr[..], &long[..]] {
            let r = captive(q).unwrap();
            assert_eq!(r, [0x12, 0x34, 0x85, 0x81, 0, 0, 0, 0, 0, 0, 0, 0], "{q:?}");
        }
        // A response, a runt: nothing.
        let mut resp = query("example.org", TYPE_A);
        resp[2] |= 0x80;
        assert_eq!(captive(&resp), None);
        assert_eq!(captive(&[0x12, 0x34, 1]), None);
        // No room for the answer: nothing.
        let q = query("example.org", TYPE_A);
        let mut buf = q.clone();
        assert_eq!(captive_reply(&mut buf, q.len(), AP), None);
    }

    #[test]
    fn host_label_is_the_ssid_in_lower_case() {
        let mut buf = [0u8; 63];
        assert_eq!(host_label("avatto-gw90", [0, 1, 2, 3, 0xAB, 0x0C], &mut buf), "zrh-avatto-gw90-ab0c");
    }

    const LAN: [u8; 4] = [192, 168, 1, 50];
    const HUB: Mdns = Mdns { host: "zrh-avatto-gw90-ab0c", port: 80 };

    /// The records of a message: (name, type, class, ttl, rdata) with names
    /// read through their pointers.
    fn records(m: &[u8]) -> Vec<(std::string::String, u16, u16, u32, Vec<u8>)> {
        fn name(m: &[u8], mut at: usize) -> std::string::String {
            let mut s = std::string::String::new();
            loop {
                let l = usize::from(m[at]);
                if l & 0xC0 == 0xC0 {
                    at = (l & 0x3F) << 8 | usize::from(m[at + 1]);
                    continue;
                }
                if l == 0 {
                    return s;
                }
                if !s.is_empty() {
                    s.push('.');
                }
                s.push_str(core::str::from_utf8(&m[at + 1..at + 1 + l]).unwrap());
                at += 1 + l;
            }
        }
        let n = |i| usize::from(be16(m, i).unwrap());
        let mut at = 12;
        for _ in 0..n(4) {
            at = name_end(m, at, true).unwrap() + 4;
        }
        let mut out = Vec::new();
        for _ in 0..n(6) + n(8) + n(10) {
            let end = name_end(m, at, true).unwrap();
            let rdlen = n(end + 8);
            let ttl = u32::from_be_bytes(m[end + 4..end + 8].try_into().unwrap());
            out.push((name(m, at), be16(m, end).unwrap(), be16(m, end + 2).unwrap(), ttl, m[end + 10..end + 10 + rdlen].to_vec()));
            at = end + 10 + rdlen;
        }
        assert_eq!(at, m.len(), "no bytes after the records");
        out
    }

    fn mdns_query(names: &[(&str, u16)]) -> Vec<u8> {
        let mut q = std::vec![0xAB, 0xCD, 0, 0, 0, names.len() as u8, 0, 0, 0, 0, 0, 0];
        for (name, ty) in names {
            for l in name.split('.') {
                q.push(l.len() as u8);
                q.extend_from_slice(l.as_bytes());
            }
            q.push(0);
            q.extend_from_slice(&ty.to_be_bytes());
            q.extend_from_slice(&[0x80, 1]);
        }
        q
    }

    /// The answer to `q` from `port`, nothing multicast before.
    fn reply(q: &[u8], port: u16) -> Option<Vec<u8>> {
        let mut out = [0u8; 512];
        HUB.reply(q, port, LAN, &mut out, &mut Recent::default(), 0).map(|n| out[..n].to_vec())
    }

    #[test]
    fn the_host_name_is_the_interfaces_address() {
        // Any case; the QU bit set.
        let r = reply(&mdns_query(&[("ZRH-Avatto-GW90-AB0C.local", TYPE_A)]), MDNS_PORT).unwrap();
        assert_eq!(&r[..6], &[0, 0, 0x84, 0, 0, 0], "id 0, QR AA, no questions");
        assert_eq!(records(&r), [("zrh-avatto-gw90-ab0c.local".into(), TYPE_A, 0x8001, 120, LAN.to_vec())]);
        // Another host, AAAA: nothing.
        assert_eq!(reply(&mdns_query(&[("zrh-avatto-gw90-ffff.local", TYPE_A)]), MDNS_PORT), None);
        assert_eq!(reply(&mdns_query(&[("zrh-avatto-gw90-ab0c.local", 28)]), MDNS_PORT), None);
    }

    #[test]
    fn the_web_ui_is_an_http_service() {
        let r = reply(&mdns_query(&[("_http._tcp.local", TYPE_PTR)]), MDNS_PORT).unwrap();
        let recs = records(&r);
        assert_eq!((be16(&r, 6), be16(&r, 10)), (Some(1), Some(3)), "the PTR, then A, SRV and TXT as additional records");
        let instance = "zrh-avatto-gw90-ab0c._http._tcp.local";
        let mut ptr = std::vec![20];
        ptr.extend_from_slice(b"zrh-avatto-gw90-ab0c\x05_http\x04_tcp\x05local\x00");
        assert_eq!(recs[0], ("_http._tcp.local".into(), TYPE_PTR, 1, 4500, ptr));
        assert_eq!(recs[1], ("zrh-avatto-gw90-ab0c.local".into(), TYPE_A, 0x8001, 120, LAN.to_vec()));
        let mut srv = std::vec![0, 0, 0, 0, 0, 80, 20];
        srv.extend_from_slice(b"zrh-avatto-gw90-ab0c\x05local\x00");
        assert_eq!(recs[2], (instance.into(), TYPE_SRV, 0x8001, 120, srv));
        assert_eq!(recs[3], (instance.into(), TYPE_TXT, 0x8001, 4500, b"\x06path=/".to_vec()));
        // The service list; SRV and TXT asked by name (one question each).
        let r = reply(&mdns_query(&[("_services._dns-sd._udp.local", TYPE_PTR)]), MDNS_PORT).unwrap();
        assert_eq!(records(&r)[0].4, b"\x05_http\x04_tcp\x05local\x00");
        let r = reply(&mdns_query(&[(instance, TYPE_SRV), (instance, TYPE_TXT)]), MDNS_PORT).unwrap();
        let types: Vec<u16> = records(&r).iter().map(|r| r.1).collect();
        assert_eq!(types, [TYPE_SRV, TYPE_TXT, TYPE_A]);
        // Another service: nothing.
        assert_eq!(reply(&mdns_query(&[("_ipp._tcp.local", TYPE_PTR)]), MDNS_PORT), None);
    }

    /// A later question's name may point into an earlier one.
    #[test]
    fn questions_with_pointers() {
        let mut q = mdns_query(&[("_http._tcp.local", TYPE_PTR)]);
        q[5] = 2;
        // zrh-…._http._tcp.local as a label and a pointer to offset 12.
        q.push(20);
        q.extend_from_slice(b"zrh-avatto-gw90-ab0c");
        q.extend_from_slice(&[0xC0, 12, 0, TYPE_SRV as u8, 0, 1]);
        let r = reply(&q, MDNS_PORT).unwrap();
        assert_eq!(be16(&r, 6), Some(2), "PTR and SRV");
        // A pointer loop is no name.
        let mut l = std::vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0xC0, 12, 0, 1, 0, 1];
        assert_eq!(reply(&l, MDNS_PORT), None);
        l[13] = 200;
        assert_eq!(reply(&l, MDNS_PORT), None);
    }

    #[test]
    fn a_legacy_query_gets_its_id_and_questions_back() {
        let q = mdns_query(&[("zrh-avatto-gw90-ab0c.local", TYPE_A)]);
        let r = reply(&q, 49152).unwrap();
        assert_eq!(&r[..6], &[0xAB, 0xCD, 0x84, 0, 0, 1]);
        assert_eq!(&r[12..q.len()], &q[12..]);
        assert_eq!(records(&r), [("zrh-avatto-gw90-ab0c.local".into(), TYPE_A, 1, 10, LAN.to_vec())]);
    }

    #[test]
    fn responses_and_odd_messages_are_ignored() {
        let mut r = mdns_query(&[("zrh-avatto-gw90-ab0c.local", TYPE_A)]);
        r[2] = 0x84;
        assert_eq!(reply(&r, MDNS_PORT), None);
        let cut = &mdns_query(&[("zrh-avatto-gw90-ab0c.local", TYPE_A)])[..30];
        assert_eq!(reply(cut, MDNS_PORT), None);
        assert_eq!(reply(&[0; 5], MDNS_PORT), None);
        // No room: nothing.
        let mut out = [0u8; 40];
        assert_eq!(HUB.reply(&mdns_query(&[("_http._tcp.local", TYPE_PTR)]), MDNS_PORT, LAN, &mut out, &mut Recent::default(), 0), None);
    }

    /// A record is multicast at most once a second on an interface,
    /// however often it is asked for (RFC 6762 6); legacy unicast answers
    /// go to their sender each time.
    #[test]
    fn a_record_is_multicast_at_most_once_a_second() {
        let mut out = [0u8; 512];
        let mut recent = Recent::default();
        let a = mdns_query(&[("zrh-avatto-gw90-ab0c.local", TYPE_A)]);
        let ptr = mdns_query(&[("_http._tcp.local", TYPE_PTR)]);
        let mut ask = |q: &[u8], port, now| HUB.reply(q, port, LAN, &mut out, &mut recent, now).map(|n| records(&out[..n]).iter().map(|r| r.1).collect::<Vec<_>>());
        assert_eq!(ask(&a, MDNS_PORT, 0), Some(std::vec![TYPE_A]));
        assert_eq!(ask(&a, MDNS_PORT, 999), None, "asked again within the second");
        assert_eq!(ask(&a, 49152, 999), Some(std::vec![TYPE_A]), "legacy unicast");
        // The PTR goes; the address multicast 0.5 s ago is left out of its
        // additional records.
        assert_eq!(ask(&ptr, MDNS_PORT, 500), Some(std::vec![TYPE_PTR, TYPE_SRV, TYPE_TXT]));
        assert_eq!(ask(&a, MDNS_PORT, 1000), Some(std::vec![TYPE_A]));
        assert_eq!(ask(&ptr, MDNS_PORT, 1499), None);
        // The announcement counts too.
        let mut recent = Recent::default();
        assert!(HUB.announce(LAN, &mut out, &mut recent, 5000).is_some());
        assert_eq!(HUB.reply(&a, MDNS_PORT, LAN, &mut out, &mut recent, 5500), None);
    }

    /// The access point's DHCP server must name the access point as the
    /// DNS server, or phones never ask the captive DNS: what ESP-IDF
    /// offers for each state, and the one embedded-svc's default router
    /// configuration left (8.8.8.8).
    #[test]
    fn the_access_points_dhcp_names_itself_as_dns() {
        const AP: [u8; 4] = [192, 168, 71, 1];
        // esp-idf-svc with embedded-svc's `RouterConfiguration::default()`:
        // the offer on (ESP-IDF's GET writes 1, not OFFER_DNS's 0x02),
        // 8.8.8.8 set: the check sees it.
        assert_eq!(dhcp_dns(1, [8, 8, 8, 8], true, AP), Some([8, 8, 8, 8]));
        assert_ne!(dhcp_dns(1, [8, 8, 8, 8], true, AP), Some(AP));
        // The firmware's netif (`zrh_espapp::setup::wifi`): its own address.
        assert_eq!(dhcp_dns(1, AP, true, AP), Some(AP));
        // Any value but 0 is on (an IDF that wrote the flag itself).
        assert_eq!(dhcp_dns(0x02, [8, 8, 8, 8], true, AP), Some([8, 8, 8, 8]));
        // Off: ESP-IDF adds its own address, or none.
        assert_eq!(dhcp_dns(0, [8, 8, 8, 8], true, AP), Some(AP));
        assert_eq!(dhcp_dns(0, [0; 4], false, AP), None);
    }

    #[test]
    fn answers_carry_the_address_of_the_askers_subnet() {
        let ifaces = [([192, 168, 1, 50], 24), ([10, 0, 0, 7], 8)];
        assert_eq!(on_link(&ifaces, [192, 168, 1, 9]), Some([192, 168, 1, 50]));
        assert_eq!(on_link(&ifaces, [10, 200, 3, 4]), Some([10, 0, 0, 7]));
        assert_eq!(on_link(&ifaces, [192, 168, 71, 2]), None, "the setup access point's client");
        assert_eq!(on_link(&[([192, 168, 1, 50], 0)], [8, 8, 8, 8]), Some([192, 168, 1, 50]));
        assert_eq!(on_link(&[], [192, 168, 1, 9]), None);
    }

    #[test]
    fn the_announcement_has_every_record() {
        let mut out = [0u8; 512];
        let n = HUB.announce(LAN, &mut out, &mut Recent::default(), 0).unwrap();
        let types: Vec<u16> = records(&out[..n]).iter().map(|r| r.1).collect();
        assert_eq!(types, [TYPE_A, TYPE_PTR, TYPE_SRV, TYPE_TXT, TYPE_PTR]);
        assert!(n <= 400, "{n} B: a 512-byte buffer takes it with a 63-byte host label");
    }
}
