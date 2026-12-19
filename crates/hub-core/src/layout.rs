//! S3 flash layouts and their check at boot (docs/safeboot.md; ZRHP spec
//! 3.4/12.4, decision N9 as amended 2026-12-01: the safeboot layout on 4 MB
//! and 8 MB boards), and the lite edition's (classic ESP32, 4 MB).
//!
//! The safeboot tables put the updater (`firmware/safeboot`) in `factory`
//! and the hub in the one app slot `ota_0`:
//!
//! | Layout | Flash | Updater | App | `hubdata` |
//! |---|---|---|---|---|
//! | [`Layout::Safeboot4`] | 4 MB (N4R8, N4R2: the Thread BR board) | 832 KiB at 0x10000 | 2 944 KiB at 0xE0000 | 256 KiB at 0x3C0000 |
//! | [`Layout::Safeboot8`] | 8 MB (N8R8, N16R8) | 1 MiB at 0x20000 | 4 MiB at 0x120000 | 2 944 KiB at 0x520000 |
//! | [`Layout::Lite`] | 4 MB (classic ESP32: the lite edition, [`lite`]) | 896 KiB at 0x10000 (none on 0.5.0's interim table) | 2 880 KiB at 0xF0000 | 256 KiB at 0x3C0000 |
//! | [`Layout::Safeboot16`] | 16 MB (classic ESP32: the AVATTO GW90-TI; ESP32-S3: the SONOFF ZBBridge-PR2; [`safeboot16`]) | 1 984 KiB at 0x10000 | 6 MiB at 0x200000 | 8 MiB at 0x800000 |
//!
//! The tables are `firmware/hub/partitions-4mb.csv` and
//! `partitions-8mb.csv`, the lite edition's
//! `firmware/lite/partitions-safeboot.csv` (its install table) and 0.5.0's
//! interim `partitions.csv`, and `firmware/gw90/partitions.csv` (the same
//! as the ZBBridge-PR2's `firmware/hub/partitions-16mb.csv`). A table
//! that does not belong to the detected
//! flash size is a fatal configuration error; any other table (the stock
//! Thread BR table during bring-up, a table of 0.4.x) runs with the host
//! store in RAM.
//!
//! The SONOFF Dongle-M keeps SONOFF's stock table (no `hubdata`, so
//! [`Verdict::Foreign`]); its hub data go into the stock `files` partition
//! once the hub has claimed it ([`dongle_files`]).

/// App partition subtypes.
pub mod subtype {
    /// `factory`.
    pub const FACTORY: u8 = 0x00;
    /// `ota_0`.
    pub const OTA_0: u8 = 0x10;
    /// `ota_1`.
    pub const OTA_1: u8 = 0x11;
}

/// The updater's slot on 4 MB (832 KiB).
pub const SAFEBOOT_4MB: u32 = 0xD_0000;
/// The app slot on 4 MB (2 944 KiB).
pub const APP_4MB: u32 = 0x2E_0000;
/// `hubdata` on 4 MB (256 KiB).
pub const HUBDATA_4MB: u32 = 0x4_0000;
/// The updater's slot on 8 MB (1 MiB).
pub const SAFEBOOT_8MB: u32 = 0x10_0000;
/// The app slot on 8 MB (4 MiB).
pub const APP_8MB: u32 = 0x40_0000;
/// `hubdata` on 8 MB (2 944 KiB).
pub const HUBDATA_8MB: u32 = 0x2E_0000;
/// The lite edition's app slot (2 880 KiB at [`lite::APP_OFFSET`]).
pub const LITE_APP: u32 = 0x2D_0000;
/// The lite edition's `hubdata` (256 KiB at [`lite::HUBDATA_OFFSET`]: the
/// 4 MB map).
pub const LITE_HUBDATA: u32 = HUBDATA_4MB;
/// The 1 920 KiB map of the gateways' `files` window (and of the 8 MB
/// tables before 0.5.0): [`HubdataMap::for_size`].
pub const GATEWAY_HUBDATA: u32 = 0x1E_0000;

/// One partition table entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part<'a> {
    /// Label.
    pub label: &'a str,
    /// App partition.
    pub app: bool,
    /// Subtype.
    pub subtype: u8,
    /// Offset.
    pub offset: u32,
    /// Size.
    pub size: u32,
}

/// What the table is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// The 4 MB safeboot layout.
    Safeboot4,
    /// The 8 MB safeboot layout.
    Safeboot8,
    /// The lite edition's 4 MB layout (either table of [`lite`]).
    Lite,
    /// The classic ESP32 gateways' 16 MB safeboot layout ([`safeboot16`]).
    Safeboot16,
    /// Neither (stock table, older layouts).
    Other,
}

/// One area of `hubdata`: offset from the partition start and size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    /// Offset in `hubdata`.
    pub offset: u32,
    /// Size in bytes.
    pub size: u32,
}

