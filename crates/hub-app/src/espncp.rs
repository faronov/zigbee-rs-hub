//! The Thread BR board's ESP32-H2 NCP firmware as the S3 flashes it through
//! the H2's ROM serial loader (`ncp/update/*` in `tbr-hub`): the upload
//! staged in RAM part by part (the app, and optionally the other files of
//! a zigbee-rs NCP release: `bootloader`, `partition_table`, `otadata`),
//! each checked while it arrives, and the regions the flash writes.
//!
//! The release files sit at fixed offsets of the zigbee-rs ESP32-H2 NCP
//! layout (zigbee-rs `products/esp32-zigbee-ncp/partitions`, release
//! manifest `files.*.offset`): bootloader 0x0, partition table 0x8000,
//! otadata 0x9000 (8 KiB), app 0x10000 (`ota_0`). The NCP's network, keys
//! and identity are in `zbnv` at the end of the flash: never written.
//!
//! Checks:
//!
//! - app: an ESP application image for the ESP32-H2 (image header chip id
//!   16, from the first chunk on), no larger than the H2's `ota_0`. A
//!   zigbee-rs ZRHP NCP (`kind: zrhp`: app project `esp32-ncp`, product
//!   `zigbee-rs-ncp`) must be built for this board ([`Target`]: its board
//!   name, `esp-thread-br-zigbee-gw` for the Thread BR board,
//!   `sonoff-zbbridge-pr2` for the ZBBridge-PR2, whose hub also takes the
//!   older PR2 builds that carried the Thread BR board's name; the H2
//!   DevKit's build talks over USB, not to the S3); any other application is
//!   `kind: other` and flashed only with `foreign`;
//! - bootloader: an ESP image for the ESP32-H2 without an app description,
//!   at most 32 KiB (it ends where the partition table starts);
//! - partition table: ESP-IDF entries with `otadata` at 0x9000 and `ota_0`
//!   at 0x10000 (large enough for the staged app);
//! - otadata: 8 KiB.
//!
//! An upload may come with its release statement (`release` in
//! `ncp/update/begin`, [`crate::provenance`]): a zigbee-rs NCP release's
//! file for the board's release board ([`Target::release_board`]:
//! `thread-br-h2-ncp`, `sonoff-zbbridge-pr2-h2-ncp`) in this part's role,
//! signed with a release key compiled in. It is checked before the first chunk and the file's
//! SHA-256 at the end; each staged part keeps its authenticity
//! (`verified`, `unchecked`, `unauthenticated` without a statement) and the
//! set is as authentic as its weakest part.
//!
//! **The in-band update file** (`part` `fw_update`, the release's
//! `…-fw-signed.bin`, manifest `fw_update.file`): the app in its signed
//! MCUboot envelope (imgtool header, the ESP image, TLVs), which a running
//! zigbee-rs NCP with `NCP_FW_UPDATE` takes over ZRHP `FW_*` into its
//! inactive slot and verifies with its own trusted key ([`crate::ncpfw`]).
//! It is staged alone (it starts a new set); its ESP image is checked as an
//! app's, and is what the ROM loader writes when the NCP cannot take
//! `FW_*` (the recovery path: [`Staging::regions`]).
//!
//! The flash writes the bootloader and the partition table only when they
//! were uploaded and the H2's flash holds something else (MD5), then the
//! app, then otadata (the uploaded one, or blank: the H2 boots `ota_0`).
//! Uploading an app starts a new set (earlier parts are dropped). A refused
//! upload, or `ncp/update/abort`, drops the whole set: the flash never
//! writes part of a set (a bootloader without the table that went with it).

use hub_core::espimage::{self, Finder, HeadBuf, Header, chip, partitions};
use hub_update::statement::{Authenticity, Expect, Provenance};
use hub_devices::json;
use serde_json::Value as J;
use sha2::{Digest, Sha256};

/// Bootloader offset.
pub const BOOTLOADER_OFFSET: u32 = 0;
/// Partition table offset.
pub const TABLE_OFFSET: u32 = 0x8000;
/// Partition table size.
pub const TABLE_SIZE: u32 = 0xC00;
/// `otadata` offset.
pub const OTADATA_OFFSET: u32 = 0x9000;
/// `otadata` size.
pub const OTADATA_SIZE: u32 = 0x2000;
/// `ota_0` offset (the app).
pub const APP_OFFSET: u32 = 0x1_0000;
/// `esp_app_desc_t.project_name` of the zigbee-rs NCP.
pub const NCP_PROJECT: &str = "esp32-ncp";
/// The zigbee-rs NCP's `SYS_GET_INFO.product`, compiled into its image.
pub const NCP_PRODUCT: &[u8] = b"zigbee-rs-ncp";
/// The Thread BR board build's `SYS_GET_INFO.board`.
pub const NCP_BOARD: &[u8] = b"esp-thread-br-zigbee-gw";

/// The zigbee-rs NCP release's board id of the Thread BR board's H2.
pub const RELEASE_BOARD: &str = "thread-br-h2-ncp";
/// The release board id of the Thread BR board's 2 MB H2 (zigbee-rs NCP
/// 0.1.11 on; boards/boards/espressif/thread-br.toml `flash_variants`).
pub const RELEASE_BOARD_2MB: &str = "thread-br-h2-ncp-2mb";

const MB: u32 = 1024 * 1024;

/// The NCP image a board takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    /// The zigbee-rs NCP release's board id (release statements, the web
    /// UI's "Install from GitHub") of the image for the board's usual
    /// flash ([`Target::release_board_for`] chooses by the NCP's).
    pub release_board: &'static str,
    /// The release board id of each flash size this board's radio comes
    /// with, largest first: `(flash in bytes, id)`. The image built for the
    /// largest size not above the NCP's flash fits it.
    pub flash_variants: &'static [(u32, &'static str)],
    /// `SYS_GET_INFO.board` names compiled into the images it accepts, the
    /// current build's first.
    pub boards: &'static [&'static [u8]],
    /// The board, as refusals name it.
    pub name: &'static str,
    /// The NCP's chip ([`chip`] id of its ESP images).
    pub chip: u16,
}

/// The Thread BR board's H2 (4 MB, RTS/CTS on GPIO4/5).
/// Its ESP32-H2-MINI-1 has 2 MB or 4 MB of flash, each with its own image.
pub const THREAD_BR: Target = Target {
    release_board: RELEASE_BOARD,
    flash_variants: &[(4 * MB, RELEASE_BOARD), (2 * MB, RELEASE_BOARD_2MB)],
    boards: &[NCP_BOARD],
    name: "the Thread BR board's H2",
    chip: chip::ESP32H2,
};

/// The ZBBridge-PR2's H2 (2 MB, RTS/CTS on GPIO11/12; zigbee-rs feature
/// `zbbridge-pr2`). The builds from before its flow-control lines carried
/// the Thread BR board's name (they run at 460 800 without RTS/CTS, which
/// the hub still finds); the Thread BR board's hub takes neither PR2 name.
pub const ZBBRIDGE_PR2: Target = Target {
    release_board: "sonoff-zbbridge-pr2-h2-ncp",
    flash_variants: &[(2 * MB, "sonoff-zbbridge-pr2-h2-ncp")],
    boards: &[b"sonoff-zbbridge-pr2", NCP_BOARD],
    name: "the ZBBridge-PR2's H2",
    chip: chip::ESP32H2,
};

/// The ESP32-H2 DevKit's NCP (USB-Serial-JTAG: the Linux hub's or a
/// desktop's USB radio).
pub const H2_DEVKIT: Target = Target {
    release_board: "esp32h2-devkit-ncp",
    flash_variants: &[(4 * MB, "esp32h2-devkit-ncp")],
    boards: &[b"esp32-h2-devkitm-1"],
    name: "the ESP32-H2 DevKit",
    chip: chip::ESP32H2,
};

/// The ESP32-C6 DevKit's NCP (USB-Serial-JTAG).
pub const C6_DEVKIT: Target = Target {
    release_board: "esp32c6-devkit-ncp",
    flash_variants: &[(4 * MB, "esp32c6-devkit-ncp")],
    boards: &[b"esp32-c6-devkit"],
    name: "the ESP32-C6 DevKit",
    chip: chip::ESP32C6,
};

