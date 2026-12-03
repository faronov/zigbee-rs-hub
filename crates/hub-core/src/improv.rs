//! Improv Serial (improv-wifi.com/serial): Wi-Fi credentials over the
//! serial console right after a USB install (the web flasher's ESP Web
//! Tools offers "Connect to Wi-Fi" when the firmware answers). Packets
//! share the console with its text: `IMPROV`, version 1, type, length,
//! data, a checksum (the sum of every byte before it), optionally a
//! newline; [`Parser`] picks them out of the console's input, everything
//! else stays console input.
//!
//! The hub answers the current state (ready, provisioning, provisioned with
//! its address), the device info, and the Wi-Fi settings; no scan (ESP
//! Web Tools then asks for the network's name). USB access is physical
//! access: no authorization step.

/// The packet header.
pub const HEADER: &[u8; 6] = b"IMPROV";
/// The protocol version.
pub const VERSION: u8 = 1;

/// Packet types.
pub mod ty {
    pub const CURRENT_STATE: u8 = 0x01;
    pub const ERROR_STATE: u8 = 0x02;
    pub const RPC: u8 = 0x03;
    pub const RPC_RESULT: u8 = 0x04;
}

/// RPC commands.
pub mod cmd {
    pub const WIFI_SETTINGS: u8 = 0x01;
    pub const CURRENT_STATE: u8 = 0x02;
    pub const DEVICE_INFO: u8 = 0x03;
    pub const SCAN: u8 = 0x04;
}

/// Device states.
pub mod state {
    pub const AUTHORIZED: u8 = 0x02;
    pub const PROVISIONING: u8 = 0x03;
    pub const PROVISIONED: u8 = 0x04;
}

/// Error codes.
pub mod error {
    pub const NONE: u8 = 0x00;
    pub const INVALID_RPC: u8 = 0x01;
    pub const UNKNOWN_RPC: u8 = 0x02;
    pub const UNABLE_TO_CONNECT: u8 = 0x03;
}

const MAX_DATA: usize = 255;

/// A command from the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command<'a> {
    /// Connect to this network.
    WifiSettings { ssid: &'a str, password: &'a str },
    /// The current state (and the address when provisioned).
    CurrentState,
    /// Firmware, version, chip, device name.
    DeviceInfo,
    /// The networks in range.
    Scan,
    /// Another RPC command (answer [`error::UNKNOWN_RPC`]).
    Unknown(u8),
    /// A malformed RPC packet (answer [`error::INVALID_RPC`]).
    Invalid,
}

/// What a byte of console input was (a packet's trailing newline is
/// console input: an empty line).
#[derive(Debug, PartialEq, Eq)]
pub enum Input<'a> {
    /// Console input (`bytes`: these, in order; a held-back header prefix
    /// that turned out not to be one comes out here).
    Text(&'a [u8]),
    /// Part of a packet being received.
    Held,
    /// A complete packet with a valid checksum: its type and data.
    Packet(u8, &'a [u8]),
}

/// Picks Improv packets out of the console's byte stream.
pub struct Parser {
    buf: [u8; 6 + 3 + MAX_DATA + 1],
    n: usize,
    /// A packet was returned: its bytes are cleared at the next push.
    done: bool,
}

impl Default for Parser {
    fn default() -> Self {
        Self { buf: [0; 6 + 3 + MAX_DATA + 1], n: 0, done: false }
    }
}

impl Parser {
    /// One byte of console input.
    pub fn push(&mut self, b: u8) -> Input<'_> {
        if core::mem::take(&mut self.done) {
            self.n = 0;
        }
        self.buf[self.n] = b;
        self.n += 1;
        let n = self.n;
        if n <= HEADER.len() {
            if self.buf[..n] == HEADER[..n] {
                return Input::Held;
            }
            // Not a header: what was held back is text. The byte that broke
            // it may start a new header only if it is `I` (no other prefix
            // of `IMPROV` repeats inside it).
            if b == HEADER[0] && n > 1 {
                self.buf[0] = b;
                self.n = 1;
                // The held-back bytes before this one.
                return Input::Text(&HEADER[..n - 1]);
            }
            self.n = 0;
            return Input::Text(&self.buf[..n]);
        }
        if n == HEADER.len() + 1 && b != VERSION {
            self.n = 0;
            return Input::Text(&self.buf[..n]);
        }
        if n < HEADER.len() + 3 {
            return Input::Held;
        }
        let len = usize::from(self.buf[HEADER.len() + 2]);
        if n < HEADER.len() + 3 + len + 1 {
            return Input::Held;
        }
        let sum = self.buf[..n - 1].iter().fold(0u8, |s, &x| s.wrapping_add(x));
        self.done = true;
        if sum != self.buf[n - 1] {
            // A corrupt packet is dropped, not typed into the console.
            return Input::Held;
        }
        Input::Packet(self.buf[HEADER.len() + 1], &self.buf[HEADER.len() + 3..n - 1])
    }
}

