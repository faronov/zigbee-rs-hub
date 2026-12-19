//! The updater's own update, done by the hub (docs/safeboot.md, "Updating
//! the updater"): the running, confirmed hub (`ota_0`) rewrites `factory`
//! with the updater image of a signed release for exactly its board. The
//! updater never rewrites itself; the bootloader and the partition table
//! are never touched, nor is `otadata`: it keeps selecting the hub
//! throughout, so a power cut at any point leaves a hub that boots.
//!
//! **What is installed** (all checked before anything is erased):
//!
//! - a release statement (`hub_update::statement`, from the release's
//!   `image-signatures.json`) of the file, signed with a release key of
//!   *this hub image* ([`crate::release::RELEASE_KEYS`]); a hub without
//!   keys installs no updater. It names faronov/zigbee-rs-hub, a `hub-v*`
//!   tag, this hub's board id and the role `safeboot`, the size and the
//!   SHA-256;
//! - the image: an ESP application for this chip whose version is
//!   `zrh-safeboot-<v>` (the statement's file name starts with it), not
//!   older than the updater installed (as verified whole: never a
//!   downgrade; the same version reinstalls), with a trust marker
//!   ([`crate::release::TRUST_OFFSET`]) that names keys, among them the key
//!   that signed its statement: the new updater checks releases with the
//!   key this hub vouched for it with (a keyless updater, or one of other
//!   keys only, is refused);
//! - the whole file, streamed twice ([`Pass`]): the first pass only hashes
//!   it (the statement's size and SHA-256) and keeps a digest of every
//!   chunk; nothing is written. The second pass writes it, each chunk
//!   compared with the first pass's before it is written. No RAM buffer of
//!   the image (the classic ESP32's largest free block is about 100 KB):
//!   4 KiB of the first sector and 10 bytes per chunk.
//!
//! **How it is written** (second pass): a [`Record`] goes into NVS first
//! ([`Journal`]: `sb/upd`), then the first sector of `factory` is erased (the
//! partition holds no valid image from here on), the rest is written in
//! order (each sector erased as it is reached), the first sector last
//! (its 4 KiB were kept in RAM). The whole partition is then read back and
//! hashed against the statement; the record is removed. A record left at
//! boot ([`boot_check`]) is checked the same way: the new updater read back
//! whole, the install is done; otherwise the updater is [`Health::Broken`].
//!
//! **While the updater is broken or being written** the hub refuses
//! everything that would start it ([`Updater::app_update_blocked`]): its
//! own app updates (`firmware/safeboot`), the crash loop's and the quick
//! resets' way to the updater. The hub runs on (otadata still selects it);
//! the install is started again by a client (the web UI, Home Assistant),
//! which still has the file.

use hub_core::espimage::{self, Header};
use sha2::{Digest, Sha256};

use crate::handoff::{clean, pairs};
use crate::image::Refused;
use crate::release::{HUB_REPO, TRUST_LEN, TRUST_OFFSET, key_id, newer, parse_trust_marker};
use crate::slot::Trial;
use crate::statement::{Authenticity, Expect, Provenance, Statement};
use crate::{hex, unhex32};

/// The flash's erase unit.
pub const SECTOR: u32 = 4096;
/// Largest chunk.
pub const CHUNK_MAX: usize = 4096;
/// The start of every updater's app version (`zrh-safeboot-0.2.1`).
pub const VERSION_PREFIX: &str = "zrh-safeboot-";
/// The statement's role of an updater file (`boards[].files.safeboot`).
pub const ROLE: &str = "safeboot";
/// The first chunk holds at least the image header, the app description
/// and the trust marker.
pub const HEAD_MIN: usize = TRUST_OFFSET as usize + TRUST_LEN;
/// An install without a request for this long is dropped (a client gone).
pub const IDLE_MS: u64 = 120_000;

/// The `factory` partition.
pub trait Flash {
    /// Its size.
    fn size(&self) -> u32;
    /// Erases `len` bytes at `offset` (both multiples of [`SECTOR`]).
    fn erase(&mut self, offset: u32, len: u32) -> Result<(), String>;
    /// Writes `data` at `offset` (erased before).
    fn write(&mut self, offset: u32, data: &[u8]) -> Result<(), String>;
    /// Reads `buf.len()` bytes at `offset`.
    fn read(&self, offset: u32, buf: &mut [u8]) -> Result<(), String>;
    /// The next boot is the hub's slot (`ota_0`), not `factory`: checked
    /// before every erase and write, so the bootloader never selects the
    /// partition being written (a hand-over to the updater refused or not).
    fn hub_selected(&self) -> bool;
}

/// Where the [`Record`] of an install under way is kept (NVS `sb/upd`,
/// [`crate::handoff::nvs::UPDATER`]).
pub trait Journal {
    /// Stores `r`, or removes the record (`None`).
    fn store(&mut self, r: Option<&Record>) -> Result<(), String>;
    /// Reads the records again ([`Records::load`]).
    fn load(&mut self) -> Loaded;
}

/// The key-value store the install's record is kept in (NVS namespace
/// `sb`). A `set` need not be atomic: esp-idf-svc's `EspNvs::set_str`
/// erases the key before it writes, so a power cut in it can lose the
/// key's old value as well as the new one.
pub trait Kv {
    /// The value of `key` (`Ok(None)`: absent; `Err`: it could not be read).
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    /// Sets `key` to `value`.
    fn set(&mut self, key: &str, value: &str) -> Result<(), String>;
    /// Removes `key`; an absent one is no error.
    fn remove(&mut self, key: &str) -> Result<(), String>;
}