impl Area {
    /// First byte after the area.
    pub const fn end(&self) -> u32 {
        self.offset + self.size
    }
}

/// The areas of `hubdata` (device-support 16.1, 16.2). Every area starts
/// and ends on a 4 KiB sector; the journal stays at the start, so a
/// firmware update keeps the network and the registry. An area a size
/// has no room for is empty (size 0, at the end): the 4 MB map has no
/// converter banks (the catalog is on demand only) and no web tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HubdataMap {
    /// Host store journal (ZRHP host tables, registry, user definitions).
    pub journal: Area,
    /// Catalog state: two 4 KiB slots of the active-bank record (9.1).
    pub catalog_state: Area,
    /// The verified `manifest.cose` of the installed catalog (9.3).
    pub manifest: Area,
    /// Converter bank slot A.
    pub bank_a: Area,
    /// Converter bank slot B.
    pub bank_b: Area,
    /// Fetched definitions and self-description schemas (9.2): two halves
    /// written alternately.
    pub local: Area,
    /// Staging of one downloaded shard (9.3).
    pub scratch: Area,
    /// Web tools: the definition compiler for the web UI (zdefc WebAssembly).
    pub web: Area,
    /// What the partition has between [`Self::web`] and [`Self::ota_store`]
    /// (or its end): the host store journal extends into it when its
    /// records need more than [`Self::journal`] (192 KiB at 0x1B0000 on the
    /// 8 MB layout and the gateways' `files` window; none on 4 MB).
    pub journal_more: Area,
    /// Zigbee device OTA images (docs/ota.md): from 0x1E0000, after
    /// [`Self::journal_more`], to the partition's end (the 8 MB map's last
    /// MiB; 6 272 KiB of the 16 MB table's 8 MiB).
    pub ota_store: Area,
}

const KIB: u32 = 1024;

impl HubdataMap {
    /// The map of a `hubdata` partition of `size` bytes:
    ///
    /// | Size | Journal | Banks | Local | Web | OTA store |
    /// |---|---|---|---|---|---|
    /// | ≥ 2 944 KiB (8 MB; the 16 MB table's 8 MiB) | 128 KiB (+192 spare at 0x1B0000) | 2 × 576 KiB | 128 KiB | 256 KiB | the rest from 0x1E0000 (1 MiB on 8 MB) |
    /// | ≥ 1 920 KiB (the gateways' `files` window) | 128 KiB (+192 spare) | 2 × 576 KiB | 128 KiB | 256 KiB | – |
    /// | ≥ 1 MiB (the Linux hub, `hubctl`; the 4 MB S3 before 0.5.0) | 128 KiB | 2 × 256 KiB | 64 KiB | 256 KiB | – |
    /// | ≥ 256 KiB (the 4 MB S3) | 128 KiB | – (on demand only) | 64 KiB | – | – |
    ///
    /// with catalog state 8, manifest 24 and scratch 32 KiB in each; `None`
    /// below 256 KiB. The first [`GATEWAY_HUBDATA`] bytes of the two larger
    /// maps are the same, so the catalog may map that window alone (the
    /// classic ESP32's 4 MB of data mappings hold no more next to the app's
    /// constants).
    pub fn for_size(size: u32) -> Option<HubdataMap> {
        let (bank, local, web) = if size >= GATEWAY_HUBDATA {
            (576 * KIB, 128 * KIB, 256 * KIB)
        } else if size >= 1024 * KIB {
            (256 * KIB, 64 * KIB, 256 * KIB)
        } else if size >= HUBDATA_4MB {
            (0, 64 * KIB, 0)
        } else {
            return None;
        };
        let mut at = 0;
        let mut area = |n: u32| {
            let a = Area { offset: at, size: n };
            at += n;
            a
        };
        let journal = area(128 * KIB);
        let catalog_state = area(8 * KIB);
        let manifest = area(24 * KIB);
        let (bank_a, bank_b) = (area(bank), area(bank));
        let local = area(local);
        let scratch = area(32 * KIB);
        let web = area(web);
        let ota_store = if size >= HUBDATA_8MB {
            Area { offset: GATEWAY_HUBDATA, size: (size - GATEWAY_HUBDATA) & !(4 * KIB - 1) }
        } else {
            Area { offset: size, size: 0 }
        };
        let end = web.end();
        let room = if ota_store.size > 0 { ota_store.offset } else { size };
        let journal_more = Area { offset: end, size: room.saturating_sub(end) & !(4 * KIB - 1) };
        let map = HubdataMap { journal, catalog_state, manifest, bank_a, bank_b, local, scratch, web, journal_more, ota_store };
        (end <= room && map.ota_store.end() <= size).then_some(map)
    }

    /// Bank slot `0` (A) or `1` (B).
    pub fn bank(&self, slot: u8) -> Area {
        if slot == 0 { self.bank_a } else { self.bank_b }
    }