/// An RPC packet's command.
pub fn command(data: &[u8]) -> Command<'_> {
    let [c, len, rest @ ..] = data else { return Command::Invalid };
    if rest.len() != usize::from(*len) {
        return Command::Invalid;
    }
    match *c {
        cmd::WIFI_SETTINGS => {
            let mut s = Strings(rest);
            match (s.next(), s.next(), s.0.is_empty()) {
                (Some(ssid), Some(password), true) if !ssid.is_empty() => Command::WifiSettings { ssid, password },
                _ => Command::Invalid,
            }
        }
        cmd::CURRENT_STATE => Command::CurrentState,
        cmd::DEVICE_INFO => Command::DeviceInfo,
        cmd::SCAN => Command::Scan,
        c => Command::Unknown(c),
    }
}

/// Length-prefixed strings.
struct Strings<'a>(&'a [u8]);

impl<'a> Iterator for Strings<'a> {
    type Item = &'a str;
    fn next(&mut self) -> Option<&'a str> {
        let (&len, rest) = self.0.split_first()?;
        let s = rest.get(..usize::from(len))?;
        self.0 = &rest[usize::from(len)..];
        core::str::from_utf8(s).ok()
    }
}

/// Writes a packet into `out` (with a newline); its length, or `None` when
/// `out` is too small or the data too long.
pub fn packet(ty: u8, data: &[u8], out: &mut [u8]) -> Option<usize> {
    let n = HEADER.len() + 3 + data.len() + 2;
    if data.len() > MAX_DATA || out.len() < n {
        return None;
    }
    out[..6].copy_from_slice(HEADER);
    out[6] = VERSION;
    out[7] = ty;
    out[8] = data.len() as u8;
    out[9..9 + data.len()].copy_from_slice(data);
    out[n - 2] = out[..n - 2].iter().fold(0u8, |s, &x| s.wrapping_add(x));
    out[n - 1] = b'\n';
    Some(n)
}

