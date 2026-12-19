//! The radio images a board's web UI installs online: a pinned allow-list
//! compiled into the hub (`ncp/update/status` `online`). The browser
//! downloads the file from its URL (raw.githubusercontent.com at a fixed
//! commit: CORS open; the hub itself has no TLS on the lite edition) and
//! uploads it as any file; with `online` (the entry's [`Pinned::id`]) in
//! `ncp/update/begin` the hub takes it only when its length and SHA-256
//! are the pinned ones ([`Pinned::check`]), whatever the validator says.
//! An upload of any other file works as before.
//!
//! Only the vendor's images for the board's own module. A board whose
//! radio comes with bootloaders of different keys (the ZB-GW03: V1.2's
//! Gecko bootloader 1.3.x takes Tasmota's SONOFF-keyed 6.7.x images, V1.4's
//! 1.9.x CoolKit's 7.4.x) has an entry per bootloader ([`Pinned::fits`]):
//! the web UI offers the first entry the radio's known bootloader takes, or
//! the first with a note when its version is unknown; the hub refuses an
//! entry a known bootloader does not take. Online images come from
//! raw.githubusercontent.com at a commit, or from a vendor's own server
//! that lets pages read it ([`VENDOR_HOSTS`]: SONOFF's OTA server for the
//! Dongle Max), where only the SHA-256 pins the file (a file replaced
//! there is refused, `verification_failed`). The zigbee-rs ZRHP NCP for the Dongle-M is not
//! here: its release assets have no CORS-open host the browser can read.
//!
//! An entry may be **manual** ([`Pinned::online`] `false`): a GitHub
//! release asset, whose `github.com/.../releases/download/...` URL
//! redirects without `Access-Control-Allow-Origin`, so the browser cannot
//! read it. The web UI then links the file for the owner to download and
//! upload by hand; the hub names it once checked ([`by_digest`]) and still
//! takes it only where its bootloader fits. The ZB-GW03 with an open
//! bootloader (an SM-011 reflashed over SWD) has such an entry: Nerivec's
//! EmberZNet NCP for the EFR32MG21 ZB-GW04, the same chip, UART pins and
//! bootloader entry pin as the SM-011.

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
    /// Gecko bootloader versions (major, minor) whose key it is signed
    /// for: from the first, below the second ([`ANY`]: every one).
    pub bootloader: ((u8, u8), (u8, u8)),
    /// What it needs, as the web UI says it (with [`ANY`]: nothing).
    pub needs: &'static str,
    /// The browser can download it (a CORS-open host); `false`: the owner
    /// downloads it and uploads the file (module docs).
    pub online: bool,
}

/// Vendor servers an online entry may name besides
/// raw.githubusercontent.com (CORS open; checked 2026-12-18).
pub const VENDOR_HOSTS: &[&str] = &["https://dongle-ota.sonoff.co/"];