impl Target {
    /// The release board id of the image for an NCP with `flash_size`
    /// bytes of flash (`SYS_GET_INFO.flash_size`; 0: unknown, the usual
    /// image); `None`: no image of this board fits that flash.
    pub fn release_board_for(&self, flash_size: u32) -> Option<&'static str> {
        if flash_size == 0 {
            return Some(self.release_board);
        }
        self.flash_variants.iter().find(|(f, _)| *f <= flash_size).map(|(_, id)| *id)
    }

    /// Why no image of this board fits `flash_size` bytes, for people.
    pub fn no_image_for(&self, flash_size: u32) -> String {
        format!("no zigbee-rs NCP image of {} is known for {} MB of flash", self.name, flash_size / MB)
    }
}

/// Every board whose NCP release this hub knows, for a hub that finds out
/// from the NCP ([`target_for`]).
pub const TARGETS: [&Target; 4] = [&THREAD_BR, &ZBBRIDGE_PR2, &H2_DEVKIT, &C6_DEVKIT];

/// The board an NCP reporting `SYS_GET_INFO.board` `board` is built for
/// (its current name; the older PR2 builds' Thread BR name is the Thread
/// BR board's).
pub fn target_for(board: &str) -> Option<&'static Target> {
    TARGETS.into_iter().find(|t| t.boards[0] == board.as_bytes())
}

/// What a release statement of the Thread BR board's H2 file must name.
pub fn expect() -> Expect<'static> {
    expect_for(&THREAD_BR)
}

/// What a release statement of `target`'s H2 file must name.
pub fn expect_for(target: &'static Target) -> Expect<'static> {
    crate::provenance::ncp(target.release_ids(), &["app", "bootloader", "partition_table", "otadata", "fw_update"])
}

impl Target {
    /// Every release board id of this board's images (a statement may
    /// name any): those of its [`Target::flash_variants`].
    fn release_ids(&'static self) -> &'static [&'static str] {
        match self.release_board {
            RELEASE_BOARD => &[RELEASE_BOARD, RELEASE_BOARD_2MB],
            _ => core::slice::from_ref(&self.release_board),
        }
    }
}

/// Said when an app upload looks like a release's whole-flash image.
pub const MERGED_HINT: &str = ": a whole-flash (merged) image? Choose the release's …-app.bin file (the web UI takes a merged \
     image apart by itself), or use Install from GitHub";

/// `ota_0` of the zigbee-rs H2 NCP layout for a flash size: 1 920 KiB on
/// 4 MB, 896 KiB on 2 MB.
pub fn app_slot(flash_size: u32) -> u32 {
    if flash_size >= 4 * 1024 * 1024 { 0x1E_0000 } else { 0xE_0000 }
}

/// The magic of an MCUboot image header (imgtool's envelope).
pub const ENVELOPE_MAGIC: u32 = 0x96F3_B83D;
/// The MCUboot header's size.
pub const ENVELOPE_HEADER: usize = 32;
/// The magic of the (unprotected) TLV area after an MCUboot image.
const TLV_INFO_MAGIC: u16 = 0x6907;
/// The magic of the protected TLV area.
const TLV_PROT_INFO_MAGIC: u16 = 0x6908;
/// Largest TLV area taken (a hash, a key hash and an ECDSA signature need
/// about 150 B; the NCP keeps at most 1 KiB of TLVs).
pub const TLV_MAX: u32 = 1024;

/// The header of an MCUboot (imgtool) envelope: what the hub reads of an
/// in-band update file before it sends it. Its signature is the NCP's to
/// check (its trusted key); the hub checks the file's release statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Envelope {
    /// Header size (the ESP image starts there).
    pub hdr_size: u32,
    /// The ESP image's size.
    pub img_size: u32,
    /// Protected TLVs after the image.
    pub protect_tlv_size: u32,
    /// `major.minor.revision`.
    pub version: (u8, u8, u16),
    /// Build number.
    pub build: u32,
}

impl Envelope {
    /// The header at the start of `b` (`None`: not an MCUboot header, or one
    /// the NCP would not take: flags set, a header shorter than 32 bytes).
    pub fn parse(b: &[u8]) -> Option<Envelope> {
        let u32_at = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        let u16_at = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
        if b.len() < ENVELOPE_HEADER || u32_at(0) != ENVELOPE_MAGIC {
            return None;
        }
        let e = Envelope {
            hdr_size: u32::from(u16_at(8)),
            protect_tlv_size: u32::from(u16_at(10)),
            img_size: u32_at(12),
            version: (b[20], b[21], u16_at(22)),
            build: u32_at(24),
        };
        (e.hdr_size as usize >= ENVELOPE_HEADER && u32_at(16) == 0).then_some(e)
    }

    /// The version word of `FW_BEGIN` (`0xMMmmrrrr`).
    pub fn version_word(&self) -> u32 {
        u32::from(self.version.0) << 24 | u32::from(self.version.1) << 16 | u32::from(self.version.2)
    }

    /// `major.minor.revision`.
    pub fn version_text(&self) -> String {
        format!("{}.{}.{}", self.version.0, self.version.1, self.version.2)
    }

    /// Where the ESP image ends (the protected TLVs follow).
    pub fn image_end(&self) -> u32 {
        self.hdr_size.saturating_add(self.img_size)
    }

    /// Whether `file` (the whole envelope) ends where its TLV areas say.
    pub fn check_tlvs(&self, file: &[u8]) -> Result<(), String> {
        let u16_at = |o: usize| file.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        let prot = self.image_end() as usize;
        if self.protect_tlv_size != 0
            && (u16_at(prot) != Some(TLV_PROT_INFO_MAGIC) || u16_at(prot + 2) != Some(self.protect_tlv_size as u16))
        {
            return Err("its protected TLV area is malformed".into());
        }
        let info = prot + self.protect_tlv_size as usize;
        if u16_at(info) != Some(TLV_INFO_MAGIC) {
            return Err("no TLV area after the image (not signed?)".into());
        }
        let total = u16_at(info + 2).unwrap_or(0) as usize;
        if info + total != file.len() {
            return Err(format!("its TLV area ends at {} of {} B", info + total, file.len()));
        }
        Ok(())
    }
}

/// A file of the set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// The application (`ota_0`).
    App,
    /// The second-stage bootloader.
    Bootloader,
    /// The partition table.
    PartitionTable,
    /// `otadata`.
    Otadata,
    /// The in-band update file: the app in its signed envelope.
    FwUpdate,
}

impl Part {
    /// The ROM loader's parts, in the order the flash writes them.
    pub const ALL: [Part; 4] = [Part::Bootloader, Part::PartitionTable, Part::App, Part::Otadata];

    /// From the API's name (the release manifest's `files` key).
    pub fn parse(s: &str) -> Option<Part> {
        Some(match s {
            "app" => Part::App,
            "bootloader" => Part::Bootloader,
            "partition_table" => Part::PartitionTable,
            "otadata" => Part::Otadata,
            "fw_update" => Part::FwUpdate,
            _ => return None,
        })
    }

    /// The API's name.
    pub fn as_str(self) -> &'static str {
        match self {
            Part::App => "app",
            Part::Bootloader => "bootloader",
            Part::PartitionTable => "partition_table",
            Part::Otadata => "otadata",
            Part::FwUpdate => "fw_update",
        }
    }

    /// Flash offset.
    pub fn offset(self) -> u32 {
        match self {
            Part::App | Part::FwUpdate => APP_OFFSET,
            Part::Bootloader => BOOTLOADER_OFFSET,
            Part::PartitionTable => TABLE_OFFSET,
            Part::Otadata => OTADATA_OFFSET,
        }
    }

    fn index(self) -> usize {
        Part::ALL.iter().position(|p| *p == self).unwrap_or(Part::ALL.len())
    }

    /// The app, or the in-band update file that carries one: either starts
    /// a new set.
    fn starts_set(self) -> bool {
        matches!(self, Part::App | Part::FwUpdate)
    }
}

/// What the app is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The zigbee-rs ZRHP NCP for this board.
    Zrhp,
    /// Another application (Espressif's RCP, another NCP firmware).
    Other,
}

impl Kind {
    /// As in the API.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Zrhp => "zrhp",
            Kind::Other => "other",
        }
    }
}

