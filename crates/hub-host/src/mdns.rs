//! `<name>.local` by multicast DNS (RFC 6762): one query for the name's
//! IPv4 addresses, as a one-shot querier (from an ephemeral port: the
//! responders answer by unicast, §6.7). The static musl binaries have no
//! NSS (no nss-mdns), so their resolver knows a `.local` name only when
//! its DNS server does; a serial-over-TCP bridge is often named so
//! (`slzb-06.local`).
//!
//! The query leaves through every IPv4 interface that is up and takes
//! multicast (the default route's may be a VPN); a container on a bridge
//! network gets no answer from the LAN: name the bridge by its address
//! there.
//!
//! [`resolver`] is the remote radio link's (`hub_link::TcpLink::start_with`):
//! the system's resolver first, this query for a `.local` name it does not
//! know.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

const GROUP: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(224, 0, 0, 251), 5353);
/// How long a `.local` name is asked.
pub const TIMEOUT: Duration = Duration::from_secs(2);

/// The addresses of `host`:`port`: the system's resolver's, else for a
/// `….local` name the answer to a multicast DNS query.
pub fn resolve(host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    let err = match (host, port).to_socket_addrs() {
        Ok(a) => {
            let all: Vec<SocketAddr> = a.collect();
            if !all.is_empty() {
                return Ok(all);
            }
            io::Error::new(io::ErrorKind::NotFound, "no address")
        }
        Err(e) => e,
    };
    if !is_local(host) {
        return Err(err);
    }
    match resolve_v4(host, TIMEOUT) {
        Ok(found) => {
            log::debug!("{host}: {found:?} (multicast DNS)");
            Ok(found
                .into_iter()
                .map(|a| SocketAddr::from((a, port)))
                .collect())
        }
        Err(m) => Err(io::Error::new(
            err.kind(),
            format!("{err}; {m} (name the bridge by its IP address)"),
        )),
    }
}

/// [`resolve`] as a remote radio link's resolver.
pub fn resolver() -> hub_link::Resolver {
    Arc::new(resolve)
}
const TYPE_A: u16 = 1;
const CLASS_IN: u16 = 1;

/// Whether `host` is a multicast DNS name (`….local`, not an address).
pub fn is_local(host: &str) -> bool {
    let h = host.strip_suffix('.').unwrap_or(host);
    h.len() > 6
        && h[h.len() - 6..].eq_ignore_ascii_case(".local")
        && h.parse::<std::net::IpAddr>().is_err()
}

/// The query for `name`'s A records.
fn query(name: &str, id: u16) -> Option<Vec<u8>> {
    let mut q = Vec::with_capacity(name.len() + 18);
    q.extend_from_slice(&id.to_be_bytes());
    // Flags 0, one question, no answers.
    q.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.push(0);
    q.extend_from_slice(&TYPE_A.to_be_bytes());
    q.extend_from_slice(&CLASS_IN.to_be_bytes());
    Some(q)
}

/// The name at `pos` (compression pointers followed) and the position
/// after it.
fn read_name(msg: &[u8], mut pos: usize) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut after = None;
    for _ in 0..64 {
        let len = *msg.get(pos)? as usize;
        match len {
            0 => return Some((name, after.unwrap_or(pos + 1))),
            l if l & 0xC0 == 0xC0 => {
                let ptr = ((l & 0x3F) << 8) | *msg.get(pos + 1)? as usize;
                after.get_or_insert(pos + 2);
                pos = ptr;
            }
            l if l <= 63 => {
                let label = msg.get(pos + 1..pos + 1 + l)?;
                if !name.is_empty() {
                    name.push('.');
                }
                name.push_str(&String::from_utf8_lossy(label));
                pos += 1 + l;
            }
            _ => return None,
        }
    }
    None
}

fn u16_at(msg: &[u8], pos: usize) -> Option<u16> {
    Some(u16::from_be_bytes(msg.get(pos..pos + 2)?.try_into().ok()?))
}

