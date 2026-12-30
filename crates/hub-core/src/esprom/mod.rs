//! The serial ROM loader of Espressif chips (esptool's protocol, ROM side
//! only, no stub), as the S3 drives the Thread BR board's ESP32-H2 to
//! replace its NCP firmware: SLIP-framed commands and responses, `SYNC`,
//! chip detection (`GET_SECURITY_INFO`), `SPI_ATTACH`, `SPI_SET_PARAMS`,
//! `CHANGE_BAUDRATE`, `FLASH_BEGIN` / `FLASH_DATA` (1 KiB blocks; the ROM
//! erases the region in `FLASH_BEGIN`) and `SPI_FLASH_MD5` to verify each
//! region. Portable and `no_std`: the firmware supplies the UART as a
//! [`Port`] and the chip's EN/BOOT lines as [`Lines`]; the tests drive a
//! simulated ROM loader.
//!
//! Packets (esptool docs, "Serial Protocol"): a request is `00 op len16
//! checksum32 data`, a response `01 op len16 value32 data` whose last four
//! bytes (the ESP32-family ROM loaders') are the status (`0` ok, `1`
//! failed) and an error code; both SLIP framed (`C0 … C0`, `DB DC` for
//! `C0`, `DB DD` for `DB`). The ROM answers `SPI_FLASH_MD5` with 32 hex
//! digits. [`flash`] writes a set of [`Region`]s with retries, each attempt
//! from a fresh reset into the loader, and verifies them; a plan with a
//! [`Look`] only reads the flash chip's size and looks for texts on it.

/// Commands.
pub mod op {
    /// Write to flash (`FLASH_BEGIN`).
    pub const FLASH_BEGIN: u8 = 0x02;
    /// A block of it.
    pub const FLASH_DATA: u8 = 0x03;
    /// Leave the loader.
    pub const FLASH_END: u8 = 0x04;
    /// Synchronise (and auto-detect the rate).
    pub const SYNC: u8 = 0x08;
    /// Write a 32-bit word.
    pub const WRITE_REG: u8 = 0x09;
    /// Read a 32-bit word.
    pub const READ_REG: u8 = 0x0A;
    /// Flash parameters.
    pub const SPI_SET_PARAMS: u8 = 0x0B;
    /// Attach the SPI flash (required before any flash command of a ROM loader).
    pub const SPI_ATTACH: u8 = 0x0D;
    /// New UART rate.
    pub const CHANGE_BAUDRATE: u8 = 0x0F;
    /// MD5 of a flash region.
    pub const SPI_FLASH_MD5: u8 = 0x13;
    /// Security flags and chip id.
    pub const GET_SECURITY_INFO: u8 = 0x14;
}

/// Rate the ROM loader starts at.
pub const ROM_BAUD: u32 = 115_200;
/// Data per `FLASH_DATA` (esptool's `FLASH_WRITE_SIZE` for ROM loaders).
pub const BLOCK: usize = 0x400;
/// Status bytes at the end of an ESP32-family ROM loader's response.
pub const STATUS_LEN: usize = 4;
/// The chip-magic register older ROMs are told apart by.
pub const CHIP_MAGIC_REG: u32 = 0x4000_1000;

const SLIP_END: u8 = 0xC0;
const SLIP_ESC: u8 = 0xDB;
const SLIP_ESC_END: u8 = 0xDC;
const SLIP_ESC_ESC: u8 = 0xDD;
const CHECKSUM_SEED: u8 = 0xEF;
/// esptool's `DEFAULT_TIMEOUT`.
const DEFAULT_MS: u32 = 3000;
/// `ERASE_REGION_TIMEOUT_PER_MB`.
const ERASE_MS_PER_MB: u32 = 30_000;
/// `MD5_TIMEOUT_PER_MB`.
const MD5_MS_PER_MB: u32 = 8000;
/// Largest response kept (the ROM's MD5 answer is 36 bytes).
const RESPONSE_MAX: usize = 64;

