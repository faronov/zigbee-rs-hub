//! The TI CC13xx/CC26xx ROM serial bootloader ("BSL"; CC13x2/CC26x2 TRM
//! SWCU185, "Bootloader"; the protocol of TI's and the community's
//! `cc2538-bsl.py`): the packets, a session over any byte port ([`Bsl`])
//! and the radio's flash written from a stream ([`Writer`]), checked
//! first ([`Plan::check`]). The gateway firmware drives it over the NCP
//! UART after a reset with the radio's backdoor pin held
//! (`profile::NcpLoader::TiRom`).
//!
//! - The host sends [`SYNC`] (two 0x55) for the bootloader's automatic
//!   baud-rate detection; it answers [`ACK`].
//! - A packet is `size` (data + 2), a checksum (the data's byte sum) and
//!   the data: a command byte and its arguments, numbers big-endian.
//! - Every packet is answered with `0x00 0xCC` (ACK) or `0x00 0x33`
//!   (NACK), leading zero bytes allowed; a command that returns data
//!   sends a packet of its own after the ACK, which the host ACKs.
//! - Answers: `GET_CHIP_ID`'s and `CRC32`'s 4 bytes come MSB first
//!   (SWCU185G §10.2.3.8: "returned as 4 bytes (MSB first) in a 6-byte
//!   packet"); `MEMORY_READ` returns the memory's bytes as they are, so its
//!   32-bit words are little-endian; `GET_STATUS` is one byte. A command
//!   without an answer is checked with `GET_STATUS`.
//!
//! **Writing the flash** ([`prepare`], [`erase`], [`Writer`]): the image covers the
//! whole flash, its last 88 bytes the CCFG (customer configuration: the
//! bootloader's enable, the backdoor pin and level, whether an image is
//! valid). The plan is checked before anything is erased: the CCFG must
//! keep the bootloader and the board's backdoor ([`Plan::check`]: a
//! wrong pin or level would leave the radio unreachable from the host),
//! the vector table must point into RAM and the image. Then the sector
//! holding the CCFG is erased **first**. The ROM bootloader reprograms an
//! erased CCFG with TI's defaults (SWCU185G §10.2.3.4; SWRA466 Table 2-5):
//! the bootloader enabled (`BOOTLOADER_ENABLE` 0xC5) and the image flag
//! invalid. From then on the ROM starts the bootloader at every reset,
//! with or without the backdoor pin, so a flash cut short (a power cut, a
//! lost client) is flashed again over the same UART. The only exposure is
//! the top sector's erase command itself: a power cut inside it can leave
//! a CCFG that is neither the image's nor TI's defaults. The other sectors
//! follow, the image goes in in order (runs of erased bytes skipped), its
//! CRC32 is compared with the chip's, and only then is the last sector
//! written, CCFG last, over TI's defaults (flash only clears bits), and
//! its CRC32 checked: a CCFG that did not land as the image's is caught.
//!
//! **The CC13x4/CC26x4** ([`Family::Cc26x4`]: the CC2674P10 of the SONOFF
//! Dongle Max CC2674P10; Cortex-M33) keeps the same commands on another
//! memory map (TI's `cc13x4_cc26x4` `hw_memmap.h`, `hw_ccfg.h`,
//! `hw_fcfg1.h`, `hw_flash.h`; xyzroe/XZG-MT `ti.ts`, its CC2674P10 flasher):
//! 2 KiB sectors, the CCFG (124 bytes, `BL_CONFIG` at 0x28,
//! `IMAGE_VALID_CONF` at 0x40) in a sector of its own at 0x5000_0000, FCFG1
//! at 0x5000_0800, the flash controller (`FLASH_SIZE`, the CCFG's write
//! protection) at 0x5803_0000. Its image is the main flash's bytes from 0
//! (up to the chip's flash) and the CCFG apart; the chip's main bank is
//! erased (`BANK_ERASE`: the Z-Stack NV pages too) while the old CCFG stays,
//! the image goes in, its CRC32 is checked, and only then is the CCFG's
//! sector erased, written and checked (XZG-MT's order). Until then the old
//! CCFG keeps the bootloader and its backdoor: the host enters it with the
//! pin held, as for any update. The exposure is the CCFG sector's erase and
//! write (milliseconds): an erased CCFG's image address is not valid, which
//! sends the ROM to its bootloader (`hw_ccfg.h`, `IMAGE_VALID_CONF`).
/// Automatic baud-rate detection.
pub const SYNC: [u8; 2] = [0x55, 0x55];
/// Acknowledge.
pub const ACK: u8 = 0xCC;
/// Not acknowledged.
pub const NACK: u8 = 0x33;
/// The host's ACK of a reply packet.
pub const ACK_REPLY: [u8; 2] = [0x00, ACK];
/// Largest packet.
pub const MAX_PACKET: usize = 255;
/// Largest `SEND_DATA` payload.
pub const MAX_DATA: usize = MAX_PACKET - 3;
/// Flash sector (erase unit) of the CC13x2/CC26x2.
pub const SECTOR: u32 = 8 * 1024;
/// Flash sector of the CC13x4/CC26x4.
pub const SECTOR_X4: u32 = 2 * 1024;

/// The CCFG at the end of the flash (CC13x2/CC26x2).
pub const CCFG_LEN: usize = 0x58;
/// The CC13x4/CC26x4's CCFG (`SIZE_AND_DIS_FLAGS`' size, 0x7C), at the
/// start of its own sector at [`CCFG_X4`].
pub const CCFG_LEN_X4: usize = 0x7C;
/// The longest CCFG of a family.
pub const CCFG_MAX: usize = CCFG_LEN_X4;
/// The CC13x4/CC26x4's CCFG sector (`CCFG_BASE`).
pub const CCFG_X4: u32 = 0x5000_0000;
/// Largest flash the writer takes (the 1 MiB CC2674/CC1354).
pub const MAX_FLASH: u32 = 1024 * 1024;
/// `SEND_DATA` payload the writer uses (a multiple of 4, as cc2538-bsl).
pub const WRITE_PACKET: usize = 248;

