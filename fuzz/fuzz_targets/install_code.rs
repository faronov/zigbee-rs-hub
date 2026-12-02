//! Install codes as a user pastes them or a camera scans them (`hub-coord`
//! `install_code`, behind `network/install_code/add` and MQTT's
//! `install_code/add`): hex, pairs, the QR and label texts, IEEE addresses
//! and link keys; the CRC check and the AES-MMO hash. Nothing may panic,
//! and what parses must hold together.
#![no_main]

use hub_coord::install_code::{self, InstallCode, Secret};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        if let Ok(p) = install_code::parse(text) {
            let key = p.secret.link_key();
            if let Secret::Code(c) = &p.secret {
                assert!(install_code::CODE_LENGTHS.contains(&c.code_len()));
                assert_eq!(InstallCode::from_bytes(c.as_bytes()).as_ref(), Ok(c));
                assert_eq!(install_code::aes_mmo_hash(c.as_bytes()), key);
            }
        }
        let _ = InstallCode::parse(text);
        let _ = install_code::parse_ieee(text);
        let _ = install_code::parse_key(text);
        let _ = install_code::hex_bytes(text).map(|b| install_code::crc16_x25(&b));
    }
    if let Ok(c) = InstallCode::from_bytes(data) {
        assert_eq!(c.as_bytes(), data);
    }
    let _ = install_code::aes_mmo_hash(&data[..data.len().min(8191)]);
});