/// The keys the install's record alternates between (`sb/j0`, `sb/j1`).
/// Records of unreleased development builds under other keys (`sb/upd`,
/// `sb/upd2`: [`LEGACY_KEYS`]) are ignored.
pub const RECORD_KEYS: [&str; 2] = [crate::handoff::nvs::UPDATER, crate::handoff::nvs::UPDATER2];

/// Keys of the install's record in development builds before
/// [`RECORD_KEYS`] (never released): ignored, erased at boot.
pub const LEGACY_KEYS: [&str; 2] = ["upd", "upd2"];

/// What [`Records::load`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Loaded {
    /// The newest readable record.
    pub record: Option<Record>,
    /// Why a key could not be read or held something other than a record
    /// (none: each key absent or a whole record). [`boot_check`] then
    /// never takes `factory`'s head alone for a whole updater.
    pub doubt: Option<String>,
}

impl From<Option<Record>> for Loaded {
    fn from(record: Option<Record>) -> Self {
        Loaded {
            record,
            doubt: None,
        }
    }
}

/// One key of the install's record.
enum Slot {
    Absent,
    Record(u32, Record),
    /// Something other than a record with its generation.
    Corrupt(String),
    /// Not read.
    Unread(String),
}

/// Whether generation `a` is newer than `b` (serial-number arithmetic:
/// across the wrap from `u32::MAX` to 0).
fn newer_gen(a: u32, b: u32) -> bool {
    a != b && a.wrapping_sub(b) < 1 << 31
}

/// The install's record in two keys ([`RECORD_KEYS`]) of a [`Kv`]: a new
/// record goes into the key that does not hold the newest one, with a
/// generation one higher, so a power cut while it is written leaves the
/// one before (a repair's floor is never lost); the newest whole one
/// counts, and a key that cannot be read or holds no record puts the
/// whole journal in doubt ([`Loaded::doubt`]). Removed older first, each
/// key whether or not it reads, the newest as last read or written (a
/// cut in between leaves it); not at all while that is not known.
pub struct Records<K> {
    /// The store.
    pub kv: K,
    /// The newest record's key as last read whole or written: cleared
    /// after (older key first) without reading the keys again.
    newest: Option<usize>,
}

impl<K: Kv> Records<K> {
    /// The records in `kv`.
    pub const fn new(kv: K) -> Self {
        Records { kv, newest: None }
    }

    fn slots(&self) -> [Slot; 2] {
        RECORD_KEYS.map(|k| match self.kv.get(k) {
            Err(e) => Slot::Unread(format!("{k}: {e}")),
            Ok(None) => Slot::Absent,
            Ok(Some(s)) => {
                let generation = pairs(&s)
                    .ok()
                    .and_then(|mut p| p.find(|(k, _)| *k == "gen"))
                    .and_then(|(_, v)| v.parse().ok());
                match (generation, Record::parse(&s)) {
                    (Some(g), Ok(r)) => Slot::Record(g, r),
                    (None, _) => Slot::Corrupt(format!("{k}: no generation")),
                    (_, Err(e)) => Slot::Corrupt(format!("{k}: {e}")),
                }
            }
        })
    }

    /// The newest whole record's key (key 0 on a tie).
    fn newest(slots: &[Slot; 2]) -> Option<usize> {
        match (&slots[0], &slots[1]) {
            (Slot::Record(a, _), Slot::Record(b, _)) => Some(usize::from(newer_gen(*b, *a))),
            (Slot::Record(..), _) => Some(0),
            (_, Slot::Record(..)) => Some(1),
            _ => None,
        }
    }

    /// The newest whole record, and any doubt.
    pub fn load(&mut self) -> Loaded {
        let slots = self.slots();
        let newest = Self::newest(&slots);
        let mut out = Loaded::default();
        for (i, s) in slots.into_iter().enumerate() {
            match s {
                Slot::Record(_, r) if Some(i) == newest => out.record = Some(r),
                Slot::Corrupt(why) | Slot::Unread(why) => out.doubt = Some(why),
                _ => {}
            }
        }
        self.newest = if out.doubt.is_some() { None } else { newest };
        out
    }
}

impl<K: Kv> Journal for Records<K> {
    fn store(&mut self, r: Option<&Record>) -> Result<(), String> {
        let slots = self.slots();
        let newest = Self::newest(&slots);
        match r {
            Some(r) => {
                // A key not read may hold the newest record: nothing is written then.
                if let Some(Slot::Unread(why)) = slots.iter().find(|s| matches!(s, Slot::Unread(_)))
                {
                    return Err(format!(
                        "the updater install's record cannot be read ({why})"
                    ));
                }
                let (at, generation) = match newest {
                    Some(n) => match &slots[n] {
                        Slot::Record(g, _) => (1 - n, g.wrapping_add(1)),
                        _ => unreachable!("the newest slot holds a record"),
                    },
                    // Over something that is no record, if a key holds one.
                    None => (
                        usize::from(
                            matches!(slots[1], Slot::Corrupt(_))
                                && !matches!(slots[0], Slot::Corrupt(_)),
                        ),
                        1,
                    ),
                };
                self.newest = None;
                self.kv.set(
                    RECORD_KEYS[at],
                    &format!("{};gen={generation}", r.encode()?),
                )?;
                self.newest = Some(at);
                Ok(())
            }
            None => {
                // The newest as last read whole or written, never guessed from a read now.
                let last = match self.newest {
                    Some(n) => n,
                    None => {
                        let l = self.load();
                        if let Some(d) = l.doubt {
                            return Err(format!("the records are kept for now ({d})"));
                        }
                        match self.newest {
                            Some(n) => n,
                            None => return Ok(()),
                        }
                    }
                };
                // The older key first, whatever it reads as; the newest only once that went.
                self.kv.remove(RECORD_KEYS[1 - last])?;
                self.kv.remove(RECORD_KEYS[last])?;
                self.newest = None;
                Ok(())
            }
        }
    }

