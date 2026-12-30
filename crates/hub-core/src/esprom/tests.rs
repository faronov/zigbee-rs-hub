//! The ROM loader session against a simulated ESP32-H2 ROM loader: SLIP
//! both ways, the status bytes of a ROM, `SYNC` and its echoes, chip
//! detection, the baud change, `FLASH_BEGIN`/`FLASH_DATA` with checksums,
//! `SPI_FLASH_MD5` as hex, faults (lost answers, corrupted writes, another
//! chip, a silent chip) and the retries around them, on a virtual clock.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::vec;
use std::vec::Vec;

use md5::{Digest, Md5};

use super::*;
use crate::espimage::chip;

const FLASH: usize = 0x20_0000;
const H2_MAGIC: u32 = 0xD7B7_3E80;
const H2_SPI: u32 = 0x6000_3000;

#[derive(Default)]
struct Faults {
    /// SYNCs ignored (per reset into the loader).
    ignore_syncs: u32,
    /// Another chip id.
    chip: Option<u16>,
    /// No GET_SECURITY_INFO (an older ROM).
    no_security_info: bool,
    /// CHANGE_BAUDRATE refused.
    refuse_baud: bool,
    /// (attempt, block seq): the answer to that FLASH_DATA is lost.
    lose_data_answer: Option<(u32, u32)>,
    /// Lose the answer to every FLASH_DATA from this seq on (every attempt).
    lose_from: Option<u32>,
    /// (attempt): one byte of the first block written lands corrupted.
    corrupt_on: Option<u32>,
    /// Never answers anything.
    silent: bool,
    /// The flash chip's JEDEC ID.
    flash_id: u32,
    /// The SPI controller never ends its command.
    spi_busy: bool,
}

struct Rom {
    flash: Vec<u8>,
    in_loader: bool,
    rom_baud: u32,
    host_baud: u32,
    to_host: VecDeque<u8>,
    clock: u32,
    req: Vec<u8>,
    in_req: bool,
    esc: bool,
    attached: bool,
    write: Option<(u32, u32, u32)>,
    syncs_ignored: u32,
    entries: u32,
    app_boots: u32,
    faults: Faults,
    commands: Vec<u8>,
    data_blocks: u32,
    /// The SPI controller's registers.
    spi: HashMap<u32, u32>,
}

impl Rom {
    fn new(faults: Faults) -> Rc<RefCell<Rom>> {
        Rc::new(RefCell::new(Rom {
            flash: vec![0xFF; FLASH],
            in_loader: false,
            rom_baud: ROM_BAUD,
            host_baud: ROM_BAUD,
            to_host: VecDeque::new(),
            clock: 0,
            req: Vec::new(),
            in_req: false,
            esc: false,
            attached: false,
            write: None,
            syncs_ignored: 0,
            entries: 0,
            app_boots: 0,
            faults,
            commands: Vec::new(),
            data_blocks: 0,
            spi: HashMap::new(),
        }))
    }

    fn respond(&mut self, op: u8, value: u32, body: &[u8], status: u8, code: u8) {
        let mut p = vec![0x01, op];
        p.extend_from_slice(&((body.len() + STATUS_LEN) as u16).to_le_bytes());
        p.extend_from_slice(&value.to_le_bytes());
        p.extend_from_slice(body);
        p.extend_from_slice(&[status, code, 0, 0]);
        let out = &mut self.to_host;
        slip_encode(&p, &mut |b| {
            out.extend(b.iter().copied());
            Ok(())
        })
        .unwrap();
    }

