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
//!   `<host>.local` (the address of the interface the query came in on),
//!   its web UI as the DNS-SD service `<host>._http._tcp.local` (RFC 6763:
//!   port 80, `path=/`) and its WebSocket API as
//!   `<host>._zigbee-rs-hub._tcp.local` (the same port; the TXT record the
//!   firmware's: Home Assistant's discovery, docs/device-support.md 14.6).
//!   Known answers are not repeated (RFC 6762 7.1). The host label ends
//!   with the hub's MAC ([`host_label`]), so the hub announces without
//!   probing for a conflict; no AAAA, no goodbye packets.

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
/// pointers followed, at most 16 of them). Not inlined: once in the image.
#[inline(never)]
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
/// The web UI's TXT record data.
const HTTP_TXT: &[u8] = b"\x06path=/";

/// The hub's records, a bit each in a set: `<host>.local` A (bit 0),
/// then for each service `s` (0 the web UI, 1 the API) four from bit
/// `1 + 4 s`:
/// - PTR: `<service>` PTR `<host>.<service>`;
/// - SRV: `<host>.<service>` SRV 0 0 `port` `<host>.local`;
/// - TXT: `<host>.<service>` TXT;
/// - the service list's: `_services._dns-sd._udp.local` PTR `<service>`.
///
/// The API's (and known-answer suppression) with the feature `mdns-api`
/// only: the images without it (zrh-gw03) save their code.
const PTRS: u16 = 0x22;
const SRVS: u16 = 0x44;
const API: bool = cfg!(any(test, feature = "mdns-api"));
const RECORDS: usize = if API { 9 } else { 5 };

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

/// The API's TXT record data (RFC 6763 6) in `out`: `id` (the
/// coordinator's IEEE address in 16 lower-case hex digits: Home
/// Assistant's unique ID of the hub, `hub/info` `coordinator_ieee`), `api`
/// (the API version), `fw` (the firmware), `board` (the board id) and
/// `path=/api`; None when `out` is too short (160 bytes take any).
pub fn api_txt<'a>(id: u64, api: &str, fw: &str, board: &str, out: &'a mut [u8]) -> Option<&'a [u8]> {
    let hex: [u8; 16] = core::array::from_fn(|i| b"0123456789abcdef"[(id >> (60 - 4 * i)) as usize & 15]);
    let mut w = W { out, n: 0, ok: true };
    for (k, v) in [("id=", &hex[..]), ("api=", api.as_bytes()), ("fw=", fw.as_bytes()), ("board=", board.as_bytes()), ("path=/api", &[])] {
        w.put(&[(k.len() + v.len()).min(255) as u8]);
        w.put(k.as_bytes());
        w.put(v);
    }
    let n = w.n;
    w.ok.then(|| &w.out[..n])
}

/// A name: up to 4 labels.
type Name<'a> = ([&'a str; 4], usize);

/// The labels of the names in [`TABLE`] (0: the host label).
const LABELS: [&str; 8] = ["", "_http", "_zigbee-rs-hub", "_tcp", LOCAL, "_services", "_dns-sd", "_udp"];

/// The records (see [`RECORDS`]) as (owner, type, the name a PTR or SRV
/// points to), each name up to four labels a nibble each, the first in the
/// lowest, 0xF ending it: 0 the host label, 1 `_http`, 2
/// `_zigbee-rs-hub`, 3 `_tcp`, 4 `local`, 5 `_services`, 6 `_dns-sd`, 7
/// `_udp`.
const TABLE: [(u16, u16, u16); 9] = [
    (0xFF40, TYPE_A, 0xFFFF),
    (0xF431, TYPE_PTR, 0x4310),
    (0x4310, TYPE_SRV, 0xFF40),
    (0x4310, TYPE_TXT, 0xFFFF),
    (0x4765, TYPE_PTR, 0xF431),
    (0xF432, TYPE_PTR, 0x4320),
    (0x4320, TYPE_SRV, 0xFF40),
    (0x4320, TYPE_TXT, 0xFFFF),
    (0x4765, TYPE_PTR, 0xF432),
];

