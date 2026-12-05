//! Self-description memory: a schema is read into one buffer checked
//! against its header before anything is kept, decoded without copying
//! it, and its fragment lives as long as a device holds it (shared by the
//! devices announcing it, dropped with the last of them).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::device::{InterviewStep, SchemaState};
use crate::hub::SchemaDecoder;
use crate::model::Definition;
use crate::testutil::sim::{Sim, SimDevice};
use crate::transport::ApsDst;
use crate::zcl::{TypedValue, ZclType, ZclValue};
use crate::zdef_adapter::ZdefSchemaDecoder;
use crate::zdo::LogicalType;

/// Counts the heap of the thread allocating (each test runs on its own
/// thread; the engine runs on the test's).
struct Counting;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn count(d: isize) {
    let _ = LIVE.try_with(|l| {
        let v = l.get() + d;
        l.set(v);
        let _ = PEAK.try_with(|p| p.set(p.get().max(v)));
    });
}

// `realloc` is the default one (allocate, copy, free): its peak counts both.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            count(l.size() as isize);
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            count(l.size() as isize);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        count(-(l.size() as isize));
    }
}

#[global_allocator]
static A: Counting = Counting;

fn live() -> isize {
    LIVE.with(Cell::get)
}

/// Runs `f`; what it allocated beyond what was live before, at most.
fn peak_of<R>(f: impl FnOnce() -> R) -> (R, isize) {
    let base = live();
    PEAK.with(|p| p.set(base));
    let r = f();
    (r, PEAK.with(Cell::get) - base)
}

/// The heap a hub holds: what dropping it frees.
fn held(hub: Hub<MockTransport>) -> isize {
    let before = live();
    drop(hub);
    before - live()
}

const M: Option<u16> = Some(0x6D6B);

/// The example's schema with `report_interval`'s maximum changed: a
/// version of the device's firmware.
fn version(k: u32) -> Vec<u8> {
    let src = std::fs::read_to_string(format!(
        "{}/../../definitions/examples/zigbee-rs-selfdesc-thermometer.yaml",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let src = src.replacen("max: 3600", &format!("max: {}", 3600 + k), 1);
    zdefc::compile_str(&src, zdefc::Format::Yaml, &zdefc::Options::default())
        .unwrap()
        .cbor
}

fn hash(cbor: &[u8]) -> Vec<u8> {
    use sha2::Digest;
    sha2::Sha256::digest(cbor)[..8].to_vec()
}

fn content_hash(cbor: &[u8]) -> String {
    use sha2::Digest;
    crate::expr::hex(&sha2::Sha256::digest(cbor))
}

fn ostr(b: &[u8]) -> TypedValue {
    TypedValue::new(ZclType::OCTET_STR, ZclValue::Octets(b.to_vec()))
}

/// The device serves `cbor` (deflated or not) in 48-byte chunks.
fn serve(dev: &mut SimDevice, cbor: &[u8], deflate: bool) {
    let blob = if deflate {
        miniz_oxide::deflate::compress_to_vec(cbor, 9)
    } else {
        cbor.to_vec()
    };
    dev.attrs.retain(|k, _| k.2 < 0x0100 || k.1 != 0xFC6B);
    let format = if deflate { 0x11 } else { 0x01 };
    dev.attrs.insert(
        (1, 0xFC6B, 0x0000, M),
        TypedValue::uint(ZclType::U8, format),
    );
    dev.attrs.insert((1, 0xFC6B, 0x0001, M), ostr(&hash(cbor)));
    dev.attrs.insert(
        (1, 0xFC6B, 0x0002, M),
        TypedValue::uint(ZclType::U16, blob.len() as u64),
    );
    dev.attrs
        .insert((1, 0xFC6B, 0x0003, M), TypedValue::uint(ZclType::U8, 48));
    for (i, c) in blob.chunks(48).enumerate() {
        dev.attrs.insert((1, 0xFC6B, 0x0100 + i as u16, M), ostr(c));
    }
}

fn thermometer(ieee: u64, nwk: u16, cbor: &[u8], deflate: bool) -> SimDevice {
    let mut dev = SimDevice::new(ieee, nwk, LogicalType::Router, true, 0x6D6B)
        .endpoint(
            1,
            0x0104,
            0x0302,
            &[0x0000, 0x0402, 0x0405, 0xFC6B, 0xFC6C],
            &[],
        )
        .basic("zigbee-rs", "zrs-thermo-1", 0x01)
        .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2000));
    serve(&mut dev, cbor, deflate);
    dev
}

const A1: u64 = 0x6d6b_0000_0000_0001;
const A2: u64 = 0x6d6b_0000_0000_0002;

fn id(ieee: u64) -> String {
    crate::hub::zigbee_id(ieee)
}