/// Every bootloader.
pub const ANY: ((u8, u8), (u8, u8)) = ((0, 0), (255, 255));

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
        bootloader: ((1, 9), (2, 0)),
        needs: "a ZB-GW03 V1.4 (Gecko bootloader 1.9.x)",
        online: true,
    },
    // The V1.2's repair image: the only key its bootloader takes; EZSP 8,
    // which the hub's EZSP backend may not speak (docs/zb-gw03.md).
    Pinned {
        board: "eachen-zb-gw03",
        id: "sm011-tasmota-6.7.8",
        label: "EmberZNet 6.7.8 (Tasmota's, EZSP 8): the ZB-GW03 V1.2's repair image",
        version: "6.7.8",
        url: "https://raw.githubusercontent.com/arendst/Tasmota/f607152aa17cd5aa2e472b35239edc160b6474da/tools/\
              fw_SonoffZigbeeBridge_ezsp/ncp-uart-sw_6.7.8_115200.ota",
        size: 190_756,
        sha256: "b665638e4b0850b1bf3ff51b2edfeabefeae1040911904a2438253e875611b41",
        policy: Policy::sealed(MAX_FILE),
        bootloader: ((0, 0), (1, 9)),
        needs: "a ZB-GW03 V1.2 (Gecko bootloader 1.3.x)",
        online: true,
    },
    // An SM-011 reflashed over SWD with an open Gecko bootloader (2.0 or
    // newer; Nerivec's easyiot_zb-gw04_bootloader): Nerivec's stable
    // release (v2025.6.2-update1), EmberZNet 8.2.2.0 (EZSP 18), XON/XOFF at
    // 115 200 Bd, plain. A release asset: manual (no CORS).
    Pinned {
        board: "eachen-zb-gw03",
        id: "sm011-open-nerivec-8.2.2.0",
        label: "EmberZNet 8.2.2.0 (Nerivec's ZB-GW04 build, EZSP 18): for an SM-011 with an open bootloader",
        version: "8.2.2.0",
        url: "https://github.com/Nerivec/silabs-firmware-builder/releases/download/v2025.6.2-update1/\
              easyiot_zb-gw04-1v1_zigbee_ncp_8.2.2.0_115200_sw_flow.gbl",
        size: 213_908,
        sha256: "a99fe1a9d967ccebddba0ef3e547f2e7af3d5949b30fe77b1c756a13997fdcc6",
        policy: Policy::sm011(MAX_FILE),
        bootloader: ((2, 0), (255, 255)),
        needs: "an SM-011 reflashed with an open Gecko bootloader (2.0 or newer)",
        online: false,
    },
    // SONOFF's current NCP for the Dongle Max (its ESP32 firmware 2.x
    // offers it): EmberZNet 9.1.0, EZSP 19, the 115 200 Bd build (SONOFF
    // also has 460 800 and 921 600: no RTS/CTS on this board). From
    // SONOFF's OTA server (`dongle-m-v2/firmwares/release_latest.json`,
    // CORS open), pinned by its SHA-256: first, the one offered.
    Pinned {
        board: "dongle-m",
        id: "donglem-ezsp-9.1.0",
        label: "EmberZNet 9.1.0 (SONOFF's NCP for the Dongle Max, EZSP 19, 115 200 Bd)",
        version: "9.1.0",
        url: "https://dongle-ota.sonoff.co/dongle-m-v2/firmwares/mg24/zigbee/donglem_mg24_zigbee_stable_9.1.0_115200.gbl",
        size: 238_888,
        sha256: "d9fbd26be9790457e08bccc45e1b6d8d7ff1275059ba95be56e7f5ece440bc8c",
        policy: Policy::mg24_1536k(RADIO.size),
        bootloader: ANY,
        needs: "",
        online: true,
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
        bootloader: ANY,
        needs: "",
        online: true,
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
    /// The radio's known bootloader does not take it.
    Bootloader {
        /// What it needs ([`Pinned::needs`]).
        needs: &'static str,
    },
}

impl PinError {
    /// Short code for the API.
    pub fn code(&self) -> &'static str {
        match self {
            PinError::Unknown => "not_found",
            PinError::Size { .. } => "invalid_value",
            PinError::Digest => "verification_failed",
            PinError::Bootloader { .. } => "unsupported",
        }
    }
}

impl core::fmt::Display for PinError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PinError::Unknown => write!(f, "online: no such image for this board's radio"),
            PinError::Size { got, pinned } => write!(f, "online: {got} B, the pinned image has {pinned}"),
            PinError::Digest => write!(f, "online: the file's SHA-256 is not the pinned image's"),
            PinError::Bootloader { needs } => write!(f, "online: this radio's Gecko bootloader does not take it: it needs {needs}"),
        }
    }
}

impl Pinned {
    /// The file's name (the URL's last part).
    pub fn file(&self) -> &'static str {
        self.url.rsplit('/').next().unwrap_or(self.url)
    }

    /// Whether a radio with this Gecko bootloader takes it (`None`: its
    /// version is unknown and the entry needs one).
    pub fn fits(&self, bootloader: Option<(u8, u8, u8)>) -> Option<bool> {
        if self.bootloader == ANY {
            return Some(true);
        }
        let (from, below) = self.bootloader;
        bootloader.map(|(a, b, _)| (a, b) >= from && (a, b) < below)
    }

    /// Refused when the radio's known bootloader does not take it.
    pub fn check_bootloader(&self, bootloader: Option<(u8, u8, u8)>) -> Result<(), PinError> {
        if self.fits(bootloader) == Some(false) { Err(PinError::Bootloader { needs: self.needs }) } else { Ok(()) }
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

/// A bootloader version as the update record keeps it (`1.3.1`).
pub fn parse_version(s: &str) -> Option<(u8, u8, u8)> {
    let mut it = s.split('.').map(|p| p.parse::<u8>().ok());
    let v = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(v)
}

/// `board`'s image with this SHA-256, if any.
pub fn by_digest(board: &str, sha256: &[u8; 32]) -> Option<&'static Pinned> {
    for_board(board).find(|p| p.digest_is(sha256))
}
