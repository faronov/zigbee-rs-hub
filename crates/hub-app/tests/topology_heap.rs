//! Heap of a network map (`network/topology`) on a hub without PSRAM:
//! counted with this test binary's own allocator. One test: the counters
//! are the process's.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use hub_app::jobs;
use hub_app::topology::{self, Known, MGMT_LQI_REQ, MGMT_RTG_REQ, PER_DEVICE, ScanOpts};
use hub_coord::{CoordError, NetworkAdmin};
use serde_json::Value as J;

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static LARGEST: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(l.size(), Ordering::SeqCst) + l.size();
        PEAK.fetch_max(live, Ordering::SeqCst);
        LARGEST.fetch_max(l.size(), Ordering::SeqCst);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Ordering::SeqCst);
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static A: Counting = Counting;

const ROUTERS: u16 = 12;
const END_DEVICES: u16 = 21;

fn nwk(i: u16) -> u16 {
    0x1000 + i
}

/// Routers `0..ROUTERS` that all hear each other, two end devices each
/// (the last ones fewer); `neighbors` more made-up neighbours each.
struct Mesh {
    neighbors: u16,
}

impl Mesh {
    fn table(&self, me: u16) -> Vec<(u16, u8, u8)> {
        let routers = (0..ROUTERS).filter(|&r| nwk(r) != me).map(|r| (nwk(r), 1, 2));
        let r = me - 0x1000;
        let children = (0..END_DEVICES).filter(|e| e % ROUTERS == r).map(|e| (nwk(ROUTERS + e), 2, 1));
        let made_up = (0..self.neighbors).map(|k| (0x8000 + k, 2, 3));
        routers.chain(children).chain(made_up).collect()
    }
}

impl NetworkAdmin for Mesh {
    fn zdo_request(&self, to: u16, cluster: u16, zdp: &[u8], _: Duration) -> Result<Vec<u8>, CoordError> {
        let start = usize::from(zdp[1]);
        let mut out;
        if cluster == MGMT_LQI_REQ {
            let t = self.table(to);
            let page = &t[start.min(t.len())..(start + 20).min(t.len())];
            out = vec![0, t.len() as u8, start as u8, page.len() as u8];
            for &(n, ty, rel) in page {
                out.extend([0xDD; 8]);
                out.extend(u64::from(n).wrapping_mul(0x9E37_79B9).to_le_bytes());
                out.extend(n.to_le_bytes());
                out.extend([ty | 0x04 | (rel << 4), 0x02, 2, 200]);
            }
        } else if cluster == MGMT_RTG_REQ {
            let n = if start == 0 { 10 } else { 0 };
            out = vec![0, 10, start as u8, n];
            for k in 0..u16::from(n) {
                out.extend(nwk(ROUTERS + k).to_le_bytes());
                out.push(0);
                out.extend(nwk(k % ROUTERS).to_le_bytes());
            }
        } else {
            return Err(CoordError::Unsupported);
        }
        Ok(out)
    }
}

fn known() -> Vec<Known> {
    (0..ROUTERS + END_DEVICES)
        .map(|i| Known {
            ieee: u64::from(nwk(i)).wrapping_mul(0x9E37_79B9),
            nwk: Some(nwk(i)),
            id: format!("zb:{:016x}", u64::from(nwk(i)).wrapping_mul(0x9E37_79B9)),
            name: Some(format!("Device {i}")),
            router: i < ROUTERS,
            end_device: i >= ROUTERS,
            rx_on: Some(i < ROUTERS),
            entities: 0,
        })
        .collect()
}

/// The map's job on a hub that keeps no map (`kept_map_bytes` 0): the
/// scan and the requester's `job_result` frame; its peak heap, its largest
/// block and the frame.
fn map(mesh: &Mesh, known: &[Known]) -> (usize, usize, String) {
    let opts = ScanOpts { timeout: Duration::from_millis(1), ..ScanOpts::default() };
    let base = LIVE.load(Ordering::SeqCst);
    PEAK.store(base, Ordering::SeqCst);
    LARGEST.store(0, Ordering::SeqCst);
    let text = topology::scan(mesh, known, opts, 1.0, None, &mut |_, _| {}).unwrap();
    let frame = jobs::into_result_frame(7, jobs::TOPOLOGY, text).unwrap();
    (PEAK.load(Ordering::SeqCst) - base, LARGEST.load(Ordering::SeqCst), frame)
}

#[test]
fn a_network_map_takes_one_block_of_its_size_and_a_bounded_graph() {
    let known = known();
    // 33 devices (the lite edition's most): 12 routers in a mesh.
    let (peak, largest, frame) = map(&Mesh { neighbors: 0 }, &known);
    let v: J = serde_json::from_slice(frame.as_bytes()).unwrap();
    let r = &v["result"];
    let links = r["links"].as_array().unwrap().len();
    eprintln!("33 devices, {links} links: map frame {} B, peak {peak} B, largest block {largest} B", frame.len());
    assert_eq!((v["type"].as_str(), v["job"].as_u64(), v["kind"].as_str()), (Some("job_result"), Some(7), Some("topology")));
    assert_eq!(r["nodes"].as_array().unwrap().len(), usize::from(ROUTERS + END_DEVICES) + 1);
    assert_eq!(links, usize::from(ROUTERS * (ROUTERS - 1) + END_DEVICES));
    assert_eq!(r["routes"].as_array().unwrap().len(), usize::from(ROUTERS) * 10);
    assert!(!r["notes"].to_string().contains("left out"), "{}", r["notes"]);
    // The frame is the map's own block (no copy of it, no estimate past
    // it); the graph and the rest stay below the frame's size again.
    assert!(largest <= frame.len() + jobs::FRAME_ROOM, "{largest}");
    assert!(peak < 2 * frame.len(), "{peak}");

    // Routers that report hundreds of neighbours: the graph is bounded,
    // the map says what it left out.
    let (peak, _, frame) = map(&Mesh { neighbors: 200 }, &known);
    let v: J = serde_json::from_slice(frame.as_bytes()).unwrap();
    let max = PER_DEVICE * (known.len() + PER_DEVICE);
    assert_eq!(v["result"]["links"].as_array().unwrap().len(), max);
    let notes = v["result"]["notes"].to_string();
    assert!(notes.contains(&format!("links left out (at most {max})")), "{notes}");
    eprintln!("12 routers with 200 more neighbours each: map frame {} B, peak {peak} B", frame.len());
    assert!(peak < 2 * frame.len(), "{peak}");
}