/// Command bytes.
pub mod cmd {
    pub const PING: u8 = 0x20;
    pub const DOWNLOAD: u8 = 0x21;
    pub const GET_STATUS: u8 = 0x23;
    pub const SEND_DATA: u8 = 0x24;
    pub const RESET: u8 = 0x25;
    pub const SECTOR_ERASE: u8 = 0x26;
    pub const CRC32: u8 = 0x27;
    pub const GET_CHIP_ID: u8 = 0x28;
    pub const MEMORY_READ: u8 = 0x2A;
    pub const BANK_ERASE: u8 = 0x2C;
}

/// Registers the identification reads.
pub mod reg {
    /// FLASH:FLASH_SIZE, bits 7:0: the number of 8 KiB sectors.
    pub const FLASH_SIZE: u32 = 0x4003_002C;
    /// FCFG1:MAC_15_4_0/1, the primary IEEE address (two words).
    pub const IEEE_PRIMARY: u32 = 0x5000_12F0;
    /// FCFG1:ICEPICK_DEVICE_ID: wafer ID and silicon revision.
    pub const ICEPICK_DEVICE_ID: u32 = 0x5000_1318;
    /// FCFG1:USER_ID: package and protocols.
    pub const USER_ID: u32 = 0x5000_1294;

    /// The CC13x4/CC26x4's (FCFG1 at 0x5000_0800, FLASH at 0x5803_0000).
    pub mod x4 {
        /// FLASH:FLASH_SIZE, bits 9:7 (driverlib `FlashSizeGet`: the
        /// field in place times the 2 KiB sector).
        pub const FLASH_SIZE: u32 = 0x5803_002C;
        /// FLASH:WEPROT_AUX_BY1, bit 0: the CCFG sector write-protected.
        pub const WEPROT_AUX: u32 = 0x5803_0004;
        /// FCFG1:MAC_15_4_0/1.
        pub const IEEE_PRIMARY: u32 = 0x5000_0AF0;
        /// FCFG1:ICEPICK_DEVICE_ID.
        pub const ICEPICK_DEVICE_ID: u32 = 0x5000_0B18;
        /// FCFG1:USER_ID.
        pub const USER_ID: u32 = 0x5000_0A94;
    }
}

/// A TI radio's family: its flash's sectors, where the CCFG is and the
/// registers the identification reads. The board's NCP chip names it
/// (`profile::NcpChip::ti_family`); the bootloader's commands are the
/// same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// CC13x2/CC26x2 (CC2652P, CC2652P7, CC1352P7): 8 KiB sectors, the
    /// CCFG the last [`CCFG_LEN`] bytes of the flash.
    Cc26x2,
    /// CC13x4/CC26x4 (CC2674P10): 2 KiB sectors, the CCFG
    /// ([`CCFG_LEN_X4`]) in its own sector at [`CCFG_X4`].
    Cc26x4,
}

impl Family {
    /// The erase unit.
    pub const fn sector(self) -> u32 {
        match self {
            Family::Cc26x2 => SECTOR,
            Family::Cc26x4 => SECTOR_X4,
        }
    }

    /// The CCFG's length.
    pub const fn ccfg_len(self) -> usize {
        match self {
            Family::Cc26x2 => CCFG_LEN,
            Family::Cc26x4 => CCFG_LEN_X4,
        }
    }

    /// The CCFG's offsets of this family.
    pub const fn ccfg(self) -> ccfg::Offsets {
        match self {
            Family::Cc26x2 => ccfg::X2,
            Family::Cc26x4 => ccfg::X4,
        }
    }

    /// The family's name.
    pub const fn name(self) -> &'static str {
        match self {
            Family::Cc26x2 => "CC13x2/CC26x2",
            Family::Cc26x4 => "CC13x4/CC26x4",
        }
    }
}

/// A packet to send.
#[derive(Clone, Copy)]
pub struct Packet {
    buf: [u8; MAX_PACKET],
    len: usize,
}

impl core::fmt::Debug for Packet {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Packet({:02x?})", self.as_bytes())
    }
}

/// The data's checksum.
pub fn checksum(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |a, &b| a.wrapping_add(b))
}

impl Packet {
    /// `cmd` with its arguments (`None` beyond [`MAX_PACKET`]).
    pub fn new(cmd: u8, args: &[&[u8]]) -> Option<Packet> {
        let n = 3 + args.iter().map(|a| a.len()).sum::<usize>();
        if n > MAX_PACKET {
            return None;
        }
        let mut p = Packet { buf: [0; MAX_PACKET], len: n };
        p.buf[0] = n as u8;
        p.buf[2] = cmd;
        let mut at = 3;
        for a in args {
            p.buf[at..at + a.len()].copy_from_slice(a);
            at += a.len();
        }
        p.buf[1] = checksum(&p.buf[2..n]);
        Some(p)
    }

    /// The bytes on the wire.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// The command byte.
    pub fn command(&self) -> u8 {
        self.buf[2]
    }

    pub fn ping() -> Packet {
        Self::new(cmd::PING, &[]).unwrap()
    }
    pub fn get_status() -> Packet {
        Self::new(cmd::GET_STATUS, &[]).unwrap()
    }
    pub fn get_chip_id() -> Packet {
        Self::new(cmd::GET_CHIP_ID, &[]).unwrap()
    }
    /// The bootloader resets the chip (after its ACK).
    pub fn reset() -> Packet {
        Self::new(cmd::RESET, &[]).unwrap()
    }
    /// `words` 32-bit reads from `addr` (1–63).
    pub fn memory_read(addr: u32, words: u8) -> Packet {
        Self::new(cmd::MEMORY_READ, &[&addr.to_be_bytes(), &[1, words.clamp(1, 63)]]).unwrap()
    }
    /// The CRC32 of `size` bytes from `addr`.
    pub fn crc32(addr: u32, size: u32) -> Packet {
        Self::new(cmd::CRC32, &[&addr.to_be_bytes(), &size.to_be_bytes(), &0u32.to_be_bytes()]).unwrap()
    }
    /// Erase the sector holding `addr`.
    pub fn sector_erase(addr: u32) -> Packet {
        Self::new(cmd::SECTOR_ERASE, &[&addr.to_be_bytes()]).unwrap()
    }
    /// Erase the main flash bank.
    pub fn bank_erase() -> Packet {
        Self::new(cmd::BANK_ERASE, &[]).unwrap()
    }
    /// Start writing `size` bytes at `addr` (`SEND_DATA` follows).
    pub fn download(addr: u32, size: u32) -> Packet {
        Self::new(cmd::DOWNLOAD, &[&addr.to_be_bytes(), &size.to_be_bytes()]).unwrap()
    }
    /// Up to [`MAX_DATA`] bytes of a download.
    pub fn send_data(data: &[u8]) -> Option<Packet> {
        Self::new(cmd::SEND_DATA, &[data])
    }
}

