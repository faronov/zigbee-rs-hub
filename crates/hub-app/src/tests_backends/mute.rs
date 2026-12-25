//! A trigger's `x-mute` on a busy hub: its time runs between the frames'
//! reception, on every backend.

use super::*;

const STYRBAR: u64 = 0x5A52_5300_0000_1001;
const UID: &str = "zb:5a52530000001001:1:action";

/// Holds the app thread until told to go on.
struct Hold(Arc<AtomicBool>, Receiver<()>);

impl crate::RequestHook for Hold {
    fn prefix(&self) -> &'static str {
        "test/"
    }
    fn request(&mut self, _: &str, _: &J) -> Result<J, hub_devices::hub::ApiError> {
        self.0.store(true, Ordering::SeqCst);
        let _ = self.1.recv_timeout(T * 3);
        Ok(json!(true))
    }
}

/// An `on` received 0.9 s after the command that mutes one for 0.7 s
/// fires, though the hub got to both frames at once; one received right
/// after it does not.
#[test]
fn a_busy_hub_mutes_by_when_the_frames_were_received() {
    let src = include_str!("../../../hub-devices/src/scenarios/fixtures/ikea-styrbar.yaml");
    let def = zdefc::compile_str(src, zdefc::Format::Yaml, &zdefc::Options::default()).unwrap();
    let cbor = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, def.cbor);
    let dev = SimDevice::new(STYRBAR, 0x5B01, LogicalType::EndDevice, false, 0x117C)
        .endpoint(1, 0x0104, 0x0820, &[0x0000, 0x0001, 0x0003], &[0x0003, 0x0005, 0x0006, 0x0008])
        .basic("IKEA of Sweden", "Remote Control N2", 3);
    let opens = |tsn: u8| dev.ind(1, 0x0104, 0x0005, vec![0x15, 0x7C, 0x11, tsn, 0x09, 0, 0]);
    let on_off = |tsn: u8, cmd: u8| dev.ind(1, 0x0104, 0x0006, vec![0x11, tsn, cmd]);
    for &kind in ALL {
        let mut rig = Rig::new(kind, true);
        rig.devices(vec![dev.clone()], Arc::new(Mutex::new(Vec::new())));
        let (sid, rx) = session(&rig.app);
        ok(&call(&rig.app, sid, &rx, 1, json!({"type": "definitions/upload", "cbor": cbor})));
        rig.link.join(dev.ieee, dev.nwk);
        wait(&format!("{kind:?}: interviewed"), || {
            let d = call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": "zb:5a52530000001001"}));
            d["result"]["interview"] == "complete"
        });
        let (esid, erx) = session(&rig.app);
        ok(&call(&rig.app, esid, &erx, 1, json!({"type": "subscribe", "topics": ["events"]})));
        let held = Arc::new(AtomicBool::new(false));
        let (go, wait_go) = std::sync::mpsc::channel();
        rig.app.add_hook(Box::new(Hold(held.clone(), wait_go)));
        rig.app.text(sid, json!({"id": 3, "type": "test/hold"}).to_string());
        wait("the app thread is held", || held.load(Ordering::SeqCst));
        rig.link.indicate(&opens(0x51));
        rig.link.indicate(&on_off(0x52, 0x01));
        rig.link.indicate(&on_off(0x53, 0x00));
        rig.link.indicate(&opens(0x54));
        thread::sleep(Duration::from_millis(900));
        rig.link.indicate(&on_off(0x55, 0x01));
        thread::sleep(Duration::from_millis(100));
        go.send(()).unwrap();
        assert_eq!(next_event(&erx, UID), "off", "{kind:?}: the first on is muted");
        assert_eq!(next_event(&erx, UID), "on", "{kind:?}");
        rig.finish();
    }
}