/// A UART failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortError(pub &'static str);

/// The chip's UART.
pub trait Port {
    /// Writes every byte.
    fn write(&mut self, data: &[u8]) -> Result<(), PortError>;
    /// One byte, waiting up to `timeout_ms` (`None`: none came).
    fn read_byte(&mut self, timeout_ms: u32) -> Result<Option<u8>, PortError>;
    /// Drops what was received and not read yet.
    fn discard_input(&mut self);
    /// Changes the local rate.
    fn set_baud(&mut self, baud: u32) -> Result<(), PortError>;
    /// A millisecond clock (wrapping).
    fn now_ms(&self) -> u32;
    /// Waits.
    fn sleep_ms(&mut self, ms: u32);
}

/// The chip's EN and BOOT lines.
pub trait Lines {
    /// Resets the chip into its ROM serial loader (BOOT low across an EN
    /// pulse, released afterwards).
    fn enter_loader(&mut self);
    /// Resets the chip into its flashed application (BOOT high, EN pulse).
    fn reset_to_app(&mut self);
}

/// Why a loader session failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The port failed.
    Port(PortError),
    /// No answer to `SYNC`: the chip is not in its ROM loader (EN/BOOT
    /// wiring, another rate, a chip that does not boot).
    NoSync,
    /// No response to a command in time.
    Timeout(u8),
    /// The loader refused a command (`code`: [`rom_error`]).
    Rom {
        /// The command.
        op: u8,
        /// Its error code.
        code: u8,
    },
    /// A response too short for what it carries.
    Malformed(u8),
    /// Another chip answered (`found`: [`crate::espimage::chip`];
    /// `u16::MAX` when only its chip-magic register told).
    WrongChip {
        /// The chip id it reported.
        found: u16,
    },
    /// A region's MD5 after writing differs.
    Verify {
        /// The region.
        region: &'static str,
    },
}

impl From<PortError> for Error {
    fn from(e: PortError) -> Self {
        Error::Port(e)
    }
}

fn op_name(op: u8) -> &'static str {
    match op {
        op::FLASH_BEGIN => "FLASH_BEGIN",
        op::FLASH_DATA => "FLASH_DATA",
        op::FLASH_END => "FLASH_END",
        op::SYNC => "SYNC",
        op::WRITE_REG => "WRITE_REG",
        op::READ_REG => "READ_REG",
        op::SPI_SET_PARAMS => "SPI_SET_PARAMS",
        op::SPI_ATTACH => "SPI_ATTACH",
        op::CHANGE_BAUDRATE => "CHANGE_BAUDRATE",
        op::SPI_FLASH_MD5 => "SPI_FLASH_MD5",
        op::GET_SECURITY_INFO => "GET_SECURITY_INFO",
        _ => "a command",
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Port(e) => write!(f, "UART: {}", e.0),
            Error::NoSync => write!(f, "no answer from the ROM loader (SYNC)"),
            Error::Timeout(op) => write!(f, "no answer to {}", op_name(*op)),
            Error::Rom { op, code } => write!(
                f,
                "{} refused: 0x{code:02X} {}",
                op_name(*op),
                rom_error(*code)
            ),
            Error::Malformed(op) => write!(f, "malformed answer to {}", op_name(*op)),
            Error::WrongChip { found } => write!(
                f,
                "the ROM loader belongs to {} (chip id {found}), not the expected chip",
                crate::espimage::chip::name(*found)
            ),
            Error::Verify { region } => {
                write!(f, "{region}: MD5 of the flash differs after writing")
            }
        }
    }
}

/// The ROM loader's error codes (esptool docs, "ROM Loader Errors").
pub fn rom_error(code: u8) -> &'static str {
    match code {
        0x01 | 0x64 => "invalid parameter",
        0x02 => "out of memory",
        0x03 => "failed to send",
        0x04 => "failed to receive",
        0x05 | 0x65 => "invalid message format",
        0x06 => "wrong result",
        0x07 => "checksum error",
        0x08 => "flash write error",
        0x09 => "flash read error",
        0x0A => "flash read length error",
        _ => "undefined error",
    }
}

