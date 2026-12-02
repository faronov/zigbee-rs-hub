//! What an ESP app image must be to be installed on this hub, checked as it
//! streams in (the hub's `firmware/*`, the updater's upload and download):
//!
//! 1. the first [`HEAD_LEN`] bytes, before anything is written
//!    ([`check_head`]): an ESP application image for this chip
//!    ([`Rules::chip`]) and this firmware (its app version starts with
//!    [`Rules::image`]), for this flash size ([`Rules::flash_size`]);
//! 2. while it arrives: the image carries [`Rules::needle`] (the S3: its
//!    PSRAM variant's build marker, `;psram=octal;`);
//! 3. at the end ([`Check::finish`]): the size and the SHA-256 when known
//!    (a manifest's, `firmware/begin`'s); the platform then validates the
//!    whole image in its slot (ESP-IDF's `esp_ota_end`).

use hub_core::espimage::{self, Finder, HEAD_LEN, HeadBuf, Header};
use sha2::{Digest, Sha256};

/// What an image for this hub is.
#[derive(Debug, Clone, Copy)]
pub struct Rules {
    /// Start of the app version of this firmware's images (`tbr-hub-`,
    /// `zrh-donglem`).
    pub image: &'static str,
    /// [`espimage::chip`] id.
    pub chip: u16,
    /// Flash size code the image header must name (`None`: any).
    pub flash_size: Option<u8>,
    /// Bytes the image must contain, and what their absence means.
    pub needle: Option<(&'static [u8], &'static str)>,
}

/// Why an image is refused: an API error code and the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// `invalid_value`, `unsupported`, `verification_failed`.
    pub code: &'static str,
    /// What is wrong.
    pub message: String,
}

impl Refused {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Refused {
            code,
            message: message.into(),
        }
    }
}

impl core::fmt::Display for Refused {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The flash size a header code names, for messages.
fn mb(code: u8) -> String {
    espimage::flash_size_bytes(code).map_or("an unknown size".into(), |b| format!("{} MB", b >> 20))
}

/// The app version of an image start that is one for this hub; otherwise
/// why not.
pub fn check_head(r: &Rules, head: &[u8]) -> Result<String, String> {
    let h = Header::parse(head).map_err(|e| e.to_string())?;
    if h.chip != r.chip {
        return Err(format!(
            "an image for {} (chip id {}), this hub is an {}",
            espimage::chip::name(h.chip),
            h.chip,
            espimage::chip::name(r.chip)
        ));
    }
    let app = h.app().map_err(|e| e.to_string())?;
    let version = app.version.as_str();
    if !version.starts_with(r.image) {
        return Err(format!(
            "{version:?} ({}) is not a {} image",
            app.project.as_str(),
            r.image.trim_end_matches('-')
        ));
    }
    if let Some(want) = r.flash_size
        && h.flash_size != want
    {
        return Err(format!(
            "{version} is built for {} of flash, this hub's layout for {}",
            mb(h.flash_size),
            mb(want)
        ));
    }
    Ok(version.to_string())
}

/// An image checked as it streams in: [`Check::feed`] every piece in order
/// (the first at least [`HEAD_LEN`] bytes), then [`Check::finish`].
#[derive(Clone)]
pub struct Check {
    rules: Rules,
    size: Option<u32>,
    expect: Option<[u8; 32]>,
    written: u32,
    sha: Sha256,
    head: HeadBuf,
    needle: Option<Finder<'static>>,
    version: Option<String>,
}

impl Check {
    /// An image of `size` bytes (`None`: whatever arrives) with `sha256`
    /// (`None`: not known).
    pub fn new(rules: Rules, size: Option<u32>, sha256: Option<[u8; 32]>) -> Self {
        Check {
            rules,
            size,
            expect: sha256,
            written: 0,
            sha: Sha256::new(),
            head: HeadBuf::default(),
            needle: rules.needle.map(|(n, _)| Finder::new(n)),
            version: None,
        }
    }

    /// Takes the next piece; the first is checked ([`check_head`]) before
    /// the caller writes anything.
    pub fn feed(&mut self, data: &[u8]) -> Result<(), Refused> {
        if self.version.is_none() {
            if !self.head.feed(data) {
                return Err(Refused::new(
                    "invalid_value",
                    format!("the first chunk must hold at least {HEAD_LEN} bytes"),
                ));
            }
            let v = check_head(&self.rules, self.head.bytes()).map_err(|why| {
                Refused::new("unsupported", format!("not an image for this hub: {why}"))
            })?;
            self.version = Some(v);
        }
        if let Some(size) = self.size
            && self.written as u64 + data.len() as u64 > u64::from(size)
        {
            return Err(Refused::new(
                "invalid_value",
                format!("more than the {size} B announced"),
            ));
        }
        if let Some(f) = self.needle.as_mut() {
            f.feed(data);
        }
        self.sha.update(data);
        self.written += data.len() as u32;
        Ok(())
    }