/// The hub's names on the LAN (module docs): `<host>.local`, the web UI as
/// `<host>._http._tcp.local` on `port` and, with `hub`, the WebSocket API
/// as `<host>._zigbee-rs-hub._tcp.local` on the same port.
#[derive(Debug, Clone, Copy)]
pub struct Mdns<'a> {
    /// The host label ([`host_label`]).
    pub host: &'a str,
    /// The web UI's (and the API's) TCP port.
    pub port: u16,
    /// The API's TXT record data ([`api_txt`]); None: the service is not
    /// offered (yet).
    pub hub: Option<&'a [u8]>,
}

impl<'a> Mdns<'a> {
    /// The name `code` stands for ([`TABLE`]).
    fn name(&self, mut code: u16) -> Name<'a> {
        let mut out = [""; 4];
        let mut n = 0;
        while code & 0xF != 0xF && n < 4 {
            out[n] = match usize::from(code & 0xF) {
                0 => self.host,
                k => LABELS[k & 7],
            };
            n += 1;
            code >>= 4;
        }
        (out, n)
    }

    /// Record `i`'s (owner, type, the name it points to), when the hub
    /// offers it.
    fn rec(&self, i: usize) -> Option<(u16, u16, u16)> {
        (i < 5 || self.hub.is_some()).then(|| TABLE[i])
    }

    /// The records of a name and type: those a question asks for, or
    /// (`known`: its data at `rd`, `ttl` left) those a known answer holds
    /// with at least half their TTL left (RFC 6762 7.1: a PTR or the
    /// address).
    fn matching(&self, msg: &[u8], at: usize, ty: u16, known: Option<(usize, u32, [u8; 4])>) -> u16 {
        let mut set = 0;
        for i in 0..RECORDS {
            let Some((owner, rty, data)) = self.rec(i) else { continue };
            let (o, n) = self.name(owner);
            if !name_is(msg, at, &o[..n]) || (ty != rty && (known.is_some() || ty != TYPE_ANY)) {
                continue;
            }
            if let Some((rd, ttl, ip)) = known {
                let (d, dn) = self.name(data);
                let holds = if rty == TYPE_A { msg.get(rd..rd + 4) == Some(&ip[..]) } else { rty == TYPE_PTR && name_is(msg, rd, &d[..dn]) };
                if !holds || ttl < ttl_of(i) / 2 {
                    continue;
                }
            }
            set |= 1 << i;
        }
        set
    }

    /// Record `i` (the bit `1 << i`); one the hub does not offer is not
    /// written (`w` stops as when it does not fit). Not inlined: once in
    /// the image.
    #[inline(never)]
    fn record(&self, w: &mut W, i: usize, ip: [u8; 4], legacy: bool) {
        let Some((owner, ty, data)) = self.rec(i) else {
            w.ok = false;
            return;
        };
        let ((owner, n), (data, dn)) = (self.name(owner), self.name(data));
        let ttl = if legacy { LEGACY_TTL_S } else { ttl_of(i) };
        // The address, SRV and TXT are the hub's alone.
        let class = if ty != TYPE_PTR && !legacy { CLASS_IN | CACHE_FLUSH } else { CLASS_IN };
        let txt = if i < 5 { HTTP_TXT } else { self.hub.unwrap_or(&[]) };
        let rdlen = match ty {
            TYPE_A => 4,
            TYPE_PTR => name_len(&data[..dn]),
            TYPE_SRV => 6 + name_len(&data[..dn]),
            _ => txt.len(),
        };
        w.name(&owner[..n]);
        w.put(&ty.to_be_bytes());
        w.put(&class.to_be_bytes());
        w.put(&ttl.to_be_bytes());
        w.put(&(rdlen as u16).to_be_bytes());
        match ty {
            TYPE_A => w.put(&ip),
            TYPE_PTR => w.name(&data[..dn]),
            TYPE_SRV => {
                w.put(&[0, 0, 0, 0]);
                w.put(&self.port.to_be_bytes());
                w.name(&data[..dn]);
            }
            _ => w.put(txt),
        }
    }

    /// Answers and additional records in `w` (the header's counts after
    /// `w`'s first 12 bytes), each whole or not at all (one that does not
    /// fit is left out, a later shorter one may fit; the address last, a
    /// resolver asks for it by name): the set written.
    fn records(&self, w: &mut W, answers: u16, extra: u16, ip: [u8; 4], legacy: bool) -> u16 {
        let (mut counts, mut sent) = ([0u16; 2], 0);
        for j in 0..2 * RECORDS {
            let (c, i) = (j / RECORDS, (j + 1) % RECORDS);
            if if c == 0 { answers } else { extra } & 1 << i == 0 {
                continue;
            }
            let mark = w.n;
            self.record(w, i, ip, legacy);
            if w.ok {
                counts[c] += 1;
                sent |= 1 << i;
            } else {
                (w.n, w.ok) = (mark, true);
            }
        }
        if w.n >= 12 {
            w.out[6..8].copy_from_slice(&counts[0].to_be_bytes());
            w.out[10..12].copy_from_slice(&counts[1].to_be_bytes());
        }
        sent
    }

    /// The answer to `query` (from UDP port `port`) on the interface whose
    /// address is `ip`, written in `out`: its length, or None (a response,
    /// another opcode, nothing of the hub's asked, or no answer fits in
    /// `out`; one that does not fit is left out). The query's known answers
    /// are not repeated (RFC 6762 7.1). From port 5353 a multicast answer
    /// (id 0, no questions, the cache-flush bit on the hub's unique
    /// records) without the records that interface's `recent` says were
    /// multicast within the last second (RFC 6762 6: none at all when every
    /// one asked was), and `recent` notes what it multicasts at `now_ms`;
    /// from another port a legacy unicast query's (RFC 6762 6.7), for its
    /// sender: the query's id and questions, TTLs of 10 s, no cache-flush
    /// bit.
    pub fn reply(&self, query: &[u8], port: u16, ip: [u8; 4], out: &mut [u8], recent: &mut Recent, now_ms: u64) -> Option<usize> {
        let flags = be16(query, 2)?;
        if flags & QR != 0 || (flags >> 11) & 0xF != 0 {
            return None;
        }
        let qd = be16(query, 4)?;
        if qd > 16 {
            return None;
        }
        let (mut at, mut answers, mut known) = (12, 0, 0);
        for _ in 0..qd {
            let end = name_end(query, at, true)?;
            be16(query, end + 2)?;
            answers |= self.matching(query, at, be16(query, end)?, None);
            at = end + 4;
        }
        let questions = at;
        // The known answers: as many as read whole.
        for _ in 0..be16(query, 6).unwrap_or(0).min(32) {
            if !API {
                break;
            }
            let Some(end) = name_end(query, at, true) else { break };
            let (Some(ty), Some(t), Some(rdlen)) = (be16(query, end), query.get(end + 4..end + 8), be16(query, end + 8)) else { break };
            let next = end + 10 + usize::from(rdlen);
            if next > query.len() {
                break;
            }
            known |= self.matching(query, at, ty, Some((end + 10, u32::from_be_bytes([t[0], t[1], t[2], t[3]]), ip)));
            at = next;
        }
        let legacy = port != MDNS_PORT;
        let skip = known | if legacy { 0 } else { recent.fresh(now_ms) };
        let answers = answers & !skip;
        // The additional records (RFC 6763 12): a PTR's SRV, TXT and the
        // address, an SRV's address.
        let ptrs = answers & PTRS;
        let extra = if legacy { 0 } else { (ptrs << 1 | ptrs << 2 | u16::from(answers & (PTRS | SRVS) != 0)) & !answers & !skip };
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
            w.put(&query[12..questions]);
        }
        if !w.ok {
            return None;
        }
        let sent = self.records(&mut w, answers, extra, ip, legacy);
        if sent & answers == 0 {
            return None;
        }
        if !legacy {
            recent.sent(sent, now_ms);
        }
        Some(w.n)
    }

    /// An unsolicited announcement (RFC 6762 8.3; sent twice, a second
    /// apart, when the interface gets an address or the records change)
    /// for the interface `ip`, in `out`, in [`ANNOUNCEMENTS`] messages (each
    /// under 400 bytes): message `part`'s length (None for a part without
    /// records); `recent` notes them. Part 0 has the address and the web
    /// UI's PTR, SRV and TXT, 1 the API's, 2 the service list's PTRs.
    pub fn announce(&self, part: usize, ip: [u8; 4], out: &mut [u8], recent: &mut Recent, now_ms: u64) -> Option<usize> {
        let mut w = W { out, n: 0, ok: true };
        w.put(&[0, 0]);
        w.put(&(QR | AA).to_be_bytes());
        w.put(&[0; 8]);
        if !w.ok {
            return None;
        }
        let set = [0x00F, 0x0E0, 0x110].get(part).copied().unwrap_or(0);
        let sent = self.records(&mut w, set, 0, ip, false);
        recent.sent(sent, now_ms);
        (sent != 0).then_some(w.n)
    }
}

