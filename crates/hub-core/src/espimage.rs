//! ESP-IDF application and bootloader images (esptool `elf2image`), as the
//! hub checks them before it writes one: its own update into the other app
//! slot (`firmware/*`) and the H2 NCP's through its ROM loader
//! (`ncp/update/*` on the Thread BR board).
//!
//! An image starts with the 24-byte `esp_image_header_t`:
//!
//! | Offset | Field |
//! |---|---|
//! | 0 | magic `0xE9` |
//! | 1 | segment count |
//! | 2 | SPI flash mode |
//! | 3 | flash frequency (low nibble), flash size (high nibble: 0 = 1 MB … 4 = 16 MB) |
//! | 4 | entry point |
//! | 12 | chip id (u16, [`chip`]) |
//! | 15 | minimum chip revision (u16, `major * 100 + minor`) |
//! | 17 | maximum chip revision |
//! | 23 | SHA-256 appended |
//!
//! then the first segment's header (load address, length); an application's
//! first segment begins with its `esp_app_desc_t` (magic `0xABCD5432`,
//! version at +16, project name at +48, ESP-IDF version at +112, 32 bytes
//! each), so an app's description is at image offset 32.

/// First byte of every image.
pub const MAGIC: u8 = 0xE9;
/// `esp_app_desc_t.magic_word`.
pub const APP_DESC_MAGIC: u32 = 0xABCD_5432;
/// Bytes of an image [`Header::parse`] reads (up to the end of the app
/// description's ESP-IDF version).
pub const HEAD_LEN: usize = APP_DESC + 144;
/// Image offset of the app description.
const APP_DESC: usize = 32;

/// `esp_image_header_t.chip_id` values (ESP-IDF `esp_chip_id_t`).
pub mod chip {
    /// ESP32.
    pub const ESP32: u16 = 0x0000;
    /// ESP32-S3.
    pub const ESP32S3: u16 = 0x0009;
    /// ESP32-C6.
    pub const ESP32C6: u16 = 0x000D;
    /// ESP32-H2.
    pub const ESP32H2: u16 = 0x0010;

    /// The chip's name, for messages.
    pub fn name(id: u16) -> &'static str {
        match id {
            ESP32 => "ESP32",
            0x0002 => "ESP32-S2",
            0x0005 => "ESP32-C3",
            ESP32S3 => "ESP32-S3",
            0x000C => "ESP32-C2",
            ESP32C6 => "ESP32-C6",
            ESP32H2 => "ESP32-H2",
            0x0012 => "ESP32-P4",
            0x0014 => "ESP32-C61",
            0x0017 => "ESP32-C5",
            _ => "an unknown chip",
        }
    }
}

/// A fixed-size C string field (an app description's version or project
/// name, a partition label): up to its first NUL, the whole field when it
/// has none (a torn or erased image), never beyond it.
pub fn c_field(b: &[u8]) -> &[u8] {
    &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]
}

/// The flash size an image's header names, in bytes (`None`: a code
/// esptool does not write).
pub fn flash_size_bytes(code: u8) -> Option<u32> {
    (code <= 7).then(|| (1024 * 1024) << code)
}

/// Why an image is not what it should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageError {
    /// Fewer bytes than [`HEAD_LEN`] (or the image is that short).
    Short,
    /// The first byte is not [`MAGIC`].
    Magic(u8),
    /// No app description where an application has it.
    NoAppDesc,
}

impl core::fmt::Display for ImageError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ImageError::Short => write!(f, "too short for an ESP image"),
            ImageError::Magic(b) => write!(f, "not an ESP image (first byte 0x{b:02X}, not 0xE9)"),
            ImageError::NoAppDesc => write!(
                f,
                "an ESP image without an application description (a bootloader?)"
            ),
        }
    }
}

/// A NUL-padded text field of the app description.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Field([u8; 32]);

impl Field {
    /// The text (up to the first NUL; empty if not UTF-8).
    pub fn as_str(&self) -> &str {
        let end = self.0.iter().position(|&b| b == 0).unwrap_or(32);
        core::str::from_utf8(&self.0[..end]).unwrap_or("")
    }
}