    /// Bytes taken.
    pub fn written(&self) -> u32 {
        self.written
    }

    /// The image's app version, once its start was checked.
    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    /// After the last piece: its size, SHA-256 and build marker; the
    /// image's SHA-256.
    pub fn finish(&self) -> Result<[u8; 32], Refused> {
        if self.version.is_none() {
            return Err(Refused::new("invalid_value", "nothing received"));
        }
        if let Some(size) = self.size
            && self.written != size
        {
            return Err(Refused::new(
                "invalid_value",
                format!("{} of {size} B written", self.written),
            ));
        }
        let sha: [u8; 32] = self.sha.clone().finalize().into();
        if self.expect.is_some_and(|e| e != sha) {
            return Err(Refused::new(
                "verification_failed",
                "SHA-256 of the upload differs",
            ));
        }
        if let (Some(f), Some((_, what))) = (self.needle.as_ref(), self.rules.needle)
            && !f.found()
        {
            return Err(Refused::new(
                "unsupported",
                format!("not an image for this hub: {what}"),
            ));
        }
        Ok(sha)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_core::espimage::chip;

    /// An app image of `len` bytes: header, app description, `marker` after it.
    pub(crate) fn image(chip: u16, flash: u8, version: &str, marker: &[u8], len: usize) -> Vec<u8> {
        let mut b = vec![0u8; len];
        b[0] = 0xE9;
        b[1] = 4;
        b[3] = flash << 4;
        b[12..14].copy_from_slice(&chip.to_le_bytes());
        b[32..36].copy_from_slice(&0xABCD_5432u32.to_le_bytes());
        b[48..48 + version.len()].copy_from_slice(version.as_bytes());
        b[80..89].copy_from_slice(b"libespidf");
        b[400..400 + marker.len()].copy_from_slice(marker);
        b
    }

    const S3: Rules = Rules {
        image: "tbr-hub-",
        chip: chip::ESP32S3,
        flash_size: Some(2),
        needle: Some((b";psram=octal;", "built for quad PSRAM")),
    };

    #[test]
    fn a_good_image_passes_in_pieces() {
        let img = image(chip::ESP32S3, 2, "tbr-hub-0.5.0", b"x;psram=octal;", 10_000);
        let sha: [u8; 32] = Sha256::digest(&img).into();
        let mut c = Check::new(S3, Some(10_000), Some(sha));
        for p in img.chunks(4096) {
            c.feed(p).unwrap();
        }
        assert_eq!((c.version(), c.written()), (Some("tbr-hub-0.5.0"), 10_000));
        assert_eq!(c.finish(), Ok(sha));
    }

    #[test]
    fn refusals() {
        let refused = |img: &[u8], size: Option<u32>, sha: Option<[u8; 32]>| -> String {
            let mut c = Check::new(S3, size, sha);
            for p in img.chunks(4096) {
                if let Err(e) = c.feed(p) {
                    return e.message;
                }
            }
            c.finish().unwrap_err().message
        };
        let ok = image(chip::ESP32S3, 2, "tbr-hub-0.5.0", b";psram=octal;", 9000);
        assert!(
            refused(
                &image(chip::ESP32, 2, "tbr-hub-0.5.0", b"", 9000),
                None,
                None
            )
            .contains("an image for ESP32 (chip id 0)")
        );
        assert!(
            refused(
                &image(chip::ESP32S3, 3, "tbr-hub-0.5.0", b"", 9000),
                None,
                None
            )
            .contains("built for 8 MB of flash, this hub's layout for 4 MB")
        );
        assert!(
            refused(
                &image(chip::ESP32S3, 2, "tbr-bridge-0.2.7", b"", 9000),
                None,
                None
            )
            .contains("is not a tbr-hub image")
        );
        assert!(
            refused(
                &image(chip::ESP32S3, 2, "tbr-hub-0.5.0", b";psram=quad;", 9000),
                None,
                None
            )
            .contains("built for quad PSRAM")
        );
        assert!(refused(&ok, Some(9001), None).contains("9000 of 9001 B"));
        assert!(refused(&ok, Some(8000), None).contains("more than the 8000 B"));
        assert!(refused(&ok, None, Some([0; 32])).contains("SHA-256"));
        assert!(refused(b"\x00not an image at all", None, None).contains("at least"));
        let mut c = Check::new(S3, None, None);
        assert_eq!(c.feed(&[0u8; 300]).unwrap_err().code, "unsupported");
    }
}