/// A staged file.
pub struct Staged {
    /// Which.
    pub part: Part,
    /// Its bytes.
    pub data: Vec<u8>,
    /// Their SHA-256.
    pub sha256: [u8; 32],
    /// Where it came from.
    pub authenticity: Authenticity,
    /// The release board its statement names.
    pub board: Option<String>,
}

/// The staged app's description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    /// What it is.
    pub kind: Kind,
    /// `esp_app_desc_t.version` (the zigbee-rs NCP's release version).
    pub version: String,
    /// `esp_app_desc_t.project_name`.
    pub project: String,
    /// Its `SYS_GET_INFO.board` (a zigbee-rs NCP for this board).
    pub board: Option<&'static [u8]>,
    /// The flash its ESP image header names (its build's layout), bytes.
    pub flash: Option<u32>,
}

/// Why an upload is refused (`code` for the API).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageError {
    /// API error code.
    pub code: &'static str,
    /// Why.
    pub message: String,
}

fn refuse(code: &'static str, message: impl Into<String>) -> StageError {
    StageError { code, message: message.into() }
}

struct Upload {
    part: Part,
    size: u32,
    data: Vec<u8>,
    sha: Sha256,
    expect: Option<[u8; 32]>,
    provenance: Provenance,
    head: HeadBuf,
    app: Option<AppInfo>,
    /// The in-band update file's envelope header, once in.
    envelope: Option<Envelope>,
    product: Finder<'static>,
    /// One per [`Target::boards`] name.
    boards: Vec<Finder<'static>>,
}

/// The staged set and the upload under way, for one board's H2.
pub struct Staging {
    parts: [Option<Staged>; 5],
    app: Option<AppInfo>,
    envelope: Option<Envelope>,
    upload: Option<Upload>,
    target: &'static Target,
    /// The NCP's flash in bytes (0: unknown): images and tables for more
    /// are refused.
    ncp_flash: u32,
}

