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

// ---- a simulated ROM bootloader ----
//
// Encoded from TI's documents (CC13x2/CC26x2 TRM SWCU185G, "Bootloader";
// SWRA466), not from the code under test: its own command and status
// bytes, checksum, CRC32 (bitwise), register bytes in memory order and
// CCFG offsets. It shares only the port it talks over and `Backdoor`, the
// pin the host holds at a reset.

use std::collections::VecDeque;
use std::vec;
use std::vec::Vec;

/// SWCU185G, "Bootloader": the bytes on the wire and in the chip.
mod spec {
    pub const ACK: u8 = 0xCC;
    pub const NACK: u8 = 0x33;
    pub const PING: u8 = 0x20;
    pub const DOWNLOAD: u8 = 0x21;
    pub const GET_STATUS: u8 = 0x23;
    pub const SEND_DATA: u8 = 0x24;
    pub const RESET: u8 = 0x25;
    pub const SECTOR_ERASE: u8 = 0x26;
    pub const CRC32: u8 = 0x27;
    pub const GET_CHIP_ID: u8 = 0x28;
    pub const MEMORY_READ: u8 = 0x2A;
    pub const SUCCESS: u8 = 0x40;
    pub const UNKNOWN_CMD: u8 = 0x41;
    pub const INVALID_CMD: u8 = 0x42;
    pub const INVALID_ADR: u8 = 0x43;
    pub const FLASH_FAIL: u8 = 0x44;
    /// A flash sector of the CC13x2/CC26x2.
    pub const SECTOR: usize = 8192;
    /// The CCFG (`ccfg_t`, 88 bytes) ends the flash; CCFG:BL_CONFIG and
    /// CCFG:IMAGE_VALID_CONF counted back from the flash's end (0x57FD8
    /// and 0x57FEC on a 352 KiB chip).
    pub const CCFG: usize = 0x58;
    pub const BL_CONFIG: usize = 0x28;
    pub const IMAGE_VALID_CONF: usize = 0x14;
    /// FLASH:FLASH_SIZE, FCFG1:ICEPICK_DEVICE_ID, FCFG1:USER_ID,
    /// FCFG1:MAC_15_4_0 (MAC_15_4_1 follows).
    pub const FLASH_SIZE: u32 = 0x4003_002C;
    pub const ICEPICK_DEVICE_ID: u32 = 0x5000_1318;
    pub const USER_ID: u32 = 0x5000_1294;
    pub const MAC_15_4: u32 = 0x5000_12F0;
}

/// A packet's checksum: its data's byte sum.
fn sum(d: &[u8]) -> u8 {
    d.iter().fold(0u8, |a, &b| a.wrapping_add(b))
}

