//! [`ServerMessage::try_to_text`] on a heap that has no block for the
//! frame (the GW90-TI's abort after 143 h: `hub/system`'s text grew from
//! 2 KB to 4 KB on a fragmented no-PSRAM heap). This test binary's own
//! allocator refuses, on the test's thread, requests above a limit and
//! records the largest request.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use hub_devices::api::{ApiServer, ServerMessage};
use hub_devices::resolve::MemoryCatalog;
use hub_devices::transport::MockTransport;
use hub_devices::{Hub, HubConfig, HubEvent};
use serde_json::{Value as J, json};

struct Limited;

thread_local! {
    static LIMIT: Cell<usize> = const { Cell::new(usize::MAX) };
    static LARGEST: Cell<usize> = const { Cell::new(0) };
}

fn admit(size: usize) -> bool {
    let _ = LARGEST.try_with(|l| l.set(l.get().max(size)));
    LIMIT.try_with(|l| size <= l.get()).unwrap_or(true)
}

unsafe impl GlobalAlloc for Limited {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if admit(l.size()) {
            unsafe { System.alloc(l) }
        } else {
            std::ptr::null_mut()
        }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        if admit(new) {
            unsafe { System.realloc(p, l, new) }
        } else {
            std::ptr::null_mut()
        }
    }
}

#[global_allocator]
static A: Limited = Limited;

/// Runs `f` with requests above `limit` bytes refused; the largest request.
fn limited<R>(limit: usize, f: impl FnOnce() -> R) -> (R, usize) {
    LARGEST.with(|l| l.set(0));
    LIMIT.with(|l| l.set(limit));
    let r = f();
    LIMIT.with(|l| l.set(usize::MAX));
    (r, LARGEST.with(Cell::get))
}

/// A result about the size of a `hub/system` frame (2–3 KB).
fn system_like() -> ServerMessage {
    let mut sections = serde_json::Map::new();
    for s in 0..12 {
        let o: serde_json::Map<String, J> = (0..8)
            .map(|k| (format!("fact_{s}_{k}"), json!(format!("value \"{s}.{k}\""))))
            .collect();
        sections.insert(format!("section_{s}"), J::Object(o));
    }
    ServerMessage::ok(7, J::Object(sections))
}

#[test]
fn the_frame_takes_one_block_of_its_exact_size() {
    let m = system_like();
    let text = m.to_text();
    assert!(text.len() > 2048, "{} B", text.len());
    let (t, largest) = limited(usize::MAX, || m.try_to_text().unwrap());
    assert_eq!(t, text);
    assert_eq!(t.capacity(), text.len());
    assert_eq!(largest, text.len());
    // So does `to_text`, every reply's text (a growing buffer took 4 KB
    // for this frame).
    let (t, largest) = limited(usize::MAX, || m.to_text());
    assert_eq!((t.capacity(), largest), (text.len(), text.len()));
}

/// A result without a block for its text is answered `no_space`, not
/// aborted: whichever way its text is taken.
#[test]
fn a_result_without_a_block_is_answered_no_space() {
    let m = system_like();
    for text in [
        limited(1024, || m.to_text()).0,
        limited(1024, || m.clone().into_text()).0,
    ] {
        let v: J = serde_json::from_str(&text).unwrap();
        assert_eq!(
            (v["id"].as_u64(), v["success"].as_bool()),
            (Some(7), Some(false)),
            "{v}"
        );
        assert_eq!(v["error"]["code"], "no_space", "{v}");
    }
}

#[test]
fn no_block_for_the_frame_is_none_not_an_abort() {
    let m = system_like();
    let (t, _) = limited(1024, || m.try_to_text());
    assert_eq!(t, None);
    let pre = ServerMessage::Text(m.to_text());
    let (t, _) = limited(1024, || pre.try_to_text());
    assert_eq!(t, None);
    // A small frame still fits.
    let small = ServerMessage::ok(8, json!({"ok": true}));
    let (t, _) = limited(1024, || small.try_to_text());
    assert_eq!(t.as_deref(), Some(small.to_text().as_str()));
}

#[test]
fn a_device_update_without_room_for_its_frame_refuses_only_its_subscriber() {
    let mut hub = Hub::new(
        MockTransport::default(),
        HubConfig::default(),
        Box::new(MemoryCatalog::default()),
    );
    hub.on_device_joined(1, 2, 0);
    let id = hub.devices().next().unwrap().id.clone();
    // Escaping makes the frame much larger than any allocation for the record.
    hub.device_mut(&id).unwrap().user_name = Some("\n".repeat(900));
    let mut api = ApiServer::new("hub", "t");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type":"auth","token":"t"}"#, 0);
    api.handle_text(
        &mut hub,
        s,
        r#"{"id":1,"type":"subscribe","topics":["devices"]}"#,
        0,
    );
    let (other, _) = api.connect();
    api.handle_text(&mut hub, other, r#"{"type":"auth","token":"t"}"#, 0);
    let event = HubEvent::DeviceUpdated(id);
    let expected = api.pump_events(&mut hub, vec![event.clone()]);
    let size = expected[0].1.len();
    let (sent, largest) = limited(size, || api.pump_events(&mut hub, vec![event.clone()]));
    assert_eq!(largest, size);
    assert_eq!(sent[0].1.len(), size);
    let (refused, _) = limited(size - 1, || {
        api.pump_to(&mut hub, vec![event.clone()], &mut |_, _| panic!())
    });
    assert_eq!(refused, [s]);
    api.hold(s);
    assert!(api.pump_events(&mut hub, vec![event]).is_empty());
    let (caught_up, _) = limited(size - 1, || api.owed_to(&mut hub, s, &mut |_, _| panic!()));
    assert_eq!(caught_up, Some(false));
}