fn hub() -> Hub<MockTransport> {
    let mut hub = hub_with(&[]);
    hub.set_schema_decoder(Box::new(ZdefSchemaDecoder));
    hub
}

/// Joins (or rejoins) the device to the end of its interview.
fn join(hub: &mut Hub<MockTransport>, sim: &mut Sim, ieee: u64, now: u64) {
    sim.join(hub, ieee, now);
    hub.drain_events();
    sim.log = Vec::new();
}

fn fragment(hub: &Hub<MockTransport>, ieee: u64) -> Arc<Definition> {
    let d = hub.device(&id(ieee)).unwrap();
    assert_eq!(d.cold.schema.error, None);
    assert_eq!(d.cold.schema.blob.capacity(), 0, "no buffer kept");
    d.cold.schema.fragment.clone().expect("self-description")
}

/// From the device's own layer: the schema's entities.
fn self_described(hub: &Hub<MockTransport>, ieee: u64) -> bool {
    keys(hub, &id(ieee)).contains(&"1:report_interval".to_string())
}

#[test]
fn chunks_are_checked_against_the_header_before_they_are_kept() {
    let header = |length: u16, chunk: u8| SchemaState {
        length: Some(length),
        chunk_size: Some(chunk),
        ..Default::default()
    };
    for (length, chunk) in [(0, 48), (100, 0), (12 * 1024 + 1, 48), (257, 1)] {
        assert!(header(length, chunk).begin().is_err(), "{length}/{chunk}");
    }
    let mut s = header(100, 48);
    s.begin().unwrap();
    assert_eq!(s.blob.capacity(), 100);
    let data: Vec<u8> = (0..100).collect();
    // Out of order, short or long: nothing kept.
    assert!(s.push_chunk(1, &data[48..96]).is_err());
    assert!(s.push_chunk(0, &data[..47]).is_err());
    assert!(s.push_chunk(0, &data[..49]).is_err());
    assert!(s.blob.is_empty());
    assert_eq!(s.push_chunk(0, &data[..48]), Ok(false));
    assert_eq!(s.push_chunk(1, &data[48..96]), Ok(false));
    // The last one is what remains, not a full chunk.
    assert!(s.push_chunk(2, &data[96..]).is_ok_and(|done| done));
    assert_eq!(s.blob, data);
    assert_eq!(s.blob.capacity(), 100, "read into the buffer reserved");
    assert!(s.push_chunk(3, &[]).is_err(), "past the declared length");
    // Not begun: nothing kept.
    let mut s = header(100, 48);
    assert!(s.push_chunk(0, &data[..48]).is_err());
    assert_eq!(s.blob.capacity(), 0);
}

/// The blob read is the CBOR decoded: no copy of it. Assembling it
/// allocates the buffer the header reserved and nothing more.
#[test]
fn a_schema_is_decoded_from_the_one_buffer_it_was_read_into() {
    let cbor = version(0);
    let n = cbor.len() as isize;
    // Decoding alone. Kept: what decoding interns stays interned.
    let (_first, decoding) = peak_of(|| ZdefSchemaDecoder.decode(&cbor).unwrap());
    let mut s = SchemaState {
        format: Some(0x01),
        hash: Some(hash(&cbor)),
        length: Some(cbor.len() as u16),
        chunk_size: Some(48),
        ..Default::default()
    };
    let (_, reading) = peak_of(|| {
        s.begin().unwrap();
        for (i, c) in cbor.chunks(48).enumerate() {
            s.push_chunk(i as u16, c).unwrap();
        }
    });
    assert_eq!(reading, n, "one buffer of the declared length");
    let blob = std::mem::take(&mut s.blob);
    let (frag, decoded) = peak_of(|| {
        crate::hub::decode_schema(blob, false, &hash(&cbor), Some(&ZdefSchemaDecoder)).unwrap()
    });
    // The content hash's text is all it adds to decoding the blob it
    // holds (a copy of the blob would add `n`).
    assert!(
        decoded <= decoding + 128,
        "{decoded} > {decoding} + 128 (n {n})"
    );
    assert_eq!(frag.content_hash.as_deref().map(str::len), Some(64));
}