/// Record `i`'s TTL: the address's and an SRV's 120 s, the others' 75 min.
fn ttl_of(i: usize) -> u32 {
    if i == 0 || i % 4 == 2 { HOST_TTL_S } else { OTHER_TTL_S }
}

/// The messages of an announcement ([`Mdns::announce`]).
pub const ANNOUNCEMENTS: usize = 3;

/// When each of the hub's records was last multicast on one interface: at
/// most once a second (RFC 6762 6), whatever floods the interface with
/// queries.
#[derive(Debug, Clone, Copy, Default)]
pub struct Recent {
    at: [Option<u64>; RECORDS],
}

impl Recent {
    /// The records multicast within the last second.
    fn fresh(&self, now_ms: u64) -> u16 {
        (0..RECORDS).filter(|i| self.at[*i].is_some_and(|t| now_ms < t + 1000)).fold(0, |s, i| s | 1 << i)
    }

    fn sent(&mut self, set: u16, now_ms: u64) {
        for (i, t) in self.at.iter_mut().enumerate() {
            if set & 1 << i != 0 {
                *t = Some(now_ms);
            }
        }
    }
}

/// The DNS server the access point's DHCP server offers, from what the
/// firmware reads back: `dns_option`, the byte `esp_netif_dhcps_option(GET,
/// ESP_NETIF_DOMAIN_NAME_SERVER)` writes (ESP-IDF v5.5.6 decodes the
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
    /// The API's TXT data as the firmware writes it (shorter).
    const API_TXT: &[u8] = b"\x13id=0123456789abcdef\x08api=1.13\x09path=/api";
    const HUB: Mdns = Mdns { host: "zrh-avatto-gw90-ab0c", port: 80, hub: Some(API_TXT) };
    const WEB_ONLY: Mdns = Mdns { hub: None, ..HUB };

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
        assert_eq!((be16(&r, 6), be16(&r, 10)), (Some(1), Some(3)), "the PTR, then SRV, TXT and A as additional records");
        let instance = "zrh-avatto-gw90-ab0c._http._tcp.local";
        let mut ptr = std::vec![20];
        ptr.extend_from_slice(b"zrh-avatto-gw90-ab0c\x05_http\x04_tcp\x05local\x00");
        assert_eq!(recs[0], ("_http._tcp.local".into(), TYPE_PTR, 1, 4500, ptr));
        let mut srv = std::vec![0, 0, 0, 0, 0, 80, 20];
        srv.extend_from_slice(b"zrh-avatto-gw90-ab0c\x05local\x00");
        assert_eq!(recs[1], (instance.into(), TYPE_SRV, 0x8001, 120, srv));
        assert_eq!(recs[2], (instance.into(), TYPE_TXT, 0x8001, 4500, b"\x06path=/".to_vec()));
        assert_eq!(recs[3], ("zrh-avatto-gw90-ab0c.local".into(), TYPE_A, 0x8001, 120, LAN.to_vec()));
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
        assert!(HUB.announce(0, LAN, &mut out, &mut recent, 5000).is_some());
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
        let mut recent = Recent::default();
        let mut part = |hub: &Mdns, p| hub.announce(p, LAN, &mut out, &mut recent, 0).map(|n| records(&out[..n]).iter().map(|r| r.1).collect::<Vec<_>>());
        assert_eq!(part(&HUB, 0).unwrap(), [TYPE_PTR, TYPE_SRV, TYPE_TXT, TYPE_A]);
        assert_eq!(part(&HUB, 1).unwrap(), [TYPE_PTR, TYPE_SRV, TYPE_TXT]);
        assert_eq!(part(&HUB, 2).unwrap(), [TYPE_PTR, TYPE_PTR], "the service list");
        assert_eq!(part(&WEB_ONLY, 1), None, "no API to offer: no message of its records");
        assert_eq!(part(&WEB_ONLY, 2).unwrap(), [TYPE_PTR]);
        assert_eq!(part(&HUB, ANNOUNCEMENTS), None);
        // Each part in the firmware's 400-byte buffer with the longest board
        // id's host label and a TXT record as the firmware writes it.
        let mut buf = [0u8; 160];
        let data = api_txt(0x0123456789abcdef, "1.13", "zrh-sonoff-zbbridge-pr2-10.10.10", "sonoff-zbbridge-pr2", &mut buf);
        let long = Mdns { host: "zrh-sonoff-zbbridge-pr2-ab0c", port: 80, hub: data };
        for p in 0..ANNOUNCEMENTS {
            let n = long.announce(p, LAN, &mut out, &mut Recent::default(), 0).unwrap();
            assert!(n <= 400, "part {p}: {n} B");
            assert_eq!(records(&out[..n]).len(), [4, 3, 2][p], "part {p}: every record");
        }
        // Its answer to the API's PTR in 400 bytes: the TXT in, the address
        // (left last) out.
        let q = mdns_query(&[("_zigbee-rs-hub._tcp.local", TYPE_PTR)]);
        let mut out = [0u8; 400];
        let n = long.reply(&q, MDNS_PORT, LAN, &mut out, &mut Recent::default(), 0).unwrap();
        assert_eq!(records(&out[..n]).iter().map(|r| r.1).collect::<Vec<_>>(), [TYPE_PTR, TYPE_SRV, TYPE_TXT]);
    }

    #[test]
    fn the_api_is_a_zigbee_rs_hub_service() {
        let r = reply(&mdns_query(&[("_zigbee-rs-hub._tcp.local", TYPE_PTR)]), MDNS_PORT).unwrap();
        assert_eq!((be16(&r, 6), be16(&r, 10)), (Some(1), Some(3)), "the PTR, then SRV, TXT and A");
        let recs = records(&r);
        let instance = "zrh-avatto-gw90-ab0c._zigbee-rs-hub._tcp.local";
        let mut ptr = std::vec![20];
        ptr.extend_from_slice(b"zrh-avatto-gw90-ab0c\x0e_zigbee-rs-hub\x04_tcp\x05local\x00");
        assert_eq!(recs[0], ("_zigbee-rs-hub._tcp.local".into(), TYPE_PTR, 1, 4500, ptr));
        let mut srv = std::vec![0, 0, 0, 0, 0, 80, 20];
        srv.extend_from_slice(b"zrh-avatto-gw90-ab0c\x05local\x00");
        assert_eq!(recs[1], (instance.into(), TYPE_SRV, 0x8001, 120, srv));
        assert_eq!(recs[2], (instance.into(), TYPE_TXT, 0x8001, 4500, API_TXT.to_vec()));
        assert_eq!(recs[3], ("zrh-avatto-gw90-ab0c.local".into(), TYPE_A, 0x8001, 120, LAN.to_vec()));
        // ANY of the instance: its SRV and TXT, the address added.
        let r = reply(&mdns_query(&[(instance, TYPE_ANY)]), MDNS_PORT).unwrap();
        assert_eq!(records(&r).iter().map(|r| r.1).collect::<Vec<_>>(), [TYPE_SRV, TYPE_TXT, TYPE_A]);
        // The service list names both services.
        let r = reply(&mdns_query(&[("_services._dns-sd._udp.local", TYPE_PTR)]), MDNS_PORT).unwrap();
        let list: Vec<Vec<u8>> = records(&r).into_iter().map(|r| r.4).collect();
        assert_eq!(list, [b"\x05_http\x04_tcp\x05local\x00".to_vec(), b"\x0e_zigbee-rs-hub\x04_tcp\x05local\x00".to_vec()]);
        // Without the API (the firmware has none to offer yet): no such
        // service, the web UI alone in the list.
        let mut out = [0u8; 512];
        let q = mdns_query(&[("_zigbee-rs-hub._tcp.local", TYPE_PTR)]);
        assert_eq!(WEB_ONLY.reply(&q, MDNS_PORT, LAN, &mut out, &mut Recent::default(), 0), None);
        let q = mdns_query(&[(instance, TYPE_ANY)]);
        assert_eq!(WEB_ONLY.reply(&q, MDNS_PORT, LAN, &mut out, &mut Recent::default(), 0), None);
        let q = mdns_query(&[("_services._dns-sd._udp.local", TYPE_PTR)]);
        let n = WEB_ONLY.reply(&q, MDNS_PORT, LAN, &mut out, &mut Recent::default(), 0).unwrap();
        assert_eq!(records(&out[..n]).len(), 1);
    }

    /// `q` with known answers (name, type, TTL, data) after its questions.
    fn with_known(mut q: Vec<u8>, known: &[(&str, u16, u32, &[u8])]) -> Vec<u8> {
        q[7] = known.len() as u8;
        for (name, ty, ttl, data) in known {
            for l in name.split('.') {
                q.push(l.len() as u8);
                q.extend_from_slice(l.as_bytes());
            }
            q.push(0);
            q.extend_from_slice(&ty.to_be_bytes());
            q.extend_from_slice(&[0, 1]);
            q.extend_from_slice(&ttl.to_be_bytes());
            q.extend_from_slice(&(data.len() as u16).to_be_bytes());
            q.extend_from_slice(data);
        }
        q
    }

    /// RFC 6762 7.1: a record the querier holds with at least half its TTL
    /// left is not sent again (nor its additional records).
    #[test]
    fn known_answers_are_not_repeated() {
        let api_ptr: &[u8] = b"\x14zrh-avatto-gw90-ab0c\x0e_zigbee-rs-hub\x04_tcp\x05local\x00";
        let web_ptr: &[u8] = b"\x14zrh-avatto-gw90-ab0c\x05_http\x04_tcp\x05local\x00";
        let both = mdns_query(&[("_zigbee-rs-hub._tcp.local", TYPE_PTR), ("_http._tcp.local", TYPE_PTR)]);
        let types = |q: &[u8], port| reply(q, port).map(|r| records(&r).iter().map(|r| (r.0.clone(), r.1)).collect::<Vec<_>>());
        // The API's PTR known: the web UI's alone, with its records.
        let q = with_known(both.clone(), &[("_zigbee-rs-hub._tcp.local", TYPE_PTR, 4500, api_ptr)]);
        let got = types(&q, MDNS_PORT).unwrap();
        assert_eq!(got[0], ("_http._tcp.local".into(), TYPE_PTR));
        assert!(got.iter().all(|(n, _)| !n.contains("_zigbee-rs-hub")), "{got:?}");
        // Both known (the legacy query too): nothing.
        let q = with_known(both.clone(), &[("_zigbee-rs-hub._tcp.local", TYPE_PTR, 4500, api_ptr), ("_http._tcp.local", TYPE_PTR, 2250, web_ptr)]);
        assert_eq!(types(&q, MDNS_PORT), None);
        assert_eq!(types(&q, 49152), None);
        // Under half its TTL left, another host's, another record: answered.
        let other: &[u8] = b"\x14zrh-avatto-gw90-ffff\x0e_zigbee-rs-hub\x04_tcp\x05local\x00";
        for k in [("_zigbee-rs-hub._tcp.local", TYPE_PTR, 2249, api_ptr), ("_zigbee-rs-hub._tcp.local", TYPE_PTR, 4500, other), ("_zigbee-rs-hub._tcp.local", TYPE_TXT, 4500, api_ptr)] {
            let q = with_known(mdns_query(&[("_zigbee-rs-hub._tcp.local", TYPE_PTR)]), &[k]);
            assert_eq!(types(&q, MDNS_PORT).unwrap()[0].1, TYPE_PTR, "{k:?}");
        }
        // The address and the service list.
        let q = with_known(mdns_query(&[("zrh-avatto-gw90-ab0c.local", TYPE_A)]), &[("zrh-avatto-gw90-ab0c.local", TYPE_A, 60, &LAN)]);
        assert_eq!(types(&q, MDNS_PORT), None);
        let q = with_known(mdns_query(&[("zrh-avatto-gw90-ab0c.local", TYPE_A)]), &[("zrh-avatto-gw90-ab0c.local", TYPE_A, 60, &[10, 0, 0, 1])]);
        assert!(types(&q, MDNS_PORT).is_some(), "another address");
        let q = with_known(mdns_query(&[("_services._dns-sd._udp.local", TYPE_PTR)]), &[("_services._dns-sd._udp.local", TYPE_PTR, 4500, b"\x05_http\x04_tcp\x05local\x00")]);
        assert_eq!(records(&reply(&q, MDNS_PORT).unwrap()).len(), 1, "the API's left");
        // A known answer cut short: the question answered all the same.
        let mut q = with_known(mdns_query(&[("_zigbee-rs-hub._tcp.local", TYPE_PTR)]), &[("_zigbee-rs-hub._tcp.local", TYPE_PTR, 4500, api_ptr)]);
        q.truncate(q.len() - 3);
        assert!(types(&q, MDNS_PORT).is_some());
    }

    /// An answer larger than the buffer: whole records only, the counts
    /// right, what was left out multicast once asked again.
    #[test]
    fn a_long_answer_leaves_records_out() {
        let q = mdns_query(&[("_zigbee-rs-hub._tcp.local", TYPE_PTR), ("_http._tcp.local", TYPE_PTR)]);
        let mut out = [0u8; 200];
        let mut recent = Recent::default();
        let n = HUB.reply(&q, MDNS_PORT, LAN, &mut out, &mut recent, 0).unwrap();
        let first: Vec<u16> = records(&out[..n]).iter().map(|r| r.1).collect();
        assert_eq!(&first[..2], [TYPE_PTR, TYPE_PTR], "both answers before additional records: {first:?}");
        assert_eq!(HUB.reply(&q, MDNS_PORT, LAN, &mut out, &mut recent, 10), None, "not again within the second");
        // What was left out, asked for (as a resolver does): sent.
        let instance = "zrh-avatto-gw90-ab0c._zigbee-rs-hub._tcp.local";
        let q = mdns_query(&[(instance, TYPE_SRV), (instance, TYPE_TXT)]);
        let mut out = [0u8; 400];
        let n = HUB.reply(&q, MDNS_PORT, LAN, &mut out, &mut recent, 20).unwrap();
        let types: Vec<u16> = records(&out[..n]).iter().map(|r| r.1).collect();
        assert!(types.contains(&TYPE_SRV) && types.contains(&TYPE_TXT), "{first:?} then {types:?}");
    }

    #[test]
    fn the_apis_txt_record() {
        let mut buf = [0u8; 160];
        let t = api_txt(0x00124b0001020304, "1.13", "zrh-gw03-0.7.1", "eachen-zb-gw03", &mut buf).unwrap();
        assert_eq!(t, b"\x13id=00124b0001020304\x08api=1.13\x11fw=zrh-gw03-0.7.1\x14board=eachen-zb-gw03\x09path=/api");
        // 160 bytes take the longest version (31 bytes) and board id.
        let long = "x".repeat(31);
        assert!(api_txt(u64::MAX, "1.255", &long, &long, &mut buf).is_some());
        assert_eq!(api_txt(1, "1.13", "fw", "b", &mut [0u8; 20]), None, "no room");
    }}
