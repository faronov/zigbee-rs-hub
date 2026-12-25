//! Compact device records (`hub_devices::record`): every stored record of
//! the analysis set (lab hubs, the repo's goldens, engine-made records of
//! common devices) round-trips losslessly and is several times smaller
//! than its JSON; the format is frozen (`records/compact.golden`); random
//! snapshots round-trip; damaged or random bytes give an error, never a
//! panic.
//!
//! `UPDATE_GOLDENS=1` writes the golden again (a format change needs a new
//! format version). `FUZZ_ITERS=n` runs the fuzz tests longer.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use hub_devices::device::{DeviceKind, Refused};
use hub_devices::fingerprint::{EndpointFp, Fingerprint, GpFingerprint};
use hub_devices::gp::types::{GpSinkRecord, GpdId};
use hub_devices::persist::{DeviceSnapshot, EntitySnap, GpPairing, GpSnap, ReportSnap, SchemaSnap};
use hub_devices::record::{self, FORMAT, MAGIC};
use hub_devices::reporting::ReportSetting;
use hub_devices::vecmap::VecMap;
use hub_devices::zcl::{ZclType, ZclValue};
use hub_devices::zdo::{LogicalType, NodeDescriptor};
use serde_json::{Value as J, json};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/records")
}

/// `(name, JSON bytes)` of every record, by name.
fn records() -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .map(|p| {
            (
                p.file_stem().unwrap().to_string_lossy().into_owned(),
                std::fs::read(&p).unwrap(),
            )
        })
        .collect();
    v.sort();
    assert_eq!(v.len(), 24);
    v
}

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

/// Each record: the JSON the hub wrote, read and written again the same;
/// its compact record decoded to the same snapshot and the same JSON; and
/// the encodings as frozen in the golden.
#[test]
fn every_record_round_trips_and_shrinks() {
    let mut golden =
        String::from("# record: JSON bytes -> compact bytes, then the compact record (format 1)\n");
    let (mut json_total, mut compact_total) = (0, 0);
    for (name, json) in records() {
        let s = DeviceSnapshot::from_bytes(&json).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(s.to_bytes(), json, "{name}: the JSON as the hub writes it");
        let c = record::encode(&s);
        assert_eq!(&c[..2], [MAGIC, FORMAT]);
        let back = record::decode(&c).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(back, s, "{name}");
        assert_eq!(back.to_bytes(), json, "{name}: the same JSON again");
        assert!(
            c.len() * 5 < json.len(),
            "{name}: {} B of {} B",
            c.len(),
            json.len()
        );
        let _ = writeln!(golden, "{name}: {} -> {}\n{}", json.len(), c.len(), hex(&c));
        json_total += json.len();
        compact_total += c.len();
    }
    let _ = writeln!(golden, "total: {json_total} -> {compact_total}");
    let path = dir().join("compact.golden");
    if std::env::var("UPDATE_GOLDENS").is_ok_and(|v| v == "1") {
        std::fs::write(&path, &golden).unwrap();
    }
    let want = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        want == golden,
        "the format changed (a new format version?); UPDATE_GOLDENS=1 to accept:\n{golden}"
    );
}