#[test]
fn schema_upgrades_do_not_accumulate_fragments() {
    let v: Vec<Vec<u8>> = (0..5).map(version).collect();
    let run = |versions: &[usize]| {
        let mut hub = hub();
        let mut sim = Sim::default();
        sim.devices
            .push(thermometer(A1, 0x7101, &v[versions[0]], true));
        join(&mut hub, &mut sim, A1, T0);
        for (k, &i) in versions.iter().enumerate().skip(1) {
            serve(sim.dev(A1), &v[i], true);
            join(&mut hub, &mut sim, A1, T0 + k as u64 * 60_000);
            let f = fragment(&hub, A1);
            assert_eq!(f.content_hash, Some(content_hash(&v[i])));
            assert!(self_described(&hub, A1));
            assert_eq!(hub.schema_cache.len(), 1, "only the device's schema");
        }
        hub
    };
    // Warm up what hubs share (interned texts).
    drop(run(&[1, 2, 3, 4, 0]));
    let one = held(run(&[0]));
    let upgraded = held(run(&[1, 2, 3, 4, 0]));
    let (frag, _) = peak_of(|| ZdefSchemaDecoder.decode(&v[0]).unwrap());
    let fragment_bytes = {
        let before = live();
        drop(frag);
        before - live()
    };
    // Four replaced versions kept would be four fragments.
    assert!(
        upgraded - one < fragment_bytes / 2,
        "after four upgrades the hub holds {upgraded} B, with one version {one} B (a fragment: {fragment_bytes} B)"
    );
}

#[test]
fn devices_share_a_schema_while_one_holds_it() {
    let cbor = version(0);
    let mut hub = hub();
    let mut sim = Sim::default();
    sim.devices.push(thermometer(A1, 0x7101, &cbor, true));
    sim.devices.push(thermometer(A2, 0x7102, &cbor, true));
    join(&mut hub, &mut sim, A1, T0);
    let chunk_reads = |sim: &Sim| {
        sim.aps()
            .iter()
            .filter(|r| r.cluster == 0xFC6B && r.payload.get(6) == Some(&0x01))
            .count()
    };
    join(&mut hub, &mut sim, A2, T0 + 1_000);
    let shared = fragment(&hub, A1);
    assert!(Arc::ptr_eq(&shared, &fragment(&hub, A2)));
    assert!(self_described(&hub, A2));
    assert_eq!(
        chunk_reads(&sim),
        0,
        "the second device's schema is not read"
    );
    assert_eq!(Arc::strong_count(&shared), 3, "two devices and this test");
    let cached = Arc::downgrade(&shared);
    drop(shared);
    // Restored from their records: one decode, one fragment.
    let snaps: Vec<_> = [A1, A2]
        .iter()
        .map(|&i| hub.snapshot_device(&id(i)).unwrap())
        .collect();
    struct Counted(Cell<usize>);
    impl SchemaDecoder for Counted {
        fn decode(&self, cbor: &[u8]) -> Result<Definition, String> {
            self.0.set(self.0.get() + 1);
            ZdefSchemaDecoder.decode(cbor)
        }
    }
    let dec = Counted(Cell::new(0));
    let mut restored = hub_with(&[]);
    for s in snaps {
        restored.restore_device(s, Some(&dec), T0 + 60_000).unwrap();
    }
    assert_eq!(dec.0.get(), 1);
    assert!(Arc::ptr_eq(
        &fragment(&restored, A1),
        &fragment(&restored, A2)
    ));
    assert!(self_described(&restored, A2));
    // Removed: the fragment goes with the last device holding it.
    hub.forget_device(&id(A1));
    assert!(cached.upgrade().is_some());
    assert_eq!(hub.schema_cache.len(), 1);
    hub.forget_device(&id(A2));
    assert!(cached.upgrade().is_none());
    assert!(hub.schema_cache.is_empty(), "no entry left for it");
}

/// Two devices of one schema reading it at the same time (both missed the
/// cache at the header): the second to finish takes the first's fragment,
/// it does not decode its own.
#[test]
fn devices_reading_one_schema_at_once_share_it() {
    struct Counted(Arc<AtomicUsize>);
    impl SchemaDecoder for Counted {
        fn decode(&self, cbor: &[u8]) -> Result<Definition, String> {
            self.0.fetch_add(1, Ordering::Relaxed);
            ZdefSchemaDecoder.decode(cbor)
        }
    }
    let cbor = version(0);
    let decodes = Arc::new(AtomicUsize::new(0));
    let mut hub = hub_with(&[]);
    hub.set_schema_decoder(Box::new(Counted(decodes.clone())));
    let mut sim = Sim::default();
    sim.devices.push(thermometer(A1, 0x7101, &cbor, true));
    sim.devices.push(thermometer(A2, 0x7102, &cbor, true));
    hub.on_device_joined(A1, 0x7101, T0);
    hub.on_device_joined(A2, 0x7102, T0);
    sim.run(&mut hub, T0);
    for nwk in [0x7101, 0x7102] {
        assert!(
            sim.aps().iter().any(|r| r.dst == ApsDst::Nwk(nwk)
                && r.cluster == 0xFC6B
                && r.payload.get(6) == Some(&0x01)),
            "{nwk:04x} read the chunks"
        );
    }
    assert!(Arc::ptr_eq(&fragment(&hub, A1), &fragment(&hub, A2)));
    assert_eq!(decodes.load(Ordering::Relaxed), 1);
    assert_eq!(hub.schema_cache.len(), 1);
    assert!(self_described(&hub, A1) && self_described(&hub, A2));
}

