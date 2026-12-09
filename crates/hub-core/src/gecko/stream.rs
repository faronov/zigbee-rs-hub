//! A GBL streamed onto an EFR32 through its Gecko bootloader with nothing
//! stored on the hub (a classic ESP32 without PSRAM or a data region for
//! it: the eWeLink ZB-GW03's `zrh-gw03`). The file goes up twice:
//!
//! 1. **Checked** ([`Ledger`]): the whole file through the GBL validator
//!    ([`GblParser`] with the board's [`Policy`]), its CRC-32 and that of
//!    every [`BLOCK`] kept. Nothing reaches the radio; a file the
//!    validator refuses ends here.
//! 2. **Written** ([`Replay`]): the same file again while the bootloader
//!    receives it. Each block is released to the XMODEM transfer only once
//!    it is complete and its CRC-32 is the one checked: a different file
//!    stops before its first different block reaches the radio. The end
//!    checks the whole file's CRC-32 and length.
//!
//! The bootloader itself checks the image as it parses it (a sealed
//! image's signature at its end): a transfer it refuses, or one cut short,
//! leaves it in its bootloader, which takes the next upload.

use super::gbl::{Crc32, GblError, GblInfo, GblParser, Policy};

/// Bytes per checked block.
pub const BLOCK: usize = 4096;
/// Blocks a [`Ledger`] holds: files up to 768 KiB (an EFR32MG21's flash).
pub const MAX_BLOCKS: usize = 192;
/// Largest file the two passes take.
pub const MAX_FILE: u32 = (BLOCK * MAX_BLOCKS) as u32;

/// Why a pass stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamError {
    /// The GBL validator refused the file.
    Gbl(GblError),
    /// Bytes not in order: `got` where `expected` was due.
    Offset {
        /// The next offset due.
        expected: u32,
        /// The offset sent.
        got: u32,
    },
    /// More bytes than the file announced (or than [`MAX_FILE`]).
    TooLong {
        /// The announced size.
        size: u32,
    },
    /// The file ended early: `got` of `size` bytes.
    Short {
        /// Bytes received.
        got: u32,
        /// The announced size.
        size: u32,
    },
    /// Block `index` differs from the file checked first.
    Block {
        /// The block (0-based).
        index: u32,
    },
    /// The whole file's CRC-32 differs from the one announced.
    Crc {
        /// Announced.
        expected: u32,
        /// Of the bytes received.
        got: u32,
    },
}

impl StreamError {
    /// Short code for the API.
    pub fn code(&self) -> &'static str {
        match self {
            StreamError::Gbl(e) => e.code(),
            StreamError::Offset { .. }
            | StreamError::TooLong { .. }
            | StreamError::Short { .. } => "invalid_value",
            StreamError::Block { .. } | StreamError::Crc { .. } => "verification_failed",
        }
    }
}

impl core::fmt::Display for StreamError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            StreamError::Gbl(e) => write!(f, "{e}"),
            StreamError::Offset { expected, got } => {
                write!(f, "bytes at {got}, {expected} expected (in order)")
            }
            StreamError::TooLong { size } => write!(f, "more than the {size} bytes announced"),
            StreamError::Short { got, size } => write!(f, "{got} of {size} bytes received"),
            StreamError::Block { index } => write!(
                f,
                "block {index} (bytes {}..) differs from the file checked first",
                *index as usize * BLOCK
            ),
            StreamError::Crc { expected, got } => write!(
                f,
                "CRC-32 0x{got:08X} of the file, 0x{expected:08X} announced"
            ),
        }
    }
}

impl From<GblError> for StreamError {
    fn from(e: GblError) -> Self {
        StreamError::Gbl(e)
    }
}

/// The first pass: the file validated, its blocks' CRC-32s kept.
#[derive(Debug, Clone)]
pub struct Ledger {
    parser: GblParser,
    size: u32,
    received: u32,
    whole: Crc32,
    block: Crc32,
    blocks: [u32; MAX_BLOCKS],
}

impl Ledger {
    /// A file of `size` bytes checked against `policy`.
    pub fn new(policy: Policy, size: u32) -> Result<Ledger, StreamError> {
        if size > MAX_FILE.min(policy.max_file) {
            return Err(StreamError::TooLong { size });
        }
        Ok(Ledger {
            parser: GblParser::new(policy),
            size,
            received: 0,
            whole: Crc32::default(),
            block: Crc32::default(),
            blocks: [0; MAX_BLOCKS],
        })
    }

