//! The radio images a board's web UI installs online: a pinned allow-list
//! compiled into the hub (`ncp/update/status` `online`). The browser
//! downloads the file from its URL (raw.githubusercontent.com at a fixed
//! commit: CORS open; the hub itself has no TLS on the lite edition) and
//! uploads it as any file; with `online` (the entry's [`Pinned::id`]) in
//! `ncp/update/begin` the hub takes it only when its length and SHA-256
//! are the pinned ones ([`Pinned::check`]), whatever the validator says.
//! An upload of any other file works as before.
//!
//! Only EmberZNet versions the EZSP backend accepts (EZSP 13 and newer,
//! among `hub_ezsp`'s verified versions) and only the vendor's image for
//! the board's own module. The zigbee-rs ZRHP NCP for the Dongle-M is not
//! here: its release assets have no CORS-open host the browser can read.

use super::gbl::Policy;
use super::stream::MAX_FILE;
use crate::layout::dongle_files::RADIO;

/// A radio image the web UI may install online.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pinned {
    /// The board (`profile::BoardProfile::id`).
    pub board: &'static str,
    /// Stable id (`ncp/update/begin` `online`).
    pub id: &'static str,
    /// What the web UI names it.
    pub label: &'static str,
    /// The EmberZNet version (`M.m.p.b`; SONOFF's GBL says only `1`).
    pub version: &'static str,
    /// Where the browser downloads it (a commit, not a branch).
    pub url: &'static str,
    /// Length in bytes.
    pub size: u32,
    /// SHA-256, lowercase hex.
    pub sha256: &'static str,
    /// The validator's policy for the board's bootloader.
    pub policy: Policy,
}

/// The allow-list.
pub const PINNED: &[Pinned] = &[
    Pinned {
        board: "eachen-zb-gw03",
        id: "sm011-ezsp-7.4.5.0",
        label: "EmberZNet 7.4.5.0 (CoolKit SM-011, EZSP 13)",
        version: "7.4.5.0",
        url: "https://raw.githubusercontent.com/xsp1989/zigbeeFirmware/f0cac398c30dacc60277a761ea1cba9089d78e11/firmware/\
              ZigbeeBridge_SM-011-signed/EZSP/ncp-uart-sw-7.4.5.0_115200.ota",
        size: 235_580,
        sha256: "4b0f74cd01c61c9c402a0c14bfc490dbc7101615258d63a5027a636ebc697848",
        policy: Policy::sealed(MAX_FILE),
    },
    Pinned {
        board: "dongle-m",
        id: "donglem-ezsp-7.4.5",
        label: "EmberZNet 7.4.5 (SONOFF's stock NCP for the Dongle Max, EZSP 13)",
        version: "7.4.5",
        url: "https://raw.githubusercontent.com/iHost-Open-Source-Project/hassio-ihost-sonoff-dongle-flasher/\
              136ab2fe736a1e5e9c880c2334d2c95adf1e2f25/firmware-build/donglem_mg24_zigbee_stable_1.0.0_115200_7.4.5.gbl",
        size: 251_808,
        sha256: "44b81c1ecf81032b98d625388ae44c10d7c8a6abd1dcea10b2e2d934d7a311fa",
        policy: Policy::mg24_1536k(RADIO.size),
    },
];

/// Why a pinned install is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinError {
    /// No such entry for this board.
    Unknown,
    /// Another length than the pinned one.
    Size {
        /// The file's.
        got: u32,
        /// The entry's.
        pinned: u32,
    },
    /// Another SHA-256 than the pinned one.
    Digest,
}

impl PinError {
    /// Short code for the API.
    pub fn code(&self) -> &'static str {
        match self {
            PinError::Unknown => "not_found",
            PinError::Size { .. } => "invalid_value",
            PinError::Digest => "verification_failed",
        }
    }
}

impl core::fmt::Display for PinError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PinError::Unknown => write!(f, "online: no such image for this board's radio"),
            PinError::Size { got, pinned } => write!(f, "online: {got} B, the pinned image has {pinned}"),
            PinError::Digest => write!(f, "online: the file's SHA-256 is not the pinned image's"),
        }
    }
}

impl Pinned {
    /// The file's name (the URL's last part).
    pub fn file(&self) -> &'static str {
        self.url.rsplit('/').next().unwrap_or(self.url)
    }

    /// A file of `size` bytes may be this image.
    pub fn check_size(&self, size: u32) -> Result<(), PinError> {
        if size == self.size { Ok(()) } else { Err(PinError::Size { got: size, pinned: self.size }) }
    }

    /// A file of `size` bytes with this SHA-256 is this image.
    pub fn check(&self, size: u32, sha256: &[u8; 32]) -> Result<(), PinError> {
        self.check_size(size)?;
        if self.digest_is(sha256) { Ok(()) } else { Err(PinError::Digest) }
    }

    /// The SHA-256 is the pinned one.
    pub fn digest_is(&self, sha256: &[u8; 32]) -> bool {
        let hex = self.sha256.as_bytes();
        let nib = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        };
        hex.len() == 64
            && sha256
                .iter()
                .enumerate()
                .all(|(i, b)| nib(hex[2 * i]).zip(nib(hex[2 * i + 1])).is_some_and(|(h, l)| h << 4 | l == *b))
    }
}

/// The images of `board`'s radio.
pub fn for_board(board: &str) -> impl Iterator<Item = &'static Pinned> + '_ {
    PINNED.iter().filter(move |p| p.board == board)
}

/// `board`'s image `id`.
pub fn find(board: &str, id: &str) -> Result<&'static Pinned, PinError> {
    for_board(board).find(|p| p.id == id).ok_or(PinError::Unknown)
}

/// `board`'s image with this SHA-256, if any.
pub fn by_digest(board: &str, sha256: &[u8; 32]) -> Option<&'static Pinned> {
    for_board(board).find(|p| p.digest_is(sha256))
}