/// XOR checksum of a `FLASH_DATA` block (seeded with `0xEF`).
pub fn checksum(data: &[u8]) -> u8 {
    data.iter().fold(CHECKSUM_SEED, |a, b| a ^ b)
}

/// One piece of a SLIP frame through `emit` (`first`: the opening `C0`,
/// `last`: the closing one).
fn slip_part(
    data: &[u8],
    first: bool,
    last: bool,
    emit: &mut dyn FnMut(&[u8]) -> Result<(), PortError>,
) -> Result<(), PortError> {
    let mut buf = [0u8; 128];
    let mut n = 0;
    if first {
        buf[0] = SLIP_END;
        n = 1;
    }
    for &b in data {
        if n + 2 > buf.len() {
            emit(&buf[..n])?;
            n = 0;
        }
        match b {
            SLIP_END => {
                buf[n..n + 2].copy_from_slice(&[SLIP_ESC, SLIP_ESC_END]);
                n += 2;
            }
            SLIP_ESC => {
                buf[n..n + 2].copy_from_slice(&[SLIP_ESC, SLIP_ESC_ESC]);
                n += 2;
            }
            _ => {
                buf[n] = b;
                n += 1;
            }
        }
    }
    if last {
        if n + 1 > buf.len() {
            emit(&buf[..n])?;
            n = 0;
        }
        buf[n] = SLIP_END;
        n += 1;
    }
    if n > 0 { emit(&buf[..n]) } else { Ok(()) }
}

/// SLIP-encodes one packet through `emit` (a `C0` at each end).
pub fn slip_encode(
    data: &[u8],
    emit: &mut dyn FnMut(&[u8]) -> Result<(), PortError>,
) -> Result<(), PortError> {
    slip_part(data, true, true, emit)
}

/// A response packet.
#[derive(Clone)]
pub struct Response {
    /// The command it answers.
    pub op: u8,
    /// `value` (`READ_REG`'s word).
    pub value: u32,
    data: [u8; RESPONSE_MAX],
    len: usize,
}

impl core::fmt::Debug for Response {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "Response({:#04x}, value {:#x}, {:02x?})",
            self.op,
            self.value,
            &self.data[..self.len]
        )
    }
}

impl Response {
    /// The data before the status bytes.
    pub fn body(&self) -> &[u8] {
        &self.data[..self.len.saturating_sub(STATUS_LEN)]
    }

    /// `Err(Rom)` when the status says failed, `Err(Malformed)` when there
    /// is none.
    pub fn status(&self) -> Result<(), Error> {
        if self.len < STATUS_LEN {
            return Err(Error::Malformed(self.op));
        }
        let at = self.len - STATUS_LEN;
        if self.data[at] != 0 {
            Err(Error::Rom {
                op: self.op,
                code: self.data[at + 1],
            })
        } else {
            Ok(())
        }
    }
}

/// Decodes response packets from a byte stream (bytes outside packets,
/// such as the ROM's boot banner, and packets that are no response are
/// skipped).
#[derive(Clone)]
pub struct SlipDecoder {
    buf: [u8; 8 + RESPONSE_MAX],
    len: usize,
    in_packet: bool,
    escaped: bool,
    overflow: bool,
}

impl Default for SlipDecoder {
    fn default() -> Self {
        SlipDecoder {
            buf: [0; 8 + RESPONSE_MAX],
            len: 0,
            in_packet: false,
            escaped: false,
            overflow: false,
        }
    }
}

