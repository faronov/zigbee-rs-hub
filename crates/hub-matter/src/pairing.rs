//! The bridge's onboarding data: an 8-digit setup passcode and a 12-bit
//! discriminator, made once per hub and kept (they are its "label"), the
//! manual pairing code and the QR payload (`MT:…`) built from them with
//! the bridge's vendor and product IDs, and the QR code as SVG for the
//! web UI.

use rs_matter::BasicCommData;
use rs_matter::pairing::DiscoveryCapabilities;
use rs_matter::pairing::qr::{CommFlowType, Qr, QrPayload, no_optional_data};
use rs_matter::sc::pase::{Spake2pVerifierPassword, Spake2pVerifierPasswordRef};

/// The setup passcode and discriminator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetupCode {
    pub passcode: u32,
    pub discriminator: u16,
}

/// Passcodes Matter forbids (Core 5.1.7.1).
fn valid(passcode: u32) -> bool {
    const BAD: [u32; 12] = [
        0, 11111111, 22222222, 33333333, 44444444, 55555555, 66666666, 77777777, 88888888,
        99999999, 12345678, 87654321,
    ];
    (1..=99_999_998).contains(&passcode) && !BAD.contains(&passcode)
}

impl SetupCode {
    /// A new code from random bits (`next`: a source of random `u32`s).
    pub fn generate(mut next: impl FnMut() -> u32) -> Self {
        loop {
            let passcode = next() % 100_000_000;
            if valid(passcode) {
                return Self {
                    passcode,
                    discriminator: (next() & 0x0FFF) as u16,
                };
            }
        }
    }

    /// From its stored text (`<passcode> <discriminator>`).
    pub fn parse(text: &str) -> Option<Self> {
        let mut it = text.split_whitespace();
        let passcode = it.next()?.parse().ok()?;
        let discriminator: u16 = it.next()?.parse().ok()?;
        (valid(passcode) && discriminator <= 0x0FFF && it.next().is_none()).then_some(Self {
            passcode,
            discriminator,
        })
    }

    /// Its stored text.
    pub fn to_text(&self) -> String {
        format!("{} {}", self.passcode, self.discriminator)
    }

    /// For the stack.
    pub fn comm_data(&self) -> BasicCommData {
        BasicCommData {
            password: Spake2pVerifierPassword::new_from_ref(Spake2pVerifierPasswordRef::new(
                &self.passcode.to_le_bytes(),
            )),
            discriminator: self.discriminator,
        }
    }

    /// The 11-digit manual pairing code, as `1234-567-8901`.
    pub fn manual_code(&self) -> String {
        self.comm_data().compute_pretty_pairing_code().to_string()
    }

    /// The QR payload (`MT:…`): on-network discovery (the hub is on the
    /// LAN already), standard flow.
    pub fn qr_text(&self, vid: u16, pid: u16) -> String {
        let payload = QrPayload::new(
            DiscoveryCapabilities::IP,
            CommFlowType::Standard,
            self.comm_data(),
            vid,
            pid,
            "",
            no_optional_data as fn() -> _,
        );
        let mut buf = [0u8; 128];
        payload
            .as_str(&mut buf)
            .map(|(s, _)| s.to_string())
            .unwrap_or_default()
    }
}

/// The QR code of `text` as an SVG image (dark modules as one path, a
/// quiet zone of 4 modules).
pub fn qr_svg(text: &str) -> Option<String> {
    let mut tmp = [0u8; 1024];
    let mut out = [0u8; 1024];
    let qr = Qr::compute(text, &mut tmp, &mut out).ok()?;
    let n = qr.size() as i32;
    let side = n + 8;
    let mut d = String::new();
    for y in 0..n {
        let mut x = 0;
        while x < n {
            if qr.get_module(x, y) {
                let start = x;
                while x < n && qr.get_module(x, y) {
                    x += 1;
                }
                d.push_str(&format!(
                    "M{} {}h{}v1h-{}z",
                    start + 4,
                    y + 4,
                    x - start,
                    x - start
                ));
            } else {
                x += 1;
            }
        }
    }
    Some(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {side} {side}\" shape-rendering=\"crispEdges\">\
         <rect width=\"{side}\" height=\"{side}\" fill=\"#fff\"/><path fill=\"#000\" d=\"{d}\"/></svg>"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        // The test values chip-tool uses: 20202021, discriminator 3840.
        let c = SetupCode {
            passcode: 20202021,
            discriminator: 3840,
        };
        assert_eq!(c.manual_code(), "3497-011-2332");
        let qr = c.qr_text(0xFFF1, 0x8001);
        assert!(qr.starts_with("MT:"), "{qr}");
        let mut buf = [0u8; 128];
        let back = QrPayload::parse(&qr, &mut buf).unwrap();
        assert_eq!(
            (
                back.passcode(),
                back.discriminator(),
                back.vid(),
                back.pid()
            ),
            (20202021, 3840, 0xFFF1, 0x8001)
        );
        assert_eq!(back.discovery_capabilities(), DiscoveryCapabilities::IP);
        assert_eq!(SetupCode::parse(&c.to_text()), Some(c));
        assert_eq!(SetupCode::parse("12345678 1"), None);
        assert_eq!(SetupCode::parse("20202021 4096"), None);
        let mut seq = [12345678u32, 11111111, 20202021, 0xABC].into_iter();
        let g = SetupCode::generate(|| seq.next().unwrap());
        assert_eq!(
            g,
            SetupCode {
                passcode: 20202021,
                discriminator: 0xABC
            }
        );
        let svg = qr_svg(&c.qr_text(0xFFF1, 0x8001)).unwrap();
        assert!(
            svg.starts_with("<svg") && svg.contains("viewBox=\"0 0 33 33\""),
            "{svg}"
        );
    }
}
