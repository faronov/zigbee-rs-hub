//! The SONOFF Dongle-M's `files` partition as the hub's data region
//! ([`hub_core::layout::dongle_files`]): what it holds, the **claim** that
//! makes it the hub's, and the **return to stock** that gives SONOFF's
//! data back. Every step is idempotent and survives a power cut at any
//! point: running the same operation again finishes it. The hub claims
//! the region on its first boot ([`boot_action`]).
//!
//! Until the claim the region is SONOFF's LittleFS (or erased) and the hub
//! never writes it. The claim:
//!
//! 1. **Scan** ([`FilesRegion::scan`]): SONOFF's blocks are those its
//!    LittleFS uses ([`crate::littlefs`]: the metadata pairs and the files'
//!    blocks, walked read-only as littlefs's own traversal does, also
//!    through the directory entries, for a relocation cut short); when the
//!    region cannot be walked, every 4 KiB block that is not erased counts
//!    (LittleFS does not erase the blocks it frees, so that may count many
//!    more). Refused, writing nothing, when more blocks are in use outside
//!    `stock_copy` than [`SLOTS`] and the free spill slots ([`SPILL`]: the
//!    end of `ota_store`, up to [`SPILL_MAX`]) hold, when SONOFF's file system uses a block of
//!    `stock_copy` (without the walk: any written block there), or when the
//!    region holds neither LittleFS nor erased flash.
//! 2. **Copy**: written blocks of `stock_copy` that SONOFF's file system
//!    freed are erased; the index (`ZRHS`: block numbers and CRC-32C of
//!    each block, whether they came from the walk, the spill slots; its
//!    body first, the magic last) at the first block of `stock_copy`, the
//!    blocks into the slots after it and beyond them into the spill slots
//!    (erased first), each read back, then the index's `DONE` word.
//!    SONOFF's file system is still intact: a power cut here leaves the
//!    stock firmware working, and the claim starts over.
//! 3. **Commit**: the claim record (`ZRHF`, state `erasing`) over block 0
//!    (LittleFS superblock), from here on the region is the hub's; block 1
//!    and the hub's areas (`hubdata`, `ota_store`, `radio`) are erased, and
//!    a second record (state `ready`) goes to block 1. A power cut after
//!    the first record leaves a claimed region whose erase is finished at
//!    the next boot ([`FilesRegion::claim`] again).
//!
//! Claim records are written alternately to blocks 0 and 1 (the newer
//! sequence number counts), so a torn record leaves the previous one.
//!
//! The return to stock ([`FilesRegion::restore`]): a record `restoring`,
//! every block outside `stock_copy` erased and the copied blocks written
//! back (blocks 0 and 1 last, the one holding the newest record at the
//! very end), then `stock_copy` erased (its index last). Blocks SONOFF's
//! file system had freed come back erased. A claim that never committed is
//! only undone (its copy erased); SONOFF's blocks were never touched.
//!
//! **SONOFF's firmware may reformat a claimed region** (the bootloader
//! falls back to it in `ota_0` when the hub's image does not boot): its
//! mount fails on the claim records, it formats the region and writes its
//! default files, over the hub's data; `stock_copy` stays. The claim
//! refuses that state ([`FilesError::Inconsistent`]: SONOFF's data changed
//! after the copy). [`FilesRegion::assess`] names it
//! ([`Need::Changed`]) and [`FilesRegion::recover`] claims it again,
//! keeping the copy made by the first claim (SONOFF's original files; the
//! new file system only holds the defaults of the format), once the caller
//! knows the hub had claimed the region ([`claim_check`]).

use std::io;

use hub_core::layout::dongle_files::{self as layout, Content};

use crate::crc::crc32c;
use crate::flash::Flash;
use crate::littlefs::{self, LfsError};

/// Block (sector) size.
pub const BLOCK: u32 = 4096;
/// Blocks in the region.
pub const BLOCKS: u32 = layout::SIZE / BLOCK;
/// First block of `stock_copy`: the index of the copy.
pub const INDEX_BLOCK: u32 = layout::STOCK_COPY.offset / BLOCK;
/// Copy slots after the index.
pub const SLOTS: usize = (layout::STOCK_COPY.size / BLOCK - 1) as usize;
/// Most copy slots beyond [`SLOTS`]: free blocks at the end of `ota_store`
/// ([`SPILL`]), for a file system that uses more blocks than `stock_copy`
/// holds (SONOFF's firmware keeps an MG24 update it staged, its
/// `/mg24_ota_file`: some 60 blocks). The Zigbee OTA image store is that
/// much smaller while the region is claimed ([`Status::ota_store_len`]).
pub const SPILL_MAX: usize = 128;
/// Where the spill slots may lie: the last [`SPILL_MAX`] blocks of
/// `ota_store`, taken from its end down.
pub const SPILL: core::ops::Range<u32> = OTA_END - SPILL_MAX as u32..OTA_END;
/// SONOFF's blocks a claim can copy.
pub const CAPACITY: usize = SLOTS + SPILL_MAX;
const OTA_END: u32 = (layout::OTA_STORE.offset + layout::OTA_STORE.size) / BLOCK;
/// The hub's areas, erased by the claim: `hubdata`, `ota_store`, `radio`.
const HUB_AREAS: core::ops::Range<u32> = layout::HUBDATA.offset / BLOCK..INDEX_BLOCK;

const RECORD_MAGIC: [u8; 4] = layout::CLAIM_MAGIC;
const RECORD_VERSION: u32 = 1;
/// The record of a claim whose copy has spill slots ([`SPILL`]): a
/// firmware without them reads no record (its version is 1 only), so it
/// neither uses the region (its full `ota_store` would overwrite the spill
/// slots) nor claims it again (the index it cannot read is in
/// `stock_copy`): its data stay in RAM.
const RECORD_VERSION_SPILL: u32 = 2;
const RECORD_LEN: usize = 20;
const INDEX_MAGIC: [u8; 4] = *b"ZRHS";
const INDEX_DONE: [u8; 4] = *b"DONE";
const INDEX_VERSION: u32 = 1;
/// An index with spill slots: after the `(block, crc32c)` pairs, the slot
/// block of every entry beyond [`SLOTS`].
const INDEX_VERSION_SPILL: u32 = 2;
/// Index header: magic, done word, version, count, flags.
const INDEX_HEAD: usize = 20;
/// Index flag: the copy holds the blocks the LittleFS walk found (the
/// others may be written, free in SONOFF's file system).
const WALKED: u32 = 1;

/// What a claim record says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimState {
    /// Committed; the hub's areas are being erased.
    Erasing,
    /// The hub's region.
    Ready,
    /// The return to stock is under way.
    Restoring,
}

impl ClaimState {
    fn code(self) -> u8 {
        match self {
            ClaimState::Erasing => 1,
            ClaimState::Ready => 2,
            ClaimState::Restoring => 3,
        }
    }

    fn from_code(c: u8) -> Option<Self> {
        Some(match c {
            1 => ClaimState::Erasing,
            2 => ClaimState::Ready,
            3 => ClaimState::Restoring,
            _ => return None,
        })
    }

    /// `erasing`, `ready`, `restoring`.
    pub fn as_str(self) -> &'static str {
        match self {
            ClaimState::Erasing => "erasing",
            ClaimState::Ready => "ready",
            ClaimState::Restoring => "restoring",
        }
    }
}

/// A claim record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record {
    /// Sequence number (the newer record counts).
    pub seq: u32,
    /// State.
    pub state: ClaimState,
}

impl Record {
    /// `spill`: the copy has spill slots ([`RECORD_VERSION_SPILL`]).
    fn encode(&self, spill: bool) -> [u8; RECORD_LEN] {
        let mut b = [0u8; RECORD_LEN];
        b[..4].copy_from_slice(&RECORD_MAGIC);
        let version = if spill { RECORD_VERSION_SPILL } else { RECORD_VERSION };
        b[4..8].copy_from_slice(&version.to_le_bytes());
        b[8..12].copy_from_slice(&self.seq.to_le_bytes());
        b[12] = self.state.code();
        let crc = crc32c(&b[..16]);
        b[16..20].copy_from_slice(&crc.to_le_bytes());
        b
    }

    fn decode(b: &[u8]) -> Option<Record> {
        let b = b.get(..RECORD_LEN)?;
        let word = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        if b[..4] != RECORD_MAGIC || !matches!(word(4), RECORD_VERSION | RECORD_VERSION_SPILL) || crc32c(&b[..16]) != word(16) {
            return None;
        }
        Some(Record { seq: word(8), state: ClaimState::from_code(b[12])? })
    }
}

/// The copy of SONOFF's blocks: block numbers and their CRC-32C.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    /// `(block, crc32c)` in slot order.
    pub blocks: Vec<(u32, u32)>,
    /// Every slot was written and read back.
    pub done: bool,
    /// The blocks are those the LittleFS walk found, not every written one.
    pub walked: bool,
    /// The slots of the entries beyond [`SLOTS`], in [`SPILL`].
    pub spill: Vec<u32>,
}