    fn load(&mut self) -> Loaded {
        Records::load(self)
    }
}

/// An install being written: kept until the new updater read back whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The version written (`zrh-safeboot-0.2.1`).
    pub version: String,
    /// The release (`hub-v0.7.1`).
    pub tag: String,
    /// The updater's version before (`zrh-safeboot-0.2.0`; empty: none
    /// readable): the floor of a repair (no downgrade through a cut).
    pub from: String,
    /// The image's size.
    pub size: u32,
    /// Its SHA-256.
    pub sha256: [u8; 32],
}

impl Record {
    /// The NVS string.
    pub fn encode(&self) -> Result<String, String> {
        Ok(format!(
            "v1;version={};tag={};from={};size={};sha256={}",
            clean(&self.version)?,
            clean(&self.tag)?,
            clean(&self.from)?,
            self.size,
            hex(&self.sha256)
        ))
    }

    /// From its NVS string.
    pub fn parse(s: &str) -> Result<Record, String> {
        let (mut version, mut tag, mut from, mut size, mut sha256) =
            (None, String::new(), String::new(), None, None);
        for (k, v) in pairs(s)? {
            match k {
                "version" => version = Some(v.to_string()),
                "tag" => tag = v.into(),
                "from" => from = v.into(),
                "size" => size = v.parse().ok(),
                "sha256" => sha256 = unhex32(v),
                _ => {}
            }
        }
        match (version, size, sha256) {
            (Some(version), Some(size), Some(sha256)) => Ok(Record {
                version,
                tag,
                from,
                size,
                sha256,
            }),
            _ => Err(format!("incomplete: {s:?}")),
        }
    }
}

/// What `factory` holds, as far as the hub knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    /// A whole updater image ([`verify`]).
    Ok,
    /// No usable updater: an install that did not finish, or no updater
    /// image at all. The text says why.
    Broken(String),
    /// `factory` could not be read ([`verify`]'s I/O error): verified again
    /// before a repair. Nothing starts the updater meanwhile.
    Unread(String),
}

/// A whole updater image in `factory` ([`verify`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// Its length (the file's: the image and its appended SHA-256).
    pub len: u32,
    /// The SHA-256 of those bytes (a release file's).
    pub sha256: [u8; 32],
    /// Its version (`zrh-safeboot-0.2.1`).
    pub version: String,
}

/// What [`verify`] found in `factory`, read without error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// A whole updater image the bootloader takes on this chip.
    Whole(Image),
    /// No such image: why.
    Invalid(String),
}

/// The chip the hub runs on, as the bootloader checks an image against it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    /// [`espimage::chip`] id.
    pub chip: u16,
    /// Its revision (`major * 100 + minor`, as ESP-IDF's `efuse_hal_chip_revision`).
    pub revision: u16,
}

/// The oldest updater a repair of a broken one may install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Floor {
    /// None: nothing readable was there before the install that broke it,
    /// or no install's record at all.
    Absent,
    /// The version the unfinished install replaced.
    Version(String),
    /// The records could not be read: read again before a repair.
    Unknown,
}

impl Floor {
    /// From the install's records.
    pub fn of(loaded: &Loaded) -> Floor {
        match (&loaded.record, &loaded.doubt) {
            (_, Some(_)) => Floor::Unknown,
            (Some(r), None) if !r.from.is_empty() => Floor::Version(r.from.clone()),
            _ => Floor::Absent,
        }
    }
}

/// [`boot_check`]'s verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootCheck {
    /// The updater's health.
    pub health: Health,
    /// What happened to an install found under way, for the log and
    /// `firmware/status`.
    pub message: Option<String>,
    /// The records are done with (the updater is whole): remove them.
    pub clear: bool,
    /// The updater verified whole.
    pub image: Option<Image>,
}

/// The flash ranges an image's segment is mapped from through the MMU, in
/// 64 KiB pages (ESP-IDF's `should_map`: `SOC_IROM_*`, `SOC_DROM_*`).
fn mapped(chip: u16, addr: u32) -> bool {
    let ranges: &[(u32, u32)] = match chip {
        espimage::chip::ESP32 => &[(0x400D_0000, 0x4040_0000), (0x3F40_0000, 0x3F80_0000)],
        espimage::chip::ESP32S3 => &[(0x4200_0000, 0x4400_0000), (0x3C00_0000, 0x3E00_0000)],
        _ => &[],
    };
    ranges.iter().any(|&(lo, hi)| (lo..hi).contains(&addr))
}