/// A deterministic generator (xorshift64*).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn bit(&mut self) -> bool {
        self.next() & 1 == 1
    }
    fn u8(&mut self) -> u8 {
        self.next() as u8
    }
    fn u16(&mut self) -> u16 {
        match self.below(4) {
            0 => self.below(16) as u16,
            1 => *[0x0000, 0x0006, 0x0402, 0xEF00, 0xFC7C, 0xFFFF]
                .get(self.below(6) as usize)
                .unwrap(),
            _ => self.next() as u16,
        }
    }
    fn u32(&mut self) -> u32 {
        if self.bit() {
            self.below(300) as u32
        } else {
            self.next() as u32
        }
    }
    fn opt<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> Option<T> {
        if self.bit() { Some(f(self)) } else { None }
    }
    fn vec<T>(&mut self, max: u64, mut f: impl FnMut(&mut Self) -> T) -> Vec<T> {
        (0..self.below(max + 1)).map(|_| f(self)).collect()
    }
    fn string(&mut self) -> String {
        const PARTS: [&str; 12] = [
            "",
            "a",
            ":",
            "-",
            "0402",
            "1",
            "/",
            ",",
            "Some(2.0)",
            "é",
            "0x20",
            "zb:",
        ];
        (0..self.below(6))
            .map(|_| PARTS[self.below(PARTS.len() as u64) as usize])
            .collect()
    }
    fn float(&mut self) -> f64 {
        match self.below(4) {
            0 => self.below(100) as f64 / 4.0,
            1 => -0.1,
            2 => f64::from_bits(self.next() >> 2),
            _ => 1e300,
        }
    }
    fn value(&mut self, depth: u8) -> ZclValue {
        match self.below(if depth == 0 { 10 } else { 12 }) {
            0 => ZclValue::NoData,
            1 => ZclValue::Bool(self.opt(Rng::bit)),
            2 => ZclValue::Uint(if self.bit() {
                self.below(300)
            } else {
                self.next()
            }),
            3 => ZclValue::Int(self.next() as i64 >> self.below(64)),
            4 => ZclValue::Float(self.float()),
            5 => ZclValue::Octets(self.vec(5, Rng::u8)),
            6 | 7 => ZclValue::String(self.string()),
            8 => ZclValue::Key(Box::new([self.u8(); 16])),
            9 => ZclValue::Uint(self.below(240)),
            10 => ZclValue::List(ZclType(self.u8()), self.vec(3, |r| r.value(depth - 1))),
            _ => ZclValue::Struct(self.vec(3, |r| (ZclType(r.u8()), r.value(depth - 1)))),
        }
    }
    fn json(&mut self, depth: u8) -> J {
        match self.below(if depth == 0 { 6 } else { 8 }) {
            0 => J::Null,
            1 => J::Bool(self.bit()),
            2 => json!(self.next() >> self.below(64)),
            3 => json!(-((self.next() >> 1) as i64) >> self.below(64)),
            4 => json!(self.float()),
            5 => J::String(self.string()),
            6 => J::Array(self.vec(3, |r| r.json(depth - 1))),
            _ => J::Object(
                self.vec(3, |r| (r.string(), r.json(depth - 1)))
                    .into_iter()
                    .collect(),
            ),
        }
    }
    fn gpd(&mut self) -> GpdId {
        if self.bit() {
            GpdId::SrcId(self.next() as u32)
        } else {
            GpdId::Ieee {
                ieee: self.next(),
                endpoint: self.u8(),
            }
        }
    }
    fn lt(&mut self) -> LogicalType {
        [
            LogicalType::Coordinator,
            LogicalType::Router,
            LogicalType::EndDevice,
            LogicalType::Unknown,
        ][self.below(4) as usize]
    }
    /// An op key: one the engine writes, or one close to it.
    fn op(&mut self) -> String {
        let ep = self.below(4);
        let c = self.u16();
        let mfr = if self.bit() {
            "-".to_string()
        } else {
            format!("{:04x}", self.u16())
        };
        match self.below(7) {
            0 => format!("bind:{ep}:{c:04x}"),
            1 => format!(
                "read:{ep}:{c:04x}:{mfr}:{}",
                self.vec(3, |r| format!("{:04x}", r.u16())).join(",")
            ),
            2 => {
                let recs = self.vec(3, |r| {
                    let change = r.opt(Rng::float);
                    format!(
                        "{:04x}/0x{:02X}/{}/{}/{change:?}",
                        r.u16(),
                        r.u8(),
                        r.u16(),
                        r.u16()
                    )
                });
                format!("report:{ep}:{c:04x}:{mfr}:{}", recs.join(","))
            }
            3 => format!("write:{ep}:{c:04x}:{mfr}:0010={:016x}", self.next()),
            4 => format!("cmd:{ep}:ef00:-:{:02x}", self.u8()),
            5 => format!("bind:{ep}:{c:04X}"),
            _ => self.string(),
        }
    }
    fn snapshot(&mut self) -> DeviceSnapshot {
        let kind = if self.below(4) == 0 {
            DeviceKind::Gp { gpd_id: self.gpd() }
        } else {
            DeviceKind::Zigbee {
                ieee: self.next(),
                nwk: self.u16(),
            }
        };
        let id = match (&kind, self.below(5)) {
            (_, 0) => self.string(),
            (DeviceKind::Zigbee { ieee, .. }, _) => format!("zb:{ieee:016x}"),
            (DeviceKind::Gp { gpd_id }, _) => gpd_id.device_id(),
        };
        let attrs = self.vec(12, |r| {
            let basic = r.bit();
            let (cl, at) = if basic {
                (
                    0,
                    *[0u16, 1, 4, 5, 6, 7, 0x4000]
                        .get(r.below(7) as usize)
                        .unwrap(),
                )
            } else {
                (r.u16(), r.u16())
            };
            (
                r.below(3) as u8,
                cl,
                at,
                r.opt(Rng::u16),
                r.bit(),
                r.opt(|r| r.value(2)),
            )
        });
        let node_desc = self.opt(|r| NodeDescriptor {
            logical_type: r.lt(),
            mac_capabilities: r.u8(),
            manufacturer_code: r.u16(),
            max_buffer_size: r.u8(),
            max_incoming_transfer: r.u16(),
            server_mask: r.u16(),
            max_outgoing_transfer: r.u16(),
        });
        let endpoints = self.vec(3, |r| EndpointFp {
            ep: r.u8(),
            profile: *[0x0104, 0xA1E0, 0xC05E, 0x0109]
                .get(r.below(4) as usize)
                .unwrap(),
            device_id: r.u16(),
            in_clusters: r.vec(9, Rng::u16),
            out_clusters: r.vec(4, Rng::u16),
        });
        let fp = Fingerprint {
            manufacturer_name: self.opt(Rng::string),
            model_id: self.opt(Rng::string),
            mfr_code: self.opt(Rng::u16),
            logical_type: self.opt(Rng::lt),
            power_source: self.opt(Rng::u8),
            rx_on_when_idle: self.opt(Rng::bit),
            mac_mains: self.opt(Rng::bit),
            app_version: self.opt(Rng::u32),
            stack_version: self.opt(Rng::u32),
            hw_version: self.opt(Rng::u32),
            zcl_version: self.opt(Rng::u32),
            date_code: self.opt(Rng::string),
            sw_build_id: self.opt(Rng::string),
            endpoints,
            self_description: self.opt(Rng::string),
            gp: self.opt(|r| {
                Box::new(GpFingerprint {
                    gpd_id: r.gpd(),
                    device_id: r.u8(),
                    manufacturer_id: r.opt(Rng::u16),
                    model_id: r.opt(Rng::u16),
                    commands: r.vec(4, Rng::u8),
                    server_clusters: r.vec(3, Rng::u16),
                    client_clusters: r.vec(3, Rng::u16),
                    switch_info: r.opt(|r| (r.u8(), r.u8())),
                    security_level: r.u8(),
                    rx_on_capability: r.bit(),
                })
            }),
        };
        let active_eps = if self.bit() {
            fp.endpoints.iter().map(|e| e.ep).collect()
        } else {
            self.vec(3, Rng::u8)
        };
        let uid_of = |r: &mut Rng, id: &str| {
            if r.bit() {
                format!("{id}:{}:{}", r.below(3), r.string())
            } else {
                r.string()
            }
        };
        DeviceSnapshot {
            v: 1,
            entities: self.vec(3, |r| EntitySnap {
                uid: uid_of(r, &id),
                name: r.opt(Rng::string),
                enabled: r.opt(Rng::bit),
            }),
            id,
            kind,
            fp,
            node_desc,
            active_eps,
            interviewed: self.bit(),
            interview_partial: self.bit(),
            attrs,
            user_name: self.opt(Rng::string),
            disabled: self.bit(),
            pinned: self.opt(Rng::string),
            options: self
                .vec(3, |r| (r.string(), r.json(2)))
                .into_iter()
                .collect::<VecMap<_, _>>(),
            configure_hash: self.opt(|r| {
                if r.bit() {
                    format!("{:016x}{:016x}", r.next(), r.next())
                } else {
                    r.string()
                }
            }),
            configure_done: self.vec(12, |r| (r.op(), r.bit())).into_iter().collect(),
            paired: if self.bit() { 0 } else { self.u32() },
            unreportable: self.vec(3, |r| (r.u8(), r.u16(), r.u16())),
            warnings: self.vec(2, Rng::string),
            gp: self.opt(|r| GpSnap {
                sink: r.opt(|r| GpSinkRecord {
                    gpd_id: r.gpd(),
                    device_id: r.u8(),
                    communication_mode: r.u8(),
                    group: r.u16(),
                    assigned_alias: r.u16(),
                    flags: r.u8(),
                    security_level: r.u8(),
                    key_type: r.u8(),
                    // Never written (read from an older hub's record only).
                    key: None,
                    frame_counter: r.next() as u32,
                    groupcast_radius: r.u8(),
                }),
                security_level: r.u8(),
                pairing: r.opt(|r| GpPairing(r.vec(90, Rng::u8))),
            }),
            schema: self.opt(|r| SchemaSnap {
                hash: r.vec(8, Rng::u8),
                cbor: r.vec(20, Rng::u8),
            }),
            reporting: self.vec(2, |r| ReportSnap {
                ep: r.u8(),
                cluster: r.u16(),
                attr: r.u16(),
                mfr: r.opt(Rng::u16),
                report: match r.below(3) {
                    0 => ReportSetting::Off,
                    1 => ReportSetting::Revert,
                    _ => ReportSetting::Config {
                        min: r.u16(),
                        max: r.u16(),
                        change: r.opt(Rng::float),
                    },
                },
            }),
            imported: if self.bit() { 0 } else { self.u8() },
            refused: self.vec(2, |r| Refused {
                id: r.string(),
                vendor: r.string(),
                model: r.string(),
                requires: r.vec(2, Rng::string),
                score: r.u32(),
                priority: r.next() as i32,
                shard: r.u8(),
                templates: r.u32(),
            }),
            refused_version: if self.bit() { 0 } else { self.next() },
            refused_checked: self.vec(3, Rng::u8),
            refused_recheck: self.bit(),
        }
    }
}