impl SlipDecoder {
    /// One byte; a whole response packet comes back.
    pub fn push(&mut self, b: u8) -> Option<Response> {
        if b == SLIP_END {
            let r = (self.in_packet && self.len > 0)
                .then(|| self.response())
                .flatten();
            // A `C0` ends one packet and may start the next (`C0 C0`
            // between packets, or text before a packet).
            self.in_packet = r.is_none();
            self.len = 0;
            self.escaped = false;
            self.overflow = false;
            return r;
        }
        if !self.in_packet {
            return None;
        }
        let b = if self.escaped {
            self.escaped = false;
            match b {
                SLIP_ESC_END => SLIP_END,
                SLIP_ESC_ESC => SLIP_ESC,
                other => other,
            }
        } else if b == SLIP_ESC {
            self.escaped = true;
            return None;
        } else {
            b
        };
        if self.len < self.buf.len() {
            self.buf[self.len] = b;
            self.len += 1;
        } else {
            self.overflow = true;
        }
        None
    }

    fn response(&self) -> Option<Response> {
        let p = &self.buf[..self.len];
        if self.overflow || p.len() < 8 || p[0] != 0x01 {
            return None;
        }
        let size = u16::from_le_bytes([p[2], p[3]]) as usize;
        let data = &p[8..];
        if data.len() != size {
            return None;
        }
        let mut r = Response {
            op: p[1],
            value: u32::from_le_bytes([p[4], p[5], p[6], p[7]]),
            data: [0; RESPONSE_MAX],
            len: size,
        };
        r.data[..size].copy_from_slice(data);
        Some(r)
    }
}

fn words<const N: usize>(w: [u32; N], out: &mut [u8]) {
    for (i, x) in w.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes());
    }
}

fn per_mb(ms_per_mb: u32, size: u32) -> u32 {
    let t = (u64::from(ms_per_mb) * u64::from(size) / 1_000_000) as u32;
    t.max(DEFAULT_MS)
}

/// A session with the ROM loader.
pub struct Loader<'p, P: Port + ?Sized> {
    port: &'p mut P,
    slip: SlipDecoder,
}

impl<'p, P: Port + ?Sized> Loader<'p, P> {
    /// A session on `port` (the chip in its loader).
    pub fn new(port: &'p mut P) -> Self {
        Loader {
            port,
            slip: SlipDecoder::default(),
        }
    }

    /// Sends a request: the header, `data` and `data2` (`FLASH_DATA`'s
    /// block) in one SLIP frame.
    fn send(&mut self, op: u8, data: &[u8], data2: &[u8], check: u32) -> Result<(), Error> {
        let len = (data.len() + data2.len()) as u16;
        let mut head = [0u8; 8];
        head[1] = op;
        head[2..4].copy_from_slice(&len.to_le_bytes());
        head[4..8].copy_from_slice(&check.to_le_bytes());
        let port = &mut *self.port;
        let mut emit = |b: &[u8]| port.write(b);
        slip_part(&head, true, false, &mut emit)?;
        slip_part(data, false, false, &mut emit)?;
        slip_part(data2, false, true, &mut emit)?;
        Ok(())
    }

    /// Waits up to `timeout_ms` for the response to `op` (others are
    /// skipped).
    fn receive(&mut self, op: u8, timeout_ms: u32) -> Result<Response, Error> {
        let t0 = self.port.now_ms();
        loop {
            let spent = self.port.now_ms().wrapping_sub(t0);
            if spent >= timeout_ms {
                return Err(Error::Timeout(op));
            }
            let Some(b) = self.port.read_byte(timeout_ms - spent)? else {
                return Err(Error::Timeout(op));
            };
            if let Some(r) = self.slip.push(b)
                && r.op == op
            {
                return Ok(r);
            }
        }
    }

    /// A command and its checked response.
    pub fn command(&mut self, op: u8, data: &[u8], timeout_ms: u32) -> Result<Response, Error> {
        self.send(op, data, &[], 0)?;
        let r = self.receive(op, timeout_ms)?;
        r.status()?;
        Ok(r)
    }