/// Whether `factory` holds a whole updater image the bootloader boots on
/// `target` (ESP-IDF 5.5's `esp_image_verify`: the chip id and revision
/// range, at most 16 segments, each 4-byte aligned and below 16 MB, the
/// first one long enough for the app description, mapped ones aligned to
/// their 64 KiB page; the checksum and the appended SHA-256), with an
/// updater's version: the one test of a healthy updater, whatever the
/// install's records say. `Err`: a read failed, nothing is known.
pub fn verify(flash: &dyn Flash, target: Target) -> Result<Verdict, String> {
    let size = flash.size();
    let invalid = |why: &str| Ok(Verdict::Invalid(why.into()));
    // Reads within the partition; past its end the image is not whole.
    let read = |at: u32, buf: &mut [u8]| -> Result<bool, String> {
        match at.checked_add(buf.len() as u32) {
            Some(end) if end <= size => flash.read(at, buf).map(|_| true),
            _ => Ok(false),
        }
    };
    let mut head = vec![0u8; espimage::HEAD_LEN];
    if !read(0, &mut head)? {
        return invalid("factory is smaller than an image's head");
    }
    let h = &head[..24];
    if h[0] != espimage::MAGIC || h[1] == 0 || h[1] > 16 {
        return invalid("no app image");
    }
    let le16 = |at: usize| u16::from_le_bytes([h[at], h[at + 1]]);
    if le16(12) != target.chip {
        return invalid("an image for another chip");
    }
    let (min, max) = (le16(15), le16(17));
    if target.revision < min || (max != 0 && max != u16::MAX && target.revision > max) {
        return invalid("an image for another chip revision");
    }
    if h[23] != 1 {
        return invalid("no SHA-256 appended");
    }
    let version = match Header::parse(&head).and_then(|h| h.app()) {
        Ok(a) if a.version.as_str().starts_with(VERSION_PREFIX) => a.version.as_str().to_string(),
        _ => return invalid("not an updater image"),
    };
    let mut sha = Sha256::new();
    sha.update(h);
    let (mut at, mut sum) = (24u32, 0xEFu8);
    let mut buf = vec![0u8; SECTOR as usize];
    for index in 0..h[1] {
        let mut seg = [0u8; 8];
        if !read(at, &mut seg)? {
            return invalid("a segment beyond factory");
        }
        sha.update(seg);
        at += 8;
        let load = u32::from_le_bytes([seg[0], seg[1], seg[2], seg[3]]);
        let len = u32::from_le_bytes([seg[4], seg[5], seg[6], seg[7]]);
        if len % 4 != 0 || len >= 0x100_0000 {
            return invalid("a segment of an invalid length");
        }
        // sizeof(esp_app_desc_t)
        if index == 0 && len < 256 {
            return invalid("a first segment too short for the app description");
        }
        if mapped(target.chip, load) && at % 0x1_0000 != load % 0x1_0000 {
            return invalid("a mapped segment off its page");
        }
        let mut left = len;
        while left > 0 {
            let n = left.min(SECTOR) as usize;
            if !read(at, &mut buf[..n])? {
                return invalid("a segment beyond factory");
            }
            sha.update(&buf[..n]);
            sum = buf[..n].iter().fold(sum, |s, b| s ^ b);
            at += n as u32;
            left -= n as u32;
        }
    }
    // The checksum ends the image's last 16-byte block; the SHA-256 follows.
    let tail = (16 - at % 16) as usize;
    let mut digest = [0u8; 32];
    if !read(at, &mut buf[..tail])? || !read(at + tail as u32, &mut digest)? {
        return invalid("the image's end beyond factory");
    }
    sha.update(&buf[..tail]);
    if buf[tail - 1] != sum {
        return invalid("checksum mismatch");
    }
    // The file's SHA-256: the image and its digest.
    let mut file = sha.clone();
    file.update(digest);
    if <[u8; 32]>::from(sha.finalize()) != digest {
        return invalid("SHA-256 mismatch");
    }
    Ok(Verdict::Whole(Image {
        len: at + tail as u32 + 32,
        sha256: file.finalize().into(),
        version,
    }))
}

/// SHA-256 of the first `size` bytes of `flash`.
fn hash(flash: &dyn Flash, size: u32) -> Result<[u8; 32], String> {
    let mut sha = Sha256::new();
    let mut buf = vec![0u8; SECTOR as usize];
    let mut at = 0;
    while at < size {
        let n = (size - at).min(SECTOR) as usize;
        flash.read(at, &mut buf[..n])?;
        sha.update(&buf[..n]);
        at += n as u32;
    }
    Ok(sha.finalize().into())
}

/// The version of the updater image `flash` starts with (`None`: none).
pub fn installed(flash: &dyn Flash) -> Option<String> {
    let mut head = vec![0u8; espimage::HEAD_LEN];
    flash.read(0, &mut head).ok()?;
    let v = Header::parse(&head).ok()?.app().ok()?.version;
    v.as_str()
        .starts_with(VERSION_PREFIX)
        .then(|| v.as_str().to_string())
}

/// At boot: `factory` verified ([`verify`]). Whole: the updater is
/// healthy, whatever the install's records say (they go); an install
/// counts as done only when the image is its file (size and SHA-256). Not
/// whole: broken; the records say which install did not finish and give
/// its floor ([`Floor::of`]). Not read: [`Health::Unread`].
pub fn boot_check(flash: &dyn Flash, target: Target, loaded: &Loaded) -> BootCheck {
    let image = match verify(flash, target) {
        Err(e) => {
            let why = format!("factory could not be read ({e})");
            return BootCheck {
                health: Health::Unread(why.clone()),
                message: Some(why),
                clear: false,
                image: None,
            };
        }
        Ok(Verdict::Whole(i)) => i,
        Ok(Verdict::Invalid(invalid)) => {
            let why = match (&loaded.record, &loaded.doubt) {
                (Some(r), _) => format!(
                    "the install of updater {} ({}) did not finish (a reset or power cut while writing): install it again",
                    r.version, r.tag
                ),
                (None, Some(d)) => format!(
                    "factory holds no whole updater image ({invalid}), and the install's record cannot be read ({d})"
                ),
                (None, None) => format!(
                    "factory holds no whole updater image ({invalid}): install the updater of this board's release again"
                ),
            };
            return BootCheck {
                health: Health::Broken(why.clone()),
                message: Some(why),
                clear: false,
                image: None,
            };
        }
    };
    let message = loaded.record.as_ref().map(|r| {
        if r.size == image.len && r.sha256 == image.sha256 {
            format!("updater {} ({}) installed", r.version, r.tag)
        } else {
            format!(
                "updater {} ({}) not installed: the install stopped before factory was written; {} kept",
                r.version, r.tag, image.version
            )
        }
    });
    BootCheck {
        health: Health::Ok,
        message,
        clear: loaded.record.is_some() || loaded.doubt.is_some(),
        image: Some(image),
    }
}