impl Default for Staging {
    /// The Thread BR board's.
    fn default() -> Self {
        Self::new(&THREAD_BR)
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The start of an NCP image: its header, for the NCP's chip `want`.
fn chip_header(part: Part, head: &[u8], want: u16, ncp_flash: u32) -> Result<Header, StageError> {
    let h = Header::parse(head).map_err(|e| refuse("unsupported", format!("{}: {e}", part.as_str())))?;
    // An image built for more flash than the NCP has: its NCP would keep
    // its Zigbee stack off (layout mismatch).
    if let Some(built) = espimage::flash_size_bytes(h.flash_size)
        && ncp_flash != 0
        && built > ncp_flash
    {
        return Err(refuse(
            "unsupported",
            format!(
                "{}: built for {} MB of flash, the NCP has {} MB: choose the image for its flash",
                part.as_str(),
                built / MB,
                ncp_flash / MB
            ),
        ));
    }
    if h.chip != want {
        return Err(refuse(
            "unsupported",
            format!(
                "{}: an image for {} (chip id {}), the NCP is an {}",
                part.as_str(),
                espimage::chip::name(h.chip),
                h.chip,
                espimage::chip::name(want)
            ),
        ));
    }
    Ok(h)
}

impl Staging {
    /// Nothing staged, for `target`'s H2.
    pub fn new(target: &'static Target) -> Self {
        Self { parts: Default::default(), app: None, envelope: None, upload: None, target, ncp_flash: 0 }
    }

    /// The NCP's flash size (`SYS_GET_INFO.flash_size`; 0: unknown): an
    /// image or partition table for more flash is refused from now on.
    pub fn set_ncp_flash(&mut self, flash_size: u32) {
        self.ncp_flash = flash_size;
    }

    /// [`Staging::set_ncp_flash`]'s value.
    pub fn ncp_flash(&self) -> u32 {
        self.ncp_flash
    }

    /// The board this staging is for.
    pub fn target(&self) -> &'static Target {
        self.target
    }

    /// A refusal drops the whole set (module docs).
    fn dropping<T>(&mut self, r: Result<T, StageError>) -> Result<T, StageError> {
        r.map_err(|e| {
            let had = self.parts.iter().any(Option::is_some);
            self.clear();
            if had { StageError { message: format!("{}; the staged files dropped: upload the set again, the app first", e.message), ..e } } else { e }
        })
    }

    /// Starts the upload of `part` (`size` bytes, `expect`: its SHA-256);
    /// `app_max`: the H2's `ota_0`. An app starts a new set. A local
    /// upload: [`Staging::begin_with`] takes a release statement.
    pub fn begin(&mut self, part: Part, size: u32, expect: Option<[u8; 32]>, app_max: u32) -> Result<(), StageError> {
        self.begin_with(part, size, expect, app_max, Provenance::LOCAL)
    }

    /// [`Staging::begin`] with the upload's checked release statement
    /// ([`crate::provenance::from_request`] with [`expect`]): the file must
    /// be the one it names.
    pub fn begin_with(
        &mut self,
        part: Part,
        size: u32,
        expect: Option<[u8; 32]>,
        app_max: u32,
        provenance: Provenance,
    ) -> Result<(), StageError> {
        let r = self.try_begin(part, size, expect, app_max, provenance);
        self.dropping(r)
    }

    fn try_begin(
        &mut self,
        part: Part,
        size: u32,
        expect: Option<[u8; 32]>,
        app_max: u32,
        provenance: Provenance,
    ) -> Result<(), StageError> {
        if provenance.statement().is_some_and(|s| s.role != part.as_str()) {
            return Err(refuse("verification_failed", format!("the release statement is for the {} file, not the {}", provenance.statement().map_or("", |s| s.role.as_str()), part.as_str())));
        }
        let (min, max) = match part {
            Part::App => (espimage::HEAD_LEN as u32, app_max),
            Part::FwUpdate => ((ENVELOPE_HEADER + espimage::HEAD_LEN) as u32, app_max + ENVELOPE_HEADER as u32 + TLV_MAX),
            Part::Bootloader => (24, TABLE_OFFSET),
            Part::PartitionTable => (32, TABLE_SIZE),
            Part::Otadata => (OTADATA_SIZE, OTADATA_SIZE),
        };
        if size < min || size > max {
            // A file larger than the H2's whole app slot is most likely a
            // release's whole-flash image (`…-merged.bin`, 4 MiB).
            let hint = if part.starts_set() && size > max { MERGED_HINT } else { "" };
            return Err(refuse(
                if size > max { "too_large" } else { "invalid_value" },
                format!("{} of {size} B: {min} to {max} bytes{hint}", part.as_str()),
            ));
        }
        self.upload = None;
        if part.starts_set() {
            self.parts = Default::default();
            self.app = None;
            self.envelope = None;
        } else if self.parts[Part::App.index()].is_none() {
            return Err(refuse("invalid_state", "upload the app first: it starts a new set of files"));
        }
        let mut data = Vec::new();
        data.try_reserve_exact(size as usize)
            .map_err(|_| refuse("no_space", format!("no {size} B of RAM free for the {}", part.as_str())))?;
        self.upload = Some(Upload {
            part,
            size,
            data,
            sha: Sha256::new(),
            expect,
            provenance,
            head: HeadBuf::default(),
            app: None,
            envelope: None,
            product: Finder::new(NCP_PRODUCT),
            boards: self.target.boards.iter().map(|b| Finder::new(b)).collect(),
        });
        Ok(())
    }

    /// The bytes at `offset`; the bytes received so far.
    pub fn chunk(&mut self, offset: u64, bytes: &[u8]) -> Result<u32, StageError> {
        let r = self.try_chunk(offset, bytes);
        self.dropping(r)
    }

    fn try_chunk(&mut self, offset: u64, bytes: &[u8]) -> Result<u32, StageError> {
        let up = self.upload.as_mut().ok_or_else(|| refuse("not_found", "no upload in progress (ncp/update/begin)"))?;
        if offset != up.data.len() as u64 {
            return Err(refuse("invalid_value", format!("offset {offset}: expected {}", up.data.len())));
        }
        if bytes.is_empty() || up.data.len() + bytes.len() > up.size as usize {
            return Err(refuse("invalid_value", format!("chunk of {} B at {offset} of {}", bytes.len(), up.size)));
        }
        let (chip, ncp_flash) = (self.target.chip, self.ncp_flash);
        if let Err(e) = Self::check_start(up, bytes, chip, ncp_flash) {
            self.upload = None;
            return Err(StageError { message: format!("{} (upload aborted)", e.message), ..e });
        }
        up.product.feed(bytes);
        for b in &mut up.boards {
            b.feed(bytes);
        }
        up.sha.update(bytes);
        up.data.extend_from_slice(bytes);
        if up.part == Part::FwUpdate
            && let Err(e) = Self::check_envelope(up, chip, ncp_flash)
        {
            self.upload = None;
            return Err(StageError { message: format!("{} (upload aborted)", e.message), ..e });
        }
        Ok(up.data.len() as u32)
    }

    /// An image's start, once its header is in.
    fn check_start(up: &mut Upload, bytes: &[u8], chip: u16, ncp_flash: u32) -> Result<(), StageError> {
        let was = up.head.bytes().len();
        let needs = match up.part {
            Part::App => espimage::HEAD_LEN,
            Part::Bootloader => 24,
            _ => return Ok(()),
        };
        if was >= needs {
            return Ok(());
        }
        up.head.feed(bytes);
        let have = up.head.bytes().len();
        if have < needs && have < up.size as usize {
            return Ok(());
        }
        let h = chip_header(up.part, up.head.bytes(), chip, ncp_flash)?;
        match (up.part, h.app) {
            (Part::App, Some(app)) => {
                let project = app.project.as_str().to_string();
                let kind = if project == NCP_PROJECT { Kind::Zrhp } else { Kind::Other };
                up.app = Some(AppInfo { kind, version: app.version.as_str().to_string(), project, board: None, flash: espimage::flash_size_bytes(h.flash_size) });
                Ok(())
            }
            (Part::App, None) => Err(refuse(
                "unsupported",
                format!("app: an ESP image without an application description (a bootloader?){MERGED_HINT}"),
            )),
            (_, Some(app)) => Err(refuse(
                "unsupported",
                format!("bootloader: an application ({} {}), not a bootloader", app.project.as_str(), app.version.as_str()),
            )),
            (_, None) => Ok(()),
        }
    }

    /// The in-band update file's start, once its bytes are in: its envelope
    /// header, then its ESP image's (as an app's).
    fn check_envelope(up: &mut Upload, chip: u16, ncp_flash: u32) -> Result<(), StageError> {
        let not = || {
            refuse(
                "unsupported",
                "fw_update: not a signed MCUboot envelope (choose the release's …-fw-signed.bin file; an …-app.bin goes up as the app)",
            )
        };
        if up.envelope.is_none() {
            if up.data.len() < ENVELOPE_HEADER {
                return Ok(());
            }
            let e = Envelope::parse(&up.data).ok_or_else(not)?;
            if e.image_end().saturating_add(e.protect_tlv_size).saturating_add(4) > up.size {
                return Err(refuse("invalid_value", format!("fw_update: its header says {} B of image, the file has {} B", e.img_size, up.size)));
            }
            up.envelope = Some(e);
        }
        let Some(e) = up.envelope else { return Ok(()) };
        if up.app.is_some() {
            return Ok(());
        }
        let start = e.hdr_size as usize;
        let have = up.data.len().saturating_sub(start);
        if have < espimage::HEAD_LEN && have < e.img_size as usize {
            return Ok(());
        }
        let head = &up.data[start..start + have.min(espimage::HEAD_LEN)];
        let h = chip_header(Part::FwUpdate, head, chip, ncp_flash)?;
        let app = h.app.ok_or_else(|| refuse("unsupported", "fw_update: its ESP image has no application description"))?;
        let project = app.project.as_str().to_string();
        let kind = if project == NCP_PROJECT { Kind::Zrhp } else { Kind::Other };
        up.app = Some(AppInfo { kind, version: app.version.as_str().to_string(), project, board: None, flash: espimage::flash_size_bytes(h.flash_size) });
        Ok(())
    }

    /// Ends the upload: the whole file checked and staged; the part.
    pub fn end(&mut self) -> Result<Part, StageError> {
        let r = self.try_end();
        self.dropping(r)
    }

    fn try_end(&mut self) -> Result<Part, StageError> {
        let up = self.upload.take().ok_or_else(|| refuse("not_found", "no upload in progress (ncp/update/begin)"))?;
        let part = up.part;
        if up.data.len() != up.size as usize {
            return Err(refuse("invalid_value", format!("{} of {} B received (upload aborted)", up.data.len(), up.size)));
        }
        let sha256: [u8; 32] = up.sha.finalize().into();
        if up.expect.is_some_and(|e| e != sha256) {
            return Err(refuse("verification_failed", "SHA-256 of the upload differs (upload aborted)"));
        }
        let board = up.provenance.statement().map(|s| s.board.clone());
        let authenticity = up
            .provenance
            .finish(up.size, &sha256)
            .map_err(|e| refuse("verification_failed", format!("{e} (upload aborted)")))?;
        match part {
            Part::App | Part::FwUpdate => {
                let mut app = up.app.ok_or_else(|| refuse("unsupported", format!("{}: not an ESP image", part.as_str())))?;
                if app.kind == Kind::Zrhp && !up.product.found() {
                    app.kind = Kind::Other;
                }
                app.board = self.target.boards.iter().zip(&up.boards).find(|(_, f)| f.found()).map(|(b, _)| *b);
                if app.kind == Kind::Zrhp && app.board.is_none() {
                    return Err(refuse(
                        "unsupported",
                        format!(
                            "a zigbee-rs NCP {} for another board, not {} ({}): it would not talk to its host over this board's \
                             link (upload aborted)",
                            app.version,
                            self.target.name,
                            String::from_utf8_lossy(self.target.boards[0])
                        ),
                    ));
                }
                if part == Part::FwUpdate {
                    let e = up.envelope.ok_or_else(|| refuse("unsupported", "fw_update: not a signed MCUboot envelope"))?;
                    if app.kind != Kind::Zrhp {
                        return Err(refuse(
                            "unsupported",
                            format!("fw_update: {} {} is not a zigbee-rs NCP: only one takes FW_* (upload aborted)", app.project, app.version),
                        ));
                    }
                    e.check_tlvs(&up.data).map_err(|m| refuse("unsupported", format!("fw_update: {m} (upload aborted)")))?;
                    if !app.version.starts_with(&e.version_text()) {
                        return Err(refuse(
                            "unsupported",
                            format!(
                                "fw_update: the envelope says {} and its image {}: not one release (upload aborted)",
                                e.version_text(),
                                app.version
                            ),
                        ));
                    }
                    self.envelope = Some(e);
                }
                self.app = Some(app);
            }
            Part::PartitionTable => {
                let end = partitions::entries(&up.data).into_iter().flatten().map(|e| e.offset.saturating_add(e.size)).max().unwrap_or(0);
                if self.ncp_flash != 0 && end > self.ncp_flash {
                    return Err(refuse(
                        "unsupported",
                        format!(
                            "partition_table: it ends at {} KiB, the NCP has {} MB of flash: choose the table of the image for its flash \
                             (upload aborted)",
                            end / 1024,
                            self.ncp_flash / MB
                        ),
                    ));
                }
                let ota = partitions::find(&up.data, 1, 0);
                let ota0 = partitions::find(&up.data, 0, 0x10);
                let app_len = self.parts[Part::App.index()].as_ref().map_or(0, |s| s.data.len() as u32);
                match (ota, ota0) {
                    (Some(o), Some(a)) if o.offset == OTADATA_OFFSET && a.offset == APP_OFFSET && a.size >= app_len => {}
                    (Some(_), Some(a)) if a.offset == APP_OFFSET && a.size < app_len => {
                        return Err(refuse("too_large", format!("its ota_0 ({} B) is smaller than the app ({app_len} B)", a.size)));
                    }
                    _ => {
                        return Err(refuse(
                            "unsupported",
                            "not a partition table of the zigbee-rs H2 NCP layout (otadata at 0x9000, ota_0 at 0x10000) (upload aborted)",
                        ));
                    }
                }
            }
            Part::Bootloader | Part::Otadata => {}
        }
        self.parts[part.index()] = Some(Staged { part, data: up.data, sha256, authenticity, board });
        Ok(part)
    }

    /// Drops the upload under way and the staged set (a client that gives
    /// up on a set leaves nothing of it to flash).
    pub fn abort(&mut self) {
        self.clear();
    }

    /// Drops everything (the board stays).
    pub fn clear(&mut self) {
        let flash = self.ncp_flash;
        *self = Staging::new(self.target);
        self.ncp_flash = flash;
    }

    /// The upload under way: part, received, size.
    pub fn uploading(&self) -> Option<(Part, u32, u32)> {
        self.upload.as_ref().map(|u| (u.part, u.data.len() as u32, u.size))
    }

    /// A staged part.
    pub fn get(&self, part: Part) -> Option<&Staged> {
        self.parts[part.index()].as_ref()
    }

    /// The staged app's description (the app's, or the in-band update
    /// file's image).
    pub fn app(&self) -> Option<&AppInfo> {
        self.app.as_ref().filter(|_| self.get(Part::App).is_some() || self.get(Part::FwUpdate).is_some())
    }

    /// The flash the staged partition table is laid out for: its end
    /// rounded up to a power of two, bytes.
    pub fn table_flash(&self) -> Option<u32> {
        let end = partitions::entries(&self.get(Part::PartitionTable)?.data)?.map(|e| e.offset.saturating_add(e.size)).max()?;
        Some(end.max(MB).next_power_of_two())
    }

    /// Whether this staged set may go onto an NCP with `flash` bytes of
    /// flash (0: unknown) whose running firmware does not fit it
    /// (`fault`: the layout mismatch of [`hub_coord::NcpFault`]), over
    /// `FW_*` (`rom` false) or through the ROM loader. An image or table
    /// laid out for more flash than the NCP reports never goes. The fault
    /// is a layout change: it needs the bootloader and the partition table
    /// with the app (`FW_*` writes into the running layout's slot, and an
    /// app alone keeps the old table). The reported size is the chip's
    /// (JEDEC), not the running layout's, which the NCP does not report:
    /// a 4 MB image on an 8 or 16 MB chip runs as it does on a 4 MB one,
    /// so a smaller image than the chip is no layout change. A staged
    /// table must be the app's layout.
    pub fn layout_check(&self, flash: u32, fault: bool, rom: bool) -> Result<(), StageError> {
        let image = self.app().and_then(|a| a.flash);
        let mb = |b: u32| b / MB;
        if let (Some(t), Some(f)) = (self.table_flash(), image)
            && t != f
        {
            return Err(refuse("ncp_layout_mismatch", format!("the partition table is laid out for {} MB, the app for {} MB", mb(t), mb(f))));
        }
        if let Some(f) = image.or(self.table_flash())
            && flash != 0
            && f > flash
        {
            return Err(refuse("ncp_layout_mismatch", format!("the image is built for {} MB of flash, the radio has {} MB", mb(f), mb(flash))));
        }
        let change = fault.then(|| format!("the radio's running firmware does not fit its {} MB of flash", mb(flash)));
        let Some(why) = change else { return Ok(()) };
        if !rom {
            return Err(refuse(
                "ncp_layout_mismatch",
                format!(
                    "{why}: FW_* writes into the running layout; install the whole image set for its flash through the ROM \
                     loader (the release's merged image, or its bootloader, partition table and app)"
                ),
            ));
        }
        if self.get(Part::Bootloader).is_none() || self.get(Part::PartitionTable).is_none() {
            return Err(refuse(
                "ncp_layout_mismatch",
                format!("{why}: the layout changes, so the bootloader and the partition table go with the app (the release's merged image, or all its parts)"),
            ));
        }
        Ok(())
    }

    /// The staged in-band update file and its envelope header.
    pub fn fw_update(&self) -> Option<(&Staged, Envelope)> {
        Some((self.get(Part::FwUpdate)?, self.envelope?))
    }

    /// The staged parts, the in-band update file last.
    fn staged(&self) -> impl Iterator<Item = &Staged> {
        Part::ALL.iter().chain([Part::FwUpdate].iter()).filter_map(|p| self.get(*p))
    }

    /// The staged set for the API (`None`: no app staged).
    pub fn image_json(&self) -> J {
        let Some(app) = self.app() else { return J::Null };
        let Some(s) = self.get(Part::App).or_else(|| self.get(Part::FwUpdate)) else { return J::Null };
        let mut parts = serde_json::Map::new();
        for p in Part::ALL.iter().chain([Part::FwUpdate].iter()) {
            if let Some(s) = self.get(*p) {
                let mut j = json!({"size": s.data.len(), "sha256": hex(&s.sha256), "offset": p.offset()});
                crate::provenance::add(&mut j, &s.authenticity);
                parts.insert(p.as_str().into(), j);
            }
        }
        let set = crate::provenance::weakest(self.staged().map(|s| &s.authenticity));
        let mut out = json!({
            "kind": app.kind.as_str(),
            "fw": (app.kind == Kind::Zrhp).then_some(&app.version),
            "app_version": app.version,
            "project": app.project,
            "chip": espimage::chip::name(self.target.chip),
            "board": app.board.filter(|_| app.kind == Kind::Zrhp).map(|b| String::from_utf8_lossy(b).into_owned()),
            "size": s.data.len(),
            "sha256": hex(&s.sha256),
            "parts": parts,
        });
        if let Some((_, e)) = self.fw_update() {
            out["format"] = "fw_update".into();
            out["version_word"] = format!("0x{:08X}", e.version_word()).into();
        }
        crate::provenance::add(&mut out, &set);
        out
    }

    /// The staged set's authenticity (its weakest part's).
    pub fn authenticity(&self) -> Option<Authenticity> {
        self.app()?;
        Some(crate::provenance::weakest(self.staged().map(|s| &s.authenticity)))
    }

    /// The regions the flash writes, in order: `(part, offset, bytes,
    /// only when changed)`; otadata blank unless uploaded. Empty without an
    /// app.
    pub fn regions<'a>(&'a self, blank_otadata: &'a [u8]) -> Vec<(Part, u32, &'a [u8], bool)> {
        // The in-band update file through the ROM loader (recovery): its
        // ESP image is the app.
        if let Some((s, e)) = self.fw_update() {
            let image = &s.data[e.hdr_size as usize..e.image_end() as usize];
            return vec![(Part::App, APP_OFFSET, image, false), (Part::Otadata, OTADATA_OFFSET, blank_otadata, false)];
        }
        if self.get(Part::App).is_none() {
            return Vec::new();
        }
        Part::ALL
            .iter()
            .filter_map(|&p| match (p, self.get(p)) {
                (Part::Otadata, None) => Some((p, p.offset(), blank_otadata, false)),
                (_, None) => None,
                (Part::Bootloader | Part::PartitionTable, Some(s)) => Some((p, p.offset(), &s.data[..], true)),
                (_, Some(s)) => Some((p, p.offset(), &s.data[..], false)),
            })
            .collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use hub_core::espimage::{APP_DESC_MAGIC, MAGIC};

    /// The release of [`statement`]'s files.
    pub(crate) const RELEASE: &str = "ncp-v0.1.8";

    /// The parts of `board`'s image set, each with a statement of the
    /// release given, or none; the app first.
    pub(crate) fn set_of(board: &str, parts: &[(Part, Option<&str>)]) -> Staging {
        let two = board != RELEASE_BOARD;
        let mut s = Staging::default();
        for (part, tag) in parts {
            let mut data = match part {
                Part::App => br_ncp(20_000),
                Part::PartitionTable => table(if two { 0xE_0000 } else { 0x1E_0000 }),
                _ => {
                    let mut b = image(chip::ESP32H2, "", "", &[], 3000);
                    b[32..36].fill(0);
                    b
                }
            };
            match part {
                Part::PartitionTable if two => data[64 + 4..64 + 8].copy_from_slice(&0x1D_0000u32.to_le_bytes()),
                Part::PartitionTable => {}
                _ if two => data[3] = 0x1F,
                _ => {}
            }
            match tag {
                Some(t) => signed_upload(&mut s, *part, &data, &statement_of(*part, board, &data, t)).unwrap(),
                None => upload(&mut s, *part, &data).unwrap(),
            };
        }
        s
    }

    fn image(chip: u16, project: &str, version: &str, extra: &[&[u8]], len: usize) -> Vec<u8> {
        let mut b: Vec<u8> = (0..len).map(|i| (i % 253) as u8).collect();
        b[..0x100].fill(0);
        b[0] = MAGIC;
        b[1] = 4;
        b[3] = 0x2F;
        b[12..14].copy_from_slice(&chip.to_le_bytes());
        b[32..36].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
        b[48..48 + version.len()].copy_from_slice(version.as_bytes());
        b[80..80 + project.len()].copy_from_slice(project.as_bytes());
        let mut at = 5000;
        for e in extra {
            b[at..at + e.len()].copy_from_slice(e);
            at += e.len() + 7;
        }
        b
    }

    fn br_ncp(len: usize) -> Vec<u8> {
        image(chip::ESP32H2, NCP_PROJECT, "0.1.6", &[b"0.1.6esp-thread-br-zigbee-gwzigbee-rs-ncp"], len)
    }

    fn upload(s: &mut Staging, part: Part, data: &[u8]) -> Result<Part, StageError> {
        s.begin(part, data.len() as u32, Some(Sha256::digest(data).into()), 0x1E_0000)?;
        for (n, c) in data.chunks(4096).enumerate() {
            s.chunk((n * 4096) as u64, c)?;
        }
        s.end()
    }

    fn table(ota0: u32) -> Vec<u8> {
        let mut t = vec![0xFFu8; TABLE_SIZE as usize];
        for (i, (ty, sub, off, size)) in [(1u8, 0u8, 0x9000u32, 0x2000u32), (0, 0x10, 0x10000, ota0), (1, 6, 0x3D_0000, 0x3_0000)].iter().enumerate() {
            let e = &mut t[i * 32..i * 32 + 32];
            e[..2].copy_from_slice(&[0xAA, 0x50]);
            e[2] = *ty;
            e[3] = *sub;
            e[4..8].copy_from_slice(&off.to_le_bytes());
            e[8..12].copy_from_slice(&size.to_le_bytes());
            e[12..32].fill(0);
        }
        t
    }

    /// A release statement of `data` as `part` of `board`, signed with a throwaway key of this test.
    fn statement(part: Part, board: &str, data: &[u8]) -> (String, Vec<u8>, [u8; 32]) {
        statement_of(part, board, data, RELEASE)
    }

    fn statement_of(part: Part, board: &str, data: &[u8], tag: &str) -> (String, Vec<u8>, [u8; 32]) {
        use base64::Engine;
        let kp = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([0x42; 32]));
        let s = hub_update::statement::Statement {
            repository: hub_update::release::NCP_REPO.into(),
            tag: tag.into(),
            board: board.into(),
            role: part.as_str().into(),
            name: format!("zrhp-ncp-h2-br-0.1.8-{}.bin", part.as_str()),
            size: data.len() as u32,
            sha256: Sha256::digest(data).into(),
        };
        let sig = json!({
            "alg": "ed25519",
            "key_id": hex(&hub_update::release::key_id(&kp.pk)),
            "signature": base64::engine::general_purpose::STANDARD.encode(*kp.sk.sign(s.text(), None)),
        });
        (s.text(), sig.to_string().into_bytes(), *kp.pk)
    }

