//! The radio setting: the hub's own NCP (`local`) or a remote radio
//! (`tcp://host:port`).

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

/// The port serial-over-TCP bridges listen on by default (ESPHome
/// `stream_server`, XZG/ZigStar, Tasmota; Zigbee2MQTT's `tcp://host:6638`).
pub const DEFAULT_PORT: u16 = 6638;

/// A remote radio's address: a host name or an IP address, and a port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TcpAddr {
    /// Host name, IPv4 address, or IPv6 address (without brackets).
    pub host: String,
    /// TCP port.
    pub port: u16,
}

/// Where the hub's radio is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Radio {
    /// The board's own NCP.
    #[default]
    Local,
    /// A remote radio behind a serial-over-TCP bridge.
    Tcp(TcpAddr),
}

impl Radio {
    /// `local` or `tcp://host[:port]` (port [`DEFAULT_PORT`] when
    /// omitted; an IPv6 address in brackets). Nothing else: no user
    /// information, path or query, no other scheme.
    pub fn parse(s: &str) -> Result<Radio, String> {
        let s = s.trim();
        if s.eq_ignore_ascii_case("local") {
            return Ok(Radio::Local);
        }
        let rest = s
            .get(..6)
            .filter(|p| p.eq_ignore_ascii_case("tcp://"))
            .map(|_| &s[6..])
            .ok_or_else(|| format!("radio {s:?}: `local` or `tcp://host:port`"))?;
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        let (host, port) = match rest.strip_prefix('[') {
            Some(v6) => {
                let (h, after) = v6
                    .split_once(']')
                    .ok_or("radio: an IPv6 address needs its closing `]`")?;
                h.parse::<Ipv6Addr>()
                    .map_err(|_| format!("radio: {h:?} is not an IPv6 address"))?;
                let port = match after {
                    "" => None,
                    p => Some(
                        p.strip_prefix(':')
                            .ok_or("radio: `:port` after the IPv6 address")?,
                    ),
                };
                (h, port)
            }
            None => match rest.split_once(':') {
                Some((h, p)) if !p.contains(':') => (h, Some(p)),
                Some(_) => {
                    return Err(
                        "radio: an IPv6 address goes in brackets, tcp://[address]:port".into(),
                    );
                }
                None => (rest, None),
            },
        };
        let port = match port {
            None => DEFAULT_PORT,
            Some(p) => p
                .parse::<u16>()
                .ok()
                .filter(|p| *p != 0)
                .ok_or_else(|| format!("radio: port {p:?}: 1 to 65535"))?,
        };
        if !host.contains(':') {
            check_host(host)?;
        }
        Ok(Radio::Tcp(TcpAddr {
            host: host.to_ascii_lowercase(),
            port,
        }))
    }

    /// The setting's text: `local` or `tcp://host:port`.
    pub fn url(&self) -> String {
        self.to_string()
    }

    /// The remote radio's address.
    pub fn tcp(&self) -> Option<&TcpAddr> {
        match self {
            Radio::Tcp(a) => Some(a),
            Radio::Local => None,
        }
    }
}

/// A host name (RFC 1123 labels; `_` tolerated, as local networks use it)
/// or an IPv4 address.
fn check_host(h: &str) -> Result<(), String> {
    let bad = || format!("radio: {h:?} is not a host name or an IP address");
    if h.is_empty() || h.len() > 253 {
        return Err(bad());
    }
    if h.parse::<Ipv4Addr>().is_ok() {
        return Ok(());
    }
    // Digits and dots only, but not an address (e.g. 192.168.1.300).
    if h.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Err(bad());
    }
    let label_ok = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    if h.split('.').all(label_ok) {
        Ok(())
    } else {
        Err(bad())
    }
}

impl fmt::Display for TcpAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') {
            write!(f, "[{}]:{}", self.host, self.port)
        } else {
            write!(f, "{}:{}", self.host, self.port)
        }
    }
}

impl fmt::Display for Radio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Radio::Local => f.write_str("local"),
            Radio::Tcp(a) => write!(f, "tcp://{a}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tcp(host: &str, port: u16) -> Radio {
        Radio::Tcp(TcpAddr {
            host: host.into(),
            port,
        })
    }

    #[test]
    fn parses_what_bridges_and_zigbee2mqtt_use() {
        assert_eq!(Radio::parse("local"), Ok(Radio::Local));
        assert_eq!(Radio::parse(" LOCAL "), Ok(Radio::Local));
        assert_eq!(
            Radio::parse("tcp://192.168.1.20:6638"),
            Ok(tcp("192.168.1.20", 6638))
        );
        assert_eq!(
            Radio::parse("TCP://ZB-GW03.lan:8888/"),
            Ok(tcp("zb-gw03.lan", 8888))
        );
        assert_eq!(
            Radio::parse("tcp://hmg-01"),
            Ok(tcp("hmg-01", DEFAULT_PORT))
        );
        assert_eq!(
            Radio::parse("tcp://[fd00::5]:6638"),
            Ok(tcp("fd00::5", 6638))
        );
        assert_eq!(
            Radio::parse("tcp://[fd00::5]"),
            Ok(tcp("fd00::5", DEFAULT_PORT))
        );
        assert_eq!(tcp("fd00::5", 6638).url(), "tcp://[fd00::5]:6638");
        assert_eq!(tcp("hmg-01", 6638).url(), "tcp://hmg-01:6638");
        assert_eq!(Radio::Local.url(), "local");
    }

    #[test]
    fn refuses_anything_but_a_host_and_a_port() {
        for bad in [
            "",
            "tcp://",
            "tcp://:6638",
            "socket://host:6638",
            "rfc2217://host:6638",
            "tcp://user@host:6638",
            "tcp://host:6638/path",
            "tcp://host:6638?x=1",
            "tcp://host:0",
            "tcp://host:65536",
            "tcp://host:port",
            "tcp://fd00::5:6638",
            "tcp://[fd00::5",
            "tcp://[nonsense]:1",
            "tcp://ho st:1",
            "tcp://-host:1",
            "tcp://192.168.1.300:1",
            "/dev/ttyUSB0",
        ] {
            assert!(Radio::parse(bad).is_err(), "{bad:?} accepted");
        }
    }
}