impl core::fmt::Debug for Field {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

fn field(b: &[u8], at: usize) -> Field {
    let mut f = [0u8; 32];
    f.copy_from_slice(&b[at..at + 32]);
    Field(f)
}

/// The app description (`esp_app_desc_t`) of an application image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppDesc {
    /// `version` (`CONFIG_APP_PROJECT_VER`: `tbr-hub-0.4.4`, `zrh-donglem-0.4.4`, `0.1.5`).
    pub version: Field,
    /// `project_name` (`libespidf` for esp-idf-sys builds, `esp32-ncp` for the zigbee-rs NCP).
    pub project: Field,
    /// `idf_ver`.
    pub idf: Field,
}

/// What the start of an image says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// Segments.
    pub segments: u8,
    /// Flash size code (high nibble of byte 3, [`flash_size_bytes`]).
    pub flash_size: u8,
    /// [`chip`] id.
    pub chip: u16,
    /// Minimum chip revision (`major * 100 + minor`).
    pub min_rev: u16,
    /// Maximum chip revision.
    pub max_rev: u16,
    /// A SHA-256 is appended.
    pub hash_appended: bool,
    /// The app description (`None`: not an application, e.g. a
    /// bootloader).
    pub app: Option<AppDesc>,
}

impl Header {
    /// Reads the first [`HEAD_LEN`] bytes of an image (a bootloader, whose
    /// first segment has no app description, needs only 24).
    pub fn parse(b: &[u8]) -> Result<Header, ImageError> {
        if b.len() < 24 {
            return Err(ImageError::Short);
        }
        if b[0] != MAGIC {
            return Err(ImageError::Magic(b[0]));
        }
        let u16_at = |at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
        let app = (b.len() >= HEAD_LEN
            && u32::from_le_bytes([
                b[APP_DESC],
                b[APP_DESC + 1],
                b[APP_DESC + 2],
                b[APP_DESC + 3],
            ]) == APP_DESC_MAGIC)
            .then(|| AppDesc {
                version: field(b, APP_DESC + 16),
                project: field(b, APP_DESC + 48),
                idf: field(b, APP_DESC + 112),
            });
        Ok(Header {
            segments: b[1],
            flash_size: b[3] >> 4,
            chip: u16_at(12),
            min_rev: u16_at(15),
            max_rev: u16_at(17),
            hash_appended: b[23] == 1,
            app,
        })
    }

    /// The application's description, or [`ImageError::NoAppDesc`].
    pub fn app(&self) -> Result<AppDesc, ImageError> {
        self.app.ok_or(ImageError::NoAppDesc)
    }
}

/// Collects the first [`HEAD_LEN`] bytes of an image arriving in chunks.
#[derive(Clone)]
pub struct HeadBuf {
    buf: [u8; HEAD_LEN],
    len: usize,
}

impl Default for HeadBuf {
    fn default() -> Self {
        HeadBuf {
            buf: [0; HEAD_LEN],
            len: 0,
        }
    }
}

impl HeadBuf {
    /// Takes what it still needs of `data`; `true` once it is complete
    /// (for the chunk that completed it and every later one).
    pub fn feed(&mut self, data: &[u8]) -> bool {
        let n = (HEAD_LEN - self.len).min(data.len());
        self.buf[self.len..self.len + n].copy_from_slice(&data[..n]);
        self.len += n;
        self.len == HEAD_LEN
    }

    /// The bytes collected.
    pub fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

/// Finds a byte string in a stream (an image arriving in chunks), with
/// the Knuth–Morris–Pratt failure table (needles up to [`Finder::MAX`]
/// bytes).
#[derive(Clone)]
pub struct Finder<'a> {
    needle: &'a [u8],
    fail: [u8; Finder::MAX],
    at: usize,
    found: bool,
}

impl<'a> Finder<'a> {
    /// Longest needle.
    pub const MAX: usize = 64;