    /// All areas in order, with names.
    pub fn areas(&self) -> [(&'static str, Area); 10] {
        [
            ("journal", self.journal),
            ("catalog_state", self.catalog_state),
            ("manifest", self.manifest),
            ("bank_a", self.bank_a),
            ("bank_b", self.bank_b),
            ("local", self.local),
            ("scratch", self.scratch),
            ("web", self.web),
            ("journal_more", self.journal_more),
            ("ota_store", self.ota_store),
        ]
    }
}

/// The SONOFF Dongle-M's stock `files` partition (SONOFF's LittleFS:
/// configuration, MG24 update staging; 3 712 KiB at 0xC60000) as the
/// hub's data region. The stock partition table never changes (users
/// install the hub through SONOFF's web console into `ota_1`), so this is
/// the only space the hub can own. It does so only through an explicit
/// claim (docs/dongle-max.md): the claim keeps a copy of SONOFF's LittleFS
/// blocks in [`STOCK_COPY`] for the way back to the stock firmware and
/// replaces the LittleFS superblock pair (blocks 0 and 1) with
/// [`CLAIM`]. Until then the region is only read ([`classify`]). The claim
/// and the way back are `hub_store::files`.
pub mod dongle_files {
    use super::Area;

    /// Partition label.
    pub const LABEL: &str = "files";
    /// Partition size.
    pub const SIZE: u32 = 0x3A_0000;
    /// Claim record, two sectors written alternately (where LittleFS keeps
    /// its superblock pair).
    pub const CLAIM: Area = Area { offset: 0, size: 0x2000 };
    /// `hubdata` window: the gateways' map ([`super::HubdataMap::for_size`]
    /// of [`super::GATEWAY_HUBDATA`]).
    pub const HUBDATA: Area = Area { offset: 0x2000, size: super::GATEWAY_HUBDATA };
    /// Zigbee device OTA images (the store of docs/ota.md); larger images
    /// are streamed from a client.
    pub const OTA_STORE: Area = Area { offset: 0x1E_2000, size: 0x10_0000 };
    /// MG24 firmware image (a GBL) the hub flashes through the Gecko
    /// bootloader (`firmware/gateway` `ncp`, `hub_core::gecko`).
    pub const RADIO: Area = Area { offset: 0x2E_2000, size: 0xA_0000 };
    /// SONOFF's LittleFS blocks in use at the claim (an index sector and up
    /// to 29 blocks; more go to free blocks at the end of [`OTA_STORE`],
    /// `hub_store::files::SPILL`), written back by "return to stock". The
    /// claim requires these blocks to be free in SONOFF's file system.
    pub const STOCK_COPY: Area = Area { offset: 0x38_2000, size: 0x1_E000 };
    /// Every area, in order.
    pub const AREAS: [(&str, Area); 5] =
        [("claim", CLAIM), ("hubdata", HUBDATA), ("ota_store", OTA_STORE), ("radio", RADIO), ("stock_copy", STOCK_COPY)];

    /// First bytes of a claim record sector.
    pub const CLAIM_MAGIC: [u8; 4] = *b"ZRHF";
    /// LittleFS v2 superblock: revision count (4 bytes), tag (4 bytes),
    /// then the name "littlefs".
    pub const LITTLEFS_MAGIC: [u8; 8] = *b"littlefs";

    /// What the region holds, from the first bytes of its blocks 0 and 1.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Content {
        /// Erased.
        Blank,
        /// SONOFF's LittleFS (the stock firmware's data).
        LittleFs,
        /// Claimed by the hub.
        Claimed,
        /// Anything else: never claimed without a backup.
        Unknown,
    }

    /// Classify from the first 16 or more bytes of blocks 0 and 1.
    pub fn classify(block0: &[u8], block1: &[u8]) -> Content {
        let claim = |b: &[u8]| b.starts_with(&CLAIM_MAGIC);
        let lfs = |b: &[u8]| b.get(8..16) == Some(&LITTLEFS_MAGIC[..]);
        let blank = |b: &[u8]| b.len() >= 16 && b.iter().all(|&x| x == 0xFF);
        if claim(block0) || claim(block1) {
            Content::Claimed
        } else if lfs(block0) || lfs(block1) {
            Content::LittleFs
        } else if blank(block0) && blank(block1) {
            Content::Blank
        } else {
            Content::Unknown
        }
    }
}