    fn signed_upload(s: &mut Staging, part: Part, data: &[u8], stmt: &(String, Vec<u8>, [u8; 32])) -> Result<Part, StageError> {
        let prov = Provenance::check(&stmt.0, &stmt.1, &[stmt.2], &expect(), data.len() as u32, None)
            .map_err(|e| refuse("verification_failed", e))?;
        s.begin_with(part, data.len() as u32, None, 0x1E_0000, prov)?;
        for (n, c) in data.chunks(4096).enumerate() {
            s.chunk((n * 4096) as u64, c)?;
        }
        s.end()
    }

    #[test]
    fn a_release_statement_verifies_each_part_and_the_set() {
        let mut s = Staging::default();
        let app = br_ncp(20_000);
        assert_eq!(signed_upload(&mut s, Part::App, &app, &statement(Part::App, RELEASE_BOARD, &app)), Ok(Part::App));
        let j = s.image_json();
        assert_eq!((j["authenticity"].as_str(), j["release"].as_str()), (Some("verified"), Some("ncp-v0.1.8")));
        // A local otadata in the set: the set is only as good as it.
        let ota = vec![0xFFu8; OTADATA_SIZE as usize];
        assert_eq!(upload(&mut s, Part::Otadata, &ota), Ok(Part::Otadata));
        let j = s.image_json();
        assert_eq!(j["parts"]["app"]["authenticity"], "verified");
        assert_eq!(j["parts"]["otadata"]["authenticity"], "unauthenticated");
        assert_eq!(j["authenticity"], "unauthenticated");
        assert_eq!(s.authenticity().unwrap().as_str(), "unauthenticated");
    }