/// What the hub knows when an install starts.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    /// This hub's release board id (`None`: not a released board).
    pub board: Option<&'a str>,
    /// Its [`espimage::chip`] id.
    pub chip: u16,
    /// The release keys of this hub image.
    pub keys: &'a [[u8; 32]],
    /// The hub runs from `ota_0` (with the updater in `factory`).
    pub running_ota0: bool,
    /// The running image's trial: only a confirmed one rewrites `factory`.
    pub trial: Trial,
    /// Its chip revision (`major * 100 + minor`): [`Target`] with `chip`.
    pub revision: u16,
}

/// The two passes of an install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// The file is hashed only; nothing is written.
    Verify,
    /// The file is written (after a verify pass of the same bytes).
    Write,
}

impl Pass {
    /// As in the API.
    pub fn as_str(self) -> &'static str {
        match self {
            Pass::Verify => "verify",
            Pass::Write => "write",
        }
    }
}

fn refused(code: &'static str, message: impl Into<String>) -> Refused {
    Refused {
        code,
        message: message.into(),
    }
}

/// A chunk's digest (first pass) to compare the second pass's with.
fn digest(data: &[u8]) -> [u8; 8] {
    let d = Sha256::digest(data);
    let mut out = [0; 8];
    out.copy_from_slice(&d[..8]);
    out
}

/// An install under way.
#[derive(Debug, Clone)]
struct Install {
    id: u32,
    statement: Statement,
    key_id: [u8; 8],
    chip: u16,
    /// No older updater than this (the installed one).
    floor: Option<String>,
    pass: Pass,
    next: u32,
    sha: Sha256,
    /// Length and digest of each chunk of the first pass.
    chunks: Vec<(u16, [u8; 8])>,
    /// The next of them (second pass).
    index: usize,
    /// The first sector's bytes (second pass), written last.
    head: Vec<u8>,
    /// `factory` is erased up to here (second pass).
    erased: u32,
    /// Something of `factory` was erased or written.
    dirty: bool,
    /// The new updater's version, once its head was checked.
    version: Option<String>,
    /// The new updater's release keys (ids), from its trust marker.
    keys: Vec<[u8; 8]>,
    last_ms: u64,
}

impl Install {
    fn record(&self) -> Record {
        Record {
            version: self.version.clone().unwrap_or_default(),
            tag: self.statement.tag.clone(),
            from: self.floor.clone().unwrap_or_default(),
            size: self.statement.size,
            sha256: self.statement.sha256,
        }
    }

    /// The image's start: chip, version, no downgrade, trust marker.
    // Out of line: one copy in the images (their request hooks inline everything else).
    #[inline(never)]
    fn check_head(&mut self, head: &[u8]) -> Result<(), Refused> {
        let h = Header::parse(head).map_err(|_| refused("unsupported", "not an updater image"))?;
        if h.chip != self.chip {
            return Err(refused("unsupported", "an image for another chip"));
        }
        let app = h
            .app()
            .map_err(|_| refused("unsupported", "not an updater image"))?;
        let version = app.version.as_str();
        if !version.starts_with(VERSION_PREFIX) {
            return Err(refused(
                "unsupported",
                "not an updater (zrh-safeboot) image",
            ));
        }
        let name = &self.statement.name;
        let named = name
            .strip_prefix(version)
            .is_some_and(|r| r.starts_with('-') || r == ".bin");
        if !named {
            return Err(refused(
                "verification_failed",
                "the image's version is not the one its statement names",
            ));
        }
        if let Some(floor) = self.floor.as_deref()
            && newer(version, floor)
        {
            return Err(refused(
                "unsupported",
                format!(
                    "{version} is older than the updater installed, {floor}: the updater is never downgraded"
                ),
            ));
        }
        let keys: Vec<[u8; 32]> = parse_trust_marker(&head[TRUST_OFFSET as usize..])
            .ok_or_else(|| {
                refused(
                    "unsupported",
                    "no trust marker: an updater without release keys is never installed",
                )
            })?
            .into_iter()
            .flatten()
            .collect();
        if keys.is_empty() {
            return Err(refused(
                "unsupported",
                "no release key: a keyless updater is never installed",
            ));
        }
        let ids: Vec<[u8; 8]> = keys.iter().map(key_id).collect();
        if !ids.contains(&self.key_id) {
            return Err(refused(
                "verification_failed",
                "the new updater does not trust the release key that signed it",
            ));
        }
        self.version = Some(version.into());
        self.keys = ids;
        Ok(())
    }