impl Index {
    /// The index block as written, `DONE` included (version 1 without
    /// spill slots: the same bytes as before they existed).
    fn image(blocks: &[(u32, u32)], walked: bool, spill: &[u32]) -> Vec<u8> {
        let mut b = vec![0xFF; BLOCK as usize];
        b[..4].copy_from_slice(&INDEX_MAGIC);
        b[4..8].copy_from_slice(&INDEX_DONE);
        let mut body = Vec::with_capacity(12 + 8 * blocks.len() + 4 * spill.len());
        let version = if spill.is_empty() { INDEX_VERSION } else { INDEX_VERSION_SPILL };
        body.extend_from_slice(&version.to_le_bytes());
        body.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
        body.extend_from_slice(&(if walked { WALKED } else { 0 }).to_le_bytes());
        for (block, crc) in blocks {
            body.extend_from_slice(&block.to_le_bytes());
            body.extend_from_slice(&crc.to_le_bytes());
        }
        for slot in spill {
            body.extend_from_slice(&slot.to_le_bytes());
        }
        let crc = crc32c(&body);
        body.extend_from_slice(&crc.to_le_bytes());
        b[8..8 + body.len()].copy_from_slice(&body);
        b
    }

    fn decode(b: &[u8]) -> Option<Index> {
        if b.get(..4)? != INDEX_MAGIC {
            return None;
        }
        let word = |i: usize| -> Option<u32> { Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?)) };
        let n = word(12)? as usize;
        let spilled = match word(8)? {
            INDEX_VERSION if n <= SLOTS => 0,
            INDEX_VERSION_SPILL if n > SLOTS && n <= CAPACITY => n - SLOTS,
            _ => return None,
        };
        let pairs = INDEX_HEAD + 8 * n;
        let end = pairs + 4 * spilled;
        if crc32c(b.get(8..end)?) != word(end)? {
            return None;
        }
        let blocks = (0..n).map(|i| Some((word(INDEX_HEAD + 8 * i)?, word(INDEX_HEAD + 8 * i + 4)?))).collect::<Option<Vec<_>>>()?;
        let spill = (0..spilled).map(|i| word(pairs + 4 * i)).collect::<Option<Vec<_>>>()?;
        if blocks.iter().any(|(b, _)| *b >= INDEX_BLOCK) {
            return None;
        }
        // Spill slots in the spill area, each once, none a copied block.
        let mut seen = spill.clone();
        seen.sort_unstable();
        seen.dedup();
        if seen.len() != spill.len() || spill.iter().any(|s| !SPILL.contains(s) || blocks.iter().any(|(b, _)| b == s)) {
            return None;
        }
        Some(Index { blocks, done: b.get(4..8)? == INDEX_DONE, walked: word(16)? & WALKED != 0, spill })
    }

    fn crc_of(&self, block: u32) -> Option<u32> {
        self.blocks.iter().find(|(b, _)| *b == block).map(|(_, c)| *c)
    }

    /// Where entry `i` is kept.
    fn slot(&self, i: usize) -> u32 {
        if i < SLOTS { INDEX_BLOCK + 1 + i as u32 } else { self.spill[i - SLOTS] }
    }
}

/// The spill slots for `n` blocks beyond [`SLOTS`]: the highest blocks of
/// [`SPILL`] that SONOFF's file system does not use (`used`); `None` when
/// fewer are free.
pub fn spill_slots(used: &[u32], n: usize) -> Option<Vec<u32>> {
    let v: Vec<u32> = SPILL.rev().filter(|b| !used.contains(b)).take(n).collect();
    (v.len() == n).then_some(v)
}

/// What the index block holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyState {
    /// Erased: no copy.
    None,
    /// A copy made by the hub (complete when `done`).
    Hub(Index),
    /// Data that is no valid index (a torn first write of a claim, or
    /// SONOFF's file system using the block).
    Other,
}

/// What the region holds ([`FilesRegion::status`], quick: a few hundred
/// bytes read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// The first blocks as [`layout::classify`] sees them.
    pub content: Content,
    /// The newest valid claim record: the region is the hub's.
    pub record: Option<Record>,
    /// The copy of SONOFF's blocks.
    pub copy: CopyState,
}

impl Status {
    /// The region is the hub's, ready for use.
    pub fn ready(&self) -> bool {
        self.record.is_some_and(|r| r.state == ClaimState::Ready)
    }

    /// Bytes of `ota_store` the hub may use: all of it, less the spill
    /// slots of the copy at its end (from the lowest one up).
    pub fn ota_store_len(&self) -> u32 {
        match &self.copy {
            CopyState::Hub(ix) => match ix.spill.iter().min() {
                Some(low) => low * BLOCK - layout::OTA_STORE.offset,
                None => layout::OTA_STORE.size,
            },
            _ => layout::OTA_STORE.size,
        }
    }

    /// One line for the console and the log.
    pub fn describe(&self) -> String {
        let copy = match &self.copy {
            CopyState::Hub(ix) if ix.done && !ix.spill.is_empty() => format!(
                "copy of SONOFF's data: {} blocks ({} at the end of ota_store, {} KiB of it left)",
                ix.blocks.len(),
                ix.spill.len(),
                self.ota_store_len() / 1024
            ),
            CopyState::Hub(ix) if ix.done => format!("copy of SONOFF's data: {} blocks", ix.blocks.len()),
            CopyState::Hub(ix) => format!("an interrupted copy of {} blocks", ix.blocks.len()),
            CopyState::Other | CopyState::None => String::new(),
        };
        let what = match (self.record, self.content) {
            (Some(r), _) => match r.state {
                ClaimState::Ready => "claimed by the hub".to_string(),
                ClaimState::Erasing => "claimed by the hub, its areas being erased (finished at boot)".to_string(),
                ClaimState::Restoring => "claimed, an interrupted return to stock (`stock confirm` resumes it)".to_string(),
            },
            (None, Content::LittleFs) => "SONOFF's LittleFS, not claimed".to_string(),
            (None, Content::Blank) => "erased, not claimed".to_string(),
            (None, Content::Claimed) => "an interrupted claim (`files claim confirm` finishes it)".to_string(),
            (None, Content::Unknown) => "unknown content, not claimed".to_string(),
        };
        if copy.is_empty() { what } else { format!("{what}; {copy}") }
    }
}

/// How [`FilesRegion::scan`] found SONOFF's blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanMethod {
    /// The LittleFS walk ([`crate::littlefs`]): the blocks the file
    /// system uses.
    LittleFs,
    /// Every block that is not erased (no LittleFS the walk understands).
    NonErased,
}

/// What a boot of the hub does with the region ([`boot_action`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootAction {
    /// The hub's region: use it.
    Use,
    /// A committed claim was cut short: finish it ([`FilesRegion::claim`]),
    /// then use it.
    Finish,
    /// The first boot: claim it ([`FilesRegion::claim`]: SONOFF's blocks
    /// are copied first; a refusal writes nothing).
    Claim,
    /// Leave it: the hub's data stay in RAM.
    RamOnly,
}

/// What a claim by hand would do ([`FilesRegion::assess`], without the
/// scan: the claim may still refuse after it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// The hub's region already.
    Nothing,
    /// [`FilesRegion::claim`]: a first claim, or one cut short (before or
    /// after its commit), or a return to stock given up.
    Claim,
    /// No claim record, a complete copy of SONOFF's data, and SONOFF's
    /// blocks changed since, the claim blocks too: [`FilesRegion::claim`]
    /// refuses ([`FilesError::Inconsistent`]). After a claim it is SONOFF's
    /// firmware that reformatted the region: [`FilesRegion::recover`].
    Changed {
        /// The copy verifies.
        copy_ok: bool,
        /// Blocks 0 and 1 hold SONOFF's LittleFS, erased flash or a torn
        /// record of [`FilesRegion::recover`]: not unknown data, nor two
        /// records that do not verify.
        content_ok: bool,
    },
}

/// Whether a claim by hand may start in the state `need`
/// ([`FilesRegion::assess`]): `recover` asks for [`FilesRegion::recover`],
/// `claimed_before` says the hub claimed this region earlier (its own
/// record of it, outside the region). Without that record a changed
/// region is ambiguous: SONOFF's data in the copy or those in the file
/// system may be the newer ones.
pub fn claim_check(need: Need, recover: bool, claimed_before: bool) -> Result<(), FilesError> {
    match need {
        Need::Nothing => Err(FilesError::AlreadyClaimed),
        Need::Claim if recover => Err(FilesError::NotReformatted),
        Need::Claim => Ok(()),
        Need::Changed { .. } if !claimed_before => Err(FilesError::Inconsistent),
        Need::Changed { copy_ok: false, .. } => Err(FilesError::CopyDamaged),
        Need::Changed { content_ok: false, .. } => Err(FilesError::UnknownContent),
        Need::Changed { .. } if !recover => Err(FilesError::Reformatted),
        Need::Changed { .. } => Ok(()),
    }
}

/// The hub's record of its claim, outside the region (the gateway's NVS):
/// [`claim_check`]'s `claimed_before`.
pub const CLAIM_RECORD: &str = "claimed";

/// The record to write after a boot (`None`: leave it as it is):
/// [`CLAIM_RECORD`] whenever the region is the hub's in this boot
/// (`ready`: a `ready` claim record proves the claim) and `record` does not
/// say so yet: a claim finished at boot after a power cut, a power cut
/// between the claim and its record, a refusal recorded before a claim by
/// hand, a firmware that did not keep it. A region that is not the hub's
/// leaves it (a refusal stays; after a reformat it is the proof).
pub fn boot_record(ready: bool, record: Option<&str>) -> Option<&'static str> {
    (ready && record != Some(CLAIM_RECORD)).then_some(CLAIM_RECORD)
}