/// An RPC result packet for `command` with `strings` into `out`.
pub fn rpc_result(command: u8, strings: &[&str], out: &mut [u8]) -> Option<usize> {
    let mut data = [0u8; MAX_DATA];
    let mut n = 2;
    for s in strings {
        let b = s.as_bytes();
        if b.len() > 255 || n + 1 + b.len() > MAX_DATA {
            return None;
        }
        data[n] = b.len() as u8;
        data[n + 1..n + 1 + b.len()].copy_from_slice(b);
        n += 1 + b.len();
    }
    data[0] = command;
    data[1] = (n - 2) as u8;
    packet(ty::RPC_RESULT, &data[..n], out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;
    use std::vec::Vec;

    /// A packet as ESP Web Tools' SDK writes it (`improv-wifi-serial-sdk`):
    /// the checksum over everything before it, then a newline.
    fn client(ty: u8, data: &[u8]) -> Vec<u8> {
        let mut p = Vec::from(&HEADER[..]);
        p.extend([VERSION, ty, data.len() as u8]);
        p.extend(data);
        p.push(p.iter().fold(0u8, |s, &x| s.wrapping_add(x)));
        p.push(b'\n');
        p
    }

    fn feed(p: &mut Parser, bytes: &[u8]) -> (Vec<u8>, Vec<(u8, Vec<u8>)>) {
        let (mut text, mut packets) = (Vec::new(), Vec::new());
        for &b in bytes {
            match p.push(b) {
                Input::Text(t) => text.extend(t),
                Input::Held => {}
                Input::Packet(ty, d) => packets.push((ty, d.to_vec())),
            }
        }
        (text, packets)
    }

    #[test]
    fn packets_are_picked_out_of_console_text() {
        let mut p = Parser::default();
        let wifi = [cmd::WIFI_SETTINGS, 13, 5, b'h', b'o', b'm', b'e', b'1', 6, b's', b'e', b'c', b'r', b'e', b't'];
        let mut input = b"info\r".to_vec();
        input.extend(client(ty::RPC, &[cmd::CURRENT_STATE, 0]));
        input.extend(b"IMPORT\r");
        input.extend(client(ty::RPC, &wifi));
        input.extend(b"IIMPROVx");
        let (text, packets) = feed(&mut p, &input);
        // The packets' newlines reach the console as empty lines (harmless).
        assert_eq!(String::from_utf8_lossy(&text), "info\r\nIMPORT\r\nIIMPROVx");
        assert_eq!(packets.len(), 2);
        assert_eq!(command(&packets[0].1), Command::CurrentState);
        assert_eq!(command(&packets[1].1), Command::WifiSettings { ssid: "home1", password: "secret" });
    }

    #[test]
    fn a_corrupt_packet_is_dropped() {
        let mut p = Parser::default();
        let mut bad = client(ty::RPC, &[cmd::DEVICE_INFO, 0]);
        let at = bad.len() - 2;
        bad[at] ^= 1;
        let (text, packets) = feed(&mut p, &bad);
        assert!(packets.is_empty());
        assert_eq!(text, b"\n");
        let (_, packets) = feed(&mut p, &client(ty::RPC, &[cmd::DEVICE_INFO, 0]));
        assert_eq!(command(&packets[0].1), Command::DeviceInfo);
    }

    #[test]
    fn commands() {
        assert_eq!(command(&[cmd::SCAN, 0]), Command::Scan);
        assert_eq!(command(&[0x09, 0]), Command::Unknown(0x09));
        assert_eq!(command(&[cmd::WIFI_SETTINGS, 3, 1, b'a', 5]), Command::Invalid);
        assert_eq!(command(&[cmd::WIFI_SETTINGS, 2, 0, 0]), Command::Invalid);
        assert_eq!(command(&[cmd::WIFI_SETTINGS, 3, 1, b'a', 0]), Command::WifiSettings { ssid: "a", password: "" });
        assert_eq!(command(&[cmd::CURRENT_STATE]), Command::Invalid);
    }

    #[test]
    fn answers_are_packets_the_parser_takes() {
        let mut buf = [0u8; 300];
        let n = rpc_result(cmd::DEVICE_INFO, &["zigbee-rs-hub", "0.5.1", "ESP32", "HMG-01 Plus"], &mut buf).unwrap();
        let mut p = Parser::default();
        let (text, packets) = feed(&mut p, &buf[..n]);
        assert_eq!(text, b"\n");
        assert_eq!(packets[0].0, ty::RPC_RESULT);
        let d = &packets[0].1;
        assert_eq!(&d[..2], &[cmd::DEVICE_INFO, (d.len() - 2) as u8]);
        assert_eq!(Strings(&d[2..]).collect::<Vec<_>>(), ["zigbee-rs-hub", "0.5.1", "ESP32", "HMG-01 Plus"]);
        let n = packet(ty::CURRENT_STATE, &[state::PROVISIONED], &mut buf).unwrap();
        assert_eq!(&buf[..n], &client(ty::CURRENT_STATE, &[state::PROVISIONED])[..]);
        assert!(rpc_result(cmd::DEVICE_INFO, &["x".repeat(300).as_str()], &mut buf).is_none());
    }
}