    fn word(d: &[u8], i: usize) -> u32 {
        u32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap())
    }

    fn handle(&mut self, p: &[u8]) {
        if !self.in_loader || self.faults.silent || p.len() < 8 || p[0] != 0 {
            return;
        }
        let op = p[1];
        let len = u16::from_le_bytes([p[2], p[3]]) as usize;
        let check = u32::from_le_bytes(p[4..8].try_into().unwrap());
        let d = &p[8..];
        assert_eq!(d.len(), len, "size field");
        self.commands.push(op);
        let attempt = self.entries;
        match op {
            op::SYNC => {
                assert_eq!(&d[..4], &[7, 7, 0x12, 0x20]);
                if self.syncs_ignored < self.faults.ignore_syncs {
                    self.syncs_ignored += 1;
                    return;
                }
                // The ROM answers a SYNC several times.
                for _ in 0..8 {
                    self.respond(op::SYNC, 0x2012_0707, &[], 0, 0);
                }
            }
            op::GET_SECURITY_INFO => {
                if self.faults.no_security_info {
                    return self.respond(op, 0, &[], 1, 0x05);
                }
                let mut b = vec![0u8; 20];
                b[12..16].copy_from_slice(
                    &u32::from(self.faults.chip.unwrap_or(chip::ESP32H2)).to_le_bytes(),
                );
                self.respond(op, 0, &b, 0, 0);
            }
            op::READ_REG => {
                let addr = Self::word(d, 0);
                let v = if addr == CHIP_MAGIC_REG {
                    H2_MAGIC
                } else {
                    self.spi.get(&addr).copied().unwrap_or(0)
                };
                self.respond(op, v, &[], 0, 0);
            }
            op::WRITE_REG => {
                assert_eq!(len, 16);
                assert_eq!((Self::word(d, 2), Self::word(d, 3)), (u32::MAX, 0));
                let (addr, v) = (Self::word(d, 0), Self::word(d, 1));
                self.spi.insert(addr, v);
                // The user command starts: RDID, 24 bits read into W0.
                if addr == H2_SPI && v == 1 << 18 {
                    assert!(self.attached, "RDID before SPI_ATTACH");
                    let reg = |o: u32| self.spi[&(H2_SPI + o)];
                    assert_eq!((reg(0x18), reg(0x20), reg(0x28)), (0x9000_0000, 0x7000_009F, 23));
                    if !self.faults.spi_busy {
                        self.spi.insert(H2_SPI + 0x58, self.faults.flash_id);
                        self.spi.insert(H2_SPI, 0);
                    }
                }
                self.respond(op, 0, &[], 0, 0);
            }
            op::SPI_ATTACH => {
                assert_eq!(d, &[0; 8], "ROM SPI_ATTACH is 8 bytes");
                self.attached = true;
                self.respond(op, 0, &[], 0, 0);
            }
            op::SPI_SET_PARAMS => {
                assert_eq!(len, 24);
                assert_eq!(Self::word(d, 1) as usize, FLASH);
                self.respond(op, 0, &[], 0, 0);
            }
            op::CHANGE_BAUDRATE => {
                assert_eq!(Self::word(d, 1), 0, "0 for a ROM loader");
                if self.faults.refuse_baud {
                    return self.respond(op, 0, &[], 1, 0x01);
                }
                // The answer goes out at the old rate.
                self.respond(op, 0, &[], 0, 0);
                self.rom_baud = Self::word(d, 0);
            }
            op::FLASH_BEGIN => {
                assert!(self.attached, "flash before SPI_ATTACH");
                assert_eq!(len, 20, "a ROM loader takes the fifth word");
                let (size, blocks, block, offset) = (
                    Self::word(d, 0),
                    Self::word(d, 1),
                    Self::word(d, 2),
                    Self::word(d, 3),
                );
                assert_eq!(block as usize, BLOCK);
                assert_eq!(blocks as usize, (size as usize).div_ceil(BLOCK));
                let end = (offset + size).next_multiple_of(0x1000) as usize;
                self.flash[(offset as usize) & !0xFFF..end].fill(0xFF);
                self.clock += size / 1000;
                self.write = Some((offset, blocks, 0));
                self.respond(op, 0, &[], 0, 0);
            }
            op::FLASH_DATA => {
                let (offset, blocks, next) = self.write.expect("FLASH_DATA without FLASH_BEGIN");
                let (n, seq) = (Self::word(d, 0) as usize, Self::word(d, 1));
                let data = &d[16..];
                assert_eq!(n, data.len());
                assert_eq!(n, BLOCK, "blocks are padded");
                if checksum(data) as u32 != check {
                    return self.respond(op, 0, &[], 1, 0x07);
                }
                assert_eq!(seq, next, "blocks in order");
                assert!(seq < blocks);
                let at = (offset + seq * BLOCK as u32) as usize;
                let mut block = data.to_vec();
                if self.faults.corrupt_on == Some(attempt) && seq == 0 {
                    block[7] ^= 0x10;
                }
                for (f, b) in self.flash[at..at + n].iter_mut().zip(&block) {
                    *f &= b;
                }
                self.write = Some((offset, blocks, next + 1));
                self.data_blocks += 1;
                if self.faults.lose_data_answer == Some((attempt, seq))
                    || self.faults.lose_from.is_some_and(|f| seq >= f)
                {
                    return;
                }
                self.respond(op, 0, &[], 0, 0);
            }
            op::SPI_FLASH_MD5 => {
                let (addr, size) = (Self::word(d, 0) as usize, Self::word(d, 1) as usize);
                let digest = Md5::digest(&self.flash[addr..addr + size]);
                let hex: Vec<u8> = digest
                    .iter()
                    .flat_map(|b| std::format!("{b:02x}").into_bytes())
                    .collect();
                self.respond(op, 0, &hex, 0, 0);
            }
            other => panic!("unexpected command {other:#x}"),
        }
    }

    fn receive(&mut self, data: &[u8]) {
        if self.host_baud != self.rom_baud {
            // Garbage at the wrong rate.
            return;
        }
        for &b in data {
            if b == 0xC0 {
                if self.in_req && !self.req.is_empty() {
                    let p = core::mem::take(&mut self.req);
                    self.handle(&p);
                    self.in_req = false;
                } else {
                    self.in_req = true;
                    self.req.clear();
                }
                continue;
            }
            if !self.in_req {
                continue;
            }
            if self.esc {
                self.esc = false;
                self.req.push(match b {
                    0xDC => 0xC0,
                    0xDD => 0xDB,
                    x => panic!("bad escape {x:#x}"),
                });
            } else if b == 0xDB {
                self.esc = true;
            } else {
                self.req.push(b);
            }
        }
    }
}