    #[inline(never)]
    fn chunk(
        &mut self,
        flash: &mut dyn Flash,
        journal: &mut dyn Journal,
        offset: u32,
        data: &[u8],
    ) -> Result<u32, Refused> {
        let size = self.statement.size;
        if offset != self.next {
            return Err(refused(
                "invalid_value",
                "chunks in order: not the one expected",
            ));
        }
        let end = offset as u64 + data.len() as u64;
        if end > u64::from(size) {
            return Err(refused("invalid_value", "more than the size announced"));
        }
        // Every chunk is 4 KiB but the last: the first pass's digests stay
        // one per 4 KiB of the file (at most `size / 4096 + 1`).
        if data.is_empty()
            || data.len() > CHUNK_MAX
            || (data.len() < CHUNK_MAX && end < u64::from(size))
        {
            return Err(refused(
                "invalid_value",
                "chunks of 4096 B, only the last one shorter",
            ));
        }
        let end = end as u32;
        match self.pass {
            Pass::Verify => {
                if offset == 0 {
                    if data.len() < HEAD_MIN {
                        return Err(refused(
                            "invalid_value",
                            "the first chunk must hold at least the image's head (368 B)",
                        ));
                    }
                    self.check_head(data)?;
                }
                self.chunks.push((data.len() as u16, digest(data)));
            }
            Pass::Write => {
                if self.chunks.get(self.index) != Some(&(data.len() as u16, digest(data))) {
                    return Err(refused(
                        "verification_failed",
                        "a chunk is not the one of the first pass",
                    ));
                }
                if !flash.hub_selected() {
                    return Err(refused(
                        "failed",
                        "the next boot is not the hub's slot: factory is not written",
                    ));
                }
                if offset == 0 {
                    journal
                        .store(Some(&self.record()))
                        .map_err(|e| refused("failed", e))?;
                    self.dirty = true;
                    flash.erase(0, SECTOR).map_err(|e| refused("failed", e))?;
                    self.erased = SECTOR;
                }
                let (head, rest) =
                    data.split_at(((SECTOR.saturating_sub(offset)) as usize).min(data.len()));
                self.head.extend_from_slice(head);
                if !rest.is_empty() {
                    let from = offset + head.len() as u32;
                    let need = end.div_ceil(SECTOR) * SECTOR;
                    if need > self.erased {
                        flash
                            .erase(self.erased, need - self.erased)
                            .map_err(|e| refused("failed", e))?;
                        self.erased = need;
                    }
                    flash.write(from, rest).map_err(|e| refused("failed", e))?;
                }
                self.index += 1;
            }
        }
        self.sha.update(data);
        self.next = end;
        Ok(end)
    }

    #[inline(never)]
    fn end(&mut self, flash: &mut dyn Flash) -> Result<End, Refused> {
        let size = self.statement.size;
        if self.next != size {
            return Err(refused("invalid_value", "not the whole file was sent"));
        }
        let sha: [u8; 32] = core::mem::take(&mut self.sha).finalize().into();
        if sha != self.statement.sha256 {
            return Err(refused(
                "verification_failed",
                "the file's SHA-256 differs from the release statement",
            ));
        }
        let version = self.version.clone().unwrap_or_default();
        match self.pass {
            Pass::Verify => {
                self.pass = Pass::Write;
                self.next = 0;
                Ok(End::Verified { version })
            }
            Pass::Write => {
                if !flash.hub_selected() {
                    return Err(refused(
                        "failed",
                        "the next boot is not the hub's slot: factory is not written",
                    ));
                }
                flash
                    .write(0, &self.head)
                    .map_err(|e| refused("failed", e))?;
                let back = hash(flash, size).map_err(|e| refused("failed", e))?;
                if back != self.statement.sha256
                    || installed(flash).as_deref() != Some(version.as_str())
                {
                    return Err(refused(
                        "failed",
                        "the updater read back from flash is not the file written",
                    ));
                }
                Ok(End::Installed {
                    version,
                    authenticity: Authenticity::Verified {
                        tag: self.statement.tag.clone(),
                        key_id: self.key_id,
                    },
                })
            }
        }
    }
}

/// What [`Updater::begin`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Begun {
    /// The install's id: `chunk`, `end` and `abort` name it (another
    /// client's, or a tab's left over, are refused).
    pub install: u32,
    /// The release the file is of.
    pub tag: String,
    /// The key that signed its statement.
    pub key_id: [u8; 8],
    /// The updater installed now.
    pub current: Option<String>,
}

/// What [`Updater::end`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The first pass: the file is the release's; send it again to write it.
    Verified {
        /// The new updater's version.
        version: String,
    },
    /// The second pass: written and read back.
    Installed {
        /// The new updater's version.
        version: String,
        /// The release's statement it came with.
        authenticity: Authenticity,
    },
}

/// An install's progress, for `firmware/status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// The pass under way.
    pub pass: Pass,
    /// Bytes of this pass received.
    pub done: u32,
    /// The file's size.
    pub total: u32,
    /// The new updater's version, once its head was checked.
    pub version: Option<String>,
    /// Its release.
    pub release: String,
    /// The new updater's release keys (ids).
    pub keys: Vec<String>,
}

/// The hub's view of `factory` and of an install of the updater.
#[derive(Debug, Clone)]
pub struct Updater {
    health: Health,
    install: Option<Install>,
    message: Option<String>,
    /// A broken updater's floor (no downgrade through a power cut).
    floor: Floor,
    /// The updater verified whole ([`verify`]): its version is the floor of
    /// a healthy one's update.
    image: Option<Image>,
    /// The last install's id: starts from a per-boot nonce, so a client's
    /// id from before a restart names no install after it.
    last_id: u32,
    /// The platform's update lock is held for an install this state began
    /// ([`Updater::begin`]); [`Updater::settle`] gives it back once that
    /// install ended, and only then (never a lock taken for a begin still
    /// under way).
    holds_lock: bool,
}

impl Updater {
    /// From [`boot_check`] of `loaded` at boot; `nonce`: a random number
    /// of this boot, the first install id after it.
    pub fn new(check: &BootCheck, loaded: &Loaded, nonce: u32) -> Self {
        let floor = match check.health {
            Health::Ok => Floor::Absent,
            _ => Floor::of(loaded),
        };
        Updater {
            health: check.health.clone(),
            install: None,
            message: check.message.clone(),
            floor,
            image: check.image.clone(),
            last_id: nonce,
            holds_lock: false,
        }
    }