/// `GET_STATUS`' answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Success,
    UnknownCommand,
    InvalidCommand,
    InvalidAddress,
    FlashFail,
    Other(u8),
}

impl Status {
    pub fn from_byte(b: u8) -> Status {
        match b {
            0x40 => Status::Success,
            0x41 => Status::UnknownCommand,
            0x42 => Status::InvalidCommand,
            0x43 => Status::InvalidAddress,
            0x44 => Status::FlashFail,
            b => Status::Other(b),
        }
    }
}

/// What a reply's bytes hold so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply<'a> {
    /// More bytes needed.
    Incomplete,
    /// ACK, after `used` bytes.
    Ack { used: usize },
    /// NACK, after `used` bytes.
    Nack { used: usize },
    /// A reply packet's data (checksum good), after `used` bytes.
    Data { data: &'a [u8], used: usize },
    /// Neither: a byte that cannot start a reply, or a bad checksum.
    Garbage,
}

/// The ACK/NACK at the start of `bytes` (leading zeros skipped).
pub fn parse_ack(bytes: &[u8]) -> Reply<'_> {
    let start = bytes.iter().position(|&b| b != 0);
    match start.map(|i| (i, bytes[i])) {
        None => Reply::Incomplete,
        Some((i, ACK)) => Reply::Ack { used: i + 1 },
        Some((i, NACK)) => Reply::Nack { used: i + 1 },
        Some(_) => Reply::Garbage,
    }
}

/// The reply packet at the start of `bytes` (leading zeros skipped).
pub fn parse_data(bytes: &[u8]) -> Reply<'_> {
    let Some(i) = bytes.iter().position(|&b| b != 0) else { return Reply::Incomplete };
    let size = usize::from(bytes[i]);
    if size < 2 {
        return Reply::Garbage;
    }
    if bytes.len() < i + size {
        return Reply::Incomplete;
    }
    let data = &bytes[i + 2..i + size];
    if checksum(data) != bytes[i + 1] {
        return Reply::Garbage;
    }
    Reply::Data { data, used: i + size }
}

/// A little-endian word of `MEMORY_READ`'s data.
pub fn word(data: &[u8], index: usize) -> Option<u32> {
    let b = data.get(index * 4..index * 4 + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// What the identification reads found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChipInfo {
    /// `GET_CHIP_ID`.
    pub chip_id: u32,
    /// Flash in bytes (`FLASH_SIZE` sectors).
    pub flash: u32,
    /// ICEPICK device ID.
    pub device_id: u32,
    /// FCFG1 user ID.
    pub user_id: u32,
    /// The primary IEEE address, most significant byte first.
    pub ieee: [u8; 8],
    /// The family whose registers were read.
    pub series: Family,
}

impl ChipInfo {
    /// A CC13x2/CC26x2's: from `GET_CHIP_ID`'s data and the words read at
    /// [`reg::FLASH_SIZE`], [`reg::ICEPICK_DEVICE_ID`], [`reg::USER_ID`]
    /// and the two at [`reg::IEEE_PRIMARY`].
    pub fn new(chip_id: &[u8], flash_size: u32, device_id: u32, user_id: u32, ieee_lo: u32, ieee_hi: u32) -> Option<ChipInfo> {
        Self::of(Family::Cc26x2, chip_id, flash_size, device_id, user_id, ieee_lo, ieee_hi)
    }

    /// A `family` chip's (its registers: [`reg`], [`reg::x4`]).
    pub fn of(family: Family, chip_id: &[u8], flash_size: u32, device_id: u32, user_id: u32, ieee_lo: u32, ieee_hi: u32) -> Option<ChipInfo> {
        let c = chip_id.get(..4)?;
        let mut ieee = [0u8; 8];
        ieee[..4].copy_from_slice(&ieee_hi.to_be_bytes());
        ieee[4..].copy_from_slice(&ieee_lo.to_be_bytes());
        let flash = match family {
            Family::Cc26x2 => (flash_size & 0xFF) * SECTOR,
            Family::Cc26x4 => (flash_size & 0x380) * SECTOR_X4,
        };
        Some(ChipInfo { chip_id: u32::from_be_bytes([c[0], c[1], c[2], c[3]]), flash, device_id, user_id, ieee, series: family })
    }

    /// The wafer ID (the chip family) of the ICEPICK device ID.
    pub fn wafer_id(&self) -> u32 {
        (self.device_id >> 12) & 0xFFFF
    }

    /// The silicon revision.
    pub fn revision(&self) -> u8 {
        (self.device_id >> 28) as u8
    }

    /// The family by flash size: a zigbee-rs ZRHP NCP needs the 704 KiB
    /// parts (CC2652P7/R7, CC1352P7).
    pub fn family(&self) -> &'static str {
        match (self.series, self.flash / 1024) {
            (Family::Cc26x2, 704) => "CC26x2/CC13x2 with 704 KiB flash (P7/R7)",
            (Family::Cc26x2, 352) => "CC26x2/CC13x2 with 352 KiB flash (CC2652P/R, CC1352P)",
            (Family::Cc26x4, 1024) if self.wafer_id() == WAFER_X4 => "CC2674/CC1354 with 1 MiB flash",
            _ => "unknown",
        }
    }
}

/// The CC13x4/CC26x4's wafer ID (ICEPICK_DEVICE_ID; the CC2674P10's,
/// XZG-MT's `CC2674P10_PROFILE`).
pub const WAFER_X4: u32 = 0xBB78;

/// The CRC-32 of `CRC32` (IEEE 802.3, reflected, as zlib's).
#[derive(Debug, Clone, Copy)]
pub struct Crc32(u32);

