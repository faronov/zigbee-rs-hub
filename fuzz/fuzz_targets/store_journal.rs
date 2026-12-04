//! The host store's journal on arbitrary flash (`hub-store` `journal`):
//! sectors with right or damaged headers, records of any type and payload
//! with right or damaged CRCs and commit bytes, torn tails, a ring of
//! `base` sectors that may extend into the rest; then open (recovery),
//! reads of every value, new records and values, compactions and opens
//! again. It must never panic or loop, and what an open reads, the next
//! open reads too. The LittleFS walk of the Dongle-M's `files` region
//! (`hub-store` `littlefs`) reads the same bytes.
#![no_main]

use arbitrary::Arbitrary;
use hub_store::crc::{Crc32c, crc32c};
use hub_store::state::Change;
use hub_store::{Flash, Journal, MemFlash};
use libfuzzer_sys::fuzz_target;

const SECTOR: u32 = 256;

#[derive(Arbitrary, Debug)]
struct Record {
    ty: u8,
    commit: Option<u8>,
    bad_crc: bool,
    payload: Vec<u8>,
}

#[derive(Arbitrary, Debug)]
struct Sector {
    header: Option<u32>,
    bad_header: bool,
    records: Vec<Record>,
    /// Raw bytes over the end of the sector's records (torn writes).
    tail: Vec<u8>,
}

#[derive(Arbitrary, Debug)]
enum Op {
    Put {
        key: u8,
        len: u16,
        fill: u8,
        always: bool,
    },
    Del(u8),
    Device(u8),
    Fc(u32),
    Compact,
    Reopen,
}

#[derive(Arbitrary, Debug)]
struct Input {
    base: u8,
    sectors: Vec<Sector>,
    raw: bool,
    bytes: Vec<u8>,
    ops: Vec<Op>,
}

fn sector_image(s: &Sector) -> Vec<u8> {
    let mut b = vec![0xFF; SECTOR as usize];
    if let Some(seq) = s.header {
        b[0..4].copy_from_slice(b"ZHJ1");
        b[4..8].copy_from_slice(&seq.to_le_bytes());
        let crc = crc32c(&b[0..12]) ^ u32::from(s.bad_header);
        b[12..16].copy_from_slice(&crc.to_le_bytes());
    }
    let mut at = 16;
    for r in &s.records {
        let len = r.payload.len().min(SECTOR as usize);
        let total = (8 + len + 3) & !3;
        if at + total > SECTOR as usize {
            break;
        }
        let p = &r.payload[..len];
        b[at..at + 2].copy_from_slice(&(len as u16).to_le_bytes());
        b[at + 2] = r.ty;
        b[at + 3] = r.commit.unwrap_or(0);
        b[at + 4..at + 4 + len].copy_from_slice(p);
        let mut c = Crc32c::new();
        c.update(&(len as u16).to_le_bytes());
        c.update_byte(r.ty);
        c.update(p);
        let crc = c.finish() ^ u32::from(r.bad_crc);
        b[at + 4 + len..at + 8 + len].copy_from_slice(&crc.to_le_bytes());
        at += total;
    }
    let n = s.tail.len().min(SECTOR as usize - at);
    b[at..at + n].copy_from_slice(&s.tail[..n]);
    b
}

fn image(input: &Input) -> Vec<u8> {
    let mut img = if input.raw {
        input.bytes.clone()
    } else {
        input
            .sectors
            .iter()
            .take(16)
            .flat_map(sector_image)
            .collect()
    };
    let sectors = (img.len() as u32).div_ceil(SECTOR).clamp(4, 16);
    img.resize((sectors * SECTOR) as usize, 0xFF);
    img
}

fn read_all(j: &Journal<MemFlash>) {
    let keys: Vec<String> = j.state().kv.keys().map(|k| k.to_string()).collect();
    for k in keys {
        let _ = j.kv_read(&k);
    }
    let _ = j.stats();
}

fn reopen(j: Journal<MemFlash>, base: u32) -> Journal<MemFlash> {
    let before = j.state().clone();
    let again =
        Journal::open_with_base(j.into_flash(), base).expect("a journal it opened opens again");
    assert_eq!(again.state(), &before, "the next open reads another state");
    again
}

fn littlefs(img: &[u8]) {
    let mut read = |block: u32, off: u32, buf: &mut [u8]| -> std::io::Result<()> {
        let at = block as usize * SECTOR as usize + off as usize;
        match img.get(at..at + buf.len()) {
            Some(b) => {
                buf.copy_from_slice(b);
                Ok(())
            }
            None => Err(std::io::ErrorKind::UnexpectedEof.into()),
        }
    };
    let _ = hub_store::littlefs::blocks_in_use(&mut read, SECTOR, img.len() as u32 / SECTOR);
}

fuzz_target!(|input: Input| {
    let img = image(&input);
    littlefs(&img);
    let sectors = img.len() as u32 / SECTOR;
    let base = u32::from(input.base).clamp(4, sectors);
    let mut flash = MemFlash::new(sectors, SECTOR);
    flash.write(0, &img).expect("image fits");
    let Ok(j) = Journal::open_with_base(flash, base) else {
        return;
    };
    read_all(&j);
    let mut j = reopen(j, base);
    for op in input.ops.into_iter().take(32) {
        let r = match op {
            Op::Put {
                key,
                len,
                fill,
                always,
            } => j.put(
                &format!("k{}", key % 8),
                &vec![fill; usize::from(len % 1200)],
                always,
            ),
            Op::Del(key) => j.commit(Change::KvDel(format!("k{}", key % 8))),
            Op::Device(d) => j.commit(Change::Device(hub_store::DeviceRecord {
                ieee: [d; 8],
                nwk: u16::from(d),
                capability: 0x80,
                flags: 0,
                last_seen: 1,
            })),
            Op::Fc(limit) => j.commit(Change::Fc(
                1,
                hub_store::FcRecord {
                    key_seq: 0,
                    limit,
                    generation: 1,
                },
            )),
            Op::Compact => j.compact(),
            Op::Reopen => {
                j = reopen(j, base);
                Ok(())
            }
        };
        // A full journal refuses; it still reads back what it holds.
        let _ = r;
        read_all(&j);
    }
    let _ = reopen(j, base);
});
