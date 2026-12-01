//! The TI CC13xx/CC26xx ROM serial bootloader ("BSL"; CC13x2/CC26x2 TRM
//! SWCU185, "Bootloader"): the packets the host sends and the replies it
//! parses, without I/O. The gateway firmware drives it over the NCP UART
//! after a reset with the radio's backdoor pin held (`profile::NcpLoader::TiRom`).
//!
//! - The host sends [`SYNC`] (two 0x55) for the bootloader's automatic
//!   baud-rate detection; it answers [`ACK`].
//! - A packet is `size` (data + 2), a checksum (the data's byte sum) and
//!   the data: a command byte and its arguments, numbers big-endian.
//! - Every packet is answered with `0x00 0xCC` (ACK) or `0x00 0x33`
//!   (NACK), leading zero bytes allowed; a command that returns data
//!   sends a packet of its own after the ACK, which the host ACKs.
//! - Words read with `MEMORY_READ` come little-endian.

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
}

impl ChipInfo {
    /// From `GET_CHIP_ID`'s data and the words read at
    /// [`reg::FLASH_SIZE`], [`reg::ICEPICK_DEVICE_ID`], [`reg::USER_ID`]
    /// and the two at [`reg::IEEE_PRIMARY`].
    pub fn new(chip_id: &[u8], flash_size: u32, device_id: u32, user_id: u32, ieee_lo: u32, ieee_hi: u32) -> Option<ChipInfo> {
        let c = chip_id.get(..4)?;
        let mut ieee = [0u8; 8];
        ieee[..4].copy_from_slice(&ieee_hi.to_be_bytes());
        ieee[4..].copy_from_slice(&ieee_lo.to_be_bytes());
        Some(ChipInfo {
            chip_id: u32::from_be_bytes([c[0], c[1], c[2], c[3]]),
            flash: (flash_size & 0xFF) * SECTOR,
            device_id,
            user_id,
            ieee,
        })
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
        match self.flash / 1024 {
            704 => "CC26x2/CC13x2 with 704 KiB flash (P7/R7)",
            352 => "CC26x2/CC13x2 with 352 KiB flash (CC2652P/R, CC1352P)",
            1024 => "CC2674/CC1354 with 1 MiB flash",
            _ => "unknown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_carry_size_checksum_and_big_endian_arguments() {
        assert_eq!(Packet::ping().as_bytes(), &[0x03, 0x20, 0x20]);
        assert_eq!(Packet::get_chip_id().as_bytes(), &[0x03, 0x28, 0x28]);
        // 32-bit read of FLASH_SIZE: address MSB first, access 1, one word.
        let p = Packet::memory_read(reg::FLASH_SIZE, 1);
        assert_eq!(p.as_bytes(), &[0x09, 0x9B, 0x2A, 0x40, 0x03, 0x00, 0x2C, 0x01, 0x01]);
        assert_eq!(Packet::download(0x1000, 0x200).as_bytes()[2..], [0x21, 0, 0, 0x10, 0, 0, 0, 0x02, 0]);
        assert!(Packet::send_data(&[0; MAX_DATA]).is_some());
        assert!(Packet::send_data(&[0; MAX_DATA + 1]).is_none());
        assert_eq!(Packet::memory_read(0, 200).as_bytes()[8], 63, "at most 63 words");
    }

    #[test]
    fn replies_skip_leading_zeros_and_check_the_checksum() {
        assert_eq!(parse_ack(&[]), Reply::Incomplete);
        assert_eq!(parse_ack(&[0, 0]), Reply::Incomplete);
        assert_eq!(parse_ack(&[0, ACK, 7]), Reply::Ack { used: 2 });
        assert_eq!(parse_ack(&[0, NACK]), Reply::Nack { used: 2 });
        assert_eq!(parse_ack(&[0x55]), Reply::Garbage);
        // GET_CHIP_ID's packet: size 6, checksum, 4 data bytes.
        let reply = [0, 6, 0x24, 0x32, 0x02, 0xF0, 0x00];
        assert_eq!(parse_data(&reply[..5]), Reply::Incomplete);
        assert_eq!(parse_data(&reply), Reply::Data { data: &[0x32, 0x02, 0xF0, 0x00], used: 7 });
        let mut bad = reply;
        bad[2] ^= 1;
        assert_eq!(parse_data(&bad), Reply::Garbage);
        assert_eq!(parse_data(&[1, 0]), Reply::Garbage);
        assert_eq!(Status::from_byte(0x40), Status::Success);
        assert_eq!(Status::from_byte(0x44), Status::FlashFail);
    }

    #[test]
    fn chip_info_from_the_reads() {
        // A CC2652P7: 88 sectors; IEEE 00:12:4B:00:2A:BC:DE:F0 stored low word first.
        let i = ChipInfo::new(&[0x32, 0x02, 0xF0, 0x00], 0x0000_0058, 0x3BB7_702F, 0x0080_2822, 0x2ABC_DEF0, 0x0012_4B00).unwrap();
        assert_eq!(i.chip_id, 0x3202_F000);
        assert_eq!(i.flash, 704 * 1024);
        assert_eq!(i.ieee, [0x00, 0x12, 0x4B, 0x00, 0x2A, 0xBC, 0xDE, 0xF0]);
        assert_eq!((i.wafer_id(), i.revision()), (0xBB77, 3));
        assert!(i.family().contains("P7"));
        assert_eq!(word(&[0x58, 0, 0, 0, 1, 2, 3, 4], 1), Some(0x0403_0201));
        assert_eq!(word(&[0x58], 0), None);
        assert!(ChipInfo::new(&[1, 2], 0, 0, 0, 0, 0).is_none());
    }
}