impl Default for Crc32 {
    fn default() -> Self {
        Crc32(0xFFFF_FFFF)
    }
}

impl Crc32 {
    const TABLE: [u32; 16] = {
        let mut t = [0u32; 16];
        let mut i = 0;
        while i < 16 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 4 {
                c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
                k += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };

    pub fn update(&mut self, data: &[u8]) {
        let mut c = self.0;
        for &b in data {
            c ^= u32::from(b);
            c = (c >> 4) ^ Self::TABLE[(c & 15) as usize];
            c = (c >> 4) ^ Self::TABLE[(c & 15) as usize];
        }
        self.0 = c;
    }

    pub fn value(&self) -> u32 {
        !self.0
    }

    /// The CRC of `data`.
    pub fn of(data: &[u8]) -> u32 {
        let mut c = Crc32::default();
        c.update(data);
        c.value()
    }
}

// ---- the session ----

/// A UART failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortError(pub &'static str);

/// The radio's UART.
pub trait Port {
    /// Writes every byte.
    fn write(&mut self, data: &[u8]) -> Result<(), PortError>;
    /// What came, waiting up to `timeout_ms` for the first byte (0: none).
    fn read(&mut self, buf: &mut [u8], timeout_ms: u32) -> Result<usize, PortError>;
    /// Drops what was received and not read yet.
    fn discard_input(&mut self);
}

/// Why a session failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The port failed.
    Port(PortError),
    /// No ACK to [`SYNC`]: the radio is not in its ROM bootloader.
    NoSync,
    /// No answer to a command.
    Timeout(u8),
    /// The bootloader refused a packet (NACK).
    Nack(u8),
    /// Bytes that are no answer, or a reply with a bad checksum.
    BadReply(u8),
    /// `GET_STATUS` after the command was not success.
    Status { cmd: u8, status: Status },
    /// The chip's CRC32 of a range differs from the image's.
    Crc { addr: u32, size: u32, image: u32, chip: u32 },
    /// The image does not fit this chip or this board, or the stream
    /// differs from its plan.
    Image(ImageError),
}

impl From<PortError> for Error {
    fn from(e: PortError) -> Self {
        Error::Port(e)
    }
}

impl From<ImageError> for Error {
    fn from(e: ImageError) -> Self {
        Error::Image(e)
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Port(e) => write!(f, "UART: {}", e.0),
            Error::NoSync => write!(f, "the radio's ROM bootloader does not answer the sync"),
            Error::Timeout(c) => write!(f, "no answer to command 0x{c:02X}"),
            Error::Nack(c) => write!(f, "command 0x{c:02X} refused (NACK)"),
            Error::BadReply(c) => write!(f, "a garbled answer to command 0x{c:02X}"),
            Error::Status { cmd, status } => write!(f, "command 0x{cmd:02X} failed: {status:?}"),
            Error::Crc { addr, size, image, chip } => {
                write!(f, "CRC32 of 0x{addr:05X}+0x{size:X}: the chip has 0x{chip:08X}, the image 0x{image:08X}")
            }
            Error::Image(e) => write!(f, "{e}"),
        }
    }
}

/// Answer waits (ms): a command, a sector erase, a CRC32 over the flash.
const ANSWER_MS: u32 = 1000;
const ERASE_MS: u32 = 3000;
const BANK_ERASE_MS: u32 = 15_000;
const CRC_MS: u32 = 10_000;
/// What the session keeps of the input.
const RX_MAX: usize = 2 * MAX_PACKET;

/// A session with the ROM bootloader on `port`.
pub struct Bsl<'p, P: Port + ?Sized> {
    port: &'p mut P,
    buf: [u8; RX_MAX],
    len: usize,
}

impl<'p, P: Port + ?Sized> Bsl<'p, P> {
    pub fn new(port: &'p mut P) -> Self {
        Bsl { port, buf: [0; RX_MAX], len: 0 }
    }

    /// More input; false on a timeout.
    fn more(&mut self, timeout_ms: u32) -> Result<bool, Error> {
        if self.len == RX_MAX {
            return Ok(false);
        }
        let n = self.port.read(&mut self.buf[self.len..], timeout_ms)?;
        self.len += n;
        Ok(n > 0)
    }

    fn consume(&mut self, n: usize) {
        self.buf.copy_within(n..self.len, 0);
        self.len -= n;
    }

    fn ack(&mut self, cmd: u8, timeout_ms: u32) -> Result<(), Error> {
        loop {
            match parse_ack(&self.buf[..self.len]) {
                Reply::Ack { used } => {
                    self.consume(used);
                    return Ok(());
                }
                Reply::Nack { used } => {
                    self.consume(used);
                    return Err(Error::Nack(cmd));
                }
                Reply::Incomplete => {
                    if !self.more(timeout_ms)? {
                        return Err(Error::Timeout(cmd));
                    }
                }
                _ => {
                    self.len = 0;
                    return Err(Error::BadReply(cmd));
                }
            }
        }
    }

    /// A reply packet's data into `out` (its length), acknowledged.
    fn reply(&mut self, cmd: u8, out: &mut [u8; MAX_PACKET], timeout_ms: u32) -> Result<usize, Error> {
        loop {
            match parse_data(&self.buf[..self.len]) {
                Reply::Data { data, used } => {
                    let n = data.len();
                    out[..n].copy_from_slice(data);
                    self.consume(used);
                    self.port.write(&ACK_REPLY)?;
                    return Ok(n);
                }
                Reply::Incomplete => {
                    if !self.more(timeout_ms)? {
                        return Err(Error::Timeout(cmd));
                    }
                }
                _ => {
                    self.len = 0;
                    return Err(Error::BadReply(cmd));
                }
            }
        }
    }

    /// Sends `p`; its ACK.
    pub fn send(&mut self, p: &Packet, timeout_ms: u32) -> Result<(), Error> {
        self.port.write(p.as_bytes())?;
        self.ack(p.command(), timeout_ms)
    }

    /// Sends `p`; its reply packet's data into `out`.
    pub fn call(&mut self, p: &Packet, out: &mut [u8; MAX_PACKET], timeout_ms: u32) -> Result<usize, Error> {
        self.send(p, timeout_ms)?;
        self.reply(p.command(), out, timeout_ms)
    }