/// Whether the first boot's attempt the gateway recorded (`record`, its
/// NVS text: `claimed` or `refused: <why>`) counts for [`boot_action`]. A
/// refusal for too many blocks by a firmware without spill slots (its
/// message: "… the copy holds 29: …"; SONOFF's staged MG24 update) does
/// not: the claim is tried once more, and a refusal now is recorded in
/// the new words.
pub fn attempted(record: Option<&str>) -> bool {
    record.is_some_and(|r| !(r.starts_with("refused: SONOFF's file system has ") && r.contains(" the copy holds 29: ")))
}

/// The hub claims the region by itself on its first boot: `attempted` says
/// an earlier boot tried (the claim was made or refused). A return to
/// stock cut short (`restoring`) is not undone by a boot; `stock confirm`
/// resumes it. An interrupted first claim is resumed.
pub fn boot_action(st: &Status, attempted: bool) -> BootAction {
    match st.record.map(|r| r.state) {
        Some(ClaimState::Ready) => BootAction::Use,
        Some(ClaimState::Erasing) => BootAction::Finish,
        Some(ClaimState::Restoring) => BootAction::RamOnly,
        None if attempted => BootAction::RamOnly,
        None => BootAction::Claim,
    }
}

/// What the claim found ([`FilesRegion::scan`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    /// The first blocks.
    pub content: Content,
    /// SONOFF's blocks outside `stock_copy`: what the claim copies.
    pub used: Vec<u32>,
    /// SONOFF's blocks inside `stock_copy`: the claim is refused.
    pub copy_area_used: Vec<u32>,
    /// Blocks of `stock_copy` that are not erased (SONOFF's or free).
    pub copy_area_written: Vec<u32>,
    /// Blocks of the region that are not erased.
    pub written: usize,
    /// How `used` was found.
    pub method: ScanMethod,
    /// Why the LittleFS walk did not count (LittleFS content only).
    pub fallback: Option<String>,
}

/// Why a claim or a return to stock is refused or failed.
#[derive(Debug)]
pub enum FilesError {
    /// Flash access.
    Io(io::Error),
    /// The region holds neither SONOFF's LittleFS nor erased flash.
    UnknownContent,
    /// More blocks in use than the copy holds.
    TooManyBlocks {
        /// Blocks in use.
        used: usize,
    },
    /// `stock_copy` holds data that is not the hub's: SONOFF's file system
    /// may use those blocks.
    CopyAreaInUse {
        /// The blocks.
        blocks: Vec<u32>,
    },
    /// The copy of SONOFF's blocks does not verify: no way back through
    /// the hub (USB: SONOFF Dongle Flasher or a backup).
    CopyDamaged,
    /// SONOFF's blocks changed after the claim began, not through the hub.
    Inconsistent,
    /// A block read back differs from what was written.
    Verify {
        /// The block.
        block: u32,
    },
    /// The region is the hub's already.
    AlreadyClaimed,
    /// SONOFF's firmware reformatted the region after the hub's claim:
    /// [`FilesRegion::recover`] is the way ([`claim_check`]).
    Reformatted,
    /// [`FilesRegion::recover`] asked for a region that is not in the
    /// state it is for ([`Need::Changed`]).
    NotReformatted,
}

impl FilesError {
    /// A short machine code (the API's error and `last` codes).
    pub fn code(&self) -> &'static str {
        match self {
            FilesError::Io(_) => "flash_error",
            FilesError::UnknownContent => "unknown_content",
            FilesError::TooManyBlocks { .. } => "too_many_blocks",
            FilesError::CopyAreaInUse { .. } => "copy_area_in_use",
            FilesError::CopyDamaged => "copy_damaged",
            FilesError::Inconsistent => "changed_since_copy",
            FilesError::Verify { .. } => "verify_failed",
            FilesError::AlreadyClaimed => "already_claimed",
            FilesError::Reformatted => "sonoff_reformatted",
            FilesError::NotReformatted => "not_reformatted",
        }
    }
}

impl std::fmt::Display for FilesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FilesError::Io(e) => write!(f, "flash: {e}"),
            FilesError::UnknownContent => f.write_str("the files partition holds neither SONOFF's LittleFS nor erased flash"),
            FilesError::TooManyBlocks { used } => write!(
                f,
                "SONOFF's file system has {used} blocks in use, the copy holds {SLOTS} and up to {SPILL_MAX} more in the free blocks at the end of ota_store: reset SONOFF's settings or take a USB backup"
            ),
            FilesError::CopyAreaInUse { blocks } => {
                write!(f, "the stock_copy area is in use by SONOFF's file system (blocks {blocks:?})")
            }
            FilesError::CopyDamaged => {
                f.write_str("the copy of SONOFF's data does not verify; the way back is USB (SONOFF Dongle Flasher or a backup)")
            }
            FilesError::Inconsistent => f.write_str(
                "SONOFF's data changed after their copy was made, not through the hub, and the hub has no record of its claim: \
                 which are newer is unknown (restore `files` from a USB backup)",
            ),
            FilesError::Verify { block } => write!(f, "block {block} reads back different from what was written"),
            FilesError::AlreadyClaimed => f.write_str("the files partition is the hub's already"),
            FilesError::Reformatted => f.write_str(
                "SONOFF's firmware reformatted the files partition after the hub's claim (the hub's data on it are gone): \
                 claim it again with recover, which keeps the copy of SONOFF's original files",
            ),
            FilesError::NotReformatted => {
                f.write_str("recover is only for a files partition SONOFF's firmware reformatted after the hub's claim: claim without it")
            }
        }
    }
}

impl std::error::Error for FilesError {}

impl From<io::Error> for FilesError {
    fn from(e: io::Error) -> Self {
        FilesError::Io(e)
    }
}

/// What [`FilesRegion::claim`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claimed {
    /// The region was claimed now (or a committed claim finished).
    Now {
        /// SONOFF's blocks copied.
        copied: usize,
    },
    /// It was the hub's already.
    Already,
}

/// What [`FilesRegion::restore`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restored {
    /// Nothing to give back: never claimed, no copy of the hub's.
    Nothing,
    /// A claim that had not committed was undone (its copy erased).
    Undone,
    /// SONOFF's blocks were written back.
    Restored {
        /// Blocks written back.
        blocks: usize,
    },
}

fn is_blank(b: &[u8]) -> bool {
    b.iter().all(|&x| x == 0xFF)
}

/// `actual` could be a write of `intended` cut short: it clears only bits
/// that `intended` clears.
fn partial_write_of(actual: &[u8], intended: &[u8]) -> bool {
    actual.len() == intended.len() && actual.iter().zip(intended).all(|(a, t)| !a & t == 0)
}

/// The `files` partition (the whole of it, [`BLOCKS`] blocks).
pub struct FilesRegion<F: Flash> {
    flash: F,
}

impl<F: Flash> FilesRegion<F> {
    /// The region on `flash`.
    pub fn new(flash: F) -> Self {
        Self { flash }
    }

    /// The flash back.
    pub fn into_inner(self) -> F {
        self.flash
    }

    fn read_block(&mut self, block: u32) -> io::Result<Vec<u8>> {
        let mut b = vec![0u8; BLOCK as usize];
        self.flash.read(block * BLOCK, &mut b)?;
        Ok(b)
    }