    /// `SYNC`, up to `tries` times; then the loader's extra answers to it
    /// are dropped.
    pub fn sync(&mut self, tries: u32) -> Result<(), Error> {
        let mut data = [0x55u8; 36];
        data[..4].copy_from_slice(&[0x07, 0x07, 0x12, 0x20]);
        for _ in 0..tries {
            self.port.discard_input();
            self.slip = SlipDecoder::default();
            self.send(op::SYNC, &data, &[], 0)?;
            match self.receive(op::SYNC, 100) {
                Ok(_) => {
                    // The ROM answers one SYNC up to eight times.
                    self.port.sleep_ms(50);
                    self.port.discard_input();
                    self.slip = SlipDecoder::default();
                    return Ok(());
                }
                Err(Error::Timeout(_)) => self.port.sleep_ms(50),
                Err(e) => return Err(e),
            }
        }
        Err(Error::NoSync)
    }

    /// The chip's id ([`crate::espimage::chip`]) from `GET_SECURITY_INFO`;
    /// `None` from a ROM without it (then [`Loader::read_reg`] of
    /// [`CHIP_MAGIC_REG`] tells the chip).
    pub fn chip_id(&mut self) -> Result<Option<u16>, Error> {
        match self.command(op::GET_SECURITY_INFO, &[], DEFAULT_MS) {
            Ok(r) if r.body().len() >= 20 => {
                let b = r.body();
                Ok(Some(u32::from_le_bytes([b[12], b[13], b[14], b[15]]) as u16))
            }
            Ok(_) | Err(Error::Rom { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `READ_REG`.
    pub fn read_reg(&mut self, addr: u32) -> Result<u32, Error> {
        Ok(self
            .command(op::READ_REG, &addr.to_le_bytes(), DEFAULT_MS)?
            .value)
    }

    /// `WRITE_REG` (every bit, no delay).
    pub fn write_reg(&mut self, addr: u32, value: u32) -> Result<(), Error> {
        let mut d = [0u8; 16];
        words([addr, value, u32::MAX, 0], &mut d);
        self.command(op::WRITE_REG, &d, DEFAULT_MS).map(|_| ())
    }

    /// The attached flash chip's JEDEC ID (`RDID`, 0x9F; manufacturer in
    /// the low byte, capacity code in bits 16-23) through the SPI
    /// controller at `spi`, as esptool's `run_spiflash_command`, but its
    /// `USR` registers are not put back: only before a reset. After
    /// `SPI_ATTACH`.
    pub fn flash_id(&mut self, spi: u32) -> Result<u32, Error> {
        const USR: u32 = 0x18;
        const USR2: u32 = 0x20;
        const MISO_DLEN: u32 = 0x28;
        const W0: u32 = 0x58;
        const CMD_USR: u32 = 1 << 18;
        static STEPS: [(u32, u32); 5] = [
            (MISO_DLEN, 24 - 1),
            (USR, 1 << 31 | 1 << 28), // a command, then MISO
            (USR2, 7 << 28 | 0x9F),   // 8 bits of command
            (W0, 0),
            (0, CMD_USR),
        ];
        // Not unrolled (the image's size).
        for (reg, v) in core::hint::black_box(&STEPS[..]) {
            self.write_reg(spi + reg, *v)?;
        }
        // 32 bits on the bus: over long before this request has arrived.
        if self.read_reg(spi)? & CMD_USR != 0 {
            return Err(Error::Timeout(op::READ_REG));
        }
        Ok(self.read_reg(spi + W0)? & 0xFF_FFFF)
    }

    /// `SPI_ATTACH` (default pins) and `SPI_SET_PARAMS` with the flash size.
    pub fn attach(&mut self, flash_size: u32) -> Result<(), Error> {
        self.command(op::SPI_ATTACH, &[0; 8], DEFAULT_MS)?;
        let mut d = [0u8; 24];
        words([0, flash_size, 64 * 1024, 4 * 1024, 256, 0xFFFF], &mut d);
        self.command(op::SPI_SET_PARAMS, &d, DEFAULT_MS)?;
        Ok(())
    }

    /// `CHANGE_BAUDRATE`, then the local rate.
    pub fn change_baud(&mut self, baud: u32) -> Result<(), Error> {
        let mut d = [0u8; 8];
        words([baud, 0], &mut d);
        self.command(op::CHANGE_BAUDRATE, &d, DEFAULT_MS)?;
        self.port.set_baud(baud)?;
        self.port.sleep_ms(50);
        self.port.discard_input();
        self.slip = SlipDecoder::default();
        Ok(())
    }

    /// MD5 of `size` bytes of flash at `addr`.
    pub fn flash_md5(&mut self, addr: u32, size: u32) -> Result<[u8; 16], Error> {
        let mut d = [0u8; 16];
        words([addr, size, 0, 0], &mut d);
        let r = self.command(op::SPI_FLASH_MD5, &d, per_mb(MD5_MS_PER_MB, size))?;
        let b = r.body();
        let mut out = [0u8; 16];
        match b.len() {
            // ROM loaders: 32 hex digits.
            32 => {
                let hex = |c: u8| {
                    (c as char)
                        .to_digit(16)
                        .map(|v| v as u8)
                        .ok_or(Error::Malformed(op::SPI_FLASH_MD5))
                };
                for (i, o) in out.iter_mut().enumerate() {
                    *o = (hex(b[2 * i])? << 4) | hex(b[2 * i + 1])?;
                }
            }
            // The stub: 16 raw bytes.
            16 => out.copy_from_slice(b),
            _ => return Err(Error::Malformed(op::SPI_FLASH_MD5)),
        }
        Ok(out)
    }

    /// Erases and writes `data` at `addr` (`FLASH_BEGIN`, then 1 KiB
    /// blocks, the last one padded with `0xFF`); `progress` gets the bytes
    /// written.
    pub fn write_flash(
        &mut self,
        addr: u32,
        data: &[u8],
        progress: &mut dyn FnMut(u32),
    ) -> Result<(), Error> {
        let size = data.len() as u32;
        let blocks = data.len().div_ceil(BLOCK) as u32;
        let mut d = [0u8; 20];
        words([size, blocks, BLOCK as u32, addr, 0], &mut d);
        self.command(op::FLASH_BEGIN, &d, per_mb(ERASE_MS_PER_MB, size))?;
        let mut block = [0xFFu8; BLOCK];
        for (seq, chunk) in data.chunks(BLOCK).enumerate() {
            block[..chunk.len()].copy_from_slice(chunk);
            block[chunk.len()..].fill(0xFF);
            let mut h = [0u8; 16];
            words([BLOCK as u32, seq as u32, 0, 0], &mut h);
            self.send(op::FLASH_DATA, &h, &block, u32::from(checksum(&block)))?;
            self.receive(op::FLASH_DATA, DEFAULT_MS)?.status()?;
            progress((seq * BLOCK + chunk.len()) as u32);
        }
        Ok(())
    }
}

/// A flash region to write.
#[derive(Clone, Copy)]
pub struct Region<'a> {
    /// Its name (`app`, `otadata`, …).
    pub name: &'static str,
    /// Flash offset.
    pub offset: u32,
    /// The bytes.
    pub data: &'a [u8],
    /// Their MD5.
    pub md5: [u8; 16],
    /// Written only when the flash holds something else (the MD5 of the
    /// flash differs): a bootloader or partition table that did not change
    /// is left alone.
    pub if_changed: bool,
}

/// Most regions of a [`Plan`].
pub const MAX_REGIONS: usize = 8;

/// What [`flash`] needs.
pub struct Plan<'a> {
    /// The regions, written in this order.
    pub regions: &'a [Region<'a>],
    /// The expected chip ([`crate::espimage::chip`]).
    pub chip: u16,
    /// The chip-magic register value of that chip, for ROMs without
    /// `GET_SECURITY_INFO`'s chip id (`None`: such ROMs are refused).
    pub chip_magic: Option<u32>,
    /// Flash size told to the loader (`SPI_SET_PARAMS`).
    pub flash_size: u32,
    /// Rate after the sync ([`ROM_BAUD`]: no change).
    pub baud: u32,
    /// Attempts, each from a fresh reset into the loader.
    pub attempts: u32,
    /// `SYNC`s per attempt.
    pub syncs: u32,
    /// The chip's flash was changed already (an earlier flash failed after
    /// writing): a failure leaves the chip in its loader whatever it did.
    pub touched: bool,
    /// Only look: nothing is written, [`regions`](Self::regions) unused.
    pub look: Option<&'a Look<'a>>,
}

/// A region's outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Written and verified.
    Written,
    /// The flash held it already.
    Unchanged,
}