    /// `GET_STATUS`.
    pub fn status(&mut self) -> Result<Status, Error> {
        let mut out = [0; MAX_PACKET];
        let n = self.call(&Packet::get_status(), &mut out, ANSWER_MS)?;
        if n != 1 {
            return Err(Error::BadReply(cmd::GET_STATUS));
        }
        Ok(Status::from_byte(out[0]))
    }

    /// `p`, then `GET_STATUS`, which must be success.
    fn checked(&mut self, p: &Packet, timeout_ms: u32) -> Result<(), Error> {
        self.send(p, timeout_ms)?;
        match self.status()? {
            Status::Success => Ok(()),
            status => Err(Error::Status { cmd: p.command(), status }),
        }
    }

    /// The bootloader's baud-rate detection, `tries` times.
    pub fn sync(&mut self, tries: u32) -> Result<(), Error> {
        for _ in 0..tries.max(1) {
            self.port.discard_input();
            self.len = 0;
            self.port.write(&SYNC)?;
            if self.ack(0x55, 300).is_ok() {
                return Ok(());
            }
        }
        Err(Error::NoSync)
    }

    /// `words` words read from `addr`.
    pub fn read_words(&mut self, addr: u32, words: u8, out: &mut [u32]) -> Result<(), Error> {
        let mut data = [0; MAX_PACKET];
        let n = self.call(&Packet::memory_read(addr, words), &mut data, ANSWER_MS)?;
        for (i, w) in out.iter_mut().enumerate().take(usize::from(words)) {
            *w = word(&data[..n], i).ok_or(Error::BadReply(cmd::MEMORY_READ))?;
        }
        Ok(())
    }

    /// The identity of a `family` chip (after [`Self::sync`]): its
    /// family's registers (another family's addresses may not exist).
    pub fn identify(&mut self, family: Family) -> Result<ChipInfo, Error> {
        let (flash_size, device_id, user_id, ieee) = match family {
            Family::Cc26x2 => (reg::FLASH_SIZE, reg::ICEPICK_DEVICE_ID, reg::USER_ID, reg::IEEE_PRIMARY),
            Family::Cc26x4 => (reg::x4::FLASH_SIZE, reg::x4::ICEPICK_DEVICE_ID, reg::x4::USER_ID, reg::x4::IEEE_PRIMARY),
        };
        let mut id = [0; MAX_PACKET];
        let n = self.call(&Packet::get_chip_id(), &mut id, ANSWER_MS)?;
        let mut w = [0u32; 2];
        self.read_words(flash_size, 1, &mut w)?;
        let flash = w[0];
        self.read_words(device_id, 1, &mut w)?;
        let device = w[0];
        self.read_words(user_id, 1, &mut w)?;
        let user = w[0];
        self.read_words(ieee, 2, &mut w)?;
        ChipInfo::of(family, &id[..n], flash, device, user, w[0], w[1]).ok_or(Error::BadReply(cmd::GET_CHIP_ID))
    }

    /// Erases the sector holding `addr`.
    pub fn sector_erase(&mut self, addr: u32) -> Result<(), Error> {
        self.checked(&Packet::sector_erase(addr), ERASE_MS)
    }

    /// Erases the main flash bank (the CC13x4/CC26x4's CCFG sector is not
    /// in it).
    pub fn bank_erase(&mut self) -> Result<(), Error> {
        self.checked(&Packet::bank_erase(), BANK_ERASE_MS)
    }

    /// Writes `data` at `addr` (both multiples of 4): `DOWNLOAD` and
    /// `SEND_DATA` packets of [`WRITE_PACKET`] bytes; packets of erased
    /// bytes (0xFF) are skipped.
    pub fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), Error> {
        let packets = data.len().div_ceil(WRITE_PACKET);
        let blank = |i: usize| data[i * WRITE_PACKET..((i + 1) * WRITE_PACKET).min(data.len())].iter().all(|&b| b == 0xFF);
        let mut i = 0;
        while i < packets {
            if blank(i) {
                i += 1;
                continue;
            }
            let mut end = i;
            while end < packets && !blank(end) {
                end += 1;
            }
            let from = i * WRITE_PACKET;
            let to = (end * WRITE_PACKET).min(data.len());
            self.checked(&Packet::download(addr + from as u32, (to - from) as u32), ANSWER_MS)?;
            for k in i..end {
                let chunk = &data[k * WRITE_PACKET..((k + 1) * WRITE_PACKET).min(data.len())];
                let p = Packet::send_data(chunk).ok_or(Error::BadReply(cmd::SEND_DATA))?;
                self.checked(&p, ANSWER_MS)?;
            }
            i = end;
        }
        Ok(())
    }

    /// The chip's CRC32 of `size` bytes from `addr` (zlib's; the answer
    /// MSB first, SWCU185G §10.2.3.8).
    pub fn crc32(&mut self, addr: u32, size: u32) -> Result<u32, Error> {
        let mut out = [0; MAX_PACKET];
        let n = self.call(&Packet::crc32(addr, size), &mut out, CRC_MS)?;
        if n != 4 {
            return Err(Error::BadReply(cmd::CRC32));
        }
        Ok(u32::from_be_bytes([out[0], out[1], out[2], out[3]]))
    }

    /// The bootloader resets the chip (into its image, when valid).
    pub fn reset(&mut self) -> Result<(), Error> {
        self.send(&Packet::reset(), ANSWER_MS)
    }
}

// ---- the image ----

/// The backdoor the board's host drives (`profile::NcpLoader::TiRom`):
/// the radio's pin and its active level, which the image's CCFG must keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backdoor {
    /// The radio's DIO.
    pub dio: u8,
    /// Active level high (else low).
    pub active_high: bool,
}

/// The CCFG's words the checks read: offsets in a family's CCFG
/// ([`Family::ccfg`]).
pub mod ccfg {
    /// The CC13x2/CC26x2's offsets (in its 88 bytes).
    pub const BL_CONFIG: usize = 0x30;
    pub const ERASE_CONF: usize = 0x34;
    pub const IMAGE_VALID_CONF: usize = 0x44;
    /// `CCFG_PROT_31_0` … `CCFG_PROT_127_96`: write protection by sector.
    pub const PROT: usize = 0x48;