fn iters(default: u64) -> u64 {
    std::env::var("FUZZ_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Any snapshot comes back as it was (floats are generated without NaN:
/// a NaN is kept bit for bit, but is not equal to itself).
#[test]
fn random_snapshots_round_trip() {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for i in 0..iters(3000) {
        let s = r.snapshot();
        let c = record::encode(&s);
        match record::decode(&c) {
            Ok(back) => assert!(back == s, "case {i}:\n{s:?}\n{back:?}"),
            Err(e) => panic!("case {i}: {e}\n{s:?}"),
        }
    }
}

/// What a damaged or foreign value decodes to: an error, or a snapshot
/// whose record is stable (decode(encode(s)) encodes the same).
fn check(bytes: &[u8]) {
    if let Ok(s) = record::decode(bytes) {
        let c = record::encode(&s);
        let again = record::decode(&c).expect("a decoded snapshot encodes to a readable record");
        assert_eq!(record::encode(&again), c);
    }
}

/// Damaged records (bits flipped, bytes changed, inserted, removed,
/// truncated, parts repeated) never panic.
#[test]
fn damaged_records_never_panic() {
    let mut r = Rng(0xD1B5_4A32_D192_ED03);
    let good: Vec<Vec<u8>> = records()
        .iter()
        .map(|(_, j)| record::encode(&DeviceSnapshot::from_bytes(j).unwrap()))
        .collect();
    for _ in 0..iters(40_000) {
        let mut b = good[r.below(good.len() as u64) as usize].clone();
        for _ in 0..1 + r.below(4) {
            let at = r.below(b.len() as u64) as usize;
            match r.below(6) {
                0 => b[at] ^= 1 << r.below(8),
                1 => b[at] = r.u8(),
                2 => b.insert(at, r.u8()),
                3 if b.len() > 1 => {
                    b.remove(at);
                }
                4 => b.truncate(at),
                _ => {
                    let n = (r.below(8) as usize).min(b.len() - at);
                    let part = b[at..at + n].to_vec();
                    b.splice(at..at, part);
                }
            }
            if b.is_empty() {
                break;
            }
        }
        check(&b);
    }
}

/// Random bytes after the record's first two never panic.
#[test]
fn random_bytes_never_panic() {
    let mut r = Rng(0x0123_4567_89AB_CDEF);
    for _ in 0..iters(40_000) {
        let mut b = vec![MAGIC, FORMAT];
        let n = r.below(120);
        b.extend((0..n).map(|_| {
            if r.below(4) == 0 {
                r.u8() & 0x07
            } else {
                r.u8()
            }
        }));
        check(&b);
    }
    for b in [
        &[][..],
        &[MAGIC],
        &[MAGIC, FORMAT],
        &[MAGIC, 2, 0],
        b"{}",
        &[MAGIC, FORMAT, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F],
    ] {
        assert!(record::decode(b).is_err());
    }
}

/// Decode and encode time per record, JSON against compact (`cargo test
/// --release -p hub-devices --test compact_records -- --ignored
/// --nocapture`): the boot cost of N devices.
#[test]
#[ignore]
fn decode_cost() {
    let recs = records();
    let snaps: Vec<DeviceSnapshot> = recs
        .iter()
        .map(|(_, j)| DeviceSnapshot::from_bytes(j).unwrap())
        .collect();
    let compact: Vec<Vec<u8>> = snaps.iter().map(record::encode).collect();
    let rounds = iters(400) as u32;
    let time = |what: &str, f: &mut dyn FnMut()| {
        let t = std::time::Instant::now();
        for _ in 0..rounds {
            f();
        }
        let us = t.elapsed().as_secs_f64() * 1e6 / f64::from(rounds) / recs.len() as f64;
        println!("{what:<16} {us:7.2} µs/record");
    };
    time("JSON decode", &mut || {
        recs.iter()
            .for_each(|(_, j)| drop(std::hint::black_box(DeviceSnapshot::from_bytes(j))))
    });
    time("compact decode", &mut || {
        compact
            .iter()
            .for_each(|c| drop(std::hint::black_box(record::decode(c))))
    });
    time("JSON encode", &mut || {
        snaps
            .iter()
            .for_each(|s| drop(std::hint::black_box(s.to_bytes())))
    });
    time("compact encode", &mut || {
        snaps
            .iter()
            .for_each(|s| drop(std::hint::black_box(record::encode(s))))
    });
}
