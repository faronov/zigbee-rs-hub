//! Zigbee OTA files and the OTA server (`hub-ota`): the upgrade file header,
//! the streaming sub-element walker (fed in the chunks the input chooses)
//! and the whole-file check, as an upload or a stream goes through them; the
//! client commands of devices (Query Next Image, Image Block/Page, Upgrade
//! End, any other command ID) against a server offering one image. Nothing
//! may panic.
#![no_main]

use arbitrary::Arbitrary;
use hub_ota::file::{self, Header, Walker};
use hub_ota::images::{Fetch, Images, Offer};
use hub_ota::server::{Command, Device, Millis, Server, Settings};
use libfuzzer_sys::fuzz_target;

const MFR: u16 = 0x6D6B;
const TYPE: u16 = 0x0102;
const T0: Millis = 1_795_230_000_000;

struct One {
    offer: Offer,
    file: Vec<u8>,
}

impl Images for One {
    fn offers(&self) -> Vec<Offer> {
        vec![self.offer.clone()]
    }
    fn read(&mut self, id: u32, offset: u32, buf: &mut [u8], _: Millis) -> Fetch {
        let o = offset as usize;
        match self.file.get(o..o + buf.len()) {
            Some(b) if id == self.offer.id => {
                buf.copy_from_slice(b);
                Fetch::Ready
            }
            _ => Fetch::Gone,
        }
    }
}

#[derive(Arbitrary, Debug)]
enum Op {
    Command {
        dev: bool,
        ep: u8,
        tsn: u8,
        cmd: u8,
        default_rsp: bool,
        payload: Vec<u8>,
    },
    Start {
        dev: bool,
        force: bool,
    },
    Poll(u16),
}

#[derive(Arbitrary, Debug)]
struct Input {
    /// An OTA file, in chunks.
    chunks: Vec<Vec<u8>>,
    ops: Vec<Op>,
}

fn walk(chunks: &[Vec<u8>]) {
    let all: Vec<u8> = chunks.concat();
    let _ = Header::parse(&all).map(|h| (h.label(), h.encode(), h.hardware_matches(Some(1))));
    let _ = file::find_magic(&all);
    let whole = file::check(&all);
    let mut w = Walker::new(all.len() as u32);
    for c in chunks {
        w.feed(c);
        let _ = (w.header(), w.error());
    }
    let parts = w.finish();
    assert_eq!(parts.is_ok(), whole.is_ok(), "chunking changes the verdict");
}

fuzz_target!(|input: Input| {
    walk(&input.chunks);

    let image = file::build(MFR, TYPE, 0x0002_0000, "fuzz", &[0x5A; 300], None);
    let header = Header::parse(&image).expect("a built file parses");
    let mut images = One {
        offer: Offer {
            id: 1,
            header,
            size: image.len() as u32,
            min_file_version: None,
            max_file_version: None,
            name: "fuzz.ota".into(),
            streamed: false,
        },
        file: image,
    };
    let devs = [
        Device {
            id: "zb:00158d0000000001".into(),
            ieee: 0x00158d0000000001,
            sleepy: false,
        },
        Device {
            id: "zb:00158d0000000002".into(),
            ieee: 0x00158d0000000002,
            sleepy: true,
        },
    ];
    let mut srv = Server::new(Settings {
        blocks_per_s: 0,
        ..Settings::default()
    });
    let mut now = T0;
    let ieee = |id: &str| devs.iter().find(|d| d.id == id).map(|d| d.ieee);
    for op in input.ops.into_iter().take(64) {
        match op {
            Op::Command {
                dev,
                ep,
                tsn,
                cmd,
                default_rsp,
                payload,
            } => {
                let c = Command {
                    ep,
                    tsn,
                    cmd,
                    payload: &payload,
                    default_rsp,
                };
                let _ = srv.on_command(&devs[usize::from(dev)], &c, &mut images, now);
            }
            Op::Start { dev, force } => {
                let _ = srv.start(
                    &devs[usize::from(dev)],
                    Some(1),
                    Some(1),
                    force,
                    &images,
                    now,
                );
            }
            Op::Poll(ms) => {
                now += Millis::from(ms);
                let _ = srv.poll(&mut images, &ieee, now);
            }
        }
    }
    for d in &devs {
        let _ = srv.record(&d.id, d.ieee, &images, now, |_| {});
    }
});