/// What [`flash`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    /// What a [`Look`] saw: the flash chip's size (`None`: no plausible
    /// ID) and which of its texts the flash holds.
    pub found: (Option<u32>, Option<usize>),
    /// Per region of the plan.
    pub outcomes: [Option<Outcome>; MAX_REGIONS],
    /// The attempt that succeeded (1 based).
    pub attempt: u32,
    /// The rate the regions went at.
    pub baud: u32,
}

/// Where [`flash`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Resetting into the loader and syncing (attempt n).
    Connecting(u32),
    /// Comparing a region with the flash.
    Checking(&'static str),
    /// Writing a region.
    Writing {
        /// The region.
        region: &'static str,
        /// Bytes of the plan written so far.
        done: u32,
        /// Bytes of the plan.
        total: u32,
    },
    /// Verifying a region.
    Verifying(&'static str),
}

/// A failed [`flash`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failed {
    /// The last attempt's error.
    pub error: Error,
    /// Attempts made.
    pub attempts: u32,
    /// Something was erased or written in some attempt: the chip was left
    /// in its loader. Otherwise it was reset into its application.
    pub touched: bool,
}

/// Writes the plan's regions. Per attempt the chip is reset into its
/// loader, synced, checked ([`Plan::chip`]; another chip ends it at once,
/// nothing written), the flash attached and the rate raised; then each
/// region is written (or skipped when [`Region::if_changed`] and the flash
/// holds it) and verified by MD5. On success the chip is reset into its
/// application. A failure after anything was erased leaves the chip in its
/// loader (an application half written must not run); one before resets
/// it into its application. The port is back at [`ROM_BAUD`] either way.
pub fn flash<P: Port + ?Sized, L: Lines + ?Sized>(
    port: &mut P,
    lines: &mut L,
    plan: &Plan<'_>,
    step: &mut dyn FnMut(Step),
) -> Result<Report, Failed> {
    assert!(
        plan.regions.len() <= MAX_REGIONS,
        "at most {MAX_REGIONS} regions"
    );
    let total: u32 = plan.regions.iter().map(|r| r.data.len() as u32).sum();
    let attempts = plan.attempts.max(1);
    let mut touched = plan.touched;
    let mut found = (None, None);
    let mut last = Error::NoSync;
    for attempt in 1..=attempts {
        step(Step::Connecting(attempt));
        let r = session(port, lines, plan, total, &mut touched, &mut found, step);
        let _ = port.set_baud(ROM_BAUD);
        match r {
            Ok((outcomes, baud)) => {
                // After a look a chip that waited in its loader stays there.
                if plan.look.is_none() || !touched {
                    lines.reset_to_app();
                }
                return Ok(Report {
                    found,
                    outcomes,
                    attempt,
                    baud,
                });
            }
            Err(e @ Error::WrongChip { .. }) => {
                if !touched {
                    lines.reset_to_app();
                }
                return Err(Failed {
                    error: e,
                    attempts: attempt,
                    touched,
                });
            }
            Err(e) => last = e,
        }
    }
    if !touched {
        lines.reset_to_app();
    }
    Err(Failed {
        error: last,
        attempts,
        touched,
    })
}