/// The lite edition's 4 MB tables (classic ESP32 without PSRAM, the
/// HamGeek HMG-01 Plus; `docs/lite-edition.md`, docs/safeboot.md "The
/// classic ESP32"). The app is at [`APP_OFFSET`] in both, and `nvs` and
/// `hubdata` keep their places, so moving to the safeboot table writes the
/// bootloader, the table, `otadata`, the updater's slot and the new app
/// (0.5.0's has no `firmware/*`) without an erase: the hub's settings and
/// data stay. `hubdata` has the 4 MB map
/// ([`super::HubdataMap::for_size`] of [`super::HUBDATA_4MB`]).
///
/// | Partition | 0.5.0's interim table (`firmware/lite/partitions.csv`) | Safeboot, the install table (`partitions-safeboot.csv`) |
/// |---|---|---|
/// | `nvs` | 0x9000, 20 KiB | same |
/// | `otadata` | – | 0xE000, 8 KiB |
/// | updater | – (0x10000–0xF0000 left blank) | `factory`, 0x10000, 896 KiB |
/// | app | `factory`, 0xF0000, 2 880 KiB | `ota_0`, 0xF0000, 2 880 KiB |
/// | `hubdata` | 0x3C0000, 256 KiB | same |
pub mod lite {
    /// The app slot's offset in both tables.
    pub const APP_OFFSET: u32 = 0xF_0000;
    /// The updater's slot (the safeboot table's `factory`).
    pub const SAFEBOOT_OFFSET: u32 = 0x1_0000;
    /// Its size (`zrh-safeboot` for the lite board: 874 736 B).
    pub const SAFEBOOT_SIZE: u32 = 0xE_0000;
    /// `hubdata`'s offset in both tables.
    pub const HUBDATA_OFFSET: u32 = 0x3C_0000;
    /// What the hub says on 0.5.0's interim table (`hub/system`
    /// `firmware.note`, API 1.14; the web UI's Firmware card shows it): one
    /// USB install moves the board to the updater layout, the blank before
    /// the app ([`APP_OFFSET`] − [`SAFEBOOT_OFFSET`]) kept for that updater.
    pub const INTERIM_NOTE: &str = "This board still has the 0.5.0 layout, without the updater, so the hub cannot update itself yet. One USB install of 0.6.0 or later with the web flasher moves it to the updater layout (back up first: that install erases the hub's settings); from then on updates come from here or Home Assistant, without USB. The 896 KiB before the app are kept free for that updater.";
}

/// The 16 MB safeboot table of the classic ESP32 gateways
/// (`firmware/gw90/partitions.csv`: the AVATTO GW90-TI, no PSRAM;
/// `docs/avatto-gw90.md`) and of the ZBBridge-PR2's ESP32-S3
/// (`firmware/hub/partitions-16mb.csv`, the same table;
/// `docs/sonoff-zbbridge-pr2.md`). The lite edition's front (`nvs` 20 KiB at
/// 0x9000, `otadata` at 0xE000, the updater in `factory` at 0x10000), then
/// room the 4 MB tables lack: an updater slot twice the lite one's, an app
/// slot as large as the stock firmware's, and a `hubdata` of 8 MiB with
/// the gateways' 1 920 KiB map (journal with its 192 KiB extension,
/// converter banks, web tools) and the Zigbee OTA image store in the rest
/// ([`super::HubdataMap::for_size`]).
///
/// | Partition | Offset | Size |
/// |---|---|---|
/// | `nvs` | 0x9000 | 20 KiB |
/// | `otadata` | 0xE000 | 8 KiB |
/// | updater (`factory`) | 0x10000 | 1 984 KiB |
/// | app (`ota_0`) | 0x200000 | 6 MiB |
/// | `hubdata` | 0x800000 | 8 MiB |
pub mod safeboot16 {
    /// The updater's slot (`factory`).
    pub const SAFEBOOT_OFFSET: u32 = 0x1_0000;
    /// Its size.
    pub const SAFEBOOT_SIZE: u32 = 0x1F_0000;
    /// The app slot (`ota_0`).
    pub const APP_OFFSET: u32 = 0x20_0000;
    /// Its size.
    pub const APP_SIZE: u32 = 0x60_0000;
    /// `hubdata`.
    pub const HUBDATA_OFFSET: u32 = 0x80_0000;
    /// Its size.
    pub const HUBDATA_SIZE: u32 = 0x80_0000;
    /// The flash it is for.
    pub const FLASH: u32 = 16 * 1024 * 1024;
}

/// Result of the boot check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The layout expected for this flash size.
    Ok(Layout),
    /// Not a hub layout: run with the host store in RAM.
    Foreign,
    /// The table does not belong to this flash size.
    Fatal(Mismatch),
}

impl Verdict {
    /// The layout it found ([`Layout::Other`] unless [`Verdict::Ok`]).
    pub fn layout(self) -> Layout {
        match self {
            Verdict::Ok(l) => l,
            _ => Layout::Other,
        }
    }
}

/// Why a table is fatal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mismatch {
    /// Partitions end beyond the flash.
    BeyondFlash,
    /// A hub layout for another flash size.
    WrongSize(Layout),
}