struct FakePort(Rc<RefCell<Rom>>);
struct FakeLines(Rc<RefCell<Rom>>);

impl Port for FakePort {
    fn write(&mut self, data: &[u8]) -> Result<(), PortError> {
        self.0.borrow_mut().receive(data);
        Ok(())
    }
    fn read_byte(&mut self, timeout_ms: u32) -> Result<Option<u8>, PortError> {
        let mut r = self.0.borrow_mut();
        match r.to_host.pop_front() {
            Some(b) => Ok(Some(b)),
            None => {
                r.clock += timeout_ms;
                Ok(None)
            }
        }
    }
    fn discard_input(&mut self) {
        self.0.borrow_mut().to_host.clear();
    }
    fn set_baud(&mut self, baud: u32) -> Result<(), PortError> {
        self.0.borrow_mut().host_baud = baud;
        Ok(())
    }
    fn now_ms(&self) -> u32 {
        self.0.borrow().clock
    }
    fn sleep_ms(&mut self, ms: u32) {
        self.0.borrow_mut().clock += ms;
    }
}

impl Lines for FakeLines {
    fn enter_loader(&mut self) {
        let mut r = self.0.borrow_mut();
        r.in_loader = true;
        r.rom_baud = ROM_BAUD;
        r.attached = false;
        r.write = None;
        r.syncs_ignored = 0;
        r.entries += 1;
        r.to_host.extend(b"ESP-ROM:esp32h2-20221101\r\nBuild:Nov  1 2022\r\nrst:0x1 (POWERON),boot:0x4 (DOWNLOAD(USB/UART0))\r\nwaiting for download\r\n");
    }
    fn reset_to_app(&mut self) {
        let mut r = self.0.borrow_mut();
        r.in_loader = false;
        r.app_boots += 1;
    }
}

fn md5(d: &[u8]) -> [u8; 16] {
    Md5::digest(d).into()
}

/// An app image with every byte value, SLIP's two included.
fn app_bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 + i / 256) as u8).collect()
}