type Outcomes = [Option<Outcome>; MAX_REGIONS];

/// The flash size in bytes of a JEDEC ID ([`Loader::flash_id`]): 1 MB to
/// 64 MB; `None`: no plausible ID (no chip, a floating line).
pub fn flash_bytes(id: u32) -> Option<u32> {
    let code = id >> 16 & 0xFF;
    (id & 0xFF != 0 && id & 0xFF != 0xFF && (20..=26).contains(&code)).then(|| 1 << code)
}

/// The flash sizes the zigbee-rs ESP32-H2 NCP has a layout for.
pub const H2_NCP_LAYOUTS: [u32; 2] = [4 << 20, 2 << 20];
/// The row of `zbnv` (the network, keys and identity) in the partition table
/// of each of [`H2_NCP_LAYOUTS`], as [`Look::texts`].
pub const H2_NCP_ROWS: [(u32, u32, [u8; 16]); 2] = [
    (0x8060, 32, 0x1f9b_3f6d_0632_9f11_80b3_2f67_3ffb_50ff_u128.to_be_bytes()),
    (0x8060, 32, 0x0201_5acc_ed4c_fc63_2679_a24e_1e69_58c2_u128.to_be_bytes()),
];

/// Reads the flash instead of writing it ([`Plan::look`]).
pub struct Look<'a> {
    /// The base of the SPI controller of the chip's flash.
    pub spi: u32,
    /// Texts its flash may hold (offset, length, MD5).
    pub texts: &'a [(u32, u32, [u8; 16])],
}