    /// Where a family's CCFG keeps the words the checks read.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Offsets {
        pub bl_config: usize,
        pub image_valid: usize,
        /// The write protection words (all ones: nothing protected).
        pub prot: usize,
        pub prot_words: usize,
        /// `ERASE_CONF_1` (bit 0 `WEPROT_CCFG_N`: the CCFG sector not
        /// protected), the CC13x4/CC26x4's.
        pub erase_conf_1: Option<usize>,
        /// `ERASE_CONF` (bit 0 `BANK_ERASE_DIS_N`: the ROM bootloader's
        /// bank erase enabled), where an update erases the main bank (the
        /// CC13x4/CC26x4's; a CC13x2/CC26x2's is erased by sector).
        pub erase_conf: Option<usize>,
    }

    pub const X2: Offsets = Offsets { bl_config: BL_CONFIG, image_valid: IMAGE_VALID_CONF, prot: PROT, prot_words: 4, erase_conf_1: None, erase_conf: None };
    /// TI's `cc13x4_cc26x4` `hw_ccfg.h`: `ERASE_CONF` 0x2C, `BL_CONFIG`
    /// 0x28, `ERASE_CONF_1` 0x30, `IMAGE_VALID_CONF` 0x40,
    /// `CCFG_WEPROT_31_0_BY2K` 0x44 and its three spares.
    pub const X4: Offsets =
        Offsets { bl_config: 0x28, image_valid: 0x40, prot: 0x44, prot_words: 4, erase_conf_1: Some(0x30), erase_conf: Some(0x2C) };
}

/// The bootloader settings of a CCFG (`BL_CONFIG`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlConfig {
    /// `BOOTLOADER_ENABLE` = 0xC5.
    pub enabled: bool,
    /// `BL_ENABLE` = 0xC5: the backdoor pin is read at reset.
    pub backdoor: bool,
    /// `BL_PIN_NUMBER`.
    pub pin: u8,
    /// `BL_LEVEL`: the backdoor is active high.
    pub active_high: bool,
}

impl BlConfig {
    pub fn from_word(w: u32) -> BlConfig {
        BlConfig { enabled: w >> 24 == 0xC5, backdoor: w & 0xFF == 0xC5, pin: (w >> 8) as u8, active_high: w & (1 << 16) != 0 }
    }
}

fn le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Why an image is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageError {
    /// Not whole sectors, none, or more than [`MAX_FLASH`].
    Size(u32),
    /// The chip's flash is another size: the image's CCFG would not land
    /// at its end (a CC13x4/CC26x4's: the image is larger than the flash).
    Flash { image: u32, chip: u32 },
    /// The vector table does not point into RAM (stack) and the image
    /// (reset handler, Thumb).
    VectorTable { sp: u32, reset: u32 },
    /// `BOOTLOADER_ENABLE` off: the radio could never be flashed over its
    /// UART again.
    BootloaderDisabled,
    /// `BL_ENABLE` off: the host could not enter the bootloader once a
    /// valid image runs.
    BackdoorDisabled,
    /// The backdoor on another pin or level than the board drives.
    Backdoor { image: BlConfig, board: Backdoor },
    /// `IMAGE_VALID_CONF` is not 0 (the vector table at the flash's
    /// start): the chip would never start the image.
    NotValid(u32),
    /// Sectors (or the CCFG) write-protected: the next flash could not
    /// erase them.
    Protected,
    /// The ROM bootloader's bank erase disabled (a CC13x4/CC26x4's
    /// `ERASE_CONF`): the next update could not erase the flash.
    BankEraseDisabled,
    /// The radio's current CCFG write-protects sectors (or its own sector)
    /// or disables the bank erase: a bank erase would leave the protected
    /// sectors, and only a new CCFG, written last, could lift that. Nothing
    /// is erased; TI's tools (a debugger's chip erase) unlock it.
    ChipLocked,
    /// An image for another family than the board's radio (a CC13x2/CC26x2
    /// image on a CC13x4/CC26x4, or the other way round).
    Family { image: Family, chip: Family },
    /// The chip is not of the board's family (its wafer ID).
    Chip { wafer: u32 },
    /// The stream's bytes differ from its plan (the vector table, the
    /// CCFG), or come out of order.
    Stream(&'static str),
}

impl core::fmt::Display for ImageError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match *self {
            ImageError::Size(n) => write!(f, "an image of {n} B: whole sectors (8 KiB; 2 KiB on a CC26x4) up to 1 MiB, the radio's flash"),
            ImageError::Flash { image, chip } => {
                write!(f, "the image is {} KiB, the radio's flash {} KiB: an image for another chip", image / 1024, chip / 1024)
            }
            ImageError::VectorTable { sp, reset } => {
                write!(f, "no CC26xx/CC13xx application at the image's start (stack 0x{sp:08X}, reset 0x{reset:08X})")
            }
            ImageError::BootloaderDisabled => {
                write!(f, "the image's CCFG disables the ROM bootloader: the radio could never be flashed again over its UART")
            }
            ImageError::BackdoorDisabled => {
                write!(f, "the image's CCFG disables the bootloader backdoor: the hub could not enter the bootloader again")
            }
            ImageError::Backdoor { image, board } => write!(
                f,
                "the image's CCFG has the bootloader backdoor on DIO_{} active {}, this board drives DIO_{} active {}: an image built \
                 for another board (the hub could not enter the bootloader again)",
                image.pin,
                if image.active_high { "high" } else { "low" },
                board.dio,
                if board.active_high { "high" } else { "low" }
            ),
            ImageError::NotValid(v) => write!(f, "the image's CCFG IMAGE_VALID_CONF is 0x{v:08X}, not 0: the chip would not start it"),
            ImageError::Protected => write!(f, "the image's CCFG write-protects sectors: the next update could not erase them"),
            ImageError::BankEraseDisabled => {
                write!(f, "the image's CCFG disables the bootloader's bank erase: the next update could not erase the flash")
            }
            ImageError::ChipLocked => write!(
                f,
                "the radio's current firmware write-protects flash sectors or disables the bank erase: nothing was erased; \
                 unlock it with TI's tools (a chip erase over JTAG) first"
            ),
            ImageError::Family { image, chip } => write!(
                f,
                "an image for a {} radio, this board's is a {} (its CCFG {})",
                image.name(),
                chip.name(),
                match chip {
                    Family::Cc26x2 => "ends the flash: a whole-flash image",
                    Family::Cc26x4 => "is in its own sector at 0x50000000: an Intel HEX file with it",
                }
            ),
            ImageError::Chip { wafer } => write!(f, "the radio's wafer ID is 0x{wafer:04X}, not the CC13x4/CC26x4's 0x{WAFER_X4:04X}"),
            ImageError::Stream(why) => write!(f, "{why}"),
        }
    }
}