    fn block_blank(&mut self, block: u32) -> io::Result<bool> {
        let mut buf = [0u8; 512];
        for at in (0..BLOCK).step_by(buf.len()) {
            self.flash.read(block * BLOCK + at, &mut buf)?;
            if !is_blank(&buf) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn erase(&mut self, block: u32) -> io::Result<()> {
        self.flash.erase(block)
    }

    /// Writes `data` into the erased `block` and reads it back.
    fn program(&mut self, block: u32, data: &[u8]) -> Result<(), FilesError> {
        self.flash.write(block * BLOCK, data)?;
        if self.read_block(block)? != data {
            return Err(FilesError::Verify { block });
        }
        Ok(())
    }

    fn content(&mut self) -> io::Result<Content> {
        let mut b0 = [0u8; 64];
        let mut b1 = [0u8; 64];
        self.flash.read(0, &mut b0)?;
        self.flash.read(BLOCK, &mut b1)?;
        Ok(layout::classify(&b0, &b1))
    }

    /// The newest valid claim record and the block holding it.
    fn record(&mut self) -> io::Result<Option<(u32, Record)>> {
        let mut best: Option<(u32, Record)> = None;
        for block in 0..2 {
            let mut b = [0u8; RECORD_LEN];
            self.flash.read(block * BLOCK, &mut b)?;
            if let Some(r) = Record::decode(&b)
                && best.is_none_or(|(_, x)| r.seq > x.seq)
            {
                best = Some((block, r));
            }
        }
        Ok(best)
    }

    /// Writes a record `state` into the claim block not holding the newest
    /// record (block 0 when there is none); of [`RECORD_VERSION_SPILL`]
    /// when the copy has spill slots.
    fn write_record(&mut self, state: ClaimState) -> Result<(), FilesError> {
        let (block, seq) = match self.record()? {
            Some((b, r)) => (1 - b, r.seq.wrapping_add(1)),
            None => (0, 1),
        };
        let spill = matches!(self.copy_state()?.0, CopyState::Hub(ix) if !ix.spill.is_empty());
        self.erase(block)?;
        let rec = Record { seq, state }.encode(spill);
        self.flash.write(block * BLOCK, &rec)?;
        let mut back = [0u8; RECORD_LEN];
        self.flash.read(block * BLOCK, &mut back)?;
        if back != rec {
            return Err(FilesError::Verify { block });
        }
        Ok(())
    }

    fn copy_state(&mut self) -> io::Result<(CopyState, Vec<u8>)> {
        let b = self.read_block(INDEX_BLOCK)?;
        let state = if is_blank(&b) {
            CopyState::None
        } else {
            Index::decode(&b).map_or(CopyState::Other, CopyState::Hub)
        };
        Ok((state, b))
    }

    /// What the region holds (reads the claim blocks and the index).
    pub fn status(&mut self) -> io::Result<Status> {
        Ok(Status { content: self.content()?, record: self.record()?.map(|(_, r)| r), copy: self.copy_state()?.0 })
    }

    /// SONOFF's blocks (reads the whole region): those its LittleFS uses
    /// when the walk understands it, else every block that is not erased.
    /// Deterministic for the same flash contents.
    pub fn scan(&mut self) -> io::Result<Scan> {
        let content = self.content()?;
        let mut written = Vec::new();
        for block in 0..BLOCKS {
            if !self.block_blank(block)? {
                written.push(block);
            }
        }
        let (walked, fallback) = if content == Content::LittleFs {
            let flash = &mut self.flash;
            match littlefs::blocks_in_use(&mut |b, off, buf| flash.read(b * BLOCK + off, buf), BLOCK, BLOCKS) {
                Ok(set) => (Some(set), None),
                Err(LfsError::Io(e)) => return Err(e),
                Err(e @ LfsError::Corrupt(_)) => (None, Some(e.to_string())),
            }
        } else {
            (None, None)
        };
        let sonoffs = |b: &u32| walked.as_ref().is_none_or(|set| set.contains(b));
        let used = written.iter().filter(|&&b| b < INDEX_BLOCK && sonoffs(&b)).copied().collect();
        let copy_area_written: Vec<u32> = written.iter().filter(|&&b| b >= INDEX_BLOCK).copied().collect();
        let copy_area_used = copy_area_written.iter().filter(|b| sonoffs(b)).copied().collect();
        let method = if walked.is_some() { ScanMethod::LittleFs } else { ScanMethod::NonErased };
        Ok(Scan { content, used, copy_area_used, copy_area_written, written: written.len(), method, fallback })
    }

    fn crcs(&mut self, blocks: &[u32]) -> io::Result<Vec<(u32, u32)>> {
        blocks.iter().map(|&b| Ok((b, crc32c(&self.read_block(b)?)))).collect()
    }

    /// Every slot holds the block the index names.
    fn slots_verify(&mut self, ix: &Index) -> io::Result<bool> {
        for (i, (_, crc)) in ix.blocks.iter().enumerate() {
            if crc32c(&self.read_block(ix.slot(i))?) != *crc {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The blocks outside `stock_copy` are SONOFF's as copied (blocks in
    /// `skip` not looked at): the copied ones hold what was copied, and,
    /// unless the copy came from the LittleFS walk, the others are erased.
    /// (After a walk the others may be free blocks of SONOFF's; any change
    /// of its file system rewrites a metadata block, which is copied.)
    fn matches(&mut self, ix: &Index, skip: &[u32]) -> io::Result<bool> {
        for block in (0..INDEX_BLOCK).filter(|b| !skip.contains(b) && !ix.spill.contains(b)) {
            let ok = match ix.crc_of(block) {
                Some(crc) => crc32c(&self.read_block(block)?) == crc,
                None => ix.walked || self.block_blank(block)?,
            };
            if !ok {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The claim blocks (0, 1) still hold what was copied: the commit did
    /// not begin.
    fn claim_blocks_intact(&mut self, ix: &Index) -> io::Result<bool> {
        for block in 0..2 {
            let ok = match ix.crc_of(block) {
                Some(crc) => crc32c(&self.read_block(block)?) == crc,
                None => self.block_blank(block)?,
            };
            if !ok {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Erases the copy's spill slots, then `stock_copy`, its index last.
    /// A spill slot is erased only while it holds what the copy put there
    /// (its entry's CRC-32C, or a write of its source block cut short):
    /// without a claim record SONOFF's file system is live, and its firmware
    /// may have allocated the block since (it is free in that file system).
    fn erase_copy(&mut self, ix: Option<&Index>) -> io::Result<()> {
        for (i, &(source, crc)) in ix.map_or(&[][..], |ix| &ix.blocks[..]).iter().enumerate().skip(SLOTS) {
            let slot = ix.map_or(0, |ix| ix.slot(i));
            let data = self.read_block(slot)?;
            if is_blank(&data) {
                continue;
            }
            if crc32c(&data) == crc || partial_write_of(&data, &self.read_block(source)?) {
                self.erase(slot)?;
            }
        }
        for block in (INDEX_BLOCK..BLOCKS).rev() {
            if !self.block_blank(block)? {
                self.erase(block)?;
            }
        }
        Ok(())
    }

    /// Erases the hub's areas (blocks that are erased already are only
    /// read: most of the region usually is).
    /// The copy's spill slots (`keep`) stay.
    fn erase_hub_areas(&mut self, keep: &[u32]) -> io::Result<()> {
        for block in HUB_AREAS.filter(|b| !keep.contains(b)) {
            if !self.block_blank(block)? {
                self.erase(block)?;
            }
        }
        Ok(())
    }

    /// Makes the region the hub's (see the module docs). Idempotent: run
    /// it again after a power cut, or at boot when [`Status::record`] says
    /// [`ClaimState::Erasing`]; it refuses (writing nothing) when SONOFF's
    /// data cannot be kept.
    pub fn claim(&mut self) -> Result<Claimed, FilesError> {
        if let Some((_, rec)) = self.record()? {
            if rec.state == ClaimState::Ready {
                return Ok(Claimed::Already);
            }
            // Committed (or a return to stock is abandoned for a new claim:
            // the copy stays until the region is restored).
            let (copied, spill) = match self.copy_state()?.0 {
                CopyState::Hub(ix) => (ix.blocks.len(), ix.spill),
                _ => (0, Vec::new()),
            };
            if rec.state == ClaimState::Restoring {
                self.write_record(ClaimState::Erasing)?;
            }
            self.erase_hub_areas(&spill)?;
            self.write_record(ClaimState::Ready)?;
            return Ok(Claimed::Now { copied });
        }
        let (copy, raw) = self.copy_state()?;
        match copy {
            CopyState::Hub(ix) if ix.done && self.slots_verify(&ix)? => {
                if self.matches(&ix, &[0, 1])? {
                    // Not begun, or the commit began (block 0 is being made
                    // the record): commit.
                    return self.commit(&ix);
                }
                if !self.claim_blocks_intact(&ix)? {
                    return Err(FilesError::Inconsistent);
                }
                // SONOFF's file system changed since the copy (its
                // firmware ran in between): copy again.
                self.erase_copy(Some(&ix))?;
            }
            CopyState::Hub(ix) => {
                // An interrupted copy (the commit follows `DONE`: it never
                // began), or a complete one damaged before the commit.
                if ix.done && !self.claim_blocks_intact(&ix)? {
                    return Err(FilesError::Inconsistent);
                }
                self.erase_copy(Some(&ix))?;
            }
            CopyState::Other => {
                // A block SONOFF's file system does not use (the LittleFS
                // walk), the claim's first write (the index) cut short, or
                // SONOFF's.
                let scan = self.scan()?;
                let erasable = scan.copy_area_used.is_empty() || self.torn_index(&scan, &raw)?;
                if !erasable {
                    return Err(FilesError::CopyAreaInUse { blocks: scan.copy_area_used });
                }
                self.erase(INDEX_BLOCK)?;
            }
            CopyState::None => {}
        }
        self.copy_and_commit()
    }

    /// What a claim by hand would do (reads the claim blocks, the index
    /// and, with a complete copy and no record, the copy and its blocks; no
    /// scan of the whole region). The same decisions as
    /// [`FilesRegion::claim`].
    pub fn assess(&mut self) -> io::Result<Need> {
        Ok(self.assess_copy()?.0)
    }

    fn assess_copy(&mut self) -> io::Result<(Need, Option<Index>)> {
        if let Some((_, rec)) = self.record()? {
            return Ok((if rec.state == ClaimState::Ready { Need::Nothing } else { Need::Claim }, None));
        }
        let ix = match self.copy_state()?.0 {
            CopyState::Hub(ix) if ix.done => ix,
            _ => return Ok((Need::Claim, None)),
        };
        if self.claim_blocks_intact(&ix)? {
            return Ok((Need::Claim, None));
        }
        let copy_ok = self.slots_verify(&ix)?;
        if copy_ok && self.matches(&ix, &[0, 1])? {
            return Ok((Need::Claim, None));
        }
        let mut magic = 0;
        for block in 0..2 {
            let mut m = [0u8; 4];
            self.flash.read(block * BLOCK, &mut m)?;
            magic += usize::from(m == RECORD_MAGIC);
        }
        let content_ok = self.content()? != Content::Unknown && magic < 2;
        Ok((Need::Changed { copy_ok, content_ok }, Some(ix)))
    }

    /// Claims again a region SONOFF's firmware reformatted after the
    /// hub's claim ([`Need::Changed`], with a copy that verifies and no
    /// unknown content; the caller checks with [`claim_check`] that the
    /// hub had claimed it): the copy made by that claim is kept, SONOFF's
    /// new file system is dropped, and the region is the hub's again, its
    /// areas erased (whatever SONOFF's firmware left of the hub's data is
    /// not trusted). Refuses, writing nothing, in any other state; a valid
    /// claim record is never touched. A power cut: run it again, or, once
    /// the first record is written, [`FilesRegion::claim`] finishes it (as
    /// a boot does).
    pub fn recover(&mut self) -> Result<Claimed, FilesError> {
        match self.assess_copy()? {
            (Need::Changed { copy_ok: true, content_ok: true }, Some(ix)) => self.commit(&ix),
            (Need::Changed { copy_ok: false, .. }, _) => Err(FilesError::CopyDamaged),
            (Need::Changed { .. }, _) => Err(FilesError::UnknownContent),
            (Need::Nothing, _) => Err(FilesError::AlreadyClaimed),
            (Need::Claim, _) => Err(FilesError::NotReformatted),
        }
    }

    fn copy_and_commit(&mut self) -> Result<Claimed, FilesError> {
        let scan = self.scan()?;
        if !matches!(scan.content, Content::LittleFs | Content::Blank) {
            return Err(FilesError::UnknownContent);
        }
        if !scan.copy_area_used.is_empty() {
            return Err(FilesError::CopyAreaInUse { blocks: scan.copy_area_used });
        }
        let spill = spill_slots(&scan.used, scan.used.len().saturating_sub(SLOTS))
            .ok_or(FilesError::TooManyBlocks { used: scan.used.len() })?;
        // Blocks SONOFF's file system freed (the LittleFS walk; without it
        // the spill slots are erased ones).
        for &block in &spill {
            if !self.block_blank(block)? {
                self.erase(block)?;
            }
        }
        if !scan.copy_area_written.is_empty() {
            self.erase_copy(None)?;
        }
        let blocks = self.crcs(&scan.used)?;
        let walked = scan.method == ScanMethod::LittleFs;
        let image = Index::image(&blocks, walked, &spill);
        let head = INDEX_HEAD + 8 * blocks.len() + 4 * spill.len() + 4;
        // The body, then the magic: a valid magic means a whole index.
        self.flash.write(INDEX_BLOCK * BLOCK + 8, &image[8..head])?;
        self.flash.write(INDEX_BLOCK * BLOCK, &image[..4])?;
        let ix = Index { blocks, done: true, walked, spill };
        for (i, &(block, crc)) in ix.blocks.iter().enumerate() {
            let data = self.read_block(block)?;
            if crc32c(&data) != crc {
                return Err(FilesError::Inconsistent);
            }
            self.program(ix.slot(i), &data)?;
        }
        self.flash.write(INDEX_BLOCK * BLOCK + 4, &image[4..8])?;
        self.commit(&ix)
    }

    /// `raw` (the index block, all of `stock_copy` that is written) is the
    /// claim's first write cut short: a partial write of the index the
    /// claim makes of this region.
    fn torn_index(&mut self, scan: &Scan, raw: &[u8]) -> io::Result<bool> {
        let Some(spill) = spill_slots(&scan.used, scan.used.len().saturating_sub(SLOTS)) else {
            return Ok(false);
        };
        Ok(scan.copy_area_written == [INDEX_BLOCK]
            && partial_write_of(raw, &Index::image(&self.crcs(&scan.used)?, scan.method == ScanMethod::LittleFs, &spill)))
    }

    fn commit(&mut self, ix: &Index) -> Result<Claimed, FilesError> {
        // Block 0 (LittleFS superblock) becomes the claim record: the
        // region is the hub's from here.
        self.write_record(ClaimState::Erasing)?;
        self.erase_hub_areas(&ix.spill)?;
        self.write_record(ClaimState::Ready)?;
        Ok(Claimed::Now { copied: ix.blocks.len() })
    }

    /// Gives SONOFF's data back (see the module docs). Idempotent; the hub
    /// must not use the region meanwhile.
    pub fn restore(&mut self) -> Result<Restored, FilesError> {
        let record = self.record()?;
        let (copy, raw) = self.copy_state()?;
        let ix = match (record, copy) {
            (None, CopyState::None) => return Ok(Restored::Nothing),
            (None, CopyState::Other) => {
                // A claim cut short at its first write (the index), whose
                // blocks are SONOFF's untouched; anything else is not ours.
                let scan = self.scan()?;
                if self.torn_index(&scan, &raw)? {
                    self.erase(INDEX_BLOCK)?;
                    return Ok(Restored::Undone);
                }
                return Ok(Restored::Nothing);
            }
            (None, CopyState::Hub(ix)) => {
                // Never committed (the commit begins with block 0, a return
                // writes the claim blocks back last), written back already,
                // or SONOFF's file system changed since the copy: SONOFF's
                // blocks are its own, only the copy goes.
                if !ix.done || self.claim_blocks_intact(&ix)? {
                    self.erase_copy(Some(&ix))?;
                    return Ok(Restored::Undone);
                }
                // A return cut short while writing the claim blocks back.
                if !(ix.done && self.slots_verify(&ix)?) {
                    return Err(FilesError::CopyDamaged);
                }
                ix
            }
            (Some((_, rec)), copy) => {
                let ix = match copy {
                    CopyState::Hub(ix) if ix.done => ix,
                    _ => return Err(FilesError::CopyDamaged),
                };
                if !self.slots_verify(&ix)? {
                    return Err(FilesError::CopyDamaged);
                }
                if rec.state != ClaimState::Restoring {
                    self.write_record(ClaimState::Restoring)?;
                }
                ix
            }
        };
        self.write_back(&ix)?;
        self.erase_copy(Some(&ix))?;
        Ok(Restored::Restored { blocks: ix.blocks.len() })
    }

    fn slot_of(ix: &Index, block: u32) -> Option<u32> {
        ix.blocks.iter().position(|(b, _)| *b == block).map(|i| ix.slot(i))
    }

    /// `block` as copied (erased when it is not in the copy).
    fn put_back(&mut self, ix: &Index, block: u32) -> Result<(), FilesError> {
        match Self::slot_of(ix, block) {
            Some(slot) => {
                let data = self.read_block(slot)?;
                if self.read_block(block)? != data {
                    self.erase(block)?;
                    self.program(block, &data)?;
                }
            }
            None if !self.block_blank(block)? => self.erase(block)?,
            None => {}
        }
        Ok(())
    }

    fn write_back(&mut self, ix: &Index) -> Result<(), FilesError> {
        // The spill slots are SONOFF's free blocks, erased after.
        for block in HUB_AREAS.filter(|b| !ix.spill.contains(b)) {
            self.put_back(ix, block)?;
        }
        // The claim blocks last, the newest record's at the very end.
        let last = self.record()?.map_or(1, |(b, _)| b);
        self.put_back(ix, 1 - last)?;
        self.put_back(ix, last)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testutil::{CutFlash, cut_points};

    fn noise(seed: u32, n: usize) -> Vec<u8> {
        let mut x = seed.wrapping_mul(2_654_435_761) | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect()
    }

    /// SONOFF's LittleFS as on the lab unit: the superblock pair in blocks
    /// 0 and 1 and a file block inside `hubdata` (411), plus `extra` more
    /// blocks in use; erased elsewhere.
    fn sonoff(extra: &[u32]) -> Vec<u8> {
        let mut d = vec![0xFF; layout::SIZE as usize];
        for (i, &block) in [0u32, 1, 411].iter().chain(extra).enumerate() {
            let s = (block * BLOCK) as usize;
            let len = if block < 2 { 600 } else { 3000 };
            d[s..s + len].copy_from_slice(&noise(block + 7 * i as u32, len));
            if block < 2 {
                d[s..s + 8].copy_from_slice(&[(block + 1) as u8, 0, 0, 0, 0xF0, 0x0F, 0xFF, 0xF7]);
                d[s + 8..s + 16].copy_from_slice(b"littlefs");
            }
        }
        d
    }

    fn region(data: Vec<u8>) -> FilesRegion<CutFlash> {
        FilesRegion::new(CutFlash::new(data))
    }

    fn bytes(r: &FilesRegion<CutFlash>) -> &[u8] {
        &r.flash.data
    }

    /// The hub's view of a claimed region: records, the copy and, after a
    /// fresh claim (`erased`), nothing else.
    fn assert_claimed(r: &mut FilesRegion<CutFlash>, original: &[u8], copied: usize, erased: bool) {
        let st = r.status().unwrap();
        assert_eq!(st.content, Content::Claimed);
        assert!(st.ready(), "{st:?}");
        let CopyState::Hub(ix) = st.copy else { panic!("no copy: {st:?}") };
        assert!(ix.done);
        assert_eq!(ix.blocks.len(), copied);
        for (i, (block, crc)) in ix.blocks.iter().enumerate() {
            let s = (block * BLOCK) as usize;
            assert_eq!(crc32c(&original[s..s + BLOCK as usize]), *crc, "block {block}");
            let slot = (ix.slot(i) * BLOCK) as usize;
            assert_eq!(&bytes(r)[slot..slot + BLOCK as usize], &original[s..s + BLOCK as usize]);
        }
        for block in HUB_AREAS.filter(|b| !ix.spill.contains(b)) {
            let at = (block * BLOCK) as usize..((block + 1) * BLOCK) as usize;
            assert!(!erased || is_blank(&bytes(r)[at]), "the hub's areas are erased: block {block}");
        }
    }

    /// Writes some hub data into `hubdata`, `ota_store` and `radio`.
    fn use_region(r: &mut FilesRegion<CutFlash>) {
        for block in [2u32, 3, 411, 600, 897] {
            r.flash.write(block * BLOCK, &noise(block, 100)).unwrap();
        }
    }

    #[test]
    fn claim_copies_sonoffs_blocks_and_restore_gives_them_back() {
        let original = sonoff(&[]);
        let mut r = region(original.clone());
        let st = r.status().unwrap();
        assert_eq!((st.content, st.record, st.copy.clone()), (Content::LittleFs, None, CopyState::None));
        assert!(st.describe().contains("SONOFF's LittleFS"));
        let scan = r.scan().unwrap();
        assert_eq!(scan.used, [0, 1, 411]);
        assert!(scan.copy_area_used.is_empty());

        assert_eq!(r.claim().unwrap(), Claimed::Now { copied: 3 });
        assert_claimed(&mut r, &original, 3, true);
        assert_eq!(r.claim().unwrap(), Claimed::Already, "idempotent");
        assert!(r.status().unwrap().describe().starts_with("claimed by the hub"));

        use_region(&mut r);
        assert_eq!(r.restore().unwrap(), Restored::Restored { blocks: 3 });
        assert!(bytes(&r) == original, "the region is SONOFF's again, byte for byte");
        assert_eq!(r.restore().unwrap(), Restored::Nothing);
        assert_eq!(r.status().unwrap().content, Content::LittleFs);
    }

    #[test]
    fn an_erased_region_is_claimed_without_a_copy() {
        let original = vec![0xFF; layout::SIZE as usize];
        let mut r = region(original.clone());
        assert_eq!(r.status().unwrap().content, Content::Blank);
        assert_eq!(r.claim().unwrap(), Claimed::Now { copied: 0 });
        assert_claimed(&mut r, &original, 0, true);
        use_region(&mut r);
        assert_eq!(r.restore().unwrap(), Restored::Restored { blocks: 0 });
        assert!(bytes(&r) == original);
    }

    #[test]
    fn refusals_write_nothing() {
        // More blocks in use than the copy holds, spill slots included.
        let extra: Vec<u32> = (20..20 + CAPACITY as u32 - 2).collect();
        let full = sonoff(&extra);
        let mut r = region(full.clone());
        // The scan refuses: a claim by hand starts, its refusal has a code.
        assert_eq!(r.assess().unwrap(), Need::Claim);
        let e = r.claim().unwrap_err();
        assert!(matches!(e, FilesError::TooManyBlocks { used } if used == CAPACITY + 1), "{e:?}");
        assert_eq!(e.code(), "too_many_blocks");
        assert!(bytes(&r) == full);
        // Exactly as many fit.
        let fits = sonoff(&extra[1..]);
        let mut r = region(fits.clone());
        assert_eq!(r.claim().unwrap(), Claimed::Now { copied: CAPACITY });
        assert_claimed(&mut r, &fits, CAPACITY, true);
        assert_eq!(r.status().unwrap().ota_store_len(), layout::OTA_STORE.size - SPILL_MAX as u32 * BLOCK);
        assert_eq!(r.restore().unwrap(), Restored::Restored { blocks: CAPACITY });
        assert!(bytes(&r) == fits);
        // SONOFF's blocks in the spill area are not slots: refused when too
        // few are left.
        let crowded: Vec<u32> = (100..100 + SLOTS as u32).chain(SPILL).collect();
        let full = sonoff(&crowded);
        let mut r = region(full.clone());
        assert!(matches!(r.claim(), Err(FilesError::TooManyBlocks { .. })));
        assert!(bytes(&r) == full);

        // SONOFF's file system uses a block of stock_copy.
        let taken = sonoff(&[INDEX_BLOCK + 5]);
        let mut r = region(taken.clone());
        let e = r.claim().unwrap_err();
        assert!(matches!(&e, FilesError::CopyAreaInUse { blocks } if *blocks == [INDEX_BLOCK + 5]), "{e:?}");
        assert_eq!(e.code(), "copy_area_in_use");
        assert!(bytes(&r) == taken);
        // ... or its first block, which is no index of the hub's.
        let taken = sonoff(&[INDEX_BLOCK]);
        let mut r = region(taken.clone());
        assert!(matches!(r.claim(), Err(FilesError::CopyAreaInUse { .. })));
        assert_eq!(r.restore().unwrap(), Restored::Nothing, "not the hub's to undo");
        assert!(bytes(&r) == taken);

        // Neither LittleFS nor erased.
        let mut unknown = vec![0xFF; layout::SIZE as usize];
        unknown[..64].fill(0);
        let mut r = region(unknown.clone());
        assert_eq!(r.status().unwrap().content, Content::Unknown);
        let e = r.claim().unwrap_err();
        assert!(matches!(e, FilesError::UnknownContent), "{e:?}");
        assert_eq!(e.code(), "unknown_content");
        assert!(bytes(&r) == unknown);
    }

    /// Operations of an uninterrupted run of `f`.
    fn ops(data: &[u8], f: impl Fn(&mut FilesRegion<CutFlash>)) -> usize {
        let mut r = region(data.to_vec());
        f(&mut r);
        r.flash.ops
    }

    #[test]
    fn a_power_cut_anywhere_in_the_claim_then_claim_again_or_return_to_stock() {
        let original = sonoff(&[3, 700]);
        let total = ops(&original, |r| {
            r.claim().unwrap();
        });
        for k in cut_points(total) {
            for torn in [0, 9, 2048] {
                let mut r = FilesRegion::new(CutFlash::new(original.clone()).cut_at(k, torn));
                assert!(r.claim().is_err(), "cut at {k}");
                r.flash.power_on();
                let mut back = FilesRegion::new(r.flash.clone());
                // Claim again: the region becomes the hub's with the copy
                // (`Already` when the cut came after the last write).
                assert!(r.claim().is_ok(), "claim after a cut at {k}/{torn}: {:?}", r.status());
                assert_claimed(&mut r, &original, 5, true);
                r.restore().unwrap();
                assert!(bytes(&r) == original, "restore after the claim, cut at {k}/{torn}");
                // Or go back to stock right away.
                back.restore().unwrap_or_else(|e| panic!("restore after a cut at {k}/{torn}: {e}"));
                assert!(bytes(&back) == original, "restore after a cut at {k}/{torn}");
            }
        }
    }

    #[test]
    fn a_power_cut_anywhere_in_the_return_to_stock_then_again_or_claim_again() {
        let original = sonoff(&[3, 700]);
        let mut claimed = region(original.clone());
        claimed.claim().unwrap();
        use_region(&mut claimed);
        let claimed = claimed.into_inner().data;
        let total = ops(&claimed, |r| {
            r.restore().unwrap();
        });
        for k in cut_points(total) {
            for torn in [0, 9, 2048] {
                let mut r = FilesRegion::new(CutFlash::new(claimed.clone()).cut_at(k, torn));
                assert!(r.restore().is_err(), "cut at {k}");
                r.flash.power_on();
                let mut again = FilesRegion::new(r.flash.clone());
                r.restore().unwrap_or_else(|e| panic!("restore after a cut at {k}/{torn}: {e}"));
                assert!(bytes(&r) == original, "restore after a cut at {k}/{torn}");
                // Or claim again (the copy is kept until the restore ends).
                again.claim().unwrap_or_else(|e| panic!("claim after a cut at {k}/{torn}: {e}"));
                // The hub's data stay when the cut came before the restore
                // erased anything.
                assert_claimed(&mut again, &original, 5, false);
                again.restore().unwrap();
                assert!(bytes(&again) == original);
            }
        }
    }

    /// SONOFF's blocks beyond `stock_copy` (a staged MG24 update): three in
    /// spill slots at the end of `ota_store`, one SONOFF's own there.
    fn spilled() -> (Vec<u8>, usize) {
        let extra: Vec<u32> = (100..100 + SLOTS as u32 - 1).chain([SPILL.end - 2]).collect();
        (sonoff(&extra), 3 + extra.len())
    }

    #[test]
    fn blocks_beyond_stock_copy_spill_to_the_end_of_ota_store() {
        let (original, n) = spilled();
        let mut r = region(original.clone());
        assert_eq!(r.claim().unwrap(), Claimed::Now { copied: n });
        assert_claimed(&mut r, &original, n, true);
        let st = r.status().unwrap();
        let CopyState::Hub(ix) = &st.copy else { panic!() };
        // From the end down, SONOFF's block skipped.
        assert_eq!(ix.spill, [SPILL.end - 1, SPILL.end - 3, SPILL.end - 4]);
        assert_eq!(st.ota_store_len(), layout::OTA_STORE.size - 4 * BLOCK);
        assert!(st.describe().contains("3 at the end of ota_store"), "{}", st.describe());
        use_region(&mut r);
        assert_eq!(r.restore().unwrap(), Restored::Restored { blocks: n });
        assert!(bytes(&r) == original, "the region is SONOFF's again, byte for byte");
    }

    #[test]
    fn a_power_cut_anywhere_in_a_spilled_claim_or_return() {
        let (original, n) = spilled();
        let total = ops(&original, |r| {
            r.claim().unwrap();
        });
        for k in cut_points(total) {
            for torn in [0, 9] {
                let mut r = FilesRegion::new(CutFlash::new(original.clone()).cut_at(k, torn));
                assert!(r.claim().is_err(), "cut at {k}");
                r.flash.power_on();
                let mut back = FilesRegion::new(r.flash.clone());
                assert!(r.claim().is_ok(), "claim after a cut at {k}/{torn}: {:?}", r.status());
                assert_claimed(&mut r, &original, n, true);
                back.restore().unwrap_or_else(|e| panic!("restore after a cut at {k}/{torn}: {e}"));
                assert!(bytes(&back) == original, "restore after a cut at {k}/{torn}");
                // A return cut short, then finished.
                use_region(&mut r);
                let claimed = r.into_inner().data;
                let total = ops(&claimed, |r| {
                    r.restore().unwrap();
                });
                let j = k % total;
                let mut r = FilesRegion::new(CutFlash::new(claimed).cut_at(j, torn));
                assert!(r.restore().is_err(), "return cut at {j}");
                r.flash.power_on();
                r.restore().unwrap_or_else(|e| panic!("restore after a return cut at {j}/{torn}: {e}"));
                assert!(bytes(&r) == original, "return cut at {j}/{torn}");
            }
        }
    }

    /// The spilled claim's copy done, its commit not begun (the cut point:
    /// the last one before a claim record).
    fn spilled_copy_done() -> (Vec<u8>, Index) {
        let (original, _) = spilled();
        let total = ops(&original, |r| {
            r.claim().unwrap();
        });
        for k in (0..total).rev() {
            let mut r = FilesRegion::new(CutFlash::new(original.clone()).cut_at(k, 0));
            let _ = r.claim();
            r.flash.power_on();
            let st = r.status().unwrap();
            let d = r.into_inner().data;
            // Before the commit's first erase of block 0.
            if let (None, CopyState::Hub(ix), true) = (st.record, st.copy, d[..BLOCK as usize] == original[..BLOCK as usize]) {
                assert!(ix.done && !ix.spill.is_empty());
                return (d, ix);
            }
        }
        unreachable!()
    }

    /// Before the commit SONOFF's file system is live: its firmware may
    /// write a block the claim took as a spill slot (free there). Neither
    /// the claim made again nor the return to stock erases it.
    #[test]
    fn a_spill_slot_sonoff_used_after_the_copy_is_not_erased() {
        let (copied, ix) = spilled_copy_done();
        let slot = ix.spill[1];
        let mut changed = copied.clone();
        for (block, seed) in [(slot, 77u32), (411, 78)] {
            let at = (block * BLOCK) as usize;
            changed[at..at + BLOCK as usize].fill(0xFF);
            changed[at..at + 500].copy_from_slice(&noise(seed, 500));
        }
        // The copy's other spill slots hold the copy, the slots in
        // stock_copy too: SONOFF's file system is the original plus these.
        let mut sonoffs = changed.clone();
        for s in ix.spill.iter().filter(|s| **s != slot) {
            let at = (*s * BLOCK) as usize;
            sonoffs[at..at + BLOCK as usize].fill(0xFF);
        }
        sonoffs[(INDEX_BLOCK * BLOCK) as usize..].fill(0xFF);
        // Back to stock: the copy goes, SONOFF's block stays.
        let mut r = region(changed.clone());
        assert_eq!(r.restore().unwrap(), Restored::Undone);
        assert!(bytes(&r) == sonoffs, "SONOFF's block in a spill slot erased");
        // Claim again: copied again (SONOFF's block too), then returned.
        let mut r = region(changed);
        assert!(matches!(r.claim(), Ok(Claimed::Now { .. })));
        r.restore().unwrap();
        let at = (slot * BLOCK) as usize;
        assert_eq!(&bytes(&r)[at..at + 500], &noise(77, 500)[..], "SONOFF's block in a spill slot");
        assert!(bytes(&r) == sonoffs);
    }

    /// A firmware without spill slots (main before them) reads no claim
    /// record and no index on a spilled claim: it neither uses the region
    /// (its full ota_store would overwrite the spill slots) nor claims it
    /// again. Claims without spill slots keep the records it reads.
    #[test]
    fn a_spilled_claim_is_not_the_hubs_for_a_firmware_without_spill_slots() {
        // The parsers of the firmware before spill slots.
        let old_record = |b: &[u8]| {
            let word = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            b[..4] == RECORD_MAGIC && word(4) == 1 && crc32c(&b[..16]) == word(16)
        };
        let old_index = |b: &[u8]| {
            let word = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            b[..4] == INDEX_MAGIC && word(8) == 1 && (word(12) as usize) <= SLOTS
        };
        let (original, _) = spilled();
        let mut r = region(original);
        r.claim().unwrap();
        assert!(r.status().unwrap().ready());
        let d = bytes(&r).to_vec();
        let block = |n: u32| &d[(n * BLOCK) as usize..((n + 1) * BLOCK) as usize];
        assert!(!old_record(block(0)) && !old_record(block(1)), "no record the old firmware takes");
        assert!(!old_index(block(INDEX_BLOCK)));
        assert_eq!(layout::classify(block(0), block(1)), Content::Claimed);
        // The old boot then: no record, the first claim attempted: RAM only.
        let old_view = Status { content: Content::Claimed, record: None, copy: CopyState::Other };
        assert_eq!(boot_action(&old_view, true), BootAction::RamOnly);
        // A return to stock goes on with the spill record.
        r.restore().unwrap();
        // Without spill slots: the records and index the old firmware reads.
        let mut r = region(sonoff(&[]));
        r.claim().unwrap();
        let d = bytes(&r).to_vec();
        let block = |n: u32| &d[(n * BLOCK) as usize..((n + 1) * BLOCK) as usize];
        assert!(old_record(block(0)) && old_record(block(1)));
        assert!(old_index(block(INDEX_BLOCK)));
    }

    /// The boot policy over the life of a region: first boot claims,
    /// claimed boots use it, a refusal is not retried, an interrupted first
    /// claim is resumed, a return to stock is left alone.
    #[test]
    fn the_first_boot_claims_the_region() {
        let original = sonoff(&[]);
        let mut r = region(original.clone());
        let st = r.status().unwrap();
        assert_eq!(boot_action(&st, false), BootAction::Claim, "first boot");
        assert_eq!(boot_action(&st, true), BootAction::RamOnly, "refused before");
        // A first claim cut short before its commit: resumed.
        let mut cut = FilesRegion::new(CutFlash::new(original.clone()).cut_at(2, 9));
        assert!(cut.claim().is_err());
        cut.flash.power_on();
        assert_eq!(boot_action(&cut.status().unwrap(), false), BootAction::Claim);
        // Claimed: used; cut short after the commit: finished.
        r.claim().unwrap();
        assert_eq!(boot_action(&r.status().unwrap(), true), BootAction::Use);
        let mut erasing = FilesRegion::new(r.flash.clone());
        erasing.flash.erase(1).unwrap();
        assert_eq!(boot_action(&erasing.status().unwrap(), true), BootAction::Finish);
        // A return to stock cut short: left for `stock confirm`.
        let mut back = FilesRegion::new(r.flash.clone().cut_at(r.flash.ops + 3, 0));
        assert!(back.restore().is_err());
        back.flash.power_on();
        let st = back.status().unwrap();
        assert_eq!(st.record.map(|x| x.state), Some(ClaimState::Restoring));
        assert_eq!(boot_action(&st, true), BootAction::RamOnly);
    }

    #[test]
    fn a_too_many_blocks_refusal_of_a_firmware_without_spill_is_retried() {
        let old = "refused: SONOFF's file system has 65 blocks in use, the copy holds 29: reset SONOFF's settings \
                   (a staged MG24 update takes many blocks) or take a USB backup";
        assert!(!attempted(Some(old)));
        assert!(!attempted(None));
        assert!(attempted(Some("claimed")));
        assert!(attempted(Some("refused: the files partition holds neither SONOFF's LittleFS nor erased flash")));
        let now = format!("refused: {}", FilesError::TooManyBlocks { used: 200 });
        assert!(attempted(Some(&now)), "{now}");
    }

    #[test]
    fn a_committed_claim_cut_short_is_finished_by_claim() {
        let original = sonoff(&[]);
        let mut r = region(original.clone());
        r.claim().unwrap();
        // As if the power failed while erasing the hub's areas: the first
        // record only, a block not erased yet.
        r.flash.erase(1).unwrap();
        r.flash.write(5 * BLOCK, &[0x00; 16]).unwrap();
        let st = r.status().unwrap();
        assert_eq!(st.record.map(|r| r.state), Some(ClaimState::Erasing));
        assert!(!st.ready());
        assert!(st.describe().contains("finished at boot"));
        assert_eq!(r.claim().unwrap(), Claimed::Now { copied: 3 });
        assert_claimed(&mut r, &original, 3, true);
    }

    #[test]
    fn sonoffs_superblock_changed_after_an_interrupted_copy() {
        let original = sonoff(&[]);
        // Cut while the second slot is written: the copy is not done ...
        let mut r = FilesRegion::new(CutFlash::new(original.clone()).cut_at(3, 100));
        assert!(r.claim().is_err());
        r.flash.power_on();
        assert!(matches!(r.status().unwrap().copy, CopyState::Hub(Index { done: false, .. })));
        let mut cut = r.into_inner();
        // ... then SONOFF's firmware ran and rewrote its superblock.
        cut.write(64, &[0u8; 8]).unwrap();
        let mut after = original.clone();
        after[64..72].fill(0);
        let mut back = FilesRegion::new(cut.clone());
        assert_eq!(back.restore().unwrap(), Restored::Undone);
        assert!(bytes(&back) == after);
        let mut r = FilesRegion::new(cut);
        assert_eq!(r.claim().unwrap(), Claimed::Now { copied: 3 });
        assert_claimed(&mut r, &after, 3, true);
    }

    #[test]
    fn sonoffs_file_system_changed_after_an_interrupted_copy_is_copied_again() {
        let original = sonoff(&[]);
        // The copy is written (index body, magic, 3 slots, DONE), the
        // commit not begun ...
        let mut r = FilesRegion::new(CutFlash::new(original.clone()).cut_at(6, 0));
        assert!(r.claim().is_err());
        r.flash.power_on();
        assert!(matches!(r.status().unwrap().copy, CopyState::Hub(Index { done: true, .. })));
        // ... then SONOFF's firmware ran and wrote another block.
        let mut changed = r.into_inner();
        changed.write(800 * BLOCK, &noise(1, 64)).unwrap();
        let mut after = original.clone();
        let at = (800 * BLOCK) as usize;
        after[at..at + 64].copy_from_slice(&noise(1, 64));
        let mut r = FilesRegion::new(changed);
        // Back to stock now: SONOFF's newer block stays, the copy goes.
        let mut back = FilesRegion::new(r.flash.clone());
        assert_eq!(back.restore().unwrap(), Restored::Undone);
        assert!(bytes(&back) == after);
        // Or claim: the copy is made again.
        assert_eq!(r.claim().unwrap(), Claimed::Now { copied: 4 });
        assert_claimed(&mut r, &after, 4, true);
        r.restore().unwrap();
        assert!(bytes(&r) == after);
    }

    /// SONOFF's firmware on a claimed region (the bootloader fell back to
    /// it): its mount fails on the claim records, it formats the region and
    /// writes its default files: new superblocks in blocks 0 and 1, a file
    /// block at 411. The hub's other blocks and `stock_copy` stay.
    fn reformat(data: &mut [u8]) {
        for block in [0u32, 1, 411] {
            let s = (block * BLOCK) as usize;
            data[s..s + BLOCK as usize].fill(0xFF);
            let len = if block < 2 { 300 } else { 1000 };
            data[s..s + len].copy_from_slice(&noise(block + 1000, len));
            if block < 2 {
                data[s..s + 8].copy_from_slice(&[1, 0, 0, 0, 0xF0, 0x0F, 0xFF, 0xF7]);
                data[s + 8..s + 16].copy_from_slice(b"littlefs");
            }
        }
    }

    /// SONOFF's original data claimed, the region used by the hub, then
    /// reformatted by SONOFF's firmware.
    fn reformatted() -> (Vec<u8>, Vec<u8>) {
        let original = sonoff(&[]);
        let mut r = region(original.clone());
        r.claim().unwrap();
        use_region(&mut r);
        let mut d = r.into_inner().data;
        reformat(&mut d);
        (original, d)
    }

    const RECOVERABLE: Need = Need::Changed { copy_ok: true, content_ok: true };

    #[test]
    fn a_region_sonoffs_firmware_reformatted_is_claimed_again_keeping_the_first_copy() {
        let (original, d) = reformatted();
        let mut r = region(d.clone());
        let st = r.status().unwrap();
        assert_eq!((st.content, st.record), (Content::LittleFs, None));
        assert!(matches!(st.copy, CopyState::Hub(Index { done: true, .. })));
        assert_eq!(boot_action(&st, true), BootAction::RamOnly, "not claimed again at boot");
        assert_eq!(r.assess().unwrap(), RECOVERABLE);
        // The plain claim refuses it, writing nothing.
        let e = r.claim().unwrap_err();
        assert!(matches!(e, FilesError::Inconsistent), "{e:?}");
        assert!(bytes(&r) == d);
        // A claim by hand: with the hub's record of its claim, recover;
        // without it, ambiguous.
        let check = |recover, before| claim_check(RECOVERABLE, recover, before).map_err(|e| e.code());
        assert_eq!(check(false, true), Err("sonoff_reformatted"));
        assert_eq!(check(true, true), Ok(()));
        assert_eq!(check(true, false), Err("changed_since_copy"));
        assert_eq!(check(false, false), Err("changed_since_copy"));
        // The first claim's copy (SONOFF's original data) is kept, SONOFF's
        // new file system and the hub's old data are erased.
        assert_eq!(r.recover().unwrap(), Claimed::Now { copied: 3 });
        assert_claimed(&mut r, &original, 3, true);
        assert_eq!(r.assess().unwrap(), Need::Nothing);
        assert!(matches!(r.recover(), Err(FilesError::AlreadyClaimed)));
        // `stock confirm` gives SONOFF's original data back.
        use_region(&mut r);
        assert_eq!(r.restore().unwrap(), Restored::Restored { blocks: 3 });
        assert!(bytes(&r) == original);
    }

    #[test]
    fn a_power_cut_anywhere_in_the_recovery_then_the_boot_or_recover_again() {
        let (original, d) = reformatted();
        let total = ops(&d, |r| {
            r.recover().unwrap();
        });
        for k in cut_points(total) {
            for torn in [0, 9, 2048] {
                let mut r = FilesRegion::new(CutFlash::new(d.clone()).cut_at(k, torn));
                assert!(r.recover().is_err(), "cut at {k}");
                r.flash.power_on();
                let st = r.status().unwrap();
                match boot_action(&st, true) {
                    BootAction::Use => {}
                    BootAction::Finish => assert_eq!(r.claim().unwrap(), Claimed::Now { copied: 3 }),
                    BootAction::RamOnly => {
                        assert_eq!(r.assess().unwrap(), RECOVERABLE, "cut at {k}/{torn}");
                        r.recover().unwrap_or_else(|e| panic!("recover after a cut at {k}/{torn}: {e}"));
                    }
                    BootAction::Claim => panic!("cut at {k}/{torn}: {st:?}"),
                }
                assert_claimed(&mut r, &original, 3, true);
                r.restore().unwrap();
                assert!(bytes(&r) == original, "restore after a cut at {k}/{torn}");
            }
        }
    }

    /// Recover refuses, writing nothing, in every other state: never over
    /// a valid claim record, a copy that does not verify or unknown data.
    #[test]
    fn recover_refuses_any_other_state() {
        let refused = |data: Vec<u8>, need: Need, code: &str| {
            let mut r = region(data.clone());
            assert_eq!(r.assess().unwrap(), need, "{code}");
            assert_eq!(claim_check(need, true, true).map_err(|e| e.code()), Err(code));
            assert_eq!(r.recover().map_err(|e| e.code()), Err(code));
            assert!(bytes(&r) == data, "{code}: nothing written");
        };
        // Never claimed (SONOFF's or erased): the plain claim.
        refused(sonoff(&[]), Need::Claim, "not_reformatted");
        refused(vec![0xFF; layout::SIZE as usize], Need::Claim, "not_reformatted");
        assert_eq!(claim_check(Need::Claim, false, true).map_err(|e| e.code()), Ok(()));
        // The hub's region with its data.
        let mut r = region(sonoff(&[]));
        r.claim().unwrap();
        use_region(&mut r);
        let hubs = r.into_inner().data;
        refused(hubs.clone(), Need::Nothing, "already_claimed");
        assert_eq!(claim_check(Need::Nothing, false, true).map_err(|e| e.code()), Err("already_claimed"));
        // A committed claim cut short: the plain claim (or the boot)
        // finishes it.
        let mut erasing = hubs.clone();
        erasing[BLOCK as usize..2 * BLOCK as usize].fill(0xFF);
        refused(erasing, Need::Claim, "not_reformatted");
        // An interrupted copy.
        let mut r = FilesRegion::new(CutFlash::new(sonoff(&[])).cut_at(3, 100));
        assert!(r.claim().is_err());
        r.flash.power_on();
        refused(r.into_inner().data, Need::Claim, "not_reformatted");
        // Reformatted, but a slot of the copy changed.
        let (_, mut d) = reformatted();
        let slot = ((INDEX_BLOCK + 2) * BLOCK) as usize;
        d[slot] ^= 0xFF;
        refused(d, Need::Changed { copy_ok: false, content_ok: true }, "copy_damaged");
        // Reformatted into something that is not LittleFS.
        let (_, mut d) = reformatted();
        for block in 0..2 {
            d[(block * BLOCK) as usize + 8] = b'X';
        }
        refused(d, Need::Changed { copy_ok: true, content_ok: false }, "unknown_content");
        // The hub's region whose two records both fail to verify: its data
        // stay.
        let mut d = hubs;
        for block in 0..2 {
            d[(block * BLOCK) as usize + 12] ^= 0xFF;
        }
        refused(d, Need::Changed { copy_ok: true, content_ok: false }, "unknown_content");
    }

    /// A claim completed without the gateway's record of it (here: its
    /// commit cut short, finished at the next boot) gets the record at that
    /// boot, so that a later reformat by SONOFF's firmware can be
    /// recovered.
    #[test]
    fn the_claim_record_is_written_once_the_region_is_the_hubs() {
        let original = sonoff(&[]);
        let mut r = region(original.clone());
        r.claim().unwrap();
        r.flash.erase(1).unwrap();
        let cut = r.into_inner().data;
        for record in [None, Some("refused: flash: power cut")] {
            let mut r = region(cut.clone());
            let st = r.status().unwrap();
            assert_eq!(boot_action(&st, record.is_some()), BootAction::Finish);
            r.claim().unwrap();
            let written = boot_record(true, record);
            assert_eq!(written, Some(CLAIM_RECORD), "{record:?}");
            assert_eq!(boot_record(true, written), None, "written once");
            // Later SONOFF's firmware reformats the region.
            use_region(&mut r);
            let mut d = r.into_inner().data;
            reformat(&mut d);
            let need = region(d).assess().unwrap();
            assert_eq!(claim_check(need, true, written == Some(CLAIM_RECORD)).map_err(|e| e.code()), Ok(()));
        }
        // Not the hub's region: the record stays as it is.
        assert_eq!(boot_record(false, Some(CLAIM_RECORD)), None);
        assert_eq!(boot_record(false, Some("refused: x")), None);
        assert_eq!(boot_record(false, None), None);
    }
}