/// Classify a table: `factory` (the updater) and `ota_0` (the hub), no
/// `ota_1`, and a `hubdata` of the layout's size; or one of the lite
/// edition's tables (its app at [`lite::APP_OFFSET`], in `factory` before
/// the updater, in `ota_0` with it). The 16 MB table is told from the 8 MB
/// one (which it would also pass) by its slots' places.
pub fn layout(parts: &[Part<'_>]) -> Layout {
    let app = |st: u8| parts.iter().find(|p| p.app && p.subtype == st);
    let data = |label: &str| parts.iter().find(|p| !p.app && p.label == label).map_or(0, |p| p.size);
    let otadata = parts.iter().any(|p| !p.app && p.subtype == 0x00 && p.label == "otadata");
    match (app(subtype::FACTORY), app(subtype::OTA_0), app(subtype::OTA_1)) {
        (Some(f), Some(a), None)
            if otadata
                && f.offset == safeboot16::SAFEBOOT_OFFSET
                && f.size >= safeboot16::SAFEBOOT_SIZE
                && a.offset == safeboot16::APP_OFFSET
                && a.size >= safeboot16::APP_SIZE
                && data("hubdata") >= safeboot16::HUBDATA_SIZE =>
        {
            Layout::Safeboot16
        }
        (Some(f), Some(a), None) if otadata && f.size >= SAFEBOOT_8MB && a.size >= APP_8MB && data("hubdata") >= HUBDATA_8MB => {
            Layout::Safeboot8
        }
        (Some(f), Some(a), None) if otadata && f.size >= SAFEBOOT_4MB && a.size >= APP_4MB && data("hubdata") >= HUBDATA_4MB => {
            Layout::Safeboot4
        }
        (Some(f), Some(a), None)
            if otadata
                && f.offset == lite::SAFEBOOT_OFFSET
                && f.size >= lite::SAFEBOOT_SIZE
                && a.offset == lite::APP_OFFSET
                && a.size >= LITE_APP
                && data("hubdata") >= HUBDATA_4MB =>
        {
            Layout::Lite
        }
        (Some(a), None, None) if a.offset == lite::APP_OFFSET && a.size >= LITE_APP && data("hubdata") >= HUBDATA_4MB => Layout::Lite,
        _ => Layout::Other,
    }
}

/// The boot check for a detected flash size.
pub fn check(flash_size: u32, parts: &[Part<'_>]) -> Verdict {
    let end = parts.iter().map(|p| p.offset.saturating_add(p.size)).max().unwrap_or(0);
    if end > flash_size {
        return Verdict::Fatal(Mismatch::BeyondFlash);
    }
    match (layout(parts), flash_size >= 8 * 1024 * 1024) {
        (Layout::Safeboot16, _) if flash_size >= safeboot16::FLASH => Verdict::Ok(Layout::Safeboot16),
        (Layout::Safeboot8, true) => Verdict::Ok(Layout::Safeboot8),
        (Layout::Safeboot4, false) => Verdict::Ok(Layout::Safeboot4),
        (Layout::Lite, false) => Verdict::Ok(Layout::Lite),
        (Layout::Other, _) => Verdict::Foreign,
        (l, _) => Verdict::Fatal(Mismatch::WrongSize(l)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_interim_note_says_how_one_usb_install_moves_the_board() {
        let kib = (lite::APP_OFFSET - lite::SAFEBOOT_OFFSET) / 1024;
        for w in ["0.5.0 layout", "One USB install of 0.6.0 or later", "back up first", "without USB", "updater"] {
            assert!(lite::INTERIM_NOTE.contains(w), "{w}");
        }
        assert!(lite::INTERIM_NOTE.contains(&*std::format!("{kib} KiB before the app")));
    }

    const fn data(label: &str, offset: u32, size: u32) -> Part<'_> {
        Part { label, app: false, subtype: 0x40, offset, size }
    }
    const fn app(label: &str, subtype: u8, offset: u32, size: u32) -> Part<'_> {
        Part { label, app: true, subtype, offset, size }
    }

    const fn ota(label: &str, offset: u32, size: u32) -> Part<'_> {
        Part { label, app: false, subtype: 0x00, offset, size }
    }

    // firmware/hub/partitions-8mb.csv and partitions-4mb.csv.
    const SB8: [Part<'static>; 4] = [
        ota("otadata", 0xF000, 0x2000),
        app("safeboot", subtype::FACTORY, 0x20000, 0x100000),
        app("app", subtype::OTA_0, 0x120000, 0x400000),
        data("hubdata", 0x520000, 0x2E0000),
    ];
    const SB4: [Part<'static>; 4] = [
        ota("otadata", 0xE000, 0x2000),
        app("safeboot", subtype::FACTORY, 0x10000, 0xD0000),
        app("app", subtype::OTA_0, 0xE0000, 0x2E0000),
        data("hubdata", 0x3C0000, 0x40000),
    ];
    // The 4 MB dev table of 0.4.x: one factory app, no updater.
    const DEV_04: [Part<'static>; 3] =
        [data("nvs", 0x9000, 0x6000), app("factory", subtype::FACTORY, 0x10000, 0x2E0000), data("hubdata", 0x300000, 0x100000)];
    // The stock Thread BR table of the hwlab board.
    const STOCK: [Part<'static>; 4] = [
        data("nvs", 0x9000, 0x6000),
        app("ota_0", subtype::OTA_0, 0x20000, 0x190000),
        app("ota_1", subtype::OTA_1, 0x1B0000, 0x190000),
        data("rcp_fw", 0x340000, 0x7D000),
    ];
    // firmware/donglem/partitions.csv: SONOFF's stock table.
    const DONGLE_STOCK: [Part<'static>; 4] = [
        data("nvs", 0x1C000, 0x40000),
        app("ota_0", subtype::OTA_0, 0x60000, 0x600000),
        app("ota_1", subtype::OTA_1, 0x660000, 0x600000),
        data("files", 0xC60000, 0x3A0000),
    ];
    // firmware/lite/partitions.csv (interim) and partitions-safeboot.csv.
    const LITE: [Part<'static>; 3] = [
        data("nvs", 0x9000, 0x5000),
        app("factory", subtype::FACTORY, lite::APP_OFFSET, LITE_APP),
        data("hubdata", lite::HUBDATA_OFFSET, HUBDATA_4MB),
    ];
    const LITE_SAFEBOOT: [Part<'static>; 5] = [
        data("nvs", 0x9000, 0x5000),
        ota("otadata", 0xE000, 0x2000),
        app("safeboot", subtype::FACTORY, lite::SAFEBOOT_OFFSET, lite::SAFEBOOT_SIZE),
        app("app", subtype::OTA_0, lite::APP_OFFSET, LITE_APP),
        data("hubdata", lite::HUBDATA_OFFSET, HUBDATA_4MB),
    ];
    const MB4: u32 = 4 << 20;
    const MB8: u32 = 8 << 20;
    const MB16: u32 = 16 << 20;
    // firmware/gw90/partitions.csv.
    const GW16: [Part<'static>; 5] = [
        data("nvs", 0x9000, 0x5000),
        ota("otadata", 0xE000, 0x2000),
        app("safeboot", subtype::FACTORY, safeboot16::SAFEBOOT_OFFSET, safeboot16::SAFEBOOT_SIZE),
        app("app", subtype::OTA_0, safeboot16::APP_OFFSET, safeboot16::APP_SIZE),
        data("hubdata", safeboot16::HUBDATA_OFFSET, safeboot16::HUBDATA_SIZE),
    ];

    #[test]
    fn the_16mb_table_is_its_own_layout_on_16mb_only() {
        assert_eq!(check(MB16, &GW16), Verdict::Ok(Layout::Safeboot16));
        assert_eq!(check(MB8, &GW16), Verdict::Fatal(Mismatch::BeyondFlash));
        // It would pass for the 8 MB layout but for its slots' places.
        let mut moved = GW16;
        moved[3].offset = 0x21_0000;
        assert_eq!(layout(&moved), Layout::Safeboot8);
        assert_eq!(check(MB16, &SB8), Verdict::Ok(Layout::Safeboot8));
        // The stock GW90 table (A/B app slots, LittleFS): not a hub layout.
        let stock = [
            data("nvs", 0x9000, 0x5000),
            ota("otadata", 0xE000, 0x2000),
            app("app0", subtype::OTA_0, 0x1_0000, 0x60_0000),
            app("app1", subtype::OTA_1, 0x61_0000, 0x60_0000),
            data("spiffs", 0xC1_0000, 0x3F_0000),
        ];
        assert_eq!(check(MB16, &stock), Verdict::Foreign);
        // The lite table's front, slots in order, hubdata ends the flash.
        let mut end = 0x9000;
        for p in GW16 {
            assert!(p.offset >= end, "{} overlaps", p.label);
            assert_eq!(p.offset % if p.app { 0x1_0000 } else { 0x1000 }, 0, "{}", p.label);
            end = p.offset + p.size;
        }
        assert_eq!(end, MB16);
        assert_eq!(safeboot16::SAFEBOOT_OFFSET + safeboot16::SAFEBOOT_SIZE, safeboot16::APP_OFFSET);
        assert_eq!(safeboot16::APP_OFFSET + safeboot16::APP_SIZE, safeboot16::HUBDATA_OFFSET);
        assert_eq!((GW16[0], GW16[1]), (LITE_SAFEBOOT[0], LITE_SAFEBOOT[1]));
    }

    #[test]
    fn hubdata_maps_are_contiguous_sector_aligned_and_fit() {
        for (size, bank, local) in [
            (HUBDATA_4MB, 0, 64 * KIB),
            (1024 * KIB, 256 * KIB, 64 * KIB),
            (GATEWAY_HUBDATA, 576 * KIB, 128 * KIB),
            (HUBDATA_8MB, 576 * KIB, 128 * KIB),
            (safeboot16::HUBDATA_SIZE, 576 * KIB, 128 * KIB),
        ] {
            let m = HubdataMap::for_size(size).unwrap();
            assert_eq!(m.journal, Area { offset: 0, size: 128 * KIB }, "journal stays at the start");
            assert_eq!((m.bank_a.size, m.bank_b.size, m.local.size), (bank, bank, local));
            let mut at = 0;
            for (name, a) in m.areas() {
                assert_eq!(a.offset, at, "{name} follows the previous area");
                assert_eq!(a.offset % 4096, 0, "{name}");
                assert_eq!(a.size % 4096, 0, "{name}");
                at = a.end();
            }
            assert_eq!(at, size, "the areas fill the partition");
            assert_eq!(m.bank(0), m.bank_a);
            assert_eq!(m.bank(1), m.bank_b);
        }
        let m4 = HubdataMap::for_size(HUBDATA_4MB).unwrap();
        assert_eq!(m4.scratch.end(), HUBDATA_4MB, "the 4 MB map is full");
        assert_eq!((m4.web.size, m4.journal_more.size, m4.ota_store.size), (0, 0, 0));
        assert_eq!(HubdataMap::for_size(1024 * KIB).unwrap().web.end(), 1024 * KIB, "the 1 MiB map is full");
        assert_eq!(HubdataMap::for_size(1024 * KIB).unwrap().journal_more.size, 0);
        let gw = HubdataMap::for_size(GATEWAY_HUBDATA).unwrap();
        assert_eq!(gw.journal_more, Area { offset: 0x1B_0000, size: 192 * KIB }, "the journal may extend into it");
        assert_eq!(gw.ota_store.size, 0);
        // 8 MB: the gateways' map, the journal's 192 KiB, then the device OTA store.
        let m8 = HubdataMap::for_size(HUBDATA_8MB).unwrap();
        assert_eq!((m8.web, m8.journal_more), (gw.web, gw.journal_more));
        assert_eq!(m8.ota_store, Area { offset: 0x1E_0000, size: 0x10_0000 });
        assert_eq!(m8.ota_store.end(), HUBDATA_8MB);
        // The 16 MB table's 8 MiB: the same areas up to 0x1E0000, the OTA
        // image store in the rest.
        let m16 = HubdataMap::for_size(safeboot16::HUBDATA_SIZE).unwrap();
        assert_eq!((m16.bank_a, m16.bank_b, m16.local, m16.web, m16.journal_more), (gw.bank_a, gw.bank_b, gw.local, gw.web, gw.journal_more));
        assert_eq!(m16.ota_store, Area { offset: GATEWAY_HUBDATA, size: safeboot16::HUBDATA_SIZE - GATEWAY_HUBDATA });
        assert_eq!(m16.ota_store.size, 6272 * KIB);
        assert_eq!(HubdataMap::for_size(HUBDATA_4MB - 1), None);
    }

    #[test]
    fn each_layout_belongs_to_its_flash_size() {
        assert_eq!(check(MB8, &SB8), Verdict::Ok(Layout::Safeboot8));
        assert_eq!(check(MB4, &SB4), Verdict::Ok(Layout::Safeboot4));
        assert_eq!(check(MB4, &SB8), Verdict::Fatal(Mismatch::BeyondFlash));
        assert_eq!(check(MB8, &SB4), Verdict::Fatal(Mismatch::WrongSize(Layout::Safeboot4)));
        assert_eq!(check(MB4, &STOCK), Verdict::Foreign);
        assert_eq!(check(MB4, &DEV_04), Verdict::Foreign, "0.4.x's table: the host store in RAM");
        // No updater, or no otadata: not the layout.
        assert_eq!(layout(&SB4[1..]), Layout::Other);
        assert_eq!(layout(&[SB4[0], SB4[2], SB4[3]]), Layout::Other);
    }

    #[test]
    fn both_lite_tables_keep_the_app_and_the_data_in_place() {
        assert_eq!(check(MB4, &LITE), Verdict::Ok(Layout::Lite));
        assert_eq!(check(MB4, &LITE_SAFEBOOT), Verdict::Ok(Layout::Lite));
        assert_eq!(check(MB8, &LITE), Verdict::Fatal(Mismatch::WrongSize(Layout::Lite)));
        for t in [&LITE[..], &LITE_SAFEBOOT[..]] {
            let app = t.iter().find(|p| p.app && p.offset == lite::APP_OFFSET).unwrap();
            assert_eq!(app.size, LITE_APP);
            assert_eq!(t.last().unwrap().offset + HUBDATA_4MB, MB4, "hubdata ends the flash");
            let mut end = 0x9000;
            for p in t {
                assert!(p.offset >= end, "{} overlaps", p.label);
                assert_eq!(p.offset % if p.app { 0x1_0000 } else { 0x1000 }, 0, "{}", p.label);
                end = p.offset + p.size;
            }
        }
        // The updater's slot fits between otadata and the app.
        assert_eq!(lite::SAFEBOOT_OFFSET + lite::SAFEBOOT_SIZE, lite::APP_OFFSET);
        // Neither the S3's 4 MB table nor 0.4.x's dev table is taken for a lite one.
        assert_eq!(check(MB4, &SB4), Verdict::Ok(Layout::Safeboot4));
        assert_eq!(check(MB4, &DEV_04), Verdict::Foreign);
    }

    #[test]
    fn the_tables_in_the_repository_are_these() {
        fn parse(csv: &str) -> std::vec::Vec<(std::string::String, bool, u8, u32, u32)> {
            csv.lines()
                .map(|l| l.split('#').next().unwrap().trim())
                .filter(|l| !l.is_empty())
                .map(|l| {
                    let f: std::vec::Vec<&str> = l.split(',').map(str::trim).collect();
                    let num = |v: &str| u32::from_str_radix(v.trim_start_matches("0x"), 16).unwrap();
                    let sub = match f[2] {
                        "factory" | "ota" | "nvs" => 0,
                        "ota_0" => 0x10,
                        "phy" => 1,
                        "coredump" => 3,
                        v => num(v) as u8,
                    };
                    (f[0].into(), f[1] == "app", sub, num(f[3]), num(f[4]))
                })
                .collect()
        }
        // The ZBBridge-PR2's S3 has the GW90-TI's table: one 16 MB safeboot layout.
        assert_eq!(
            parse(include_str!("../../../firmware/hub/partitions-16mb.csv")),
            parse(include_str!("../../../firmware/gw90/partitions.csv"))
        );
        for (csv, flash, want) in [
            (include_str!("../../../firmware/hub/partitions-4mb.csv"), MB4, Layout::Safeboot4),
            (include_str!("../../../firmware/hub/partitions-8mb.csv"), MB8, Layout::Safeboot8),
            (include_str!("../../../firmware/lite/partitions.csv"), MB4, Layout::Lite),
            (include_str!("../../../firmware/lite/partitions-safeboot.csv"), MB4, Layout::Lite),
            (include_str!("../../../firmware/gw90/partitions.csv"), MB16, Layout::Safeboot16),
            (include_str!("../../../firmware/hub/partitions-16mb.csv"), MB16, Layout::Safeboot16),
        ] {
            let rows = parse(csv);
            let parts: std::vec::Vec<Part<'_>> =
                rows.iter().map(|(l, app, st, o, s)| Part { label: l, app: *app, subtype: *st, offset: *o, size: *s }).collect();
            assert_eq!(check(flash, &parts), Verdict::Ok(want));
            assert_eq!(parts.iter().map(|p| p.offset + p.size).max(), Some(flash), "the table fills the flash");
            let nvs = parts.iter().find(|p| p.label == "nvs").unwrap();
            assert_eq!(nvs.offset, 0x9000, "nvs where earlier tables had it");
        }
    }

    #[test]
    fn dongle_m_stock_table_is_foreign_and_its_files_region_holds_the_hub_areas() {
        assert_eq!(check(16 << 20, &DONGLE_STOCK), Verdict::Foreign);
        let files = DONGLE_STOCK.iter().find(|p| p.label == dongle_files::LABEL).unwrap();
        assert_eq!(files.size, dongle_files::SIZE);
        let mut at = 0;
        for (name, a) in dongle_files::AREAS {
            assert_eq!(a.offset, at, "{name} follows the previous area");
            assert_eq!((a.offset % 4096, a.size % 4096), (0, 0), "{name}");
            at = a.end();
        }
        assert_eq!(at, dongle_files::SIZE, "the areas fill the region");
        assert_eq!(HubdataMap::for_size(dongle_files::HUBDATA.size), HubdataMap::for_size(GATEWAY_HUBDATA));
        assert!(HubdataMap::for_size(dongle_files::HUBDATA.size).is_some());
    }

    // The stock copy holds an index sector and 29 LittleFS blocks.
    const _: () = assert!(dongle_files::STOCK_COPY.size >= 30 * 4096);

    #[test]
    fn dongle_files_content_is_classified_from_the_first_blocks() {
        use dongle_files::{Content, classify};
        // A LittleFS superblock: revision count, tag, "littlefs" (block 1 may be the newer one).
        let mut lfs = [0xFFu8; 32];
        lfs[..8].copy_from_slice(&[1, 0, 0, 0, 0xF0, 0x0F, 0xFF, 0xF7]);
        lfs[8..16].copy_from_slice(b"littlefs");
        let blank = [0xFFu8; 32];
        let mut claimed = [0xFFu8; 32];
        claimed[..4].copy_from_slice(b"ZRHF");
        assert_eq!(classify(&lfs, &lfs), Content::LittleFs);
        assert_eq!(classify(&blank, &lfs), Content::LittleFs);
        assert_eq!(classify(&blank, &blank), Content::Blank);
        assert_eq!(classify(&claimed, &lfs), Content::Claimed);
        assert_eq!(classify(&[0u8; 32], &blank), Content::Unknown);
        assert_eq!(classify(&blank[..8], &blank[..8]), Content::Unknown, "too short to call blank");
    }
}