    #[test]
    fn a_statement_of_another_file_board_or_role_refuses_the_upload() {
        let app = br_ncp(20_000);
        // The H2 DevKit's build: refused before anything is staged.
        assert!(signed_upload(&mut Staging::default(), Part::App, &app, &statement(Part::App, "esp32h2-devkit-ncp", &app)).is_err());
        // The app's statement for the otadata upload.
        let mut s = Staging::default();
        upload(&mut s, Part::App, &app).unwrap();
        let ota = vec![0xFFu8; OTADATA_SIZE as usize];
        let wrong_role = statement(Part::App, RELEASE_BOARD, &ota);
        let prov = Provenance::check(&wrong_role.0, &wrong_role.1, &[wrong_role.2], &expect(), ota.len() as u32, None).unwrap();
        assert_eq!(s.begin_with(Part::Otadata, ota.len() as u32, None, 0x1E_0000, prov).unwrap_err().code, "verification_failed");
        // Another image of the same size under a statement: refused at the end, nothing staged.
        let mut s = Staging::default();
        let mut other = app.clone();
        other[19_999] ^= 1;
        let e = signed_upload(&mut s, Part::App, &other, &statement(Part::App, RELEASE_BOARD, &app)).unwrap_err();
        assert_eq!(e.code, "verification_failed");
        assert!(s.get(Part::App).is_none());
    }

    /// The ZBBridge-PR2's hub takes its own build (RTS/CTS on GPIO11/12)
    /// and the older PR2 builds named as the Thread BR board's; the Thread
    /// BR board's hub refuses the PR2 build. Release statements name each
    /// board's release board.
    #[test]
    fn each_board_takes_its_own_ncp_build() {
        let pr2 = image(chip::ESP32H2, NCP_PROJECT, "0.2.0", &[b"0.2.0sonoff-zbbridge-pr2zigbee-rs-ncp"], 20_000);
        let mut s = Staging::new(&ZBBRIDGE_PR2);
        assert_eq!(upload(&mut s, Part::App, &pr2), Ok(Part::App));
        assert_eq!(s.image_json()["board"], "sonoff-zbbridge-pr2");
        let mut s = Staging::new(&ZBBRIDGE_PR2);
        assert_eq!(upload(&mut s, Part::App, &br_ncp(20_000)), Ok(Part::App));
        assert_eq!(s.image_json()["board"], "esp-thread-br-zigbee-gw");
        s.clear();
        assert_eq!(s.target(), &ZBBRIDGE_PR2, "the board stays");

        let e = upload(&mut Staging::default(), Part::App, &pr2).unwrap_err();
        assert_eq!(e.code, "unsupported");
        assert!(e.message.contains("the Thread BR board's H2"), "{}", e.message);

        let stmt = statement(Part::App, ZBBRIDGE_PR2.release_board, &pr2);
        assert!(Provenance::check(&stmt.0, &stmt.1, &[stmt.2], &expect_for(&ZBBRIDGE_PR2), pr2.len() as u32, None).is_ok());
        assert!(Provenance::check(&stmt.0, &stmt.1, &[stmt.2], &expect(), pr2.len() as u32, None).is_err());
        let br = statement(Part::App, RELEASE_BOARD, &pr2);
        assert!(Provenance::check(&br.0, &br.1, &[br.2], &expect_for(&ZBBRIDGE_PR2), pr2.len() as u32, None).is_err());
    }

