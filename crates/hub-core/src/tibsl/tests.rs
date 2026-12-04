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

use std::collections::VecDeque;
use std::vec;
use std::vec::Vec;

const P1F: usize = 352 * 1024;
const DIO8_LOW: Backdoor = Backdoor { dio: 8, active_high: false };
const DIO15_LOW: Backdoor = Backdoor { dio: 15, active_high: false };

#[derive(Default)]
struct Faults {
    /// NACK this many packets of this command (nothing done).
    nack: Option<(u8, u32)>,
    /// Never answer this command.
    silent_on: Option<u8>,
    /// No answer to anything (not in the bootloader).
    silent: bool,
    /// The byte written at this address lands with its low bit flipped,
    /// unnoticed (the CRC must catch it).
    flip_at: Option<u32>,
}

/// The CC26x2 ROM bootloader as `cc2538-bsl.py` drives it: autobaud, ACK
/// and NACK, checksums, `GET_STATUS` after commands without data, flash
/// that only clears bits, CRC32 answered little-endian.
struct Sim {
    flash: Vec<u8>,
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
    fn new(flash: Vec<u8>) -> Sim {
        Sim {
            flash,
            synced: false,
            rx: Vec::new(),
            out: VecDeque::new(),
            status: 0x40,
            download: None,
            await_ack: false,
            faults: Faults::default(),
            sent: Vec::new(),
            log: Vec::new(),
            resets: 0,
        }
    }

    fn reply(&mut self, data: &[u8]) {
        self.out.push_back(data.len() as u8 + 2);
        self.out.push_back(checksum(data));
        self.out.extend(data.iter().copied());
        self.await_ack = true;
    }

    /// The ROM's choice at reset: its bootloader while CCFG says no image
    /// is valid (erased: all ones).
    fn boots_bootloader(&self) -> bool {
        let at = self.flash.len() - CCFG_LEN + ccfg::IMAGE_VALID_CONF;
        u32::from_le_bytes(self.flash[at..at + 4].try_into().unwrap()) != 0
    }

    fn count(&self, cmd: u8) -> usize {
        self.log.iter().filter(|(c, _)| *c == cmd).count()
    }

    fn handle(&mut self, cmd: u8, a: &[u8]) {
        let u = |i: usize| u32::from_be_bytes(a[i..i + 4].try_into().unwrap());
        self.log.push((cmd, if a.len() >= 4 { u(0) } else { 0 }));
        let size = self.flash.len() as u32;
        match cmd {
            cmd::PING => self.status = 0x40,
            cmd::GET_STATUS => {
                let s = self.status;
                self.reply(&[s]);
            }
            cmd::GET_CHIP_ID => self.reply(&[0x32, 0x02, 0xF0, 0x00]),
            cmd::MEMORY_READ => {
                let mut d = Vec::new();
                for i in 0..u32::from(a[5]) {
                    let w = match u(0) + 4 * i {
                        reg::FLASH_SIZE => size / SECTOR,
                        reg::ICEPICK_DEVICE_ID => 0x3BB7_702F,
                        reg::USER_ID => 0x0080_2822,
                        x if x == reg::IEEE_PRIMARY => 0x2ABC_DEF0,
                        x if x == reg::IEEE_PRIMARY + 4 => 0x0012_4B00,
                        _ => 0,
                    };
                    d.extend_from_slice(&w.to_le_bytes());
                }
                self.reply(&d);
            }
            cmd::SECTOR_ERASE => {
                let addr = u(0);
                if addr >= size {
                    self.status = 0x43;
                } else {
                    let s = (addr - addr % SECTOR) as usize;
                    self.flash[s..s + SECTOR as usize].fill(0xFF);
                    self.status = 0x40;
                }
            }
            cmd::DOWNLOAD => {
                let (addr, n) = (u(0), u(4));
                if n % 4 != 0 || addr + n > size {
                    self.status = 0x42;
                } else {
                    self.download = Some((addr, n));
                    self.status = 0x40;
                }
            }
            cmd::SEND_DATA => match self.download {
                Some((addr, left)) if a.len() as u32 <= left => {
                    self.status = 0x40;
                    for (i, &d) in a.iter().enumerate() {
                        let at = addr + i as u32;
                        let d = if self.faults.flip_at == Some(at) { d ^ 1 } else { d };
                        let cell = &mut self.flash[at as usize];
                        *cell &= d;
                        if *cell != d {
                            self.status = 0x44;
                        }
                    }
                    let n = a.len() as u32;
                    self.download = (left > n).then_some((addr + n, left - n));
                }
                _ => self.status = 0x42,
            },
            cmd::CRC32 => {
                let (addr, n) = (u(0) as usize, u(4) as usize);
                let c = Crc32::of(&self.flash[addr..addr + n]);
                self.reply(&c.to_le_bytes());
            }
            cmd::RESET => {
                self.synced = false;
                self.resets += 1;
            }
            _ => self.status = 0x41,
        }
    }