/// What a stream will write, known before anything is erased: the
/// family, the size, the first 8 bytes (stack pointer and reset vector)
/// and the CCFG. A CC13x2/CC26x2's stream is the whole flash, its last
/// [`CCFG_LEN`] bytes the CCFG; a CC13x4/CC26x4's is the main flash from
/// 0, its CCFG ([`CCFG_LEN_X4`]) not in the stream (it goes to its own
/// sector at the end).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub family: Family,
    pub size: u32,
    pub head: [u8; 8],
    /// The CCFG, its family's length ([`Plan::ccfg`]), padded with 0xFF.
    pub ccfg: [u8; CCFG_MAX],
}

impl Plan {
    /// The plan of a whole CC13x2/CC26x2 image.
    pub fn of(image: &[u8]) -> Option<Plan> {
        let n = image.len();
        if n < 8 + CCFG_LEN {
            return None;
        }
        let mut head = [0; 8];
        head.copy_from_slice(&image[..8]);
        let mut ccfg = [0xFF; CCFG_MAX];
        ccfg[..CCFG_LEN].copy_from_slice(&image[n - CCFG_LEN..]);
        Some(Plan { family: Family::Cc26x2, size: n as u32, head, ccfg })
    }

    /// A plan from its parts (the API's `ncp/update/begin`): `ccfg` must be
    /// `family`'s length.
    pub fn new(family: Family, size: u32, head: [u8; 8], ccfg: &[u8]) -> Option<Plan> {
        if ccfg.len() != family.ccfg_len() {
            return None;
        }
        let mut c = [0xFF; CCFG_MAX];
        c[..ccfg.len()].copy_from_slice(ccfg);
        Some(Plan { family, size, head, ccfg: c })
    }

    /// The plan of a CC13x4/CC26x4 image: the main flash's bytes from 0
    /// and the CCFG.
    pub fn of_x4(main: &[u8], ccfg: &[u8]) -> Option<Plan> {
        let mut head = [0; 8];
        head.copy_from_slice(main.get(..8)?);
        Plan::new(Family::Cc26x4, main.len() as u32, head, ccfg)
    }

    /// The CCFG's bytes.
    pub fn ccfg(&self) -> &[u8] {
        &self.ccfg[..self.family.ccfg_len()]
    }

    /// The CCFG's bootloader settings.
    pub fn bl_config(&self) -> BlConfig {
        BlConfig::from_word(le(&self.ccfg, self.family.ccfg().bl_config))
    }

    /// Whether the image may go onto a board whose radio is of `family`
    /// with `board`'s backdoor: whole sectors, an application at the
    /// start, and a CCFG that keeps the ROM bootloader reachable from the
    /// host.
    pub fn check_for(&self, family: Family, board: Backdoor) -> Result<(), ImageError> {
        if self.family != family {
            return Err(ImageError::Family { image: self.family, chip: family });
        }
        self.check(board)
    }

    /// [`Plan::check_for`] the plan's own family.
    pub fn check(&self, board: Backdoor) -> Result<(), ImageError> {
        let sector = self.family.sector();
        if self.size == 0 || !self.size.is_multiple_of(sector) || self.size > MAX_FLASH {
            return Err(ImageError::Size(self.size));
        }
        let (sp, reset) = (le(&self.head, 0), le(&self.head, 4));
        if !(0x2000_0000..=0x2010_0000).contains(&sp) || !sp.is_multiple_of(4) || reset & 1 == 0 || reset >= self.size {
            return Err(ImageError::VectorTable { sp, reset });
        }
        let bl = self.bl_config();
        if !bl.enabled {
            return Err(ImageError::BootloaderDisabled);
        }
        if !bl.backdoor {
            return Err(ImageError::BackdoorDisabled);
        }
        if bl.pin != board.dio || bl.active_high != board.active_high {
            return Err(ImageError::Backdoor { image: bl, board });
        }
        let at = self.family.ccfg();
        let valid = le(&self.ccfg, at.image_valid);
        if valid != 0 {
            return Err(ImageError::NotValid(valid));
        }
        if (0..at.prot_words).any(|i| le(&self.ccfg, at.prot + 4 * i) != 0xFFFF_FFFF) {
            return Err(ImageError::Protected);
        }
        if at.erase_conf_1.is_some_and(|o| le(&self.ccfg, o) & 1 == 0) {
            return Err(ImageError::Protected);
        }
        if at.erase_conf.is_some_and(|o| le(&self.ccfg, o) & 1 == 0) {
            return Err(ImageError::BankEraseDisabled);
        }
        Ok(())
    }
}

/// Before a stream, nothing written yet: sync, identify, and the chip must
/// take the image (a CC13x2/CC26x2's flash the image's size; a
/// CC13x4/CC26x4's wafer ID that family's, its flash at least the image's
/// size, and its current CCFG neither write-protecting a sector nor its
/// own nor disabling the bank erase: a bank erase skips protected sectors,
/// and the CCFG that could lift the protection is written last). The
/// caller has reset the radio into its ROM bootloader and checked the plan
/// ([`Plan::check`]).
pub fn prepare<P: Port + ?Sized>(bsl: &mut Bsl<'_, P>, plan: &Plan) -> Result<ChipInfo, Error> {
    bsl.sync(3)?;
    let chip = bsl.identify(plan.family)?;
    match plan.family {
        Family::Cc26x2 if chip.flash != plan.size => Err(ImageError::Flash { image: plan.size, chip: chip.flash }.into()),
        Family::Cc26x2 => Ok(chip),
        Family::Cc26x4 => {
            if chip.wafer_id() != WAFER_X4 {
                return Err(ImageError::Chip { wafer: chip.wafer_id() }.into());
            }
            if chip.flash < plan.size {
                return Err(ImageError::Flash { image: plan.size, chip: chip.flash }.into());
            }
            let mut w = [0u32; 1];
            bsl.read_words(reg::x4::WEPROT_AUX, 1, &mut w)?;
            let at = ccfg::X4;
            let mut erase = [0u32; 1];
            bsl.read_words(CCFG_X4 + at.erase_conf.unwrap_or_default() as u32, 1, &mut erase)?;
            let mut prot = [0u32; 4];
            bsl.read_words(CCFG_X4 + at.prot as u32, at.prot_words as u8, &mut prot)?;
            if w[0] & 1 != 0 || erase[0] & 1 == 0 || prot.iter().any(|&p| p != 0xFFFF_FFFF) {
                return Err(ImageError::ChipLocked.into());
            }
            Ok(chip)
        }
    }
}

