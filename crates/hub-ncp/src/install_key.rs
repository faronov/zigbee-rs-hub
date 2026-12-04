//! Install-code keys on the zigbee-rs NCP (`docs/install-codes.md`): the
//! ZRHP definitions of `SEC_SET_INSTALL_KEY`, capability bit 27
//! `INSTALL_KEYS`, capacity 22 `INSTALL_KEY_TABLE` and `NWK_PERMIT_JOIN`
//! flags bit 1.
//!
//! They mirror the zigbee-rs ZRHP specification; the `zigbee-zrhp` revision
//! the hub pins predates them. After the next revision bump these can
//! switch to the crate's own definitions (`msg::security`,
//! `msg::system::caps`, `msg::system::capacity`, `msg::ids`).

use core::fmt;

use zigbee_zrhp::codec::{CodecError, Reader, Wire, Writer};
use zigbee_zrhp::msg::{Kind, MessageDef};
use zigbee_zrhp::types::{Ieee, Key};

/// Capability bit 27 (`ncp_caps`): the NCP takes `SEC_SET_INSTALL_KEY`
/// and honours `NWK_PERMIT_JOIN` flags bit 1 ([`PERMIT_INSTALL_CODES_ONLY`]).
pub const INSTALL_KEYS: u64 = 1 << 27;

/// Capacity 22: the entries the NCP's install-key table holds.
pub const INSTALL_KEY_TABLE: u8 = 22;

/// `SEC_SET_INSTALL_KEY` (SECURITY group, endpoint ZIGBEE).
pub const SEC_SET_INSTALL_KEY: u16 = 0x040B;

/// Longest `ttl_s` the NCP takes: 24 h.
pub const MAX_TTL_S: u32 = 86_400;

/// `NWK_PERMIT_JOIN` flags bit 0: trust center significance.
pub const PERMIT_TC_SIGNIFICANCE: u8 = 0x01;

/// `NWK_PERMIT_JOIN` flags bit 1: for this window the trust center admits
/// only devices it holds an install key for (the others are refused,
/// `EVT_DEVICE_JOINED` decision 1); the policy ends when the window
/// closes or a `NWK_PERMIT_JOIN` without it is accepted. An NCP without
/// [`INSTALL_KEYS`] ignores the bit (it would open joining to every
/// device), so the hub never sets it there.
pub const PERMIT_INSTALL_CODES_ONLY: u8 = 0x02;

/// `NWK_PERMIT_JOIN` flags: trust center significance, and install codes
/// only when `only`.
pub const fn permit_flags(only: bool) -> u8 {
    PERMIT_TC_SIGNIFICANCE | if only { PERMIT_INSTALL_CODES_ONLY } else { 0 }
}

/// `SEC_SET_INSTALL_KEY` request: the link key derived from the device's
/// install code (the hub checks and hashes the code). `ttl_s` 1–86 400
/// adds or replaces the device's entry (a new key and expiry, not yet
/// admitted); 0 removes it (`SUCCESS` also when there is none). The
/// response is the status only: `INVALID_PARAMETER` (an IEEE of all zeros
/// or ones, `ttl_s` over 86 400, a zero key), `NO_SPACE` (the table is
/// full), `INVALID_STATE` (the network is not up), `UNSUPPORTED_COMMAND`
/// (no [`INSTALL_KEYS`]). The NCP keeps the entries in RAM: a reset,
/// `NWK_LEAVE_RESET`, a formation or a restore drops them all.
#[derive(Clone, PartialEq, Eq)]
pub struct SecSetInstallKey {
    /// The device (wire order, as every ZRHP IEEE field).
    pub ieee: Ieee,
    /// Its link key.
    pub key: Key,
    /// Seconds the entry lasts; 0 removes it.
    pub ttl_s: u32,
}

/// Without the key: it appears in no log.
impl fmt::Debug for SecSetInstallKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecSetInstallKey")
            .field("ieee", &self.ieee)
            .field("ttl_s", &self.ttl_s)
            .finish_non_exhaustive()
    }
}

impl<'a> Wire<'a> for SecSetInstallKey {
    fn read(r: &mut Reader<'a>) -> Result<Self, CodecError> {
        Ok(Self {
            ieee: r.read()?,
            key: r.read()?,
            ttl_s: r.read()?,
        })
    }

    fn write(&self, w: &mut Writer<'_>) -> Result<(), CodecError> {
        w.write(&self.ieee)?;
        w.write(&self.key)?;
        w.write(&self.ttl_s)
    }
}

impl MessageDef for SecSetInstallKey {
    const ID: u16 = SEC_SET_INSTALL_KEY;
    const KIND: Kind = Kind::Request;
}

#[cfg(test)]
mod tests {
    use super::*;
    use zigbee_zrhp::msg::{BatchWriter, home_endpoint};
    use zigbee_zrhp::types::Endpoint;

    /// A made-up device and key.
    const DEV: u64 = 0x5A52_5300_0000_00C1;
    const KEY: Key = [
        0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xAB, 0xAC, 0xAD, 0xAE,
        0xAF,
    ];

    #[test]
    fn the_request_is_ieee_key_and_ttl_on_the_zigbee_endpoint() {
        let req = SecSetInstallKey {
            ieee: Ieee::from_u64(DEV),
            key: KEY,
            ttl_s: 600,
        };
        let body = crate::driver::encode_body(&req).unwrap();
        assert_eq!(
            body,
            [
                // IEEE, least significant byte first.
                0xC1, 0x00, 0x00, 0x00, 0x00, 0x53, 0x52, 0x5A, //
                // The key as given.
                0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, //
                0xA8, 0xA9, 0xAA, 0xAB, 0xAC, 0xAD, 0xAE, 0xAF, //
                // ttl_s 600, little-endian.
                0x58, 0x02, 0x00, 0x00,
            ]
        );
        assert_eq!(
            SecSetInstallKey::read(&mut Reader::new(&body)),
            Ok(req.clone())
        );
        // The whole message: request, ID 0x040B, TID 9, 28 bytes.
        let mut buf = [0u8; 64];
        let mut w = BatchWriter::new(&mut buf);
        w.request(9, &req).unwrap();
        assert_eq!(&w.written()[..7], &[0x00, 0x0B, 0x04, 0x09, 0x00, 28, 0x00]);
        assert_eq!(&w.written()[7..], &body[..]);
        assert_eq!(home_endpoint(SEC_SET_INSTALL_KEY), Some(Endpoint::Zigbee));
        // Removal: ttl_s 0.
        let gone = SecSetInstallKey { ttl_s: 0, ..req };
        assert_eq!(
            &crate::driver::encode_body(&gone).unwrap()[24..],
            &[0, 0, 0, 0]
        );
        assert!(!format!("{gone:?}").contains("a0"), "{gone:?}");
        assert!(
            !format!("{gone:?}").to_lowercase().contains("160"),
            "no key bytes: {gone:?}"
        );
    }

    #[test]
    fn permit_join_flags() {
        assert_eq!(permit_flags(false), 0x01);
        assert_eq!(permit_flags(true), 0x03);
        assert_eq!(INSTALL_KEYS, 0x0800_0000);
    }
}