/// zlib's CRC-32, bit by bit.
fn zlib_crc32(d: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in d {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// A big-endian number of a command's arguments ("MSB first").
fn msb_first(a: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(a[at..at + 4].try_into().unwrap())
}

const P1F: usize = 352 * 1024;
const DIO8_LOW: Backdoor = Backdoor { dio: 8, active_high: false };
const DIO15_LOW: Backdoor = Backdoor { dio: 15, active_high: false };

/// What the ROM starts at a reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Boot {
    Bootloader,
    Application,
    /// No valid image and the bootloader disabled: the chip waits for a
    /// debugger (JTAG).
    Halted,
}

#[derive(Default)]
struct Faults {
    /// NACK this many packets of this command (nothing done).
    nack: Option<(u8, u32)>,
    /// Never answer this command.
    silent_on: Option<u8>,
    /// The byte written at this address lands with its low bit flipped,
    /// unnoticed (the CRC must catch it).
    flip_at: Option<u32>,
    /// The power fails inside the top sector's erase: that sector is all
    /// ones and the ROM never puts TI's default CCFG back.
    cut_in_top_erase: bool,
}

/// The CC26x2 ROM bootloader as `cc2538-bsl.py` drives it: autobaud, ACK
/// and NACK, checksums, `GET_STATUS` after commands without data, flash
/// that only clears bits, answers MSB first (`GET_CHIP_ID`, `CRC32`) or in
/// memory order (`MEMORY_READ`), TI's default CCFG after the top sector's
/// erase, and the boot decision at a reset.
struct Sim {
    flash: Vec<u8>,
    /// What the ROM started at the last reset: only its bootloader answers.
    boot: Boot,
    synced: bool,
    rx: Vec<u8>,
    out: VecDeque<u8>,
    status: u8,
    download: Option<(u32, u32)>,
    await_ack: bool,
    faults: Faults,
    /// Every byte the host sent.
    sent: Vec<u8>,
    /// (command, first argument) of every packet handled.
    log: Vec<(u8, u32)>,
    resets: u32,
}

impl Sim {
    /// A chip whose bootloader the host has just entered.
    fn new(flash: Vec<u8>) -> Sim {
        Sim {
            flash,
            boot: Boot::Bootloader,
            synced: false,
            rx: Vec::new(),
            out: VecDeque::new(),
            status: spec::SUCCESS,
            download: None,
            await_ack: false,
            faults: Faults::default(),
            sent: Vec::new(),
            log: Vec::new(),
            resets: 0,
        }
    }

    /// A CCFG word, `from_end` bytes before the flash's end (little-endian,
    /// as the Cortex-M stores it).
    fn ccfg_word(&self, from_end: usize) -> u32 {
        let at = self.flash.len() - from_end;
        u32::from_le_bytes(self.flash[at..at + 4].try_into().unwrap())
    }

    /// The ROM's choice at a reset with the host holding `held` (SWCU185G,
    /// "Bootloader"): the backdoor (BOOTLOADER_ENABLE and BL_ENABLE 0xC5,
    /// BL_PIN at BL_LEVEL), else a valid image (IMAGE_VALID_CONF 0), else
    /// the bootloader if BOOTLOADER_ENABLE is 0xC5, else nothing.
    fn starts(&self, held: Option<Backdoor>) -> Boot {
        let bl = self.ccfg_word(spec::BL_CONFIG);
        let enabled = bl >> 24 == 0xC5;
        let backdoor = enabled
            && bl & 0xFF == 0xC5
            && held.is_some_and(|h| u32::from(h.dio) == (bl >> 8) & 0xFF && u32::from(h.active_high) == (bl >> 16) & 1);
        if backdoor {
            Boot::Bootloader
        } else if self.ccfg_word(spec::IMAGE_VALID_CONF) == 0 {
            Boot::Application
        } else if enabled {
            Boot::Bootloader
        } else {
            Boot::Halted
        }
    }

    /// A reset (what was on the wire already stays there).
    fn reboot(&mut self, held: Option<Backdoor>) -> Boot {
        self.boot = self.starts(held);
        self.synced = false;
        self.rx.clear();
        self.await_ack = false;
        self.download = None;
        self.boot
    }

    /// The power off and on again with the host holding `held`.
    fn power_up(&mut self, held: Option<Backdoor>) -> Boot {
        self.out.clear();
        self.reboot(held)
    }

    /// The bytes at a register, in memory order (little-endian words).
    fn memory(&self, addr: u32) -> u8 {
        let sectors = (self.flash.len() / spec::SECTOR) as u8;
        let words: [(u32, [u8; 4]); 5] = [
            (spec::FLASH_SIZE, [sectors, 0, 0, 0]),
            (spec::ICEPICK_DEVICE_ID, [0x2F, 0x70, 0xB7, 0x3B]),
            (spec::USER_ID, [0x22, 0x28, 0x80, 0x00]),
            // IEEE 00:12:4B:00:2A:BC:DE:F0, least significant byte first.
            (spec::MAC_15_4, [0xF0, 0xDE, 0xBC, 0x2A]),
            (spec::MAC_15_4 + 4, [0x00, 0x4B, 0x12, 0x00]),
        ];
        words.iter().find(|(a, _)| (*a..*a + 4).contains(&addr)).map_or(0, |(a, w)| w[(addr - a) as usize])
    }

    fn reply(&mut self, data: &[u8]) {
        self.out.push_back(data.len() as u8 + 2);
        self.out.push_back(sum(data));
        self.out.extend(data.iter().copied());
        self.await_ack = true;
    }

    fn count(&self, cmd: u8) -> usize {
        self.log.iter().filter(|(c, _)| *c == cmd).count()
    }

    fn handle(&mut self, cmd: u8, a: &[u8]) {
        self.log.push((cmd, if a.len() >= 4 { msb_first(a, 0) } else { 0 }));
        let size = self.flash.len();
        match cmd {
            spec::PING => self.status = spec::SUCCESS,
            spec::GET_STATUS => {
                let s = self.status;
                self.reply(&[s]);
            }
            // Chip ID 0x3202F000, MSB first.
            spec::GET_CHIP_ID => self.reply(&[0x32, 0x02, 0xF0, 0x00]),
            spec::MEMORY_READ => {
                let (addr, width, n) = (msb_first(a, 0), a[4], u32::from(a[5]));
                let bytes = if width == 1 { 4 * n } else { n };
                let d: Vec<u8> = (0..bytes).map(|i| self.memory(addr + i)).collect();
                self.reply(&d);
            }
            spec::SECTOR_ERASE => {
                let addr = msb_first(a, 0) as usize;
                if addr >= size {
                    self.status = spec::INVALID_ADR;
                    return;
                }
                let s = addr - addr % spec::SECTOR;
                self.flash[s..s + spec::SECTOR].fill(0xFF);
                self.status = spec::SUCCESS;
                if s + spec::SECTOR == size {
                    if self.faults.cut_in_top_erase {
                        // Off: nothing more happens, nothing answers.
                        self.out.clear();
                        self.boot = Boot::Halted;
                        return;
                    }
                    // TI's default CCFG (SWCU185G §10.2.3.4, SWRA466 Table
                    // 2-5): BOOTLOADER_ENABLE (BL_CONFIG bits 31:24) 0xC5,
                    // the image flag left invalid (not 0).
                    self.flash[size - spec::BL_CONFIG + 3] = 0xC5;
                }
            }
            spec::DOWNLOAD => {
                let (addr, n) = (msb_first(a, 0), msb_first(a, 4));
                if n % 4 != 0 || (addr + n) as usize > size {
                    self.status = spec::INVALID_CMD;
                } else {
                    self.download = Some((addr, n));
                    self.status = spec::SUCCESS;
                }
            }
            spec::SEND_DATA => match self.download {
                Some((addr, left)) if a.len() as u32 <= left => {
                    self.status = spec::SUCCESS;
                    for (i, &d) in a.iter().enumerate() {
                        let at = addr + i as u32;
                        let d = if self.faults.flip_at == Some(at) { d ^ 1 } else { d };
                        let cell = &mut self.flash[at as usize];
                        *cell &= d;
                        if *cell != d {
                            self.status = spec::FLASH_FAIL;
                        }
                    }
                    let n = a.len() as u32;
                    self.download = (left > n).then_some((addr + n, left - n));
                }
                _ => self.status = spec::INVALID_CMD,
            },
            spec::CRC32 => {
                // Address, size, read repeat count (0); the CRC MSB first
                // (SWCU185G §10.2.3.8).
                let (addr, n) = (msb_first(a, 0) as usize, msb_first(a, 4) as usize);
                let c = zlib_crc32(&self.flash[addr..addr + n]);
                self.reply(&[(c >> 24) as u8, (c >> 16) as u8, (c >> 8) as u8, c as u8]);
            }
            spec::RESET => {
                self.resets += 1;
                self.reboot(None);
            }
            _ => self.status = spec::UNKNOWN_CMD,
        }
    }

    fn process(&mut self) {
        loop {
            if self.boot != Boot::Bootloader {
                self.rx.clear();
                return;
            }
            let lead = self.rx.iter().take_while(|&&b| b == 0).count();
            self.rx.drain(..lead);
            if self.rx.is_empty() {
                return;
            }
            if self.await_ack {
                if self.rx[0] == spec::ACK {
                    self.rx.remove(0);
                    self.await_ack = false;
                    continue;
                }
                return;
            }
            if !self.synced {
                if self.rx.len() < 2 {
                    return;
                }
                if self.rx[..2] == [0x55, 0x55] {
                    self.synced = true;
                    self.out.extend([0, spec::ACK]);
                    self.rx.drain(..2);
                } else {
                    self.rx.remove(0);
                }
                continue;
            }
            let n = usize::from(self.rx[0]);
            if self.rx.len() < n {
                return;
            }
            let packet: Vec<u8> = self.rx.drain(..n).collect();
            let cmd = packet[2];
            if sum(&packet[2..]) != packet[1] {
                self.out.extend([0, spec::NACK]);
                continue;
            }
            if self.faults.silent_on == Some(cmd) {
                continue;
            }
            if let Some((c, k)) = self.faults.nack
                && c == cmd
                && k > 0
            {
                self.faults.nack = Some((c, k - 1));
                self.out.extend([0, spec::NACK]);
                continue;
            }
            self.out.extend([0, spec::ACK]);
            self.handle(cmd, &packet[3..]);
        }
    }
}

impl Port for Sim {
    fn write(&mut self, data: &[u8]) -> Result<(), PortError> {
        self.sent.extend_from_slice(data);
        self.rx.extend_from_slice(data);
        self.process();
        Ok(())
    }
    fn read(&mut self, buf: &mut [u8], _timeout_ms: u32) -> Result<usize, PortError> {
        let n = buf.len().min(self.out.len());
        for b in buf.iter_mut().take(n) {
            *b = self.out.pop_front().unwrap();
        }
        Ok(n)
    }
    fn discard_input(&mut self) {
        self.out.clear();
    }
}

/// The radio's side of one exchange, byte for byte.
struct Script {
    sent: Vec<u8>,
    answer: VecDeque<u8>,
}

impl Script {
    fn new(answer: &[u8]) -> Script {
        Script { sent: Vec::new(), answer: answer.iter().copied().collect() }
    }
}

impl Port for Script {
    fn write(&mut self, data: &[u8]) -> Result<(), PortError> {
        self.sent.extend_from_slice(data);
        Ok(())
    }
    fn read(&mut self, buf: &mut [u8], _timeout_ms: u32) -> Result<usize, PortError> {
        let n = buf.len().min(self.answer.len());
        for b in buf.iter_mut().take(n) {
            *b = self.answer.pop_front().unwrap();
        }
        Ok(n)
    }
    fn discard_input(&mut self) {}
}

/// An image of `size` bytes: a vector table, code, a gap of erased flash
/// (skipped on the wire), more code, a CCFG with the bootloader and the
/// backdoor on `b` and the image valid.
fn image(size: usize, b: Backdoor, seed: u8) -> Vec<u8> {
    let mut im = vec![0xFFu8; size];
    for (i, x) in im[..0x5000].iter_mut().enumerate() {
        *x = (i as u8).wrapping_mul(31).wrapping_add(seed);
    }
    for (i, x) in im[0x2_0000..0x2_1234].iter_mut().enumerate() {
        *x = (i as u8) ^ seed;
    }
    let mut put = |at: usize, w: u32| im[at..at + 4].copy_from_slice(&w.to_le_bytes());
    put(0, 0x2001_4000);
    put(4, 0x0000_1235);
    put(size - spec::CCFG, 0x0100_0000);
    put(size - spec::BL_CONFIG, 0xC5FE_00C5 | u32::from(b.active_high) << 16 | u32::from(b.dio) << 8);
    put(size - spec::IMAGE_VALID_CONF, 0);
    im
}

fn stream(sim: &mut Sim, im: &[u8]) -> Result<(), Error> {
    let plan = Plan::of(im).unwrap();
    let mut bsl = Bsl::new(sim);
    start(&mut bsl, &plan, &mut |_, _| {})?;
    let mut w = Writer::new(plan);
    for (i, c) in im.chunks(4096).enumerate() {
        w.write(&mut bsl, (i * 4096) as u32, c)?;
    }
    w.finish(&mut bsl)?;
    bsl.reset()
}

#[test]
fn crc32_is_zlibs() {
    assert_eq!(Crc32::of(b"123456789"), 0xCBF4_3926);
    assert_eq!(Crc32::of(b""), 0);
    let mut c = Crc32::default();
    c.update(b"1234");
    c.update(b"56789");
    assert_eq!(c.value(), 0xCBF4_3926);
    assert_eq!(zlib_crc32(b"123456789"), 0xCBF4_3926);
}

/// The answers' byte order, from TI's document rather than any simulator:
/// the CRC32 of "123456789" comes MSB first in a 6-byte packet (SWCU185G
/// §10.2.3.8), `[6, cs, CB F4 39 26]`, and reads 0xCBF43926; a
/// `MEMORY_READ` word comes in memory order (FLASH_SIZE `2C 00 00 00`: 44
/// sectors; ICEPICK_DEVICE_ID `2F 70 B7 3B`: 0x3BB7702F). The requests:
/// address and size MSB first, the host's ACK of the answer.
#[test]
fn answers_on_the_wire_keep_tis_byte_order() {
    let mut p = Script::new(&[0x00, 0xCC, 0x06, 0x1E, 0xCB, 0xF4, 0x39, 0x26]);
    assert_eq!(Bsl::new(&mut p).crc32(0x1000, 9), Ok(0xCBF4_3926));
    assert_eq!(p.sent, [0x0F, 0x40, 0x27, 0, 0, 0x10, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0x00, 0xCC]);
    let mut p = Script::new(&[0x00, 0xCC, 0x06, 0x2C, 0x2C, 0x00, 0x00, 0x00, 0x00, 0xCC, 0x06, 0x91, 0x2F, 0x70, 0xB7, 0x3B]);
    let mut w = [0u32; 1];
    let mut b = Bsl::new(&mut p);
    b.read_words(0x4003_002C, 1, &mut w).unwrap();
    assert_eq!(w[0], 44);
    b.read_words(0x5000_1318, 1, &mut w).unwrap();
    assert_eq!(w[0], 0x3BB7_702F);
    assert_eq!(p.sent[..11], [0x09, 0x9B, 0x2A, 0x40, 0x03, 0x00, 0x2C, 0x01, 0x01, 0x00, 0xCC]);
}

/// The packets on the wire, byte for byte: the sync, a sector erase and
/// its status check (the host ACKs the status packet), a download and its
/// data; then the CRC32 (MSB first) and the identification through the
/// simulator.
#[test]
fn the_packets_on_the_wire() {
    let mut sim = Sim::new(vec![0u8; P1F]);
    {
        let mut b = Bsl::new(&mut sim);
        b.sync(1).unwrap();
        b.sector_erase(0x2000).unwrap();
        b.write(0x2000, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
    }
    let mut want = vec![0x55, 0x55];
    want.extend([0x07, 0x26 + 0x20, 0x26, 0, 0, 0x20, 0]);
    want.extend([0x03, 0x23, 0x23, 0x00, 0xCC]);
    want.extend([0x0B, 0x21 + 0x20 + 8, 0x21, 0, 0, 0x20, 0, 0, 0, 0, 8]);
    want.extend([0x03, 0x23, 0x23, 0x00, 0xCC]);
    want.extend([0x0B, 0x24 + 36, 0x24, 1, 2, 3, 4, 5, 6, 7, 8]);
    want.extend([0x03, 0x23, 0x23, 0x00, 0xCC]);
    assert_eq!(sim.sent, want);
    assert_eq!(&sim.flash[0x2000..0x2008], &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert!(sim.flash[0..0x2000].iter().all(|&b| b == 0), "only that sector was erased");
    // Synced already (a sync now would be taken for a packet's size).
    let mut b = Bsl::new(&mut sim);
    assert_eq!(b.crc32(0x2000, 8).unwrap(), zlib_crc32(&[1, 2, 3, 4, 5, 6, 7, 8]));
    let info = b.identify().unwrap();
    assert_eq!((info.flash, info.chip_id, info.wafer_id()), (P1F as u32, 0x3202_F000, 0xBB77));
    assert_eq!(info.ieee, [0x00, 0x12, 0x4B, 0x00, 0x2A, 0xBC, 0xDE, 0xF0]);
}

/// A stream erases the CCFG's sector first: the ROM puts TI's default
/// CCFG back (the bootloader enabled, no valid image), so the chip starts
/// its bootloader at every reset until the end. The body goes in order
/// (runs of erased bytes not sent), its CRC32 is the chip's, the CCFG's
/// sector comes last, over TI's defaults.
#[test]
fn a_stream_writes_the_ccfg_last_and_checks_the_crcs() {
    let old = image(P1F, DIO8_LOW, 1);
    let new = image(P1F, DIO8_LOW, 2);
    let mut sim = Sim::new(old);
    assert_eq!(sim.power_up(None), Boot::Application);
    assert_eq!(sim.power_up(Some(DIO15_LOW)), Boot::Application);
    assert_eq!(sim.power_up(Some(DIO8_LOW)), Boot::Bootloader, "the hub's entry");
    let plan = Plan::of(&new).unwrap();
    plan.check(DIO8_LOW).unwrap();
    let mut bsl = Bsl::new(&mut sim);
    let mut sectors = Vec::new();
    let chip = start(&mut bsl, &plan, &mut |d, t| sectors.push((d, t))).unwrap();
    assert_eq!(chip.flash, P1F as u32);
    assert_eq!(sectors.last(), Some(&(44, 44)));
    let mut w = Writer::new(plan);
    for (i, c) in new.chunks(4096).enumerate() {
        w.write(&mut bsl, (i * 4096) as u32, c).unwrap();
    }
    // Every byte in, the CCFG not yet: a reset now starts the bootloader,
    // pin held or not.
    assert_eq!(sim.log.iter().find(|(c, _)| *c == spec::SECTOR_ERASE), Some(&(spec::SECTOR_ERASE, (P1F - spec::SECTOR) as u32)));
    assert_eq!((sim.starts(None), sim.starts(Some(DIO8_LOW))), (Boot::Bootloader, Boot::Bootloader));
    let enable = spec::SECTOR - spec::BL_CONFIG + 3;
    let top = &sim.flash[P1F - spec::SECTOR..];
    assert!(top.iter().enumerate().all(|(i, &b)| b == if i == enable { 0xC5 } else { 0xFF }), "TI's defaults only");
    let mut bsl = Bsl::new(&mut sim);
    w.finish(&mut bsl).unwrap();
    bsl.reset().unwrap();
    assert_eq!(sim.flash, new);
    assert_eq!(sim.boot, Boot::Application);
    assert_eq!((sim.starts(Some(DIO8_LOW)), sim.starts(Some(DIO15_LOW))), (Boot::Bootloader, Boot::Application), "the backdoor kept");
    assert_eq!((sim.count(spec::CRC32), sim.resets), (2, 1));
    // Erased runs are not sent: fewer packets than the image has.
    let packets = P1F / WRITE_PACKET;
    assert!(sim.count(spec::SEND_DATA) < packets / 4, "{} of {packets}", sim.count(spec::SEND_DATA));
}

/// A stream cut short (a power cut, a lost client) leaves the chip in its
/// bootloader at the next power-up without any pin held (TI's default
/// CCFG), whatever it had before: flashed again over the UART.
#[test]
fn a_stream_cut_short_leaves_the_bootloader() {
    let new = image(P1F, DIO15_LOW, 3);
    for stop in [0usize, 4096, 0x2_0000, P1F - 4096] {
        let mut sim = Sim::new(image(P1F, DIO15_LOW, 4));
        let plan = Plan::of(&new).unwrap();
        let mut bsl = Bsl::new(&mut sim);
        start(&mut bsl, &plan, &mut |_, _| {}).unwrap();
        let mut w = Writer::new(plan);
        for (i, c) in new[..stop].chunks(4096).enumerate() {
            w.write(&mut bsl, (i * 4096) as u32, c).unwrap();
        }
        assert_eq!(sim.power_up(None), Boot::Bootloader, "cut at {stop}");
        // And again, from the start: the image goes in.
        stream(&mut sim, &new).unwrap();
        assert_eq!(sim.flash, new);
        assert_eq!(sim.boot, Boot::Application);
    }
}

/// The one exposure: a power cut inside the top sector's erase itself,
/// before the ROM has put TI's default CCFG back, leaves a CCFG of all
/// ones (no image, the bootloader disabled): the chip waits for a
/// debugger, backdoor or not.
#[test]
fn only_a_power_cut_inside_the_top_sector_erase_loses_the_bootloader() {
    let mut sim = Sim::new(image(P1F, DIO8_LOW, 1));
    sim.faults.cut_in_top_erase = true;
    let plan = Plan::of(&image(P1F, DIO8_LOW, 2)).unwrap();
    assert!(matches!(start(&mut Bsl::new(&mut sim), &plan, &mut |_, _| {}), Err(Error::Timeout(_))));
    assert_eq!(sim.count(spec::SECTOR_ERASE), 1, "the top sector's, first");
    assert_eq!(sim.power_up(None), Boot::Halted);
    assert_eq!(sim.power_up(Some(DIO8_LOW)), Boot::Halted);
}

/// A byte that lands wrong is caught by the CRC32 before the CCFG is
/// written: the chip stays in its bootloader.
#[test]
fn a_bad_write_fails_the_crc_and_keeps_the_bootloader() {
    let new = image(P1F, DIO8_LOW, 5);
    let mut sim = Sim::new(image(P1F, DIO8_LOW, 6));
    sim.faults.flip_at = Some(0x2_0010);
    let e = stream(&mut sim, &new).unwrap_err();
    assert!(matches!(e, Error::Crc { addr: 0, size, .. } if size == (P1F - spec::SECTOR) as u32), "{e:?}");
    assert_eq!(sim.power_up(None), Boot::Bootloader);
}

#[test]
fn nack_silence_and_status_are_errors() {
    // The application runs: nothing answers the sync.
    let mut sim = Sim::new(image(P1F, DIO8_LOW, 1));
    assert_eq!(sim.power_up(None), Boot::Application);
    assert_eq!(Bsl::new(&mut sim).sync(3), Err(Error::NoSync));
    let mut sim = Sim::new(vec![0xFF; P1F]);
    sim.faults.nack = Some((spec::SECTOR_ERASE, 1));
    let mut b = Bsl::new(&mut sim);
    b.sync(1).unwrap();
    assert_eq!(b.sector_erase(0), Err(Error::Nack(cmd::SECTOR_ERASE)));
    b.sector_erase(0).unwrap();
    assert_eq!(b.sector_erase(P1F as u32), Err(Error::Status { cmd: cmd::SECTOR_ERASE, status: Status::InvalidAddress }));
    sim.faults.silent_on = Some(spec::CRC32);
    assert_eq!(Bsl::new(&mut sim).crc32(0, 4), Err(Error::Timeout(cmd::CRC32)));
    // A packet with a bad checksum is refused by the bootloader.
    let mut sim = Sim::new(vec![0xFF; P1F]);
    let mut b = Bsl::new(&mut sim);
    b.sync(1).unwrap();
    b.port.write(&[0x03, 0x00, spec::PING]).unwrap();
    assert_eq!(b.ack(cmd::PING, 10), Err(Error::Nack(cmd::PING)));
}

/// What would leave the radio unreachable from the host is refused before
/// anything is erased (as Tasmota's flasher refuses a CCFG without the
/// Bridge Pro's DIO_8 low).
#[test]
fn plans_that_lose_the_bootloader_are_refused() {
    let good = Plan::of(&image(P1F, DIO15_LOW, 7)).unwrap();
    good.check(DIO15_LOW).unwrap();
    assert!(matches!(good.check(DIO8_LOW), Err(ImageError::Backdoor { .. })));
    assert!(matches!(good.check(Backdoor { dio: 15, active_high: true }), Err(ImageError::Backdoor { .. })));
    // Tasmota's Bridge Pro builds: BL_CONFIG 0xC5FE08C5.
    let mut p = good;
    p.ccfg[ccfg::BL_CONFIG..ccfg::BL_CONFIG + 4].copy_from_slice(&0xC5FE_08C5u32.to_le_bytes());
    assert_eq!(p.bl_config(), BlConfig { enabled: true, backdoor: true, pin: 8, active_high: false });
    p.check(DIO8_LOW).unwrap();
    let with = |off: usize, w: u32| {
        let mut p = good;
        p.ccfg[off..off + 4].copy_from_slice(&w.to_le_bytes());
        p.check(DIO15_LOW)
    };
    assert_eq!(with(ccfg::BL_CONFIG, 0x00FE_0FC5), Err(ImageError::BootloaderDisabled));
    assert_eq!(with(ccfg::BL_CONFIG, 0xC5FE_0F00), Err(ImageError::BackdoorDisabled));
    assert_eq!(with(ccfg::IMAGE_VALID_CONF, 0xFFFF_FFFF), Err(ImageError::NotValid(0xFFFF_FFFF)));
    assert_eq!(with(ccfg::PROT + 4, 0xFFFF_FFFE), Err(ImageError::Protected));
    let mut p = good;
    p.head[..4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    assert!(matches!(p.check(DIO15_LOW), Err(ImageError::VectorTable { .. })));
    for size in [0, 1000, SECTOR + 4, 2 * MAX_FLASH] {
        assert_eq!(Plan { size, ..good }.check(DIO15_LOW), Err(ImageError::Size(size)));
    }
}

/// The stream must be the image that was checked, and the chip's flash
/// the image's size.
#[test]
fn the_stream_must_match_its_plan() {
    // A 704 KiB image onto a 352 KiB chip: refused before any erase.
    let mut sim = Sim::new(image(P1F, DIO15_LOW, 8));
    let big = Plan::of(&image(704 * 1024, DIO15_LOW, 8)).unwrap();
    let e = start(&mut Bsl::new(&mut sim), &big, &mut |_, _| {}).unwrap_err();
    assert_eq!(e, Error::Image(ImageError::Flash { image: 704 * 1024, chip: P1F as u32 }));
    assert_eq!(sim.count(spec::SECTOR_ERASE), 0);
    assert_eq!(sim.starts(None), Boot::Application);
    // The next try after a reset into the bootloader.
    assert_eq!(sim.power_up(Some(DIO15_LOW)), Boot::Bootloader);
    let new = image(P1F, DIO15_LOW, 9);
    let plan = Plan::of(&new).unwrap();
    let mut bsl = Bsl::new(&mut sim);
    start(&mut bsl, &plan, &mut |_, _| {}).unwrap();
    let mut w = Writer::new(plan);
    // Out of order; another start than the plan's.
    assert!(matches!(w.write(&mut bsl, 4096, &new[4096..8192]), Err(Error::Image(ImageError::Stream(_)))));
    let mut other = new[..4096].to_vec();
    other[4] ^= 2;
    assert!(matches!(w.write(&mut bsl, 0, &other), Err(Error::Image(ImageError::Stream(_)))));
    // Another CCFG at the end than the plan's: refused before it is written.
    let mut tail = new.clone();
    let at = P1F - CCFG_LEN + ccfg::BL_CONFIG;
    tail[at + 1] = 8;
    for (i, c) in tail.chunks(4096).enumerate() {
        w.write(&mut bsl, (i * 4096) as u32, c).unwrap();
    }
    assert!(matches!(w.finish(&mut bsl), Err(Error::Image(ImageError::Stream(_)))));
    assert_eq!(sim.starts(None), Boot::Bootloader);
}