/// Joined, removed, the next device of the model joined: the hub holds
/// what it held with only that device.
#[test]
fn removed_devices_give_their_schema_back() {
    let v: Vec<Vec<u8>> = (0..3).map(version).collect();
    let run = |remove: bool| {
        let mut hub = hub();
        let mut sim = Sim::default();
        sim.devices.push(thermometer(A1, 0x7101, &v[1], true));
        sim.devices.push(thermometer(A2, 0x7102, &v[2], true));
        if remove {
            join(&mut hub, &mut sim, A1, T0);
            join(&mut hub, &mut sim, A2, T0 + 1_000);
            hub.forget_device(&id(A1));
            hub.forget_device(&id(A2));
            hub.drain_events();
            assert!(hub.schema_cache.is_empty());
        }
        serve(sim.dev(A1), &v[0], true);
        join(&mut hub, &mut sim, A1, T0 + 2_000);
        assert!(self_described(&hub, A1));
        hub
    };
    drop(run(true));
    let alone = held(run(false));
    let after = held(run(true));
    let (frag, _) = peak_of(|| ZdefSchemaDecoder.decode(&v[0]).unwrap());
    let fragment_bytes = {
        let before = live();
        drop(frag);
        before - live()
    };
    assert!(
        after - alone < fragment_bytes / 2,
        "{after} B after two devices left, {alone} B without them (a fragment: {fragment_bytes} B)"
    );
}

/// A device declaring more than the format allows: no chunk read, the
/// generic tier.
#[test]
fn an_oversized_schema_is_not_read() {
    let cbor = version(0);
    let mut hub = hub();
    let mut sim = Sim::default();
    let mut dev = thermometer(A1, 0x7101, &cbor, false);
    dev.attrs.insert(
        (1, 0xFC6B, 0x0002, M),
        TypedValue::uint(ZclType::U16, 12 * 1024 + 1),
    );
    sim.devices.push(dev);
    join(&mut hub, &mut sim, A1, T0);
    let d = hub.device(&id(A1)).unwrap();
    assert!(
        d.cold
            .schema
            .error
            .as_deref()
            .is_some_and(|e| e.contains("256 chunks")),
        "{:?}",
        d.cold.schema.error
    );
    assert_eq!(d.interview, InterviewStep::Done);
    assert!(keys(&hub, &id(A1)).contains(&"1:temperature".to_string()));
    assert!(!self_described(&hub, A1));
}

/// A chunk longer than the header says: rejected before it is kept, the
/// buffer freed, the generic tier.
#[test]
fn a_chunk_of_the_wrong_length_ends_the_read() {
    let cbor = version(0);
    let mut hub = hub();
    let mut sim = Sim::default();
    let mut dev = thermometer(A1, 0x7101, &cbor, false);
    dev.attrs
        .insert((1, 0xFC6B, 0x0101, M), ostr(&cbor[48..97]));
    sim.devices.push(dev);
    join(&mut hub, &mut sim, A1, T0);
    let d = hub.device(&id(A1)).unwrap();
    assert_eq!(
        d.cold.schema.error.as_deref(),
        Some("chunk 1 of 49 bytes, expected chunk 1 of 48")
    );
    assert_eq!(d.cold.schema.blob.capacity(), 0);
    assert!(d.cold.schema.fragment.is_none());
    assert_eq!(d.interview, InterviewStep::Done);
    assert!(keys(&hub, &id(A1)).contains(&"1:temperature".to_string()));
    assert!(!self_described(&hub, A1));
}

/// A device that stops answering in the middle of its schema: the read
/// times out, the buffer is freed, the device works on the generic tier.
#[test]
fn an_incomplete_schema_times_out_to_the_generic_tier() {
    let cbor = version(0);
    let mut hub = hub();
    let mut sim = Sim::default();
    let mut dev = thermometer(A1, 0x7101, &cbor, false);
    dev.silent_attrs.insert((0xFC6B, 0x0102));
    sim.devices.push(dev);
    join(&mut hub, &mut sim, A1, T0);
    let d = hub.device(&id(A1)).unwrap();
    assert_eq!(d.interview, InterviewStep::SchemaChunk(2));
    assert_eq!(d.cold.schema.blob.len(), 96);
    let mut now = T0;
    for _ in 0..10 {
        now += 10_000;
        hub.tick(now);
        sim.run(&mut hub, now);
    }
    let d = hub.device(&id(A1)).unwrap();
    assert_eq!(
        d.cold.schema.error.as_deref(),
        Some("schema read timed out")
    );
    assert_eq!(d.cold.schema.blob.capacity(), 0);
    assert_eq!(d.interview, InterviewStep::Done);
    assert!(keys(&hub, &id(A1)).contains(&"1:temperature".to_string()));
    assert!(!self_described(&hub, A1));
}