/// The A records for `name` in a response (answers and additional
/// records).
fn addresses(msg: &[u8], name: &str) -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    let parse = |out: &mut Vec<Ipv4Addr>| -> Option<()> {
        let flags = u16_at(msg, 2)?;
        if flags & 0x8000 == 0 {
            return None;
        }
        let (qd, an, ns, ar) = (
            u16_at(msg, 4)?,
            u16_at(msg, 6)?,
            u16_at(msg, 8)?,
            u16_at(msg, 10)?,
        );
        let mut pos = 12;
        for _ in 0..qd {
            pos = read_name(msg, pos)?.1 + 4;
        }
        for _ in 0..u32::from(an) + u32::from(ns) + u32::from(ar) {
            let (rr, at) = read_name(msg, pos)?;
            let ty = u16_at(msg, at)?;
            let len = u16_at(msg, at + 8)? as usize;
            let data = msg.get(at + 10..at + 10 + len)?;
            if ty == TYPE_A && len == 4 && rr.trim_end_matches('.').eq_ignore_ascii_case(name) {
                let a = Ipv4Addr::new(data[0], data[1], data[2], data[3]);
                if !out.contains(&a) {
                    out.push(a);
                }
            }
            pos = at + 10 + len;
        }
        Some(())
    };
    let _ = parse(&mut out);
    out
}

/// [`addresses`] for the fuzz targets (`fuzz/`; built with `--cfg
/// fuzzing` only).
#[cfg(fuzzing)]
pub fn fuzz_addresses(msg: &[u8], name: &str) -> Vec<Ipv4Addr> {
    addresses(msg, name)
}

/// The IPv4 addresses of the interfaces that are up and take multicast
/// (not the loopback).
#[cfg(unix)]
fn interfaces() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs allocates the list, freed below; every entry and
    // its address are read only while it lives, the address as the
    // sockaddr_in its family says it is.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut p = list;
        while !p.is_null() {
            let ifa = &*p;
            let flags = ifa.ifa_flags as libc::c_int;
            let wanted = libc::IFF_UP | libc::IFF_MULTICAST;
            if !ifa.ifa_addr.is_null()
                && i32::from((*ifa.ifa_addr).sa_family) == libc::AF_INET
                && flags & wanted == wanted
                && flags & libc::IFF_LOOPBACK == 0
            {
                let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                let a = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                if !out.contains(&a) {
                    out.push(a);
                }
            }
            p = ifa.ifa_next;
        }
        libc::freeifaddrs(list);
    }
    out
}

/// Sends the next multicast packets through the interface with `addr`.
#[cfg(unix)]
fn multicast_if(sock: &UdpSocket, addr: Ipv4Addr) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let a = libc::in_addr {
        s_addr: u32::from(addr).to_be(),
    };
    // SAFETY: a valid socket and an in_addr option value.
    let r = unsafe {
        libc::setsockopt(
            sock.as_raw_fd(),
            libc::IPPROTO_IP,
            libc::IP_MULTICAST_IF,
            (&a as *const libc::in_addr).cast(),
            std::mem::size_of::<libc::in_addr>() as libc::socklen_t,
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(unix))]
fn interfaces() -> Vec<Ipv4Addr> {
    Vec::new()
}

#[cfg(not(unix))]
fn multicast_if(_: &UdpSocket, _: Ipv4Addr) -> io::Result<()> {
    Ok(())
}

/// Sends `q` to `group` through each of `ifs` (the default interface when
/// there are none); an error only when no send went out.
fn send(sock: &UdpSocket, q: &[u8], group: SocketAddrV4, ifs: &[Ipv4Addr]) -> io::Result<()> {
    if ifs.is_empty() {
        return sock.send_to(q, group).map(drop);
    }
    let mut last = None;
    let mut sent = false;
    for a in ifs {
        match multicast_if(sock, *a).and_then(|()| sock.send_to(q, group)) {
            Ok(_) => sent = true,
            Err(e) => last = Some(e),
        }
    }
    match (sent, last) {
        (false, Some(e)) => Err(e),
        _ => Ok(()),
    }
}

/// `name`'s IPv4 addresses, asked by multicast DNS within `timeout` (the
/// query is sent three times, on every interface).
pub fn resolve_v4(name: &str, timeout: Duration) -> io::Result<Vec<Ipv4Addr>> {
    ask(name, timeout, GROUP, &interfaces())
}