/// The flash erased for the stream (`progress(done, total)`).
///
/// A CC13x2/CC26x2: every sector of `plan.size` bytes, the CCFG's first.
/// The ROM puts TI's default CCFG back (the bootloader enabled, the image
/// invalid), so from then on the chip starts its ROM bootloader at every
/// reset, until [`Writer::finish`].
///
/// A CC13x4/CC26x4: the main bank (`BANK_ERASE`); the CCFG's sector, apart,
/// keeps the old CCFG (the bootloader and its backdoor) until
/// [`Writer::finish`].
pub fn erase<P: Port + ?Sized>(bsl: &mut Bsl<'_, P>, plan: &Plan, progress: &mut dyn FnMut(u32, u32)) -> Result<(), Error> {
    if plan.family == Family::Cc26x4 {
        bsl.bank_erase()?;
        progress(1, 1);
        return Ok(());
    }
    let size = plan.size;
    let sectors = size / SECTOR;
    bsl.sector_erase(size - SECTOR)?;
    progress(1, sectors);
    for s in 0..sectors - 1 {
        bsl.sector_erase(s * SECTOR)?;
        progress(s + 2, sectors);
    }
    Ok(())
}

/// [`prepare`] and [`erase`].
pub fn start<P: Port + ?Sized>(bsl: &mut Bsl<'_, P>, plan: &Plan, progress: &mut dyn FnMut(u32, u32)) -> Result<ChipInfo, Error> {
    let chip = prepare(bsl, plan)?;
    erase(bsl, plan, progress)?;
    Ok(chip)
}

/// The image's bytes as they arrive (after [`start`]): in order, the body
/// written at once; a CC13x2/CC26x2's last sector (the CCFG's) held until
/// [`Writer::finish`], a CC13x4/CC26x4's CCFG written there from the plan.
pub struct Writer {
    plan: Plan,
    received: u32,
    body: Crc32,
    last: [u8; SECTOR as usize],
}

impl Writer {
    pub fn new(plan: Plan) -> Writer {
        Writer { plan, received: 0, body: Crc32::default(), last: [0xFF; SECTOR as usize] }
    }

    /// Bytes received so far.
    pub fn received(&self) -> u32 {
        self.received
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    /// The stream's bytes written before the end: a CC13x2/CC26x2's all
    /// but the last sector, a CC13x4/CC26x4's all.
    fn body_len(&self) -> u32 {
        match self.plan.family {
            Family::Cc26x2 => self.plan.size - SECTOR,
            Family::Cc26x4 => self.plan.size,
        }
    }

    /// `data` at `offset` (the next byte, a multiple of 4).
    pub fn write<P: Port + ?Sized>(&mut self, bsl: &mut Bsl<'_, P>, offset: u32, data: &[u8]) -> Result<(), Error> {
        if offset != self.received || !offset.is_multiple_of(4) || !data.len().is_multiple_of(4) {
            return Err(ImageError::Stream("the image's bytes came out of order").into());
        }
        let end = offset as usize + data.len();
        if end > self.plan.size as usize {
            return Err(ImageError::Stream("more bytes than the image's size").into());
        }
        if offset < 8 && data.len() >= 8 - offset as usize && data[..8 - offset as usize] != self.plan.head[offset as usize..] {
            return Err(ImageError::Stream("the image's start differs from what was checked").into());
        }
        let body_end = self.body_len() as usize;
        let split = end.min(body_end).saturating_sub(offset as usize).min(data.len());
        if split > 0 {
            bsl.write(offset, &data[..split])?;
            self.body.update(&data[..split]);
        }
        if split < data.len() {
            let at = offset as usize + split - body_end;
            self.last[at..at + data.len() - split].copy_from_slice(&data[split..]);
        }
        self.received = end as u32;
        Ok(())
    }

    /// Once every byte came: the body's CRC32 checked against the chip's,
    /// then the CCFG written and checked: a CC13x2/CC26x2's last sector
    /// (the CCFG last), a CC13x4/CC26x4's CCFG sector erased and written.
    pub fn finish<P: Port + ?Sized>(&mut self, bsl: &mut Bsl<'_, P>) -> Result<(), Error> {
        if self.received != self.plan.size {
            return Err(ImageError::Stream("the image is incomplete").into());
        }
        if self.plan.family == Family::Cc26x2 && self.last[SECTOR as usize - CCFG_LEN..] != *self.plan.ccfg() {
            return Err(ImageError::Stream("the image's CCFG differs from what was checked").into());
        }
        let body = self.body_len();
        let chip = bsl.crc32(0, body)?;
        if chip != self.body.value() {
            return Err(Error::Crc { addr: 0, size: body, image: self.body.value(), chip });
        }
        let (at, bytes): (u32, &[u8]) = match self.plan.family {
            Family::Cc26x2 => (body, &self.last),
            Family::Cc26x4 => {
                bsl.sector_erase(CCFG_X4)?;
                (CCFG_X4, self.plan.ccfg())
            }
        };
        bsl.write(at, bytes)?;
        let want = Crc32::of(bytes);
        let chip = bsl.crc32(at, bytes.len() as u32)?;
        if chip != want {
            return Err(Error::Crc { addr: at, size: bytes.len() as u32, image: want, chip });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