    /// The updater's health.
    pub fn health(&self) -> &Health {
        &self.health
    }

    /// The installed updater's version, as verified whole; none while it
    /// is being written, broken or not read.
    pub fn version(&self) -> Option<String> {
        (self.state() == "ok")
            .then(|| self.image.as_ref().map(|i| i.version.clone()))
            .flatten()
    }

    /// The last install's outcome (or a broken one's reason).
    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// An install is under way.
    pub fn busy(&self) -> bool {
        self.install.is_some()
    }

    /// The install under way.
    pub fn progress(&self) -> Option<Progress> {
        self.install.as_ref().map(|i| Progress {
            pass: i.pass,
            done: i.next,
            total: i.statement.size,
            version: i.version.clone(),
            release: i.statement.tag.clone(),
            keys: i.keys.iter().map(|k| hex(k)).collect(),
        })
    }

    /// `"ok"`, `"installing"` (the second pass: `factory` being written),
    /// `"broken"`.
    pub fn state(&self) -> &'static str {
        match (&self.health, &self.install) {
            (_, Some(i)) if i.dirty => "installing",
            (Health::Broken(_) | Health::Unread(_), _) => "broken",
            _ => "ok",
        }
    }

    /// Why nothing may start the updater now (`None`: it may): it is
    /// broken or being written. The hub's app updates
    /// (`firmware/safeboot`), its crash loop's and quick resets' way to the
    /// updater are refused then; the hub keeps running.
    pub fn app_update_blocked(&self) -> Option<String> {
        match (&self.health, &self.install) {
            (_, Some(i)) if i.dirty => {
                Some("the updater is being installed: an app update waits until it is done".into())
            }
            (Health::Broken(why), _) => Some(format!(
                "the updater is broken ({why}): install the updater again before an app update"
            )),
            (Health::Unread(why), _) => Some(format!(
                "the updater is not verified ({why}): restart the hub, or install the updater again"
            )),
            _ => None,
        }
    }

    /// Ends the install `install` (its client's `firmware/updater/abort`):
    /// `factory` is broken if its second pass had written anything.
    pub fn cancel(&mut self, install: u32, now_ms: u64) -> Result<(), Refused> {
        self.expire(now_ms);
        self.current(install)?;
        self.abort("cancelled by its client");
        Ok(())
    }

    /// The install under way if it is `install`.
    fn current(&mut self, install: u32) -> Result<&mut Install, Refused> {
        match self.install.as_mut() {
            Some(i) if i.id == install => Ok(i),
            Some(_) => Err(refused(
                "invalid_value",
                "not the updater install under way (another client's)",
            )),
            None => Err(refused("invalid_value", "no updater install begun")),
        }
    }

    /// Ends the install under way without its result: `factory` is broken
    /// when the second pass had written anything.
    fn abort(&mut self, why: &str) {
        if let Some(i) = self.install.take()
            && i.dirty
        {
            let v = i.version.unwrap_or_default();
            let m = format!(
                "the install of updater {v} ({}) did not finish ({why}): install it again",
                i.statement.tag
            );
            self.health = Health::Broken(m.clone());
            self.message = Some(m);
            self.floor = i.floor.map_or(Floor::Absent, Floor::Version);
            self.image = None;
        }
    }

    /// Drops an install idle for [`IDLE_MS`] (its client gone), then calls
    /// `give` (the platform's update lock, taken by [`Updater::begin`]'s
    /// caller) once the install [`Updater::begin`] started has ended (done,
    /// failed, cancelled or expired), and only once: a lock held for a
    /// begin still under way, or by anyone else, is never given here.
    pub fn settle(&mut self, now_ms: u64, give: &mut dyn FnMut()) {
        self.expire(now_ms);
        if self.holds_lock && !self.busy() {
            self.holds_lock = false;
            give();
        }
    }

    /// Drops an install idle for [`IDLE_MS`] (its client gone).
    fn expire(&mut self, now_ms: u64) {
        if self
            .install
            .as_ref()
            .is_some_and(|i| now_ms.saturating_sub(i.last_ms) >= IDLE_MS)
        {
            self.abort("no chunk for two minutes");
        }
    }

    /// Starts an install of the file `statement` (with `signature`) names,
    /// of `size` bytes (`sha256`: the one the client announces): the hub,
    /// the statement and the file's size are checked here, the image's
    /// head with the first chunk. While another install is under way (not
    /// idle for [`IDLE_MS`]) a new one is refused: it ends with its
    /// client's `abort`, its `end`, or its idle expiry.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    pub fn begin(
        &mut self,
        ctx: &Context<'_>,
        flash: &dyn Flash,
        journal: &mut dyn Journal,
        factory_size: u32,
        statement: &str,
        signature: &[u8],
        size: u32,
        sha256: Option<[u8; 32]>,
        now_ms: u64,
    ) -> Result<Begun, Refused> {
        self.expire(now_ms);
        if self.install.is_some() {
            return Err(refused(
                "busy",
                "another updater install is under way (it ends with its client's abort, or two minutes idle)",
            ));
        }
        if !ctx.running_ota0 {
            return Err(refused(
                "unsupported",
                "the hub does not run from ota_0 next to its updater (the safeboot layout)",
            ));
        }
        match ctx.trial {
            Trial::Confirmed => {}
            Trial::Pending => {
                return Err(refused(
                    "busy",
                    "the running hub is on trial: it installs an updater once it has confirmed itself (a minute after its start)",
                ));
            }
            _ => {
                return Err(refused(
                    "unsupported",
                    "the running hub is not confirmed: only a confirmed hub installs an updater",
                ));
            }
        }
        let board = ctx.board.ok_or_else(|| {
            refused(
                "unsupported",
                "this hub image has no release board id to install an updater for",
            )
        })?;
        if ctx.keys.is_empty() {
            return Err(refused(
                "unsupported",
                "this hub image has no release key: it cannot check an updater, which installs only from a signed release",
            ));
        }
        let expect = Expect {
            repository: HUB_REPO,
            prefix: "hub-v",
            boards: &[board],
            roles: &[ROLE],
        };
        let p = Provenance::check(statement, signature, ctx.keys, &expect, size, sha256)
            .map_err(|e| refused("verification_failed", e))?;
        let Authenticity::Verified { tag, key_id } = p.expected() else {
            return Err(refused(
                "verification_failed",
                "the statement is not verified by this hub's release keys",
            ));
        };
        let s = p
            .statement()
            .cloned()
            .ok_or_else(|| refused("verification_failed", "no statement"))?;
        if !s.name.starts_with(VERSION_PREFIX) {
            return Err(refused("verification_failed", "not an updater file"));
        }
        if size < HEAD_MIN as u32 || size > factory_size {
            return Err(refused(
                "invalid_value",
                format!(
                    "{size} B: an updater image of {HEAD_MIN} to {factory_size} B (this board's factory slot)"
                ),
            ));
        }
        // A broken updater's floor is the one its unfinished install replaced
        // (no downgrade by a power cut; none when nothing readable was there
        // before it), never the version a torn head shows. Records not read
        // at boot are read again now; still unreadable, no repair.
        // factory not read at boot: verified now, before anything is decided.
        if let Health::Unread(_) = self.health {
            let target = Target {
                chip: ctx.chip,
                revision: ctx.revision,
            };
            match verify(flash, target) {
                Err(e) => {
                    return Err(refused(
                        "failed",
                        format!("factory cannot be read ({e}): try again; nothing was written"),
                    ));
                }
                Ok(Verdict::Whole(i)) => {
                    self.health = Health::Ok;
                    self.image = Some(i);
                }
                Ok(Verdict::Invalid(why)) => {
                    self.health =
                        Health::Broken(format!("factory holds no whole updater image ({why})"));
                }
            }
        }
        if matches!(self.health, Health::Broken(_)) && self.floor == Floor::Unknown {
            let l = journal.load();
            if let Some(d) = &l.doubt {
                return Err(refused(
                    "failed",
                    format!(
                        "the record of the updater's last install cannot be read ({d}): restart the hub; a key that stays unreadable needs USB (docs/safeboot.md)"
                    ),
                ));
            }
            self.floor = Floor::of(&l);
        }
        let floor = match (&self.health, &self.floor) {
            (Health::Broken(_), Floor::Version(v)) => Some(v.clone()),
            (Health::Ok, _) => self.image.as_ref().map(|i| i.version.clone()),
            _ => None,
        };
        self.last_id = self.last_id.wrapping_add(1).max(1);
        let id = self.last_id;
        self.holds_lock = true;
        self.install = Some(Install {
            id,
            statement: s,
            key_id,
            chip: ctx.chip,
            floor,
            pass: Pass::Verify,
            next: 0,
            sha: Sha256::new(),
            chunks: Vec::with_capacity(size.div_ceil(SECTOR) as usize),
            index: 0,
            head: Vec::new(),
            erased: 0,
            dirty: false,
            version: None,
            keys: Vec::new(),
            last_ms: now_ms,
        });
        Ok(Begun {
            install: id,
            tag,
            key_id,
            current: self.image.as_ref().map(|i| i.version.clone()),
        })
    }

    /// The next chunk at `offset`; the bytes of the pass received so far.
    /// A chunk refused in the second pass after the first was written ends
    /// the install: `factory` is broken.
    #[inline(never)]
    pub fn chunk(
        &mut self,
        install: u32,
        flash: &mut dyn Flash,
        journal: &mut dyn Journal,
        offset: u32,
        data: &[u8],
        now_ms: u64,
    ) -> Result<u32, Refused> {
        self.expire(now_ms);
        let i = self.current(install)?;
        let r = i.chunk(flash, journal, offset, data);
        match r {
            Ok(n) => {
                i.last_ms = now_ms;
                Ok(n)
            }
            Err(e) => {
                let dirty = i.dirty;
                self.abort(&e.message);
                if !dirty {
                    self.install = None;
                }
                Err(e)
            }
        }
    }

    /// The end of a pass: the first verifies the file (send it again), the
    /// second writes the first sector, reads the whole updater back and
    /// removes the record.
    #[inline(never)]
    pub fn end(
        &mut self,
        install: u32,
        flash: &mut dyn Flash,
        journal: &mut dyn Journal,
        now_ms: u64,
    ) -> Result<End, Refused> {
        self.expire(now_ms);
        let i = self.current(install)?;
        match i.end(flash) {
            Ok(End::Verified { version }) => {
                i.last_ms = now_ms;
                Ok(End::Verified { version })
            }
            Ok(installed) => {
                let i = self.install.take().expect("install");
                // The record stays when it cannot go: the boot check then finds the updater whole.
                let _ = journal.store(None);
                self.health = Health::Ok;
                self.image = Some(Image {
                    len: i.statement.size,
                    sha256: i.statement.sha256,
                    version: i.version.clone().unwrap_or_default(),
                });
                self.floor = Floor::Absent;
                self.message = Some(format!(
                    "updater {} ({}) installed",
                    i.version.unwrap_or_default(),
                    i.statement.tag
                ));
                Ok(installed)
            }
            Err(e) => {
                let dirty = i.dirty;
                self.abort(&e.message);
                if !dirty {
                    self.install = None;
                }
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests;