    /// Bytes received so far.
    pub fn received(&self) -> u32 {
        self.received
    }

    /// The bytes at `offset` (the next ones, in order).
    pub fn feed(&mut self, offset: u32, mut data: &[u8]) -> Result<(), StreamError> {
        if offset != self.received {
            return Err(StreamError::Offset {
                expected: self.received,
                got: offset,
            });
        }
        if u64::from(offset) + data.len() as u64 > u64::from(self.size) {
            return Err(StreamError::TooLong { size: self.size });
        }
        self.parser.feed(data)?;
        self.whole.update(data);
        while !data.is_empty() {
            let at = self.received as usize % BLOCK;
            let take = (BLOCK - at).min(data.len());
            self.block.update(&data[..take]);
            self.received += take as u32;
            data = &data[take..];
            if at + take == BLOCK || self.received == self.size {
                let i = (self.received as usize - 1) / BLOCK;
                self.blocks[i] = self.block.value();
                self.block = Crc32::default();
            }
        }
        Ok(())
    }

    /// The whole file was fed: it checks, or why not.
    pub fn finish(&self) -> Result<Verified, StreamError> {
        if self.received != self.size {
            return Err(StreamError::Short {
                got: self.received,
                size: self.size,
            });
        }
        let info = self.parser.finish()?;
        Ok(Verified {
            info,
            size: self.size,
            crc32: self.whole.value(),
            blocks: self.blocks,
        })
    }
}

/// A file the first pass checked.
#[derive(Debug, Clone)]
pub struct Verified {
    /// What the validator found.
    pub info: GblInfo,
    /// Its length.
    pub size: u32,
    /// Its CRC-32.
    pub crc32: u32,
    blocks: [u32; MAX_BLOCKS],
}

impl Verified {
    /// Blocks of the file.
    pub fn block_count(&self) -> u32 {
        self.size.div_ceil(BLOCK as u32)
    }
}

/// The second pass: the same file again, released block by block.
#[derive(Debug, Clone)]
pub struct Replay {
    verified: Verified,
    buf: [u8; BLOCK],
    fill: usize,
    received: u32,
    whole: Crc32,
}

impl Replay {
    /// The second pass of `verified`.
    pub fn new(verified: Verified) -> Replay {
        Replay {
            verified,
            buf: [0; BLOCK],
            fill: 0,
            received: 0,
            whole: Crc32::default(),
        }
    }

    /// The file being written.
    pub fn verified(&self) -> &Verified {
        &self.verified
    }

    /// Bytes received so far.
    pub fn received(&self) -> u32 {
        self.received
    }

    /// The bytes at `offset`; `release` gets each block, checked, as it
    /// completes (`false` from it stops the pass: the transfer is gone).
    pub fn feed(
        &mut self,
        offset: u32,
        mut data: &[u8],
        release: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<bool, StreamError> {
        let size = self.verified.size;
        if offset != self.received {
            return Err(StreamError::Offset {
                expected: self.received,
                got: offset,
            });
        }
        if u64::from(offset) + data.len() as u64 > u64::from(size) {
            return Err(StreamError::TooLong { size });
        }
        self.whole.update(data);
        while !data.is_empty() {
            let take = (BLOCK - self.fill).min(data.len());
            self.buf[self.fill..self.fill + take].copy_from_slice(&data[..take]);
            self.fill += take;
            self.received += take as u32;
            data = &data[take..];
            if self.fill == BLOCK || self.received == size {
                let index = (self.received as usize - 1) / BLOCK;
                let mut c = Crc32::default();
                c.update(&self.buf[..self.fill]);
                if c.value() != self.verified.blocks[index] {
                    return Err(StreamError::Block {
                        index: index as u32,
                    });
                }
                let n = self.fill;
                self.fill = 0;
                if !release(&self.buf[..n]) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Every byte came: the whole file's length and CRC-32 are the
    /// checked file's.
    pub fn finish(&self) -> Result<(), StreamError> {
        if self.received != self.verified.size {
            return Err(StreamError::Short {
                got: self.received,
                size: self.verified.size,
            });
        }
        let got = self.whole.value();
        if got != self.verified.crc32 {
            return Err(StreamError::Crc {
                expected: self.verified.crc32,
                got,
            });
        }
        Ok(())
    }
}