    #[test]
    fn the_image_follows_the_ncps_flash() {
        let mb = 1 << 20;
        assert_eq!(THREAD_BR.release_board_for(4 * mb), Some(RELEASE_BOARD));
        assert_eq!(THREAD_BR.release_board_for(16 * mb), Some(RELEASE_BOARD));
        assert_eq!(THREAD_BR.release_board_for(2 * mb), Some(RELEASE_BOARD_2MB));
        assert_eq!(THREAD_BR.release_board_for(0), Some(RELEASE_BOARD), "unknown: the usual one");
        assert_eq!(THREAD_BR.release_board_for(mb), None);
        assert_eq!(ZBBRIDGE_PR2.release_board_for(2 * mb), Some("sonoff-zbbridge-pr2-h2-ncp"));
        assert_eq!(H2_DEVKIT.release_board_for(2 * mb), None);
        // A statement of either Thread BR image is the board's.
        let app = br_ncp(20_000);
        for board in [RELEASE_BOARD, RELEASE_BOARD_2MB] {
            let st = statement(Part::App, board, &app);
            assert!(Provenance::check(&st.0, &st.1, &[st.2], &expect(), app.len() as u32, None).is_ok(), "{board}");
        }
    }

    /// A 4 MB build on a 2 MB H2 keeps its Zigbee stack off: neither its
    /// app, its in-band file nor its partition table goes up.
    #[test]
    fn an_image_for_more_flash_than_the_ncp_has_is_refused() {
        let mut s = Staging::default();
        s.set_ncp_flash(2 << 20);
        let e = upload(&mut s, Part::App, &br_ncp(20_000)).unwrap_err();
        assert_eq!(e.code, "unsupported");
        assert!(e.message.contains("built for 4 MB of flash, the NCP has 2 MB"), "{}", e.message);
        let mut two = br_ncp(20_000);
        two[3] = 0x1F;
        assert_eq!(upload(&mut s, Part::App, &two), Ok(Part::App));
        let e = upload(&mut s, Part::PartitionTable, &table(0x1E_0000)).unwrap_err();
        assert!(e.message.contains("the NCP has 2 MB"), "{}", e.message);
        // The 2 MB layout's table (zbnv ends at 2 MB) is taken (a refusal
        // drops the set: the app first again).
        assert_eq!(upload(&mut s, Part::App, &two), Ok(Part::App));
        let mut t = table(0xE_0000);
        t[64 + 4..64 + 8].copy_from_slice(&0x1D_0000u32.to_le_bytes());
        assert_eq!(upload(&mut s, Part::PartitionTable, &t), Ok(Part::PartitionTable));
        // On a 4 MB H2 the 4 MB build goes up.
        let mut s = Staging::default();
        s.set_ncp_flash(4 << 20);
        assert_eq!(upload(&mut s, Part::App, &br_ncp(20_000)), Ok(Part::App));
    }

    /// The 2 MB build's parts: app, bootloader, table (zbnv ending at 2 MB).
    fn two_mb_set(s: &mut Staging, with: &[Part]) {
        let mut app = br_ncp(20_000);
        app[3] = 0x1F;
        upload(s, Part::App, &app).unwrap();
        if with.contains(&Part::Bootloader) {
            let mut boot = image(chip::ESP32H2, "", "", &[], 3000);
            boot[32..36].fill(0);
            boot[3] = 0x1F;
            upload(s, Part::Bootloader, &boot).unwrap();
        }
        if with.contains(&Part::PartitionTable) {
            let mut t = table(0xE_0000);
            t[64 + 4..64 + 8].copy_from_slice(&0x1D_0000u32.to_le_bytes());
            upload(s, Part::PartitionTable, &t).unwrap();
        }
    }

    /// The NCP reports its chip's flash (JEDEC), not the running layout's:
    /// the 4 MB release image on an 8 or 16 MB H2 or C6 is no layout
    /// change and goes over FW_* (and as an app alone); on a 2 MB one it
    /// does not fit and goes nowhere.
    #[test]
    fn an_image_for_less_flash_than_the_chip_is_no_layout_change() {
        let mut four = Staging::default();
        upload(&mut four, Part::App, &br_ncp(20_000)).unwrap();
        for flash in [4 << 20, 8 << 20, 16 << 20] {
            for rom in [false, true] {
                assert_eq!(four.layout_check(flash, false, rom), Ok(()), "{} MB, rom {rom}", flash >> 20);
            }
        }
        for rom in [false, true] {
            let e = four.layout_check(2 << 20, false, rom).unwrap_err();
            assert_eq!(e.code, "ncp_layout_mismatch");
            assert!(e.message.contains("built for 4 MB of flash, the radio has 2 MB"), "{}", e.message);
        }
    }

    /// A layout change (the radio's firmware does not fit its flash) goes
    /// only through the ROM loader with the bootloader and the partition
    /// table; never over FW_* and never as an app under the old table.
    #[test]
    fn a_layout_change_needs_the_whole_set_through_the_rom_loader() {
        const MB2: u32 = 2 << 20;
        const MB4: u32 = 4 << 20;
        let mut app_only = Staging::default();
        two_mb_set(&mut app_only, &[]);
        let mut whole = Staging::default();
        two_mb_set(&mut whole, &[Part::Bootloader, Part::PartitionTable]);
        // A 2 MB H2 running the 4 MB build (layout mismatch).
        for rom in [false, true] {
            let e = app_only.layout_check(MB2, true, rom).unwrap_err();
            assert_eq!(e.code, "ncp_layout_mismatch");
        }
        assert!(whole.layout_check(MB2, true, false).unwrap_err().message.contains("FW_*"));
        assert_eq!(whole.layout_check(MB2, true, true), Ok(()));
        // No otadata in the set (the release mirror publishes none): the hub writes a blank one.
        static BLANK: [u8; 0x2000] = [0xFF; 0x2000];
        assert!(whole.regions(&BLANK).iter().any(|(p, off, d, _)| *p == Part::Otadata && *off == 0x9000 && d.len() == 0x2000));
        // A 4 MB H2: the 2 MB build fits it (its running layout is not reported, only the chip's size).
        assert_eq!(app_only.layout_check(MB4, false, false), Ok(()));
        assert_eq!(whole.layout_check(MB4, false, true), Ok(()));
        // The same layout: the app alone, over either path.
        assert_eq!(app_only.layout_check(MB2, false, true), Ok(()));
        assert_eq!(app_only.layout_check(MB2, false, false), Ok(()));
        assert_eq!(app_only.layout_check(0, false, true), Ok(()), "unknown flash: nothing refused");
        // A table of another layout than the app's.
        let mut mixed = Staging::default();
        upload(&mut mixed, Part::App, &br_ncp(20_000)).unwrap();
        let mut t = table(0xE_0000);
        t[64 + 4..64 + 8].copy_from_slice(&0x1D_0000u32.to_le_bytes());
        upload(&mut mixed, Part::PartitionTable, &t).unwrap();
        assert!(mixed.layout_check(MB4, false, true).unwrap_err().message.contains("laid out for 2 MB, the app for 4 MB"));
    }

    #[test]
    fn the_br_ncp_app_is_staged_with_blank_otadata() {
        let mut s = Staging::default();
        let app = br_ncp(20_000);
        assert_eq!(upload(&mut s, Part::App, &app), Ok(Part::App));
        let info = s.app().unwrap();
        assert_eq!((info.kind, info.version.as_str()), (Kind::Zrhp, "0.1.6"));
        let j = s.image_json();
        assert_eq!((j["kind"].as_str(), j["fw"].as_str(), j["board"].as_str()), (Some("zrhp"), Some("0.1.6"), Some("esp-thread-br-zigbee-gw")));
        static BLANK: [u8; 0x2000] = [0xFF; 0x2000];
        let r = s.regions(&BLANK);
        let order: Vec<_> = r.iter().map(|(p, off, d, changed)| (*p, *off, d.len(), *changed)).collect();
        assert_eq!(order, vec![(Part::App, 0x10000, 20_000, false), (Part::Otadata, 0x9000, 0x2000, false)]);
    }

