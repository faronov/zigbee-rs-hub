//! GBL validation against Simplicity Commander output and synthetic
//! images, and the bootloader session (menu, XMODEM-CRC upload, run)
//! against a simulated Gecko bootloader that follows GSDK
//! `btl_comm_xmodem_common.c` / `btl_xmodem.c` byte for byte, on a virtual
//! clock.

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::vec;
use std::vec::Vec;

use super::gbl::*;
use super::xmodem::{self, ACK, CAN, EOT, NAK, SOH};
use super::*;

const STORE: u32 = 0xA_0000;
const POLICY: Policy = Policy::mg24_1536k(STORE);

// Simplicity Commander 1v22p1 `gbl create --app` of a 512-byte synthetic
// application at 0x0800_6000 (zigbee-rs tools/efr32-gbl/tests/fixtures):
// plain, with JSON metadata, and of a 515-byte image (one byte of 0xFF
// padding after the end tag).
const COMMANDER_PLAIN: &[u8] = include_bytes!("fixtures/golden-plain.gbl");
const COMMANDER_META: &[u8] = include_bytes!("fixtures/golden-meta.gbl");
const COMMANDER_ODD: &[u8] = include_bytes!("fixtures/golden-odd.gbl");

fn tag(out: &mut Vec<u8>, id: u32, body: &[u8]) {
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
}

