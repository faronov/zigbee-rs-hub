//! The update core of zigbee-rs-hub, shared by the hub application
//! (`hub-app`, the firmwares) and its updater (`firmware/safeboot`, the
//! factory image of the S3's safeboot layout). Portable and host-tested;
//! the platform supplies HTTPS ([`fetch::Fetch`]) and the app slots
//! ([`slot::OtaSlot`]; on the ESP hubs `zrh-espupdate`).
//!
//! | Module | What |
//! |---|---|
//! | [`fetch`] | downloads: the platform's HTTPS client, a streaming download in fixed pieces with a size cap and its SHA-256 checked |
//! | [`release`] | GitHub releases: the newest (or a tagged) release, the board's file from its `release-manifest.json`, the manifest's Ed25519 signature, versions |
//! | [`json`] | a small JSON reader (a cursor over the bytes, the fields asked for) and string quoting: no serde in the updater |
//! | [`jsonstream`] | a streaming JSON reader: a document read as it arrives, as events with their paths, in bounded memory (a release manifest larger than the updater's free RAM) |
//! | [`image`] | what an ESP app image must be for this hub (chip, firmware family, flash size, build marker, size, SHA-256), checked as it streams |
//! | [`slot`] | the platform's app slots: write, validate, select; the running image's trial |
//! | [`otadata`] | ESP-IDF's otadata entries as the bootloader reads them: the active entry, a slot's trial state |
//! | [`handoff`] | the app ↔ updater handoff on the safeboot layout: the request in NVS, the last good release, what the updater does at its start |
//! | [`statement`] | signed image statements: one release file's repository, tag, board, role, name, size and SHA-256, signed with the release key, for updaters that take uploads (`firmware/begin`, `ncp/update/begin`); an upload's authenticity (`verified`, `unchecked`, `unauthenticated`) |
//! | [`roots`] | the TLS roots of GitHub's hosts and the catalog mirror (GitHub Pages), pinned for the hubs' and the updater's downloads |

pub mod fetch;
pub mod handoff;
pub mod image;
pub mod json;
pub mod jsonstream;
pub mod otadata;
pub mod release;
pub mod roots;
pub mod slot;
pub mod statement;

/// Lowercase hex.
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// 64 hex digits as 32 bytes.
pub fn unhex32(s: &str) -> Option<[u8; 32]> {
    let v: Option<Vec<u8>> = (0..32)
        .map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok())
        .collect();
    v?.try_into().ok()
}