    /// The S3's H2 update: its state, with the staged set's image, is
    /// stored as it starts and read back after the restart (the network
    /// kept and its restore), within what `select::stored_json` reads.
    #[test]
    fn the_h2_updates_state_reads_back_after_the_restart() {
        use crate::backend::select;
        let mut s = Staging::default();
        upload(&mut s, Part::App, &br_ncp(20_000)).unwrap();
        let mut boot = image(chip::ESP32H2, "", "", &[], 3000);
        boot[32..36].fill(0);
        upload(&mut s, Part::Bootloader, &boot).unwrap();
        let image = s.image_json();
        assert!(image["parts"]["app"].is_object());
        // As firmware/hub/src/ncpflash.rs starts a flash, then marks it
        // flashed with the network to restore.
        let epid = "dddddddddddddddd".to_string();
        let mut st = select::flashing_state(&image, Some(epid.clone()), select::restore_at_start(true, true, false));
        st["flasher"] = "esp-rom".into();
        st["attempts"] = 0.into();
        assert_eq!(select::stored_json(&st.to_string()), st, "as the flash starts");
        st["phase"] = "flashed".into();
        st["restore"] = select::restore_after_flash(st["restore"].as_str().unwrap()).into();
        let back = select::stored_json(&st.to_string());
        assert_eq!(back, st);
        assert_eq!((back["restore"].as_str(), select::carried(&back)), (Some("pending"), Some(epid)));
        assert_eq!((back["image"]["kind"].as_str(), back["image"]["fw"].as_str()), (Some("zrhp"), Some("0.1.6")));
        // With the whole image, as stored before: read as none.
        let mut whole = st.clone();
        whole["image"] = image;
        assert_eq!(select::stored_json(&whole.to_string()), J::Null);
    }

    #[test]
    fn bootloader_and_table_are_written_only_when_changed() {
        let mut s = Staging::default();
        upload(&mut s, Part::App, &br_ncp(20_000)).unwrap();
        let mut boot = image(chip::ESP32H2, "", "", &[], 3000);
        boot[32..36].fill(0);
        assert_eq!(upload(&mut s, Part::Bootloader, &boot), Ok(Part::Bootloader));
        assert_eq!(upload(&mut s, Part::PartitionTable, &table(0x1E_0000)), Ok(Part::PartitionTable));
        assert_eq!(upload(&mut s, Part::Otadata, &[0xFF; 0x2000]), Ok(Part::Otadata));
        static BLANK: [u8; 0x2000] = [0xFF; 0x2000];
        let parts: Vec<_> = s.regions(&BLANK).iter().map(|(p, off, _, changed)| (*p, *off, *changed)).collect();
        assert_eq!(
            parts,
            vec![(Part::Bootloader, 0, true), (Part::PartitionTable, 0x8000, true), (Part::App, 0x10000, false), (Part::Otadata, 0x9000, false)]
        );
        assert_eq!(s.image_json()["parts"].as_object().unwrap().len(), 4);
        // A new app starts a new set.
        upload(&mut s, Part::App, &br_ncp(10_000)).unwrap();
        assert!(s.get(Part::Bootloader).is_none());
    }

    #[test]
    fn refusals() {
        let mut s = Staging::default();
        // Another chip, at the first chunk.
        let c6 = image(chip::ESP32C6, NCP_PROJECT, "0.1.6", &[b"esp32-c6-devkitzigbee-rs-ncp"], 20_000);
        let e = upload(&mut s, Part::App, &c6).unwrap_err();
        assert!(e.message.contains("an image for ESP32-C6 (chip id 13), the NCP is an ESP32-H2"), "{e:?}");
        assert!(s.uploading().is_none());
        // The H2 DevKit's build of the zigbee-rs NCP (USB transport).
        let usj = image(chip::ESP32H2, NCP_PROJECT, "0.1.6", &[b"0.1.6esp32-h2-devkitm-1zigbee-rs-ncp"], 20_000);
        let e = upload(&mut s, Part::App, &usj).unwrap_err();
        assert!(e.message.contains("for another board"), "{e:?}");
        assert!(s.app().is_none());
        // Too large for ota_0: a release's merged image (4 MiB) says what to
        // upload instead.
        let e = s.begin(Part::App, 0x40_0000, None, 0x1E_0000).unwrap_err();
        assert_eq!(e.code, "too_large");
        assert!(e.message.contains("whole-flash (merged) image") && e.message.contains("-app.bin"), "{e:?}");
        assert!(!s.begin(Part::Otadata, 0x4000, None, 0x1E_0000).unwrap_err().message.contains("merged"));
        // A SHA-256 that differs.
        let app = br_ncp(9000);
        s.begin(Part::App, 9000, Some([0; 32]), 0x1E_0000).unwrap();
        s.chunk(0, &app).unwrap();
        assert_eq!(s.end().unwrap_err().code, "verification_failed");
        // Parts need an app first.
        assert_eq!(s.begin(Part::Otadata, 0x2000, None, 0x1E_0000).unwrap_err().code, "invalid_state");
        upload(&mut s, Part::App, &app).unwrap();
        // An application uploaded as the bootloader.
        let e = upload(&mut s, Part::Bootloader, &app[..4000]).unwrap_err();
        assert!(e.message.contains("not a bootloader"), "{e:?}");
        // A table of another layout; one whose ota_0 cannot hold the app; a
        // short otadata. Each drops the set (`a_refused_part_drops_the_whole_set`).
        let mut t = table(0x1E_0000);
        t[36..40].copy_from_slice(&0x20000u32.to_le_bytes());
        for (part, data, code) in
            [(Part::PartitionTable, t, "unsupported"), (Part::PartitionTable, table(0x1000), "too_large"), (Part::Otadata, vec![0xFF; 100], "invalid_value")]
        {
            upload(&mut s, Part::App, &app).unwrap();
            assert_eq!(upload(&mut s, part, &data).unwrap_err().code, code);
            assert!(s.app().is_none());
        }
    }

    /// A part refused within a set (here a foreign layout's table after its
    /// bootloader) drops the whole set: the flash cannot write that
    /// bootloader without its table. So does an abort.
    #[test]
    fn a_refused_part_drops_the_whole_set() {
        let mut boot = image(chip::ESP32H2, "", "", &[], 3000);
        boot[32..36].fill(0);
        // Another layout's table: otadata at 0xD000.
        let mut foreign = table(0x1E_0000);
        foreign[4..8].copy_from_slice(&0xD000u32.to_le_bytes());
        let mut s = Staging::default();
        upload(&mut s, Part::App, &br_ncp(20_000)).unwrap();
        upload(&mut s, Part::Bootloader, &boot).unwrap();
        let e = upload(&mut s, Part::PartitionTable, &foreign).unwrap_err();
        assert!(e.code == "unsupported" && e.message.contains("the staged files dropped"), "{e:?}");
        assert!(s.get(Part::App).is_none() && s.get(Part::Bootloader).is_none() && s.app().is_none());
        assert!(s.regions(&[0xFF; 4]).is_empty(), "nothing left to flash");
        // A refused begin of a later part, too.
        upload(&mut s, Part::App, &br_ncp(20_000)).unwrap();
        upload(&mut s, Part::Bootloader, &boot).unwrap();
        assert!(s.begin(Part::Otadata, 100, None, 0x1E_0000).is_err());
        assert!(s.get(Part::Bootloader).is_none() && s.get(Part::App).is_none());
        // An abort mid-set.
        upload(&mut s, Part::App, &br_ncp(20_000)).unwrap();
        s.begin(Part::Bootloader, 3000, None, 0x1E_0000).unwrap();
        s.abort();
        assert!(s.uploading().is_none() && s.get(Part::App).is_none());
    }

    #[test]
    fn another_application_is_foreign() {
        let mut s = Staging::default();
        let rcp = image(chip::ESP32H2, "esp_ot_rcp", "v1.0", &[], 20_000);
        upload(&mut s, Part::App, &rcp).unwrap();
        let j = s.image_json();
        assert_eq!((j["kind"].as_str(), j["fw"].as_str(), j["project"].as_str()), (Some("other"), None, Some("esp_ot_rcp")));
    }

    #[test]
    fn slot_sizes() {
        assert_eq!(app_slot(4 * 1024 * 1024), 0x1E_0000);
        assert_eq!(app_slot(2 * 1024 * 1024), 0xE_0000);
    }
}