    fn process(&mut self) {
        loop {
            if self.faults.silent {
                self.rx.clear();
                return;
            }
            let lead = self.rx.iter().take_while(|&&b| b == 0).count();
            self.rx.drain(..lead);
            if self.rx.is_empty() {
                return;
            }
            if self.await_ack {
                if self.rx[0] == ACK {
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
                if self.rx[..2] == SYNC {
                    self.synced = true;
                    self.out.extend([0, ACK]);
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
            if checksum(&packet[2..]) != packet[1] {
                self.out.extend([0, NACK]);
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
                self.out.extend([0, NACK]);
                continue;
            }
            self.out.extend([0, ACK]);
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

/// A CCFG with the bootloader and the backdoor on `b`, an image valid.
fn ccfg_for(b: Backdoor) -> [u8; CCFG_LEN] {
    let mut c = [0xFFu8; CCFG_LEN];
    let bl = 0xC5FE_00C5 | u32::from(b.active_high) << 16 | u32::from(b.dio) << 8;
    c[ccfg::BL_CONFIG..ccfg::BL_CONFIG + 4].copy_from_slice(&bl.to_le_bytes());
    c[ccfg::IMAGE_VALID_CONF..ccfg::IMAGE_VALID_CONF + 4].copy_from_slice(&0u32.to_le_bytes());
    c[0..4].copy_from_slice(&0x0100_0000u32.to_le_bytes());
    c
}

/// An image of `size` bytes: a vector table, code, a gap of erased flash
/// (skipped on the wire), more code, the CCFG.
fn image(size: usize, b: Backdoor, seed: u8) -> Vec<u8> {
    let mut im = vec![0xFFu8; size];
    for (i, x) in im[..0x5000].iter_mut().enumerate() {
        *x = (i as u8).wrapping_mul(31).wrapping_add(seed);
    }
    for (i, x) in im[0x2_0000..0x2_1234].iter_mut().enumerate() {
        *x = (i as u8) ^ seed;
    }
    im[..4].copy_from_slice(&0x2001_4000u32.to_le_bytes());
    im[4..8].copy_from_slice(&0x0000_1235u32.to_le_bytes());
    im[size - CCFG_LEN..].copy_from_slice(&ccfg_for(b));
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
}

/// The packets on the wire, byte for byte: the sync, a sector erase and
/// its status check (the host ACKs the status packet), a download and its
/// data, the CRC32 answer read little-endian.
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
    want.extend([0x03, 0x23, 0x23, 0x00, ACK]);
    want.extend([0x0B, 0x21 + 0x20 + 8, 0x21, 0, 0, 0x20, 0, 0, 0, 0, 8]);
    want.extend([0x03, 0x23, 0x23, 0x00, ACK]);
    want.extend([0x0B, 0x24 + 36, 0x24, 1, 2, 3, 4, 5, 6, 7, 8]);
    want.extend([0x03, 0x23, 0x23, 0x00, ACK]);
    assert_eq!(sim.sent, want);
    assert_eq!(&sim.flash[0x2000..0x2008], &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert!(sim.flash[0..0x2000].iter().all(|&b| b == 0), "only that sector was erased");
    // Synced already (a sync now would be taken for a packet's size).
    let mut b = Bsl::new(&mut sim);
    assert_eq!(b.crc32(0x2000, 8).unwrap(), Crc32::of(&[1, 2, 3, 4, 5, 6, 7, 8]));
    let info = b.identify().unwrap();
    assert_eq!((info.flash, info.chip_id), (P1F as u32, 0x3202_F000));
}

/// A stream erases the CCFG's sector first, so the chip starts its ROM
/// bootloader at every reset until the end; the body goes in order (runs
/// of erased bytes not sent), its CRC32 is the chip's, the CCFG's sector
/// comes last.
#[test]
fn a_stream_writes_the_ccfg_last_and_checks_the_crcs() {
    let old = image(P1F, DIO8_LOW, 1);
    let new = image(P1F, DIO8_LOW, 2);
    let mut sim = Sim::new(old);
    assert!(!sim.boots_bootloader());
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
    // Every byte in, the CCFG not yet: a reset now starts the bootloader.
    assert_eq!(sim.log.iter().find(|(c, _)| *c == cmd::SECTOR_ERASE), Some(&(cmd::SECTOR_ERASE, P1F as u32 - SECTOR)));
    assert!(sim.boots_bootloader());
    assert!(sim.flash[P1F - SECTOR as usize..].iter().all(|&b| b == 0xFF));
    let mut bsl = Bsl::new(&mut sim);
    w.finish(&mut bsl).unwrap();
    bsl.reset().unwrap();
    assert_eq!(sim.flash, new);
    assert!(!sim.boots_bootloader());
    assert_eq!((sim.count(cmd::CRC32), sim.resets), (2, 1));
    // Erased runs are not sent: fewer packets than the image has.
    let packets = (P1F - SECTOR as usize) / WRITE_PACKET + SECTOR as usize / WRITE_PACKET;
    assert!(sim.count(cmd::SEND_DATA) < packets / 4, "{} of {packets}", sim.count(cmd::SEND_DATA));
}

/// A stream cut short (a power cut, a lost client) leaves the chip in
/// its bootloader, whatever it had before: flashed again over the UART.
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
        assert!(sim.boots_bootloader(), "cut at {stop}");
        // And again, from the start: the image goes in.
        sim.synced = false;
        stream(&mut sim, &new).unwrap();
        assert_eq!(sim.flash, new);
    }
}

/// A byte that lands wrong is caught by the CRC32 before the CCFG is
/// written: the chip stays in its bootloader.
#[test]
fn a_bad_write_fails_the_crc_and_keeps_the_bootloader() {
    let new = image(P1F, DIO8_LOW, 5);
    let mut sim = Sim::new(image(P1F, DIO8_LOW, 6));
    sim.faults.flip_at = Some(0x2_0010);
    let e = stream(&mut sim, &new).unwrap_err();
    assert!(matches!(e, Error::Crc { addr: 0, size, .. } if size == P1F as u32 - SECTOR), "{e:?}");
    assert!(sim.boots_bootloader());
}

#[test]
fn nack_silence_and_status_are_errors() {
    let mut sim = Sim::new(vec![0xFF; P1F]);
    sim.faults.silent = true;
    assert_eq!(Bsl::new(&mut sim).sync(3), Err(Error::NoSync));
    let mut sim = Sim::new(vec![0xFF; P1F]);
    sim.faults.nack = Some((cmd::SECTOR_ERASE, 1));
    let mut b = Bsl::new(&mut sim);
    b.sync(1).unwrap();
    assert_eq!(b.sector_erase(0), Err(Error::Nack(cmd::SECTOR_ERASE)));
    b.sector_erase(0).unwrap();
    assert_eq!(b.sector_erase(P1F as u32), Err(Error::Status { cmd: cmd::SECTOR_ERASE, status: Status::InvalidAddress }));
    sim.faults.silent_on = Some(cmd::CRC32);
    assert_eq!(Bsl::new(&mut sim).crc32(0, 4), Err(Error::Timeout(cmd::CRC32)));
    // A packet with a bad checksum is refused by the bootloader.
    let mut sim = Sim::new(vec![0xFF; P1F]);
    let mut b = Bsl::new(&mut sim);
    b.sync(1).unwrap();
    b.port.write(&[0x03, 0x00, cmd::PING]).unwrap();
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
    assert_eq!(sim.count(cmd::SECTOR_ERASE), 0);
    assert!(!sim.boots_bootloader());
    // The next try after a reset into the bootloader.
    sim.synced = false;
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
    assert!(sim.boots_bootloader());
}