fn plan<'a>(regions: &'a [Region<'a>]) -> Plan<'a> {
    Plan {
        regions,
        chip: chip::ESP32H2,
        chip_magic: Some(H2_MAGIC),
        flash_size: FLASH as u32,
        baud: 460_800,
        attempts: 3,
        syncs: 10,
        touched: false,
        look: None,
    }
}

fn run(rom: &Rc<RefCell<Rom>>, plan: &Plan<'_>) -> (Result<Report, Failed>, Vec<Step>) {
    let mut steps = Vec::new();
    let r = flash(
        &mut FakePort(rom.clone()),
        &mut FakeLines(rom.clone()),
        plan,
        &mut |s| steps.push(s),
    );
    (r, steps)
}

struct Images {
    app: Vec<u8>,
    otadata: Vec<u8>,
    boot: Vec<u8>,
}

fn images() -> Images {
    Images {
        app: app_bytes(5 * BLOCK + 123),
        otadata: vec![0xFF; 0x2000],
        boot: app_bytes(3 * BLOCK),
    }
}

fn regions(i: &Images) -> [Region<'_>; 3] {
    [
        Region {
            name: "bootloader",
            offset: 0,
            data: &i.boot,
            md5: md5(&i.boot),
            if_changed: true,
        },
        Region {
            name: "app",
            offset: 0x10000,
            data: &i.app,
            md5: md5(&i.app),
            if_changed: false,
        },
        Region {
            name: "otadata",
            offset: 0x9000,
            data: &i.otadata,
            md5: md5(&i.otadata),
            if_changed: false,
        },
    ]
}

#[test]
fn writes_verifies_and_skips_an_unchanged_bootloader() {
    let i = images();
    let rom = Rom::new(Faults::default());
    // The H2 holds this bootloader already and some data where otadata is.
    rom.borrow_mut().flash[..i.boot.len()].copy_from_slice(&i.boot);
    rom.borrow_mut().flash[0x9000..0x9020].fill(0x00);
    let r = regions(&i);
    let (report, steps) = run(&rom, &plan(&r));
    let report = report.unwrap();
    assert_eq!(report.attempt, 1);
    assert_eq!(report.baud, 460_800);
    assert_eq!(
        &report.outcomes[..3],
        &[
            Some(Outcome::Unchanged),
            Some(Outcome::Written),
            Some(Outcome::Written)
        ]
    );
    let rom = rom.borrow();
    assert_eq!(&rom.flash[0x10000..0x10000 + i.app.len()], &i.app[..]);
    // The rest of the last block is padding.
    assert!(
        rom.flash[0x10000 + i.app.len()..0x10000 + 6 * BLOCK]
            .iter()
            .all(|&b| b == 0xFF)
    );
    assert!(rom.flash[0x9000..0xB000].iter().all(|&b| b == 0xFF));
    assert_eq!(rom.app_boots, 1, "reset into the application");
    assert!(!rom.in_loader);
    assert_eq!(rom.host_baud, ROM_BAUD, "the port is back at the ROM rate");
    // Every request reached the loader at its rate.
    assert_eq!(rom.data_blocks, 6 + 8);
    assert!(steps.contains(&Step::Checking("bootloader")));
    assert!(steps.contains(&Step::Writing {
        region: "otadata",
        done: i.boot.len() as u32 + i.app.len() as u32 + 0x2000,
        total: (i.boot.len() + i.app.len() + 0x2000) as u32
    }));
}

#[test]
fn a_changed_bootloader_is_written() {
    let i = images();
    let rom = Rom::new(Faults::default());
    let r = regions(&i);
    let (report, _) = run(&rom, &plan(&r));
    assert_eq!(report.unwrap().outcomes[0], Some(Outcome::Written));
    assert_eq!(&rom.borrow().flash[..i.boot.len()], &i.boot[..]);
}

#[test]
fn syncs_until_the_loader_answers() {
    let i = images();
    let rom = Rom::new(Faults {
        ignore_syncs: 4,
        ..Faults::default()
    });
    let r = regions(&i);
    let (report, _) = run(&rom, &plan(&r));
    assert_eq!(report.unwrap().attempt, 1);
}

#[test]
fn another_chip_is_refused_at_once_and_reset() {
    let i = images();
    let rom = Rom::new(Faults {
        chip: Some(chip::ESP32C6),
        ..Faults::default()
    });
    let r = regions(&i);
    let (report, _) = run(&rom, &plan(&r));
    let f = report.unwrap_err();
    assert_eq!(
        f.error,
        Error::WrongChip {
            found: chip::ESP32C6
        }
    );
    assert_eq!((f.attempts, f.touched), (1, false));
    let rom = rom.borrow();
    assert!(!rom.commands.contains(&op::FLASH_BEGIN));
    assert_eq!(rom.app_boots, 1);
}

#[test]
fn an_older_rom_is_told_by_its_magic_register() {
    let i = images();
    let rom = Rom::new(Faults {
        no_security_info: true,
        ..Faults::default()
    });
    let r = regions(&i);
    assert!(run(&rom, &plan(&r)).0.is_ok());
    let rom2 = Rom::new(Faults {
        no_security_info: true,
        ..Faults::default()
    });
    let p = Plan {
        chip_magic: Some(0x1234),
        ..plan(&r)
    };
    assert_eq!(
        run(&rom2, &p).0.unwrap_err().error,
        Error::WrongChip { found: u16::MAX }
    );
}

#[test]
fn a_refused_rate_keeps_the_rom_rate() {
    let i = images();
    let rom = Rom::new(Faults {
        refuse_baud: true,
        ..Faults::default()
    });
    let r = regions(&i);
    let report = run(&rom, &plan(&r)).0.unwrap();
    assert_eq!(report.baud, ROM_BAUD);
    assert_eq!(
        &rom.borrow().flash[0x10000..0x10000 + i.app.len()],
        &i.app[..]
    );
}

#[test]
fn a_lost_answer_retries_from_a_fresh_loader_entry() {
    let i = images();
    let rom = Rom::new(Faults {
        lose_data_answer: Some((1, 3)),
        ..Faults::default()
    });
    let r = regions(&i);
    let report = run(&rom, &plan(&r)).0.unwrap();
    assert_eq!(report.attempt, 2);
    let rom = rom.borrow();
    assert_eq!(rom.entries, 2);
    assert_eq!(&rom.flash[0x10000..0x10000 + i.app.len()], &i.app[..]);
}

#[test]
fn a_corrupted_write_fails_verification_and_is_written_again() {
    let i = images();
    let rom = Rom::new(Faults {
        corrupt_on: Some(1),
        ..Faults::default()
    });
    let r = regions(&i);
    let (report, steps) = run(&rom, &plan(&r));
    assert_eq!(report.unwrap().attempt, 2);
    assert!(steps.contains(&Step::Verifying("bootloader")));
    assert_eq!(&rom.borrow().flash[..i.boot.len()], &i.boot[..]);
}

#[test]
fn a_failure_after_writing_leaves_the_chip_in_its_loader() {
    let i = images();
    let rom = Rom::new(Faults {
        lose_from: Some(2),
        ..Faults::default()
    });
    let r = regions(&i);
    let f = run(&rom, &plan(&r)).0.unwrap_err();
    assert_eq!(f.error, Error::Timeout(op::FLASH_DATA));
    assert_eq!((f.attempts, f.touched), (3, true));
    let rom = rom.borrow();
    assert_eq!(rom.entries, 3);
    assert_eq!(rom.app_boots, 0, "a half-written application must not run");
    assert!(rom.in_loader);
    assert_eq!(rom.host_baud, ROM_BAUD);
}

#[test]
fn a_silent_chip_is_reset_into_its_application() {
    let i = images();
    let rom = Rom::new(Faults {
        silent: true,
        ..Faults::default()
    });
    let r = regions(&i);
    let f = run(&rom, &plan(&r)).0.unwrap_err();
    assert_eq!((f.error, f.attempts, f.touched), (Error::NoSync, 3, false));
    assert_eq!(rom.borrow().app_boots, 1);
}

#[test]
fn a_retry_after_a_written_failure_never_boots_the_half_written_image() {
    let i = images();
    let rom = Rom::new(Faults {
        silent: true,
        ..Faults::default()
    });
    let r = regions(&i);
    let p = Plan {
        touched: true,
        ..plan(&r)
    };
    let f = run(&rom, &p).0.unwrap_err();
    assert_eq!((f.error, f.touched), (Error::NoSync, true));
    assert_eq!(rom.borrow().app_boots, 0, "left in its loader");
}

#[test]
fn slip_decoder_skips_text_and_empty_frames() {
    let mut d = SlipDecoder::default();
    let mut got = Vec::new();
    let mut p = vec![0x01, op::SYNC, 4, 0, 1, 2, 3, 4, 0, 0, 0, 0];
    let mut stream = b"boot log \xC0\xC0".to_vec();
    slip_encode(&p, &mut |b| {
        stream.extend_from_slice(b);
        Ok(())
    })
    .unwrap();
    // A response whose body holds both SLIP specials.
    p = vec![
        0x01,
        op::SPI_FLASH_MD5,
        6,
        0,
        0,
        0,
        0,
        0,
        0xC0,
        0xDB,
        0,
        0,
        0,
        0,
    ];
    slip_encode(&p, &mut |b| {
        stream.extend_from_slice(b);
        Ok(())
    })
    .unwrap();
    // A request (direction 0) is not a response.
    slip_encode(&[0, 1, 0, 0, 0, 0, 0, 0], &mut |b| {
        stream.extend_from_slice(b);
        Ok(())
    })
    .unwrap();
    for b in stream {
        if let Some(r) = d.push(b) {
            got.push(r);
        }
    }
    assert_eq!(got.len(), 2);
    assert_eq!((got[0].op, got[0].value), (op::SYNC, 0x0403_0201));
    assert_eq!(got[0].status(), Ok(()));
    assert_eq!(got[1].body(), &[0xC0, 0xDB]);
}

#[test]
fn status_bytes_and_checksum() {
    let mut d = SlipDecoder::default();
    let mut r = None;
    slip_encode(
        &[0x01, op::FLASH_DATA, 4, 0, 0, 0, 0, 0, 1, 0x07, 0, 0],
        &mut |b| {
            for &x in b {
                r = r.take().or(d.push(x));
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(
        r.unwrap().status(),
        Err(Error::Rom {
            op: op::FLASH_DATA,
            code: 0x07
        })
    );
    assert_eq!(checksum(&[]), 0xEF);
    assert_eq!(checksum(&[0xEF, 0x01]), 0x01);
    assert_eq!(
        std::format!(
            "{}",
            Error::Rom {
                op: op::FLASH_DATA,
                code: 7
            }
        ),
        "FLASH_DATA refused: 0x07 checksum error"
    );
}

fn probed(rom: &Rc<RefCell<Rom>>, texts: &[(u32, u32, [u8; 16])], stay: bool) -> Result<(Option<u32>, Option<usize>), Error> {
    let look = Look { spi: H2_SPI, texts };
    let (r, _) = run(rom, &Plan { look: Some(&look), attempts: 1, touched: stay, ..plan(&[]) });
    r.map(|r| r.found).map_err(|f| f.error)
}

/// The flash size of an H2 without firmware: its chip's ID, nothing
/// written, the H2 reset into its application (and its SPI controller with it).
#[test]
fn the_probe_reads_the_flash_size_and_writes_nothing() {
    for (flash_id, size) in [
        (0x15_40C8, Some(2 << 20)),
        (0x16_40C8, Some(4 << 20)),
        (0, None),
        (0xFF_FFFF, None),
        (0x51_40C8, None),
    ] {
        let rom = Rom::new(Faults { flash_id, ..Faults::default() });
        assert_eq!(probed(&rom, &[], false), Ok((size, None)), "{flash_id:#x}");
        let rom = rom.borrow();
        assert_eq!((rom.entries, rom.app_boots, rom.in_loader), (1, 1, false));
        assert!(!rom.commands.iter().any(|c| matches!(*c, op::FLASH_BEGIN | op::FLASH_DATA)));
    }
}

/// The layout on the flash, by the `zbnv` row of the released tables
/// (zigbee-rs `esp32h2-ncp-{4mb,2mb}.csv`, the same bytes in 0.1.16 and
/// 0.1.17); a chip that waited in its loader stays there.
#[test]
fn the_probe_finds_the_layout_on_the_flash() {
    let row = |at: u8| {
        let mut r = [0u8; 32];
        r[..16].copy_from_slice(&[0xAA, 0x50, 1, 6, 0, 0, at, 0, 0, 0, 3, 0, b'z', b'b', b'n', b'v']);
        r
    };
    let rom = Rom::new(Faults { flash_id: 0x16_40C8, ..Faults::default() });
    assert_eq!(probed(&rom, &H2_NCP_ROWS, true), Ok((Some(4 << 20), None)), "blank");
    assert!(rom.borrow().in_loader && rom.borrow().app_boots == 0);
    // (zbnv ends each layout: 192 KiB below 4 MB and 2 MB.)
    for (i, at) in [0x3D, 0x1D].into_iter().enumerate() {
        assert_eq!((u32::from(at) << 16) + 0x3_0000, H2_NCP_LAYOUTS[i]);
        rom.borrow_mut().flash[0x8060..0x8080].copy_from_slice(&row(at));
        assert_eq!(probed(&rom, &H2_NCP_ROWS, true), Ok((Some(4 << 20), Some(i))));
    }
}

/// Whatever goes wrong, the H2 is reset into its application again.
#[test]
fn a_probe_that_fails_leaves_no_h2_in_its_loader() {
    for (faults, want) in [
        (Faults { silent: true, ..Faults::default() }, Error::NoSync),
        (Faults { chip: Some(chip::ESP32C6), ..Faults::default() }, Error::WrongChip { found: chip::ESP32C6 }),
        (Faults { spi_busy: true, ..Faults::default() }, Error::Timeout(op::READ_REG)),
    ] {
        let rom = Rom::new(faults);
        assert_eq!(probed(&rom, &[], false), Err(want));
        assert!(!rom.borrow().in_loader && rom.borrow().app_boots == 1);
    }
}