fn ask(
    name: &str,
    timeout: Duration,
    group: SocketAddrV4,
    ifs: &[Ipv4Addr],
) -> io::Result<Vec<Ipv4Addr>> {
    let name = name.trim_end_matches('.');
    let id = (std::process::id() as u16) ^ 0x5a5a;
    let q = query(name, id).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, format!("{name}: a bad name"))
    })?;
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    sock.set_multicast_ttl_v4(255)?;
    let start = Instant::now();
    let deadline = start + timeout;
    let resend = [Duration::ZERO, timeout / 8, timeout / 3];
    let mut sent = 0;
    let mut buf = [0u8; 1500];
    loop {
        let now = Instant::now();
        if sent < resend.len() && now >= start + resend[sent] {
            send(&sock, &q, group, ifs)?;
            sent += 1;
        }
        let next = if sent < resend.len() {
            (start + resend[sent]).min(deadline)
        } else {
            deadline
        };
        let left = next.saturating_duration_since(Instant::now());
        if left.is_zero() {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{name}: no multicast DNS answer"),
                ));
            }
            continue;
        }
        sock.set_read_timeout(Some(left))?;
        match sock.recv_from(&mut buf) {
            Ok((n, _)) => {
                let found = addresses(&buf[..n], name);
                if !found.is_empty() {
                    return Ok(found);
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_other_names_go_to_the_system_resolver() {
        assert_eq!(
            resolve("127.0.0.1", 6638).unwrap(),
            [SocketAddr::from(([127, 0, 0, 1], 6638))]
        );
        assert_eq!(
            resolve("localhost", 6638)
                .unwrap()
                .first()
                .map(SocketAddr::port),
            Some(6638)
        );
        // Not a `.local` name: the resolver's error, no multicast query.
        let e = resolve("no-such-host.invalid", 6638).unwrap_err();
        assert!(!e.to_string().contains("multicast"), "{e}");
    }

    #[test]
    fn local_names() {
        assert!(is_local("slzb-06.local"));
        assert!(is_local("SLZB-06M.LOCAL."));
        assert!(!is_local("local"));
        assert!(!is_local(".local"));
        assert!(!is_local("bridge.lan"));
        assert!(!is_local("192.168.1.30"));
    }

    /// A responder's answer: the question echoed, an A record for the name
    /// by a compression pointer, and an A record for another name.
    #[test]
    fn answers_are_read_by_name() {
        let id = 0x1234;
        let mut r = query("slzb-06.local", id).unwrap();
        r[2] = 0x84; // a response, authoritative
        r[7] = 2; // two answers
        // slzb-06.local (pointer to the question's name) A 192.168.1.30
        r.extend_from_slice(&[0xC0, 12, 0, 1, 0x80, 1, 0, 0, 0, 120, 0, 4, 192, 168, 1, 30]);
        // other.local A 10.0.0.1
        r.extend_from_slice(&[5]);
        r.extend_from_slice(b"other");
        r.extend_from_slice(&[0xC0, 20, 0, 1, 0, 1, 0, 0, 0, 120, 0, 4, 10, 0, 0, 1]);
        assert_eq!(
            addresses(&r, "SLZB-06.local"),
            vec![Ipv4Addr::new(192, 168, 1, 30)]
        );
        assert_eq!(
            addresses(&r, "other.local"),
            vec![Ipv4Addr::new(10, 0, 0, 1)]
        );
        assert!(addresses(&r, "nope.local").is_empty());
        // A query (not a response) and truncated messages give nothing.
        assert!(addresses(&query("slzb-06.local", id).unwrap(), "slzb-06.local").is_empty());
        for n in 0..r.len() - 4 {
            let _ = addresses(&r[..n], "slzb-06.local");
        }
        // A pointer loop ends.
        assert!(read_name(&[0xC0, 0], 0).is_none());
    }

    /// A responder that answers the second query only (the first is
    /// lost), by unicast to the querier's port; unicast here, where the
    /// test cannot count on multicast.
    #[test]
    fn a_lost_query_is_sent_again() {
        let responder = UdpSocket::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(at) = responder.local_addr().unwrap() else {
            unreachable!()
        };
        let t = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            let _ = responder.recv_from(&mut buf).unwrap();
            let (n, from) = responder.recv_from(&mut buf).unwrap();
            let mut r = buf[..n].to_vec();
            r[2] = 0x84;
            r[7] = 1;
            r.extend_from_slice(&[0xC0, 12, 0, 1, 0, 1, 0, 0, 0, 120, 0, 4, 192, 168, 1, 30]);
            responder.send_to(&r, from).unwrap();
        });
        let found = ask("bridge.local", Duration::from_secs(2), at, &[]).unwrap();
        assert_eq!(found, vec![Ipv4Addr::new(192, 168, 1, 30)]);
        t.join().unwrap();

        // Nobody answers: an error once the time is up.
        let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(at) = silent.local_addr().unwrap() else {
            unreachable!()
        };
        let t0 = std::time::Instant::now();
        let e = ask("bridge.local", Duration::from_millis(300), at, &[]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        assert!(t0.elapsed() >= Duration::from_millis(300));
    }
}