fn session<P: Port + ?Sized, L: Lines + ?Sized>(
    port: &mut P,
    lines: &mut L,
    plan: &Plan<'_>,
    total: u32,
    touched: &mut bool,
    found: &mut (Option<u32>, Option<usize>),
    step: &mut dyn FnMut(Step),
) -> Result<(Outcomes, u32), Error> {
    port.set_baud(ROM_BAUD)?;
    lines.enter_loader();
    let mut l = Loader::new(port);
    l.sync(plan.syncs.max(1))?;
    match l.chip_id()? {
        Some(id) if id == plan.chip => {}
        Some(found) => return Err(Error::WrongChip { found }),
        None => {
            if plan.chip_magic.is_none() || plan.chip_magic != Some(l.read_reg(CHIP_MAGIC_REG)?) {
                return Err(Error::WrongChip { found: u16::MAX });
            }
        }
    }
    l.attach(plan.flash_size)?;
    if let Some(look) = plan.look {
        for (i, &(at, len, md5)) in look.texts.iter().enumerate() {
            if found.1.is_none() && l.flash_md5(at, len)? == md5 {
                found.1 = Some(i);
            }
        }
        // Last: it leaves the SPI controller changed.
        found.0 = flash_bytes(l.flash_id(look.spi)?);
        return Ok(([None; MAX_REGIONS], ROM_BAUD));
    }
    let mut baud = ROM_BAUD;
    if plan.baud != ROM_BAUD {
        match l.change_baud(plan.baud) {
            Ok(()) => baud = plan.baud,
            // A loader that refuses keeps the old rate.
            Err(Error::Rom { .. }) => {}
            Err(e) => return Err(e),
        }
    }
    let mut outcomes = [None; MAX_REGIONS];
    let mut done = 0u32;
    for (i, r) in plan.regions.iter().enumerate() {
        let size = r.data.len() as u32;
        if r.if_changed {
            step(Step::Checking(r.name));
            if l.flash_md5(r.offset, size)? == r.md5 {
                outcomes[i] = Some(Outcome::Unchanged);
                done += size;
                continue;
            }
        }
        *touched = true;
        let base = done;
        step(Step::Writing {
            region: r.name,
            done,
            total,
        });
        l.write_flash(r.offset, r.data, &mut |n| {
            step(Step::Writing {
                region: r.name,
                done: base + n,
                total,
            })
        })?;
        done += size;
        step(Step::Verifying(r.name));
        if l.flash_md5(r.offset, size)? != r.md5 {
            return Err(Error::Verify { region: r.name });
        }
        outcomes[i] = Some(Outcome::Written);
    }
    Ok((outcomes, baud))
}

#[cfg(test)]
mod tests;