    /// A finder of `needle` (cut to [`Finder::MAX`] bytes; an empty needle
    /// is found at once).
    pub fn new(needle: &'a [u8]) -> Self {
        let needle = &needle[..needle.len().min(Self::MAX)];
        let mut fail = [0u8; Self::MAX];
        let mut k = 0usize;
        for i in 1..needle.len() {
            while k > 0 && needle[i] != needle[k] {
                k = fail[k - 1] as usize;
            }
            if needle[i] == needle[k] {
                k += 1;
            }
            fail[i] = k as u8;
        }
        Finder {
            needle,
            fail,
            at: 0,
            found: needle.is_empty(),
        }
    }

    /// Looks through the next bytes of the stream; whether the needle was
    /// seen so far.
    pub fn feed(&mut self, data: &[u8]) -> bool {
        if self.found {
            return true;
        }
        for &b in data {
            while self.at > 0 && b != self.needle[self.at] {
                self.at = self.fail[self.at - 1] as usize;
            }
            if b == self.needle[self.at] {
                self.at += 1;
                if self.at == self.needle.len() {
                    self.found = true;
                    return true;
                }
            }
        }
        false
    }

    /// The needle was seen.
    pub fn found(&self) -> bool {
        self.found
    }
}

/// ESP-IDF partition tables (`gen_esp32part.py`): 32-byte entries from
/// offset 0, magic `0xAA50`, then an MD5 entry (`0xEBEB`) and `0xFF` fill.
pub mod partitions {
    /// One entry.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Entry {
        /// 0 app, 1 data.
        pub ty: u8,
        /// Subtype (app: 0x00 factory, 0x10 + n `ota_n`; data: 0x00 `ota`).
        pub subtype: u8,
        /// Offset.
        pub offset: u32,
        /// Size.
        pub size: u32,
        /// Label (NUL-padded).
        pub label: [u8; 16],
    }

    impl Entry {
        /// The label as text.
        pub fn label(&self) -> &str {
            let end = self.label.iter().position(|&b| b == 0).unwrap_or(16);
            core::str::from_utf8(&self.label[..end]).unwrap_or("")
        }
    }

    /// The entries of a table (up to the MD5 entry or the first blank one);
    /// `None` when the first one is not an entry.
    pub fn entries(table: &[u8]) -> Option<impl Iterator<Item = Entry> + '_> {
        let first = table.get(..2)?;
        if first != [0xAA, 0x50] {
            return None;
        }
        Some(
            table
                .as_chunks::<32>()
                .0
                .iter()
                .take_while(|e| e[..2] == [0xAA, 0x50])
                .map(|e| {
                    let mut label = [0u8; 16];
                    label.copy_from_slice(&e[12..28]);
                    Entry {
                        ty: e[2],
                        subtype: e[3],
                        offset: u32::from_le_bytes([e[4], e[5], e[6], e[7]]),
                        size: u32::from_le_bytes([e[8], e[9], e[10], e[11]]),
                        label,
                    }
                }),
        )
    }

    /// The first entry of type `ty` and subtype `subtype`.
    pub fn find(table: &[u8], ty: u8, subtype: u8) -> Option<Entry> {
        entries(table)?.find(|e| e.ty == ty && e.subtype == subtype)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_c_field_ends_at_its_nul_or_its_size() {
        assert_eq!(c_field(b"zrh-safeboot-0.2.1\0\xff\xff"), b"zrh-safeboot-0.2.1");
        assert_eq!(c_field(&[0xFF; 32]).len(), 32);
        assert_eq!(c_field(b""), b"");
    }
    use std::vec::Vec;

    /// A synthetic app image head: chip, flash size code, version, project.
    pub(crate) fn app_head(chip: u16, flash: u8, version: &str, project: &str) -> Vec<u8> {
        let mut b = std::vec![0u8; 0x100];
        b[0] = MAGIC;
        b[1] = 4;
        b[2] = 2;
        b[3] = (flash << 4) | 0x0F;
        b[12..14].copy_from_slice(&chip.to_le_bytes());
        b[17..19].copy_from_slice(&99u16.to_le_bytes());
        b[23] = 1;
        b[32..36].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
        b[48..48 + version.len()].copy_from_slice(version.as_bytes());
        b[80..80 + project.len()].copy_from_slice(project.as_bytes());
        b[144..150].copy_from_slice(b"v5.5.1");
        b
    }

    #[test]
    fn parses_app_and_bootloader_heads() {
        let h = Header::parse(&app_head(chip::ESP32S3, 3, "tbr-hub-0.4.5", "libespidf")).unwrap();
        assert_eq!(
            (h.chip, h.flash_size, h.segments, h.max_rev),
            (chip::ESP32S3, 3, 4, 99)
        );
        assert_eq!(flash_size_bytes(h.flash_size), Some(8 * 1024 * 1024));
        let app = h.app().unwrap();
        assert_eq!(
            (app.version.as_str(), app.project.as_str(), app.idf.as_str()),
            ("tbr-hub-0.4.5", "libespidf", "v5.5.1")
        );

        // A bootloader: no app description, 24 bytes are enough.
        let mut boot = app_head(chip::ESP32H2, 2, "", "");
        boot[32..36].copy_from_slice(&[0; 4]);
        assert_eq!(Header::parse(&boot).unwrap().app, None);
        assert_eq!(Header::parse(&boot[..24]).unwrap().chip, chip::ESP32H2);
        assert_eq!(
            Header::parse(&boot).unwrap().app(),
            Err(ImageError::NoAppDesc)
        );

        assert_eq!(Header::parse(&[0xE9; 10]), Err(ImageError::Short));
        assert_eq!(
            Header::parse(b"\x7fELF.................................."),
            Err(ImageError::Magic(0x7F))
        );
    }

    #[test]
    fn head_buf_completes_across_chunks() {
        let img = app_head(chip::ESP32H2, 2, "0.1.5", "esp32-ncp");
        let mut h = HeadBuf::default();
        assert!(!h.feed(&img[..100]));
        assert!(h.feed(&img[100..]));
        assert!(h.feed(&[1, 2, 3]));
        assert_eq!(h.bytes(), &img[..HEAD_LEN]);
    }

    #[test]
    fn finder_matches_across_chunks_and_overlaps() {
        let mut f = Finder::new(b"aab");
        assert!(!f.feed(b"xxaa"));
        assert!(f.feed(b"ab"));
        assert!(f.found());

        let mut f = Finder::new(b"esp-thread-br-zigbee-gw");
        let text = b"....0.1.5esp-thread-br-zigbee-gwzigbee-rs-ncp...";
        for c in text.chunks(3) {
            f.feed(c);
        }
        assert!(f.found());

        let mut f = Finder::new(b";psram=octal;");
        assert!(!f.feed(b"tbr-hub-build:features=mqtt;psram=quad;"));
        assert!(Finder::new(b"").found());
    }

    #[test]
    fn partition_table_entries() {
        let mut t = std::vec![0xFFu8; 0xC00];
        let mut put = |i: usize, ty: u8, sub: u8, off: u32, size: u32, label: &str| {
            let e = &mut t[i * 32..i * 32 + 32];
            e[..2].copy_from_slice(&[0xAA, 0x50]);
            e[2] = ty;
            e[3] = sub;
            e[4..8].copy_from_slice(&off.to_le_bytes());
            e[8..12].copy_from_slice(&size.to_le_bytes());
            e[12..28].fill(0);
            e[12..12 + label.len()].copy_from_slice(label.as_bytes());
            e[28..32].fill(0);
        };
        put(0, 1, 0, 0x9000, 0x2000, "otadata");
        put(1, 0, 0x10, 0x10000, 0x1E_0000, "ota_0");
        put(2, 0, 0x11, 0x1F_0000, 0x1E_0000, "ota_1");
        put(3, 1, 0x06, 0x3D_0000, 0x3_0000, "zbnv");
        t[128..130].copy_from_slice(&[0xEB, 0xEB]);
        assert_eq!(partitions::entries(&t).unwrap().count(), 4);
        let ota0 = partitions::find(&t, 0, 0x10).unwrap();
        assert_eq!(
            (ota0.offset, ota0.size, ota0.label()),
            (0x10000, 0x1E_0000, "ota_0")
        );
        assert!(partitions::find(&t, 0, 0x12).is_none());
        assert!(partitions::entries(&[0xFF; 64]).is_none());
    }
}