/// A GBL of `tags` after a plain header, with its end tag and Commander's
/// padding.
fn gbl_with(ty: u32, tags: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut h = 0x0300_0000u32.to_le_bytes().to_vec();
    h.extend_from_slice(&ty.to_le_bytes());
    tag(&mut out, TAG_HEADER, &h);
    for (id, body) in tags {
        tag(&mut out, *id, body);
    }
    out.extend_from_slice(&TAG_END.to_le_bytes());
    out.extend_from_slice(&4u32.to_le_bytes());
    let crc = crc32(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    while out.len() % 4 != 0 {
        out.push(0xFF);
    }
    out
}

fn app(app_type: u32) -> (u32, Vec<u8>) {
    let mut b = app_type.to_le_bytes().to_vec();
    b.extend_from_slice(&0x0001_0200u32.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(b"zrs-ncp-mg24\x9c\x1f\x4b\x07");
    (TAG_APPLICATION, b)
}

fn prog(id: u32, address: u32, len: usize) -> (u32, Vec<u8>) {
    let mut b = address.to_le_bytes().to_vec();
    b.extend((0..len).map(|i| (i * 7 + 3) as u8));
    (id, b)
}

fn zrhp_meta(version: u8, fw: &str) -> (u32, Vec<u8>) {
    let mut b = b"ZRHP".to_vec();
    b.push(version);
    b.extend_from_slice(&[0xB1, 0xD0, 1, 2, 3, 4, 5, 6]);
    b.push(fw.len() as u8);
    b.extend_from_slice(fw.as_bytes());
    (TAG_METADATA, b)
}

/// A ZRHP NCP image of `len` program bytes.
fn zrhp_image(len: usize) -> Vec<u8> {
    gbl_with(
        0,
        &[
            app(1),
            zrhp_meta(1, "0.1.0"),
            prog(TAG_ERASEPROG, 0x0800_6000, len),
        ],
    )
}

#[test]
fn commander_images_are_valid_applications() {
    for (name, g, len) in [
        ("plain", COMMANDER_PLAIN, 512),
        ("meta", COMMANDER_META, 512),
        ("odd", COMMANDER_ODD, 515),
    ] {
        let info = parse(g, POLICY).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(info.size as usize, g.len(), "{name}");
        assert_eq!(
            (info.prog_start, info.prog_end, info.prog_bytes),
            (0x0800_6000, 0x0800_6000 + len, len),
            "{name}"
        );
        assert_eq!(
            info.app.map(|a| a.app_type),
            Some(APP_TYPE_ZIGBEE),
            "{name}"
        );
        assert!(!info.signed && info.zrhp.is_none(), "{name}");
        assert_eq!(
            info.kind(),
            ImageKind::Other,
            "{name}: JSON metadata is not a ZRHP record"
        );
    }
    assert_eq!(parse(COMMANDER_META, POLICY).unwrap().metadata, 1);
}

#[test]
fn streamed_in_any_pieces_as_whole() {
    let g = zrhp_image(3000);
    let whole = parse(&g, POLICY).unwrap();
    for piece in [1, 3, 7, 128, 4096] {
        let mut p = GblParser::new(POLICY);
        for c in g.chunks(piece) {
            p.feed(c).unwrap();
        }
        assert_eq!(p.finish().unwrap(), whole, "pieces of {piece}");
    }
    let z = whole.zrhp.unwrap();
    assert_eq!(
        (z.fw(), z.build_id),
        ("0.1.0", [0xB1, 0xD0, 1, 2, 3, 4, 5, 6])
    );
    assert_eq!(whole.kind(), ImageKind::Zrhp);
    assert_eq!(whole.app.unwrap().version, 0x0001_0200);
}

#[test]
fn every_corruption_is_refused() {
    let g = zrhp_image(600);
    // Any flipped byte before the CRC: a tag error, or the CRC.
    for at in [0, 9, 20, 60, 70, 300, g.len() - 9] {
        let mut bad = g.clone();
        bad[at] ^= 0x40;
        assert!(parse(&bad, POLICY).is_err(), "byte {at} flipped");
    }
    let mut bad = g.clone();
    let n = bad.len();
    bad[n - 5] ^= 1;
    assert!(matches!(parse(&bad, POLICY), Err(GblError::Crc { .. })));
    assert_eq!(parse(&g[..g.len() - 12], POLICY), Err(GblError::Truncated));
    assert_eq!(parse(&[], POLICY), Err(GblError::NotGbl));
    assert_eq!(parse(b"\x7fELF and so on", POLICY), Err(GblError::NotGbl));
    let mut extra = g.clone();
    extra.extend_from_slice(&[0xFF; 100]);
    assert!(parse(&extra, POLICY).is_ok(), "XMODEM padding");
    extra.push(0);
    assert_eq!(parse(&extra, POLICY), Err(GblError::TrailingData));
}

#[test]
fn bootloader_and_secure_engine_are_never_written() {
    let below = gbl_with(0, &[app(1), prog(TAG_PROG, 0x0800_5FFC, 16)]);
    assert_eq!(
        parse(&below, POLICY),
        Err(GblError::BelowApplication {
            address: 0x0800_5FFC
        })
    );
    let at_zero = gbl_with(0, &[app(1), prog(TAG_ERASEPROG, 0, 16)]);
    assert_eq!(
        parse(&at_zero, POLICY),
        Err(GblError::BelowApplication { address: 0 })
    );
    let past = gbl_with(0, &[prog(TAG_PROG, 0x0817_FFF0, 32)]);
    assert!(matches!(
        parse(&past, POLICY),
        Err(GblError::BeyondFlash { end: 0x0818_0010 })
    ));
    assert_eq!(
        parse(&gbl_with(0, &[(TAG_BOOTLOADER, vec![0; 16])]), POLICY),
        Err(GblError::BootloaderUpgrade)
    );
    assert_eq!(
        parse(&gbl_with(0, &[(TAG_SE_UPGRADE, vec![0; 16])]), POLICY),
        Err(GblError::SeUpgrade)
    );
}

#[test]
fn encrypted_compressed_and_unknown_are_refused_signed_is_noted() {
    assert_eq!(
        parse(
            &gbl_with(TYPE_ENCRYPTED, &[prog(TAG_PROG, 0x0800_6000, 8)]),
            POLICY
        ),
        Err(GblError::Encrypted)
    );
    for t in [TAG_ENC_HEADER, TAG_ENC_INIT, TAG_ENC_GBL_DATA] {
        assert_eq!(
            parse(&gbl_with(0, &[(t, vec![0; 16])]), POLICY),
            Err(GblError::Encrypted)
        );
    }
    for t in [TAG_PROG_LZ4, TAG_PROG_LZMA] {
        assert_eq!(
            parse(&gbl_with(0, &[prog(t, 0x0800_6000, 8)]), POLICY),
            Err(GblError::Compressed)
        );
    }
    assert_eq!(
        parse(&gbl_with(0, &[(0x1234_5678, vec![1])]), POLICY),
        Err(GblError::UnknownTag(0x1234_5678))
    );
    let signed = gbl_with(
        TYPE_SIGNED,
        &[
            app(1),
            prog(TAG_PROG, 0x0800_6000, 8),
            (TAG_SIGNATURE_ECDSA_P256, vec![0; 64]),
        ],
    );
    assert!(parse(&signed, POLICY).unwrap().signed);
    let mut v2 = gbl_with(0, &[prog(TAG_PROG, 0x0800_6000, 8)]);
    v2[11] = 0x02;
    assert!(matches!(
        parse(&v2, POLICY),
        Err(GblError::Version(0x0200_0000))
    ));
}

#[test]
fn application_and_program_rules() {
    assert_eq!(
        parse(
            &gbl_with(0, &[app(1 << 1), prog(TAG_PROG, 0x0800_6000, 8)]),
            POLICY
        ),
        Err(GblError::NotZigbee(2))
    );
    assert_eq!(
        parse(&gbl_with(0, &[app(1), app(1)]), POLICY),
        Err(GblError::DuplicateApplication)
    );
    // Type 0 (none given), as Nerivec's NVM3 clear: a maintenance image.
    assert_eq!(
        parse(
            &gbl_with(0, &[app(0), prog(TAG_PROG, 0x0817_6000, 16)]),
            POLICY
        )
        .map(|i| i.kind()),
        Ok(ImageKind::Maintenance)
    );
    assert_eq!(
        parse(&gbl_with(0, &[app(1)]), POLICY),
        Err(GblError::NoProgram)
    );
    // An NVM3 clear (data only, at the top of flash): a maintenance image.
    let nvm3 = gbl_with(0, &[prog(TAG_PROG, 0x0817_6000, 0x8000)]);
    let info = parse(&nvm3, POLICY).unwrap();
    assert_eq!(
        (info.kind(), info.app, info.prog_end),
        (ImageKind::Maintenance, None, 0x0817_E000)
    );
    // zigbee-rs `efr32mg24-nv-clear.gbl`: 0xFF over the NV journals, no
    // application tag (with or without the ZRHP record).
    for meta in [None, Some(zrhp_meta(1, "nv-clear"))] {
        let mut tags: Vec<(u32, Vec<u8>)> = meta.into_iter().collect();
        let mut clear = 0x0815_8000u32.to_le_bytes().to_vec();
        clear.resize(4 + 0x2_8000, 0xFF);
        tags.push((TAG_ERASEPROG, clear));
        let info = parse(&gbl_with(0, &tags), POLICY).unwrap();
        assert_eq!(
            (info.kind(), info.prog_start, info.prog_end),
            (ImageKind::Maintenance, 0x0815_8000, 0x0818_0000)
        );
    }
    // A ZRHP application stays below its NV journals.
    let high = gbl_with(
        0,
        &[app(1), zrhp_meta(1, "x"), prog(TAG_PROG, 0x0815_7FF0, 32)],
    );
    assert_eq!(
        parse(&high, POLICY),
        Err(GblError::BeyondZrhpWindow { end: 0x0815_8010 })
    );
    assert_eq!(
        parse(
            &gbl_with(0, &[zrhp_meta(2, "x"), prog(TAG_PROG, 0x0800_6000, 8)]),
            POLICY
        ),
        Err(GblError::ZrhpRecord)
    );
    let small = Policy::mg24_1536k(1024);
    assert_eq!(
        parse(&zrhp_image(2000), small),
        Err(GblError::TooLarge { max: 1024 })
    );
}

// ---- the simulated Gecko bootloader ----

const MENU: &[u8] =
    b"\r\nGecko Bootloader v2.04.02\r\n1. upload gbl\r\n2. run\r\n3. ebl info\r\nBL > \0";

#[derive(Default, Clone)]
struct Faults {
    /// No menu on entry (it waits for a key).
    quiet_entry: bool,
    /// Not a bootloader at all: never answers.
    silent: bool,
    /// Receive packets (by arrival count) answered NAK.
    nak: Vec<u32>,
    /// Received packets whose ACK is lost.
    lose_ack: Vec<u32>,
    /// Packets (arrival count) corrupted on the line (CRC error).
    corrupt: Vec<u32>,
    /// The parser refuses the image at this block (CAN).
    refuse_at: Option<u32>,
    /// Never sends `C`.
    no_start: bool,
    /// Starts in an XMODEM receive (an upload left waiting).
    receiving: bool,
    /// Once a packet's first byte came, a `NAK` every 3 s without input
    /// (GSDK `receivePacket`: 3 s, then `NAK`, without a retry limit).
    idle_nak: bool,
}

#[derive(PartialEq, Debug)]
enum St {
    Idle,
    Wait,
    Receive,
    Booted,
}

struct SimBl {
    now: u64,
    out: VecDeque<(u64, u8)>,
    st: St,
    rx: Vec<u8>,
    image: Vec<u8>,
    started: bool,
    last: u8,
    next_c: u64,
    c_left: u32,
    arrivals: u32,
    verified: bool,
    /// What its parser takes (a sealed bootloader: [`Policy::sealed`]).
    policy: Policy,
    /// Its banner and menu.
    menu: &'static [u8],
    /// The last input byte's time (its idle NAKs count from it).
    last_in: u64,
    /// Idle NAKs sent.
    idle_naks: u32,
    /// Time the sender spends away from the port before its next call (an
    /// image source that stalls), taken by that call.
    stall: Rc<Cell<u64>>,
    f: Faults,
}

/// Where the end tag ends in `image`, once it is complete.
fn gbl_end(image: &[u8]) -> Option<usize> {
    let mut at = 0usize;
    while at + 8 <= image.len() {
        let id = u32::from_le_bytes(image[at..at + 4].try_into().unwrap());
        let len = u32::from_le_bytes(image[at + 4..at + 8].try_into().unwrap()) as usize;
        if id == TAG_END {
            return (at + 8 + len <= image.len()).then_some(at + 8 + len);
        }
        at += 8 + len;
    }
    None
}

/// The end tag is complete in `image` (the bootloader's parser is done).
fn gbl_done(image: &[u8]) -> bool {
    gbl_end(image).is_some()
}

impl SimBl {
    fn new(f: Faults) -> SimBl {
        let mut s = SimBl {
            now: 0,
            out: VecDeque::new(),
            st: St::Idle,
            rx: Vec::new(),
            image: Vec::new(),
            started: false,
            last: 0,
            next_c: 0,
            c_left: 0,
            arrivals: 0,
            verified: false,
            policy: POLICY,
            menu: MENU,
            last_in: 0,
            idle_naks: 0,
            stall: Rc::new(Cell::new(0)),
            f,
        };
        if s.f.receiving {
            s.begin();
        } else if !s.f.quiet_entry && !s.f.silent {
            s.emit(s.menu);
        }
        s
    }

    fn emit(&mut self, b: &[u8]) {
        let at = self.out.back().map_or(self.now, |&(t, _)| t.max(self.now)) + 1;
        self.out.extend(b.iter().map(|&c| (at, c)));
    }

    fn begin(&mut self) {
        self.st = St::Wait;
        self.next_c = self.now + 5;
        self.c_left = 60;
        self.started = false;
        self.image.clear();
        self.verified = false;
    }

    fn complete(&mut self, ok: bool, err: &[u8]) {
        self.st = St::Idle;
        self.rx.clear();
        if ok {
            self.emit(b"\r\nSerial upload complete\r\n\0");
        } else {
            self.emit(b"\r\nSerial upload aborted\r\n\0");
            self.emit(err);
        }
        self.emit(self.menu);
    }

    /// When the next idle NAK is due.
    fn idle_due(&self) -> Option<u64> {
        (self.f.idle_nak && self.st == St::Receive).then_some(self.last_in + 3000)
    }

    /// The time a stalled sender spent elsewhere, with what the bootloader
    /// sent meanwhile.
    fn catch_up(&mut self) {
        let until = self.now + self.stall.replace(0);
        while self.now < until {
            self.tick();
            let next = self.idle_due().unwrap_or(until).min(until);
            self.now = next.max(self.now + 1).min(until);
        }
        self.tick();
    }

    fn tick(&mut self) {
        if let Some(due) = self.idle_due()
            && self.now >= due
        {
            // A packet cut short is dropped with it.
            self.rx.clear();
            self.emit(&[NAK]);
            self.idle_naks += 1;
            self.last_in = due;
        }
        if self.st == St::Wait && !self.f.no_start && self.now >= self.next_c && self.c_left > 0 {
            self.emit(b"C");
            self.c_left -= 1;
            self.next_c += 1000;
            if self.c_left == 0 {
                self.emit(&[CAN, CAN, CAN]);
                self.st = St::Idle;
                self.emit(self.menu);
            }
        }
    }

    fn input(&mut self, b: u8) {
        if self.f.silent {
            return;
        }
        match self.st {
            St::Booted => {}
            St::Idle => match b {
                b'1' => {
                    self.emit(b"\r\nbegin upload\r\n\0");
                    self.begin();
                }
                b'2' if self.verified => self.st = St::Booted,
                // GSDK 4.x: no message, a reset (BADIMAGE) into the
                // bootloader again, which prints its banner and menu.
                b'2' => self.emit(self.menu),
                _ => self.emit(self.menu),
            },
            St::Wait | St::Receive => {
                self.st = St::Receive;
                self.last_in = self.now;
                self.rx.push(b);
                self.packet();
            }
        }
    }

    fn packet(&mut self) {
        match self.rx[0] {
            SOH if self.rx.len() < xmodem::PACKET => {}
            SOH => {
                self.arrivals += 1;
                let n = self.arrivals;
                let mut p = core::mem::take(&mut self.rx);
                if self.f.corrupt.contains(&n) {
                    p[50] ^= 0x10;
                }
                let num = p[1];
                let crc = xmodem::crc16(&p[3..131]);
                let out_of_order = if self.started {
                    num != self.last.wrapping_add(1)
                } else {
                    num != 1
                };
                let answer = if self.started && num == self.last {
                    ACK
                } else if out_of_order
                    || num.wrapping_add(p[2]) != 0xFF
                    || crc != u16::from_be_bytes([p[131], p[132]])
                    || self.f.nak.contains(&n)
                {
                    NAK
                } else if gbl_done(&self.image) {
                    // A packet after the end tag: BOOTLOADER_ERROR_PARSER_EOF.
                    self.emit(&[CAN, CAN, CAN]);
                    self.complete(false, b"\r\nfile error 0x\x004F\r\n");
                    return;
                } else {
                    self.started = true;
                    self.last = num;
                    self.image.extend_from_slice(&p[3..131]);
                    if self.f.refuse_at == Some(u32::from(num)) {
                        self.emit(&[CAN, CAN, CAN]);
                        self.complete(false, b"\r\nfile error 0x\x0044\r\n");
                        return;
                    }
                    if self.f.lose_ack.contains(&n) { 0 } else { ACK }
                };
                if answer != 0 {
                    self.emit(&[answer]);
                }
            }
            EOT => {
                // Its parser stops at the end tag: the last packet's XMODEM
                // padding is not part of the image.
                let image = if self.policy.sealed || self.policy.or_sealed {
                    &self.image[..gbl_end(&self.image).unwrap_or(self.image.len())]
                } else {
                    &self.image[..]
                };
                self.verified = parse(image, self.policy).is_ok();
                if self.verified {
                    self.emit(&[ACK]);
                    self.complete(true, b"");
                } else {
                    self.emit(&[CAN, CAN, CAN]);
                    self.complete(false, b"\r\nfile error 0x\x0043\r\n");
                }
            }
            CAN | b'C' | 0x03 => {
                self.emit(&[CAN, CAN, CAN]);
                self.complete(false, b"\r\nblock error 0x\x0021\r\n");
            }
            _ => {
                self.emit(&[CAN, CAN, CAN]);
                self.complete(false, b"\r\nblock error 0x\x0021\r\n");
            }
        }
    }
}

impl Port for SimBl {
    fn write(&mut self, data: &[u8]) -> Result<(), PortError> {
        self.catch_up();
        for &b in data {
            self.input(b);
        }
        Ok(())
    }

    fn read_byte(&mut self, timeout_ms: u32) -> Result<Option<u8>, PortError> {
        self.catch_up();
        let deadline = self.now + u64::from(timeout_ms);
        loop {
            self.tick();
            if let Some(&(t, b)) = self.out.front()
                && t <= self.now
            {
                self.out.pop_front();
                return Ok(Some(b));
            }
            let mut next = deadline;
            if let Some(&(t, _)) = self.out.front() {
                next = next.min(t);
            }
            if self.st == St::Wait && self.c_left > 0 && !self.f.no_start {
                next = next.min(self.next_c);
            }
            if let Some(due) = self.idle_due() {
                next = next.min(due);
            }
            if self.now >= deadline {
                return Ok(None);
            }
            self.now = next.max(self.now + 1).min(deadline);
        }
    }

    fn discard_input(&mut self) {
        self.catch_up();
        let now = self.now;
        self.out.retain(|&(t, _)| t > now);
    }

    fn now_ms(&self) -> u32 {
        self.now as u32
    }
}

fn flash(bl: &mut SimBl, image: &[u8]) -> Result<Upload, SessionError> {
    await_menu(bl)?;
    let mut src = |off: u32, buf: &mut [u8]| {
        buf.copy_from_slice(&image[off as usize..off as usize + buf.len()]);
        true
    };
    let mut last = 0;
    let mut progress = |sent, len| {
        assert!(sent > last && sent <= len);
        last = sent;
    };
    let r = upload(
        bl,
        image.len() as u32,
        &mut src,
        &mut progress,
        &xmodem::Config::default(),
    );
    if r.is_ok() {
        assert_eq!(last, image.len() as u32);
    }
    r
}

fn padded(image: &[u8]) -> Vec<u8> {
    let mut v = image.to_vec();
    v.resize(image.len().div_ceil(128) * 128, 0xFF);
    v
}

#[test]
fn crc16_is_xmodem() {
    assert_eq!(xmodem::crc16(b"123456789"), 0x31C3);
    let p = xmodem::packet(256, b"abc");
    assert_eq!((p[0], p[1], p[2], p[6]), (SOH, 0, 0xFF, 0xFF));
}

#[test]
fn the_auto_printed_menu_is_taken_without_a_newline() {
    let mut bl = SimBl::new(Faults::default());
    let m = await_menu(&mut bl).unwrap();
    assert_eq!(m.version, Some((2, 4, 2)));
    assert_eq!(m.text.received, MENU.len(), "one menu, the NUL included");
    assert!(m.text.as_str().ends_with("BL > "));
}

#[test]
fn a_quiet_bootloader_is_asked_for_its_menu() {
    let mut bl = SimBl::new(Faults {
        quiet_entry: true,
        ..Faults::default()
    });
    let m = await_menu(&mut bl).unwrap();
    assert_eq!(m.version, Some((2, 4, 2)));
    assert!(!m.was_receiving);
}

#[test]
fn no_bootloader_no_menu() {
    let mut bl = SimBl::new(Faults {
        silent: true,
        ..Faults::default()
    });
    assert_eq!(await_menu(&mut bl).unwrap_err(), SessionError::NoMenu);
    assert!(probe(&mut bl).unwrap().is_none());
}

#[test]
fn an_upload_left_waiting_is_cancelled_back_to_the_menu() {
    let mut bl = SimBl::new(Faults {
        receiving: true,
        ..Faults::default()
    });
    let m = await_menu(&mut bl).unwrap();
    assert!(m.was_receiving);
    assert_eq!(bl.st, St::Idle);
    // The probe's newline ends it too.
    let mut bl = SimBl::new(Faults {
        receiving: true,
        ..Faults::default()
    });
    assert!(probe(&mut bl).unwrap().is_some());
    assert_eq!(bl.st, St::Idle);
}

#[test]
fn an_image_uploads_verifies_and_runs() {
    let image = zrhp_image(40_000);
    let mut bl = SimBl::new(Faults::default());
    let up = flash(&mut bl, &image).unwrap();
    assert_eq!(up.xmodem.blocks as usize, image.len().div_ceil(128));
    assert_eq!(up.xmodem.resent, 0);
    assert!(up.text.has(b"Serial upload complete"));
    assert_eq!(bl.image, padded(&image));
    run(&mut bl).unwrap();
    assert_eq!(bl.st, St::Booted);
}

#[test]
fn naks_lost_acks_and_line_errors_are_retried() {
    let image = zrhp_image(6_000);
    let mut bl = SimBl::new(Faults {
        nak: vec![1, 5, 6],
        lose_ack: vec![3, 20],
        corrupt: vec![9, 10],
        ..Faults::default()
    });
    let up = flash(&mut bl, &image).unwrap();
    assert_eq!(up.xmodem.resent, 7);
    assert_eq!(bl.image, padded(&image), "duplicates are not stored twice");
    assert!(bl.verified);
}

#[test]
fn block_numbers_wrap_after_255() {
    let image = zrhp_image(300 * 128);
    let mut bl = SimBl::new(Faults {
        lose_ack: vec![256],
        ..Faults::default()
    });
    flash(&mut bl, &image).unwrap();
    assert_eq!(bl.image, padded(&image));
}

#[test]
fn a_block_never_acknowledged_cancels() {
    let image = zrhp_image(2_000);
    let mut bl = SimBl::new(Faults {
        nak: (4..40).collect(),
        ..Faults::default()
    });
    let e = flash(&mut bl, &image).unwrap_err();
    assert_eq!(
        e,
        SessionError::Upload {
            xmodem: Some(xmodem::XmodemError::Retries { block: 4 }),
            code: Some(0x21)
        }
    );
    assert_eq!(bl.st, St::Idle, "back at the menu");
}

#[test]
fn the_bootloader_refusing_the_image_is_reported_with_its_code() {
    let image = zrhp_image(2_000);
    let mut bl = SimBl::new(Faults {
        refuse_at: Some(3),
        ..Faults::default()
    });
    let e = flash(&mut bl, &image).unwrap_err();
    assert_eq!(
        e,
        SessionError::Upload {
            xmodem: Some(xmodem::XmodemError::Cancelled { block: 3 }),
            code: Some(0x44)
        }
    );
    assert!(std::format!("{e}").contains("unknown tag"));
    // An image that does not verify at the end (the CRC): CAN at EOT.
    let mut bad = zrhp_image(2_000);
    let n = bad.len();
    bad[n - 5] ^= 1;
    let mut bl = SimBl::new(Faults::default());
    let e = flash(&mut bl, &bad).unwrap_err();
    assert_eq!(
        e,
        SessionError::Upload {
            xmodem: Some(xmodem::XmodemError::Rejected),
            code: Some(0x43)
        }
    );
    assert_eq!(run(&mut bl), Err(SessionError::BootFailed));
}

#[test]
fn a_key_refusal_names_the_boards_image() {
    let key = SessionError::Upload {
        xmodem: Some(xmodem::XmodemError::Cancelled { block: 1 }),
        code: Some(0x50),
    };
    assert!(key.wrong_key());
    let sig = SessionError::Upload {
        xmodem: None,
        code: Some(0x45),
    };
    // Both explained; only the key error comes before program data.
    assert!(sig.wrong_key() && !sig.nothing_written());
    assert!(key.nothing_written());
    assert!(
        !SessionError::Upload {
            xmodem: None,
            code: Some(0x43)
        }
        .wrong_key()
    );
    assert!(std::format!("{key}").contains("key error"));
    let gw03 = "eachen-zb-gw03";
    assert!(key_hint(gw03, Some((1, 3, 1))).contains("ncp-uart-sw_6.7.8"));
    assert!(key_hint(gw03, Some((1, 9, 1))).contains("ncp-uart-sw-7.4.5.0"));
    // An open bootloader (reflashed over SWD) takes plain images.
    assert!(key_hint(gw03, Some((3, 2, 1))).contains("zb-gw04"));
    assert!(key_hint(gw03, Some((1, 12, 0))).contains("V1.4"));
    assert!(!key_hint("sonoff-dongle-m", Some((2, 4, 2))).contains("GW03"));
}

/// A UART that answers every write with `answer` (once per write).
struct Echo {
    now: u32,
    out: VecDeque<u8>,
    answer: Vec<u8>,
    writes: usize,
}

impl Port for Echo {
    fn write(&mut self, _: &[u8]) -> Result<(), PortError> {
        self.writes += 1;
        self.out.extend(self.answer.iter().copied());
        Ok(())
    }
    fn read_byte(&mut self, timeout_ms: u32) -> Result<Option<u8>, PortError> {
        match self.out.pop_front() {
            Some(b) => {
                self.now += 1;
                Ok(Some(b))
            }
            None => {
                self.now += timeout_ms;
                Ok(None)
            }
        }
    }
    fn discard_input(&mut self) {
        self.out.clear();
    }
    fn now_ms(&self) -> u32 {
        self.now
    }
}

#[test]
fn only_an_rstack_proves_an_application_runs() {
    let port = |answer: &[u8]| Echo {
        now: 0,
        out: VecDeque::new(),
        answer: answer.to_vec(),
        writes: 0,
    };
    // RSTACK, ASH version 2, software reset (UG101 §3).
    let mut ncp = port(&[0x1A, 0xC1, 0x02, 0x0B, 0x0A, 0x52, 0x7E]);
    assert!(ash_answers(&mut ncp, 4000).unwrap());
    assert_eq!(ncp.writes, 1);
    let mut silent = port(&[]);
    assert!(!ash_answers(&mut silent, 4000).unwrap());
    assert_eq!(silent.writes, 2, "asked twice");
    let mut bootloader = port(MENU);
    assert!(!ash_answers(&mut bootloader, 4000).unwrap());
    // The bootloader back after `2`: a failed boot, not an application.
    assert_eq!(run(&mut port(MENU)), Err(SessionError::BootFailed));
    assert_eq!(run(&mut port(&[])), Ok(()));
}

#[test]
fn no_start_times_out() {
    let image = zrhp_image(500);
    let mut bl = SimBl::new(Faults {
        no_start: true,
        ..Faults::default()
    });
    let e = flash(&mut bl, &image).unwrap_err();
    assert!(
        matches!(
            e,
            SessionError::Upload {
                xmodem: Some(xmodem::XmodemError::NoStart),
                ..
            } | SessionError::NoResult
        ),
        "{e:?}"
    );
}

#[test]
fn a_source_failure_cancels() {
    let image = zrhp_image(2_000);
    let mut bl = SimBl::new(Faults::default());
    await_menu(&mut bl).unwrap();
    let mut src = |off: u32, buf: &mut [u8]| {
        if off >= 1024 {
            return false;
        }
        buf.copy_from_slice(&image[off as usize..off as usize + buf.len()]);
        true
    };
    let e = upload(
        &mut bl,
        image.len() as u32,
        &mut src,
        &mut |_, _| {},
        &xmodem::Config::default(),
    )
    .unwrap_err();
    assert_eq!(
        e,
        SessionError::Upload {
            xmodem: Some(xmodem::XmodemError::Source { offset: 1024 }),
            code: Some(0x21)
        }
    );
}

/// An upload whose source stalls for `stall_ms` before block `at` (a
/// browser that streams the image), against a bootloader that NAKs every
/// 3 s while it waits.
fn stalled_upload(stall_ms: u64, at: u32) -> (SimBl, Result<Upload, SessionError>, Vec<u8>) {
    let image = zrhp_image(6_000);
    let mut bl = SimBl::new(Faults {
        idle_nak: true,
        ..Faults::default()
    });
    await_menu(&mut bl).unwrap();
    let stall = bl.stall.clone();
    let mut src = |off: u32, buf: &mut [u8]| {
        if off == at * 128 {
            stall.set(stall_ms);
        }
        buf.copy_from_slice(&image[off as usize..off as usize + buf.len()]);
        true
    };
    let r = upload(
        &mut bl,
        image.len() as u32,
        &mut src,
        &mut |_, _| {},
        &xmodem::Config::default(),
    );
    (bl, r, image)
}

#[test]
fn the_bootloaders_idle_naks_during_a_stalled_source_are_not_answers() {
    // 20 s: six idle NAKs queued in front of block 11's answer.
    let (bl, r, image) = stalled_upload(20_000, 10);
    let up = r.unwrap();
    assert_eq!(bl.idle_naks, 6);
    assert_eq!(up.xmodem.resent, 0, "no stale NAK sends a duplicate");
    assert_eq!(bl.image, padded(&image));
    assert!(bl.verified);
}

#[test]
fn more_idle_naks_than_retries_do_not_cancel_the_transfer() {
    // 35 s: eleven idle NAKs, more than `Config::retries`.
    let (bl, r, image) = stalled_upload(35_000, 3);
    let up = r.unwrap();
    assert!(bl.idle_naks > xmodem::Config::default().retries);
    assert_eq!(up.xmodem.resent, 0);
    assert_eq!(bl.image, padded(&image));
    assert!(bl.verified);
}

#[test]
fn an_idle_nak_while_waiting_for_an_answer_is_a_resend() {
    // The packet's ACK is lost: the bootloader's idle NAK 3 s later asks
    // for it again (a duplicate, acknowledged and not stored twice).
    let image = zrhp_image(2_000);
    let mut bl = SimBl::new(Faults {
        idle_nak: true,
        lose_ack: vec![4],
        ..Faults::default()
    });
    let up = flash(&mut bl, &image).unwrap();
    assert_eq!(up.xmodem.resent, 1);
    assert_eq!(bl.idle_naks, 1);
    assert_eq!(bl.image, padded(&image));
}

/// Real images, kept out of the repository (SONOFF's stock GBL and
/// Nerivec's NVM3 clear for the Dongle-M, `docs/dongle-max.md`), validated
/// and uploaded to the simulated bootloader:
/// `HUB_GBL_FILES=a.gbl,b.gbl cargo test -p hub-core -- --ignored real_images --nocapture`
/// (with `HUB_GBL_POLICY=sm011`: the ZB-GW03's policy, for Nerivec's
/// zb-gw04 images on an SM-011 with an open bootloader).
#[test]
#[ignore]
fn real_images() {
    let Ok(list) = std::env::var("HUB_GBL_FILES") else {
        return;
    };
    // `HUB_GBL_POLICY=sm011`: the ZB-GW03's (an open bootloader's images).
    let policy = match std::env::var("HUB_GBL_POLICY").as_deref() {
        Ok("sm011") => SM011,
        _ => POLICY,
    };
    for path in list.split(',') {
        let g = std::fs::read(path).unwrap();
        let info = parse(&g, policy).unwrap_or_else(|e| panic!("{path}: {e}"));
        std::println!("{path}: {:?} {info:x?}", info.kind());
        let mut bl = SimBl::new(Faults::default());
        bl.policy = policy;
        let up = flash(&mut bl, &g[..info.gbl_len as usize]).unwrap();
        assert!(bl.verified, "{path}");
        std::println!("{path}: {} blocks", up.xmodem.blocks);
    }
}

/// Padding after the end tag is not sent: the bootloader refuses a packet
/// that comes after the end tag's (file error 0x4F), so an image whose
/// padding crosses into another 128-byte block uploads only up to its end
/// tag.
#[test]
fn padding_past_the_end_tags_block_is_not_sent() {
    let mut g = COMMANDER_PLAIN.to_vec();
    g.extend_from_slice(&[0xFF; 100]);
    let info = parse(&g, POLICY).unwrap();
    assert_eq!((info.size, info.gbl_len), (688, 588));
    let mut bl = SimBl::new(Faults::default());
    let e = flash(&mut bl, &g).unwrap_err();
    assert_eq!(
        e,
        SessionError::Upload {
            xmodem: Some(xmodem::XmodemError::Cancelled { block: 6 }),
            code: Some(0x4F)
        }
    );
    let mut bl = SimBl::new(Faults::default());
    let up = flash(&mut bl, &g[..info.gbl_len as usize]).unwrap();
    assert_eq!(up.xmodem.blocks, 5);
    assert!(bl.verified);
}

// ---- sealed images (a vendor-signed, encrypted GBL: CoolKit's SM-011) ----

const SEALED: Policy = Policy::sealed(stream::MAX_FILE);

/// A sealed GBL as CoolKit publishes them: header (encrypted + signed),
/// encryption init (the data's length, a nonce), encrypted data records,
/// signature, end. `tags` replaces the records after the header.
fn sealed_with(ty: u32, tags: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut h = 0x0300_0000u32.to_le_bytes().to_vec();
    h.extend_from_slice(&ty.to_le_bytes());
    tag(&mut out, TAG_HEADER, &h);
    for (id, body) in tags {
        tag(&mut out, *id, body);
    }
    out.extend_from_slice(&TAG_END.to_le_bytes());
    out.extend_from_slice(&4u32.to_le_bytes());
    let crc = crc32(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

fn enc_init(len: u32) -> (u32, Vec<u8>) {
    let mut b = len.to_le_bytes().to_vec();
    b.extend_from_slice(&[0x5A; 12]);
    (TAG_ENC_INIT, b)
}

fn enc_data(len: usize, seed: u8) -> (u32, Vec<u8>) {
    (
        TAG_ENC_GBL_DATA,
        (0..len)
            .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
            .collect(),
    )
}

fn signature() -> (u32, Vec<u8>) {
    (TAG_SIGNATURE_ECDSA_P256, vec![0xA5; 64])
}

/// CoolKit's layout: a 36-byte record (the encrypted application tag),
/// then the program data in one.
fn sealed_image(len: usize) -> Vec<u8> {
    sealed_with(
        TYPE_ENCRYPTED | TYPE_SIGNED,
        &[
            enc_init(36 + len as u32),
            enc_data(36, 1),
            enc_data(len, 2),
            signature(),
        ],
    )
}

#[test]
fn a_sealed_image_is_taken_only_where_the_bootloader_wants_one() {
    let image = sealed_image(20_000);
    let info = parse(&image, SEALED).unwrap();
    assert!(info.encrypted && info.signed);
    assert_eq!(
        (info.enc_bytes, info.size, info.gbl_len),
        (20_036, image.len() as u32, image.len() as u32)
    );
    assert_eq!(info.gbl_type, TYPE_ENCRYPTED | TYPE_SIGNED);
    assert_eq!(
        info.kind(),
        ImageKind::Maintenance,
        "no application tag the hub can read"
    );
    // The MG24's policy still refuses it, as before.
    assert_eq!(parse(&image, POLICY), Err(GblError::Encrypted));
    // And the sealed policy refuses a plain image, a ZRHP NCP's too.
    assert_eq!(parse(&zrhp_image(512), SEALED), Err(GblError::NotSealed));
    assert_eq!(GblError::NotSealed.code(), "not_sealed");
}

#[test]
fn a_sealed_image_outside_the_sealed_layout_is_refused() {
    let t = TYPE_ENCRYPTED | TYPE_SIGNED;
    let cases: [(Vec<u8>, GblError); 8] = [
        // Encrypted but not signed, or signed but not encrypted.
        (
            sealed_with(TYPE_ENCRYPTED, &[enc_init(8), enc_data(8, 0), signature()]),
            GblError::NotSealed,
        ),
        (
            sealed_with(TYPE_SIGNED, &[enc_init(8), enc_data(8, 0), signature()]),
            GblError::NotSealed,
        ),
        // No signature: the end right after the data.
        (
            sealed_with(t, &[enc_init(8), enc_data(8, 0)]),
            GblError::SealedLayout(TAG_END),
        ),
        // Data before the init, or no data at all.
        (
            sealed_with(t, &[enc_data(8, 0), enc_init(8), signature()]),
            GblError::SealedLayout(TAG_ENC_GBL_DATA),
        ),
        (
            sealed_with(t, &[enc_init(0), signature()]),
            GblError::SealedLayout(TAG_SIGNATURE_ECDSA_P256),
        ),
        // The data do not add up to the init's length.
        (
            sealed_with(t, &[enc_init(9), enc_data(8, 0), signature()]),
            GblError::SealedLayout(0),
        ),
        (
            sealed_with(t, &[enc_init(7), enc_data(8, 0), signature()]),
            GblError::SealedLayout(0),
        ),
        // A plain program record slipped in: never written unseen.
        (
            sealed_with(
                t,
                &[
                    enc_init(8),
                    enc_data(8, 0),
                    prog(TAG_PROG, 0x0800_6000, 8),
                    signature(),
                ],
            ),
            GblError::SealedLayout(TAG_PROG),
        ),
    ];
    for (image, want) in cases {
        assert_eq!(parse(&image, SEALED), Err(want));
    }
    // A bootloader upgrade, metadata or a certificate: not in the layout.
    for id in [
        TAG_BOOTLOADER,
        TAG_METADATA,
        TAG_CERTIFICATE_ECDSA_P256,
        TAG_SE_UPGRADE,
    ] {
        let image = sealed_with(
            t,
            &[enc_init(8), enc_data(8, 0), (id, vec![0; 8]), signature()],
        );
        assert_eq!(
            parse(&image, SEALED),
            Err(GblError::SealedLayout(id)),
            "0x{id:08X}"
        );
    }
    // No padding after the end tag: the file goes whole to the bootloader,
    // which refuses a packet after the end tag's.
    let mut padded = sealed_image(100);
    padded.extend_from_slice(&[0xFF; 4]);
    assert_eq!(parse(&padded, SEALED), Err(GblError::TrailingData));
    // A wrong CRC still fails at the end.
    let mut image = sealed_image(100);
    let n = image.len();
    image[n - 1] ^= 1;
    assert!(matches!(parse(&image, SEALED), Err(GblError::Crc { .. })));
}

// ---- an SM-011 with an open bootloader (reflashed over SWD) ----

const SM011: Policy = Policy::sm011(stream::MAX_FILE);

/// A program record at `address` whose first words are a vector table
/// (initial stack pointer, reset handler), `len` bytes in all.
fn vectors_prog(address: u32, sp: u32, reset: u32, len: usize) -> (u32, Vec<u8>) {
    let (id, mut b) = prog(TAG_PROG, address, len);
    b[4..8].copy_from_slice(&sp.to_le_bytes());
    b[8..12].copy_from_slice(&reset.to_le_bytes());
    (id, b)
}

/// A plain EFR32MG21 NCP as Nerivec's zb-gw04 builds are laid out:
/// header, application (Zigbee), JSON metadata, one program record from
/// 0x4000 (Nerivec's stack pointer and a reset handler inside), end, and
/// Commander's padding.
fn mg21_image(len: usize) -> Vec<u8> {
    gbl_with(
        0,
        &[
            app(APP_TYPE_ZIGBEE),
            (
                TAG_METADATA,
                br#"{"baudrate": 115200, "fw_type": "zigbee_ncp", "fw_variant": "sw_flow", "metadata_version": 2}"#.to_vec(),
            ),
            vectors_prog(0x4000, 0x2000_1008, 0x0000_72D1, len),
        ],
    )
}

#[test]
fn the_sm011_check_takes_sealed_and_plain_mg21_images() {
    let image = mg21_image(40_001);
    assert_eq!(image.len() % 4, 0, "padded after the end tag");
    let info = parse(&image, SM011).unwrap();
    assert!(!info.encrypted && !info.signed);
    assert_eq!(info.kind(), ImageKind::Other);
    assert_eq!(info.vectors, Some((0x2000_1008, 0x0000_72D1)));
    assert_eq!((info.prog_start, info.prog_end), (0x4000, 0x4000 + 40_001));
    assert!(info.gbl_len < info.size);
    // A sealed one as on the keyed bootloaders, unchanged.
    let sealed = parse(&sealed_image(20_000), SM011).unwrap();
    assert!(sealed.encrypted && sealed.signed);
    // The keyed policy still refuses the plain one.
    assert_eq!(parse(&image, SEALED), Err(GblError::NotSealed));
}

#[test]
fn the_unkeyed_mg21_check_takes_the_1_mib_parts_stack() {
    // A plain image for an EFR32MG21 with 96 KiB of RAM (the 1 MiB parts):
    // the SM-011's 64 KiB part refuses its stack pointer, any MG21 takes it.
    let image = gbl_with(
        0,
        &[
            app(APP_TYPE_ZIGBEE),
            vectors_prog(0x4000, 0x2001_6000, 0x72D1, 64),
        ],
    );
    let mg21 = Policy::mg21(stream::MAX_FILE);
    assert_eq!(
        parse(&image, mg21).unwrap().vectors,
        Some((0x2001_6000, 0x72D1))
    );
    assert_eq!(
        parse(&image, SM011),
        Err(GblError::OtherChip {
            sp: 0x2001_6000,
            reset: 0x72D1
        })
    );
    // The SM-011's images and sealed ones as before; the MG24's RAM still refused.
    assert!(parse(&mg21_image(4096), mg21).is_ok());
    assert!(parse(&sealed_image(20_000), mg21).unwrap().encrypted);
    let mg24 = gbl_with(
        0,
        &[
            app(APP_TYPE_ZIGBEE),
            vectors_prog(0x4000, 0x2004_0000, 0x72D1, 64),
        ],
    );
    assert_eq!(
        parse(&mg24, mg21),
        Err(GblError::OtherChip {
            sp: 0x2004_0000,
            reset: 0x72D1
        })
    );
}

#[test]
fn a_plain_sm011_image_must_be_the_mg21s() {
    let z = APP_TYPE_ZIGBEE;
    let cases: [(Vec<u8>, GblError); 7] = [
        // The MG24's images (a ZRHP NCP at 0x0800_6000): past the MG21's flash.
        (
            zrhp_image(512),
            GblError::BeyondFlash {
                end: 0x0800_6000 + 512,
            },
        ),
        // Another chip's vector table: the MG24's 256 KiB of RAM.
        (
            gbl_with(0, &[app(z), vectors_prog(0x4000, 0x2004_0000, 0x72D1, 64)]),
            GblError::OtherChip {
                sp: 0x2004_0000,
                reset: 0x72D1,
            },
        ),
        // A reset handler outside the application area, or not Thumb.
        (
            gbl_with(
                0,
                &[app(z), vectors_prog(0x4000, 0x2000_1008, 0x0000_0101, 64)],
            ),
            GblError::OtherChip {
                sp: 0x2000_1008,
                reset: 0x101,
            },
        ),
        (
            gbl_with(
                0,
                &[app(z), vectors_prog(0x4000, 0x2000_1008, 0x0000_72D0, 64)],
            ),
            GblError::OtherChip {
                sp: 0x2000_1008,
                reset: 0x72D0,
            },
        ),
        // No vector table at the application base.
        (
            gbl_with(0, &[app(z), prog(TAG_PROG, 0x8000, 64)]),
            GblError::NoVectorTable,
        ),
        // Over the 16 KiB bootloader, or into NVM3 and the key page.
        (
            gbl_with(0, &[app(z), prog(TAG_PROG, 0x3000, 64)]),
            GblError::BelowApplication { address: 0x3000 },
        ),
        (
            gbl_with(
                0,
                &[
                    app(z),
                    vectors_prog(0x4000, 0x2000_1008, 0x72D1, 64),
                    prog(TAG_PROG, 0xAFFF0, 32),
                ],
            ),
            GblError::BeyondFlash { end: 0xB_0010 },
        ),
    ];
    for (image, want) in cases {
        assert_eq!(parse(&image, SM011), Err(want));
    }
    assert_eq!(GblError::NoVectorTable.code(), "wrong_chip");
    // Not a Zigbee application (Nerivec's OpenThread RCP is type 2).
    assert_eq!(
        parse(
            &gbl_with(0, &[app(2), vectors_prog(0x4000, 0x2000_1008, 0x72D1, 64)]),
            SM011
        ),
        Err(GblError::NotZigbee(2))
    );
    // A bootloader upgrade, as Nerivec's easyiot_zb-gw04_bootloader GBL:
    // header, bootloader, metadata, end. Never taken, whatever the
    // bootloader.
    let mut bl_body = 0x0302_0001u32.to_le_bytes().to_vec();
    bl_body.extend_from_slice(&0u32.to_le_bytes());
    bl_body.extend_from_slice(&[0x5A; 64]);
    let upgrade = gbl_with(
        0,
        &[(TAG_BOOTLOADER, bl_body), (TAG_METADATA, b"{}".to_vec())],
    );
    for policy in [SM011, SEALED, POLICY] {
        assert!(matches!(
            parse(&upgrade, policy),
            Err(GblError::BootloaderUpgrade | GblError::NotSealed)
        ));
    }
    assert_eq!(parse(&upgrade, SM011), Err(GblError::BootloaderUpgrade));
    // Encrypted but not signed: neither sealed nor plain.
    assert_eq!(
        parse(
            &sealed_with(TYPE_ENCRYPTED, &[enc_init(8), enc_data(8, 0), signature()]),
            SM011
        ),
        Err(GblError::Encrypted)
    );
    // The end tag's CRC, and the size.
    let mut bad = mg21_image(512);
    bad[100] ^= 1;
    assert!(matches!(parse(&bad, SM011), Err(GblError::Crc { .. })));
    assert_eq!(
        parse(&mg21_image(4096), Policy::sm011(4096)),
        Err(GblError::TooLarge { max: 4096 })
    );
}

#[test]
fn a_plain_image_goes_only_to_an_open_bootloader() {
    let plain = parse(&mg21_image(512), SM011).unwrap();
    let sealed = parse(&sealed_image(512), SM011).unwrap();
    for (version, takes) in [
        (Some((1, 3, 1)), Takes::Sealed),
        (Some((1, 9, 1)), Takes::Sealed),
        (Some((2, 0, 0)), Takes::SealedOrPlain),
        (Some((3, 2, 1)), Takes::SealedOrPlain),
        (None, Takes::Unknown),
    ] {
        assert_eq!(Takes::of(version), takes, "{version:?}");
        assert_eq!(
            takes.admits(&plain).is_ok(),
            takes == Takes::SealedOrPlain,
            "{version:?}"
        );
        assert_eq!(takes.admits(&sealed), Ok(()), "{version:?}");
    }
}

#[test]
fn an_open_bootloader_takes_a_plain_image_through_the_two_passes() {
    const MENU_321: &[u8] =
        b"\r\nGecko Bootloader v3.02.01\r\n1. upload gbl\r\n2. run\r\n3. ebl info\r\nBL > \0";
    const MENU_191: &[u8] =
        b"\r\nGecko Bootloader v1.09.01\r\n1. upload gbl\r\n2. run\r\n3. ebl info\r\nBL > \0";
    // 3 bytes of 0xFF after the end tag (as Nerivec's bootloader GBL).
    let mut image = mg21_image(30_001);
    image.extend_from_slice(&[0xFF; 4]);
    let mut l = stream::Ledger::new(SM011, image.len() as u32).unwrap();
    for (i, c) in image.chunks(4096).enumerate() {
        l.feed((i * 4096) as u32, c).unwrap();
    }
    let v = l.finish().unwrap();
    assert!(!v.info.encrypted && v.info.gbl_len < v.size);
    let send = |bl: &mut SimBl| {
        let mut src = |off: u32, buf: &mut [u8]| {
            buf.copy_from_slice(&image[off as usize..off as usize + buf.len()]);
            true
        };
        // Up to the end tag: the padding is not sent.
        upload(
            bl,
            v.info.gbl_len,
            &mut src,
            &mut |_, _| {},
            &xmodem::Config::default(),
        )
    };

    // Nerivec's 3.2.1: written, verified, started (both menus asked for).
    let mut bl = SimBl::new(Faults {
        quiet_entry: true,
        ..Faults::default()
    });
    (bl.menu, bl.policy) = (MENU_321, SM011);
    let menu = await_menu(&mut bl).unwrap();
    assert_eq!(menu.version, Some((3, 2, 1)));
    Takes::of(menu.version).admits(&v.info).unwrap();
    let up = send(&mut bl).unwrap();
    assert!(up.text.has(b"Serial upload complete"));
    assert!(bl.verified);
    assert_eq!(bl.image, padded(&image[..v.info.gbl_len as usize]));
    run(&mut bl).unwrap();
    assert_eq!(bl.st, St::Booted);

    // A keyed 1.9.1: refused at its menu, nothing sent; `2` starts the
    // application it has.
    let mut bl = SimBl::new(Faults {
        quiet_entry: true,
        ..Faults::default()
    });
    (bl.menu, bl.policy, bl.verified) = (MENU_191, SEALED, true);
    let menu = await_menu(&mut bl).unwrap();
    assert_eq!(menu.version, Some((1, 9, 1)));
    assert!(Takes::of(menu.version).admits(&v.info).is_err());
    assert!(bl.image.is_empty() && bl.st == St::Idle);
    run(&mut bl).unwrap();
    assert_eq!(bl.st, St::Booted);
}

fn ledger(image: &[u8], piece: usize) -> Result<stream::Verified, stream::StreamError> {
    let mut l = stream::Ledger::new(SEALED, image.len() as u32)?;
    for (i, c) in image.chunks(piece).enumerate() {
        l.feed((i * piece) as u32, c)?;
    }
    l.finish()
}

#[test]
fn the_first_pass_checks_the_whole_file_before_anything_is_written() {
    let image = sealed_image(10_000);
    let v = ledger(&image, 1000).unwrap();
    assert_eq!(
        (v.size, v.crc32, v.block_count()),
        (image.len() as u32, crc32(&image), 3)
    );
    assert!(v.info.encrypted);
    // A plain image, a file cut short, bytes out of order, more than announced.
    assert_eq!(
        ledger(&zrhp_image(512), 4096).unwrap_err(),
        stream::StreamError::Gbl(GblError::NotSealed)
    );
    let mut l = stream::Ledger::new(SEALED, image.len() as u32).unwrap();
    l.feed(0, &image[..5000]).unwrap();
    assert_eq!(
        l.finish().unwrap_err(),
        stream::StreamError::Short {
            got: 5000,
            size: image.len() as u32
        }
    );
    assert_eq!(
        l.feed(4000, &image[4000..4100]).unwrap_err(),
        stream::StreamError::Offset {
            expected: 5000,
            got: 4000
        }
    );
    let mut l = stream::Ledger::new(SEALED, 100).unwrap();
    assert_eq!(
        l.feed(0, &image[..101]).unwrap_err(),
        stream::StreamError::TooLong { size: 100 }
    );
    assert!(stream::Ledger::new(SEALED, stream::MAX_FILE + 1).is_err());
}

/// The second pass: blocks released only once complete and checked.
fn replay(
    v: stream::Verified,
    image: &[u8],
    piece: usize,
) -> (Result<(), stream::StreamError>, Vec<u8>) {
    let mut r = stream::Replay::new(v);
    let mut out = Vec::new();
    for (i, c) in image.chunks(piece).enumerate() {
        let fed = r.feed((i * piece) as u32, c, &mut |b: &[u8]| {
            assert!(b.len() == stream::BLOCK || out.len() + b.len() == image.len());
            out.extend_from_slice(b);
            true
        });
        if let Err(e) = fed {
            return (Err(e), out);
        }
    }
    (r.finish(), out)
}

#[test]
fn the_second_pass_releases_only_blocks_of_the_checked_file() {
    let image = sealed_image(10_000);
    let v = ledger(&image, 4096).unwrap();
    let (r, out) = replay(v.clone(), &image, 1500);
    assert_eq!(r, Ok(()));
    assert_eq!(out, image);
    // A byte changed in the second block: the first block went, nothing of
    // the second.
    let mut other = image.clone();
    other[5000] ^= 0x40;
    let (r, out) = replay(v.clone(), &other, 4096);
    assert_eq!(r, Err(stream::StreamError::Block { index: 1 }));
    assert_eq!(out.len(), stream::BLOCK);
    // The last (partial) block changed: everything but it went.
    let mut other = image.clone();
    let n = other.len();
    other[n - 2] ^= 1;
    let (r, out) = replay(v.clone(), &other, 999);
    assert_eq!(r, Err(stream::StreamError::Block { index: 2 }));
    assert_eq!(out.len(), 2 * stream::BLOCK);
    // A transfer that is gone stops the pass.
    let mut r = stream::Replay::new(v);
    assert_eq!(r.feed(0, &image[..4096], &mut |_| false), Ok(false));
}

#[test]
fn a_sealed_image_streams_into_the_bootloader_block_by_block() {
    let image = sealed_image(30_000);
    let v = ledger(&image, 4096).unwrap();
    let mut r = stream::Replay::new(v);
    // The client's chunks, replayed into a queue the XMODEM source reads.
    let mut queue: VecDeque<u8> = VecDeque::new();
    for (i, c) in image.chunks(4096).enumerate() {
        r.feed((i * 4096) as u32, c, &mut |b: &[u8]| {
            queue.extend(b);
            true
        })
        .unwrap();
    }
    r.finish().unwrap();
    let mut bl = SimBl::new(Faults::default());
    bl.policy = SEALED;
    await_menu(&mut bl).unwrap();
    let mut src = |_: u32, buf: &mut [u8]| {
        for b in buf.iter_mut() {
            match queue.pop_front() {
                Some(x) => *b = x,
                None => return false,
            }
        }
        true
    };
    let up = upload(
        &mut bl,
        image.len() as u32,
        &mut src,
        &mut |_, _| {},
        &xmodem::Config::default(),
    )
    .unwrap();
    assert!(up.text.has(b"Serial upload complete"));
    assert_eq!(bl.image, padded(&image));
    run(&mut bl).unwrap();
}

fn unhex(s: &str) -> [u8; 32] {
    let mut d = [0u8; 32];
    for (i, b) in d.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
    }
    d
}

/// The allow-list: each entry for a board that exists, at a commit of a
/// CORS-open host, its digest well-formed; an install is taken only with
/// the pinned length and SHA-256, and only for the board's own images.
#[test]
fn pinned_images_are_taken_only_as_pinned() {
    use super::pinned::{self, PinError};
    for p in pinned::PINNED {
        assert!(crate::profile::by_id(p.board).is_some(), "{}: board {}", p.id, p.board);
        if p.online && pinned::VENDOR_HOSTS.iter().any(|h| p.url.starts_with(h)) {
            assert!(p.url.ends_with(".gbl"), "{}", p.url);
        } else if p.online {
            let commit = p.url.strip_prefix("https://raw.githubusercontent.com/").unwrap_or_else(|| panic!("{}", p.url)).split('/').nth(2);
            assert!(commit.is_some_and(|c| c.len() == 40 && c.bytes().all(|b| b.is_ascii_hexdigit())), "{}: not at a commit", p.url);
        } else {
            // A GitHub release asset: no CORS on github.com's redirect, so
            // the browser cannot read it; the owner downloads it.
            let rest = p.url.strip_prefix("https://github.com/").unwrap_or_else(|| panic!("{}", p.url));
            assert!(rest.split('/').nth(2) == Some("releases") && rest.split('/').nth(3) == Some("download"), "{}", p.url);
        }
        assert!(p.sha256.len() == 64 && p.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{}", p.id);
        assert!(p.size <= p.policy.max_file, "{}", p.id);
        assert_eq!(pinned::find(p.board, p.id), Ok(p));

        let mut d = unhex(p.sha256);
        assert_eq!(p.check(p.size, &d), Ok(()));
        assert_eq!(pinned::by_digest(p.board, &d), Some(p));
        assert_eq!(p.check(p.size + 1, &d), Err(PinError::Size { got: p.size + 1, pinned: p.size }));
        d[31] ^= 1;
        assert_eq!(p.check(p.size, &d), Err(PinError::Digest));
        assert_eq!(pinned::by_digest(p.board, &d), None);
        assert_eq!(pinned::find("thread-br", p.id), Err(PinError::Unknown));
    }
    let gw03 = pinned::find("eachen-zb-gw03", "sm011-ezsp-7.4.5.0").unwrap();
    assert!(gw03.policy.sealed && gw03.online);
    assert_eq!(gw03.file(), "ncp-uart-sw-7.4.5.0_115200.ota");
    assert_eq!(pinned::find("eachen-zb-gw03", "donglem-ezsp-7.4.5"), Err(PinError::Unknown));
    assert_eq!(pinned::find("dongle-m", "nope"), Err(PinError::Unknown));
    assert_eq!(pinned::for_board("slzb-06mg24").count(), 0);
}

/// The ZB-GW03's two radio revisions: V1.2's Gecko bootloader 1.3.x takes
/// only Tasmota's 6.7.8, V1.4's 1.9.x only CoolKit's 7.4.5; an unknown
/// version leaves both possible, a known one refuses the other's image.
#[test]
fn pinned_images_follow_the_radios_bootloader() {
    use super::pinned::{self, ANY, PinError};
    let coolkit = pinned::find("eachen-zb-gw03", "sm011-ezsp-7.4.5.0").unwrap();
    let tasmota = pinned::find("eachen-zb-gw03", "sm011-tasmota-6.7.8").unwrap();
    let v12 = pinned::parse_version("1.3.1");
    let v14 = pinned::parse_version("1.9.2");
    assert_eq!(v12, Some((1, 3, 1)));
    for bad in ["", "1.3", "1.3.1.0", "1.x.1", "1.300.1"] {
        assert_eq!(pinned::parse_version(bad), None, "{bad}");
    }
    assert_eq!([coolkit.fits(None), coolkit.fits(v12), coolkit.fits(v14)], [None, Some(false), Some(true)]);
    assert_eq!([tasmota.fits(None), tasmota.fits(v12), tasmota.fits(v14)], [None, Some(true), Some(false)]);
    // An open bootloader (2.0 or newer) holds no vendor key to count on:
    // only the open entry fits it, and it fits nothing else.
    let open = pinned::find("eachen-zb-gw03", "sm011-open-nerivec-8.2.2.0").unwrap();
    let v3 = Some((3, 2, 1));
    assert_eq!([coolkit.fits(v3), tasmota.fits(v3), open.fits(v3)], [Some(false), Some(false), Some(true)]);
    assert_eq!([open.fits(None), open.fits(v12), open.fits(v14)], [None, Some(false), Some(false)]);
    assert!(!open.online && !open.policy.sealed && open.policy.or_sealed);
    assert_eq!(coolkit.check_bootloader(v12), Err(PinError::Bootloader { needs: coolkit.needs }));
    assert_eq!(coolkit.check_bootloader(None), Ok(()));
    assert_eq!(tasmota.check_bootloader(v12), Ok(()));
    // The first entry is the one offered while the version is unknown.
    assert_eq!(pinned::for_board("eachen-zb-gw03").next(), Some(coolkit));
    let dongle = pinned::find("dongle-m", "donglem-ezsp-7.4.5").unwrap();
    assert_eq!((dongle.bootloader, dongle.fits(None), dongle.fits(v12)), (ANY, Some(true), Some(true)));
    // SONOFF's current NCP is the one the Dongle Max is offered.
    assert_eq!(pinned::for_board("dongle-m").next().map(|p| p.id), Some("donglem-ezsp-9.1.0"));
    for p in pinned::PINNED {
        assert_eq!(p.bootloader == ANY, p.needs.is_empty(), "{}", p.id);
    }
}

/// The pinned files themselves, kept out of the repository (no licence to
/// copy them): length, SHA-256 and the board's validator, then uploaded to
/// the simulated bootloader. Download each entry's URL into a directory,
/// files named as the URL's last part:
/// `HUB_PINNED_DIR=dir cargo test -p hub-core -- --ignored pinned_files --nocapture`.
#[test]
#[ignore]
fn pinned_files() {
    use sha2::{Digest, Sha256};
    let Ok(dir) = std::env::var("HUB_PINNED_DIR") else {
        return;
    };
    for p in super::pinned::PINNED {
        let path = std::format!("{dir}/{}", p.file());
        let g = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let d: [u8; 32] = Sha256::digest(&g).into();
        p.check(g.len() as u32, &d).unwrap_or_else(|e| panic!("{path}: {e}"));
        let info = parse(&g, p.policy).unwrap_or_else(|e| panic!("{path}: {e}"));
        assert_eq!(info.encrypted, p.policy.sealed, "{path}");
        // The oldest bootloader the entry names takes it.
        let (major, minor) = p.bootloader.0;
        if p.bootloader != super::pinned::ANY {
            assert_eq!(
                Takes::of(Some((major, minor, 0))).admits(&info),
                Ok(()),
                "{path}"
            );
        }
        let mut bl = SimBl::new(Faults::default());
        bl.policy = p.policy;
        flash(&mut bl, &g[..info.gbl_len as usize]).unwrap();
        assert!(bl.verified, "{path}");
        std::println!("{path}: {} B, {:?}, sealed {}", g.len(), info.kind(), info.encrypted);
    }
}
