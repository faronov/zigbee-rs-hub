//! `--sim-ota`: a simulated device with an OTA client on the simulated
//! NCP, for trying the OTA tab and the API without hardware.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hub_ncp::sim::{SimAps, SimNcp, indication};
use hub_ota::sim::SimClient;

/// `--sim-ota`: a device (NWK 0x4F01) joins the simulated network with an
/// OTA client (manufacturer 0x6D6B, image type 0x0102, version
/// 0x00010000), queries once, and answers the hub from then on.
pub fn start(sim: &SimNcp) {
    const NWK: u16 = 0x4F01;
    const IEEE: u64 = 0x6D6B_0000_0000_4F01;
    let client = Arc::new(Mutex::new(SimClient::new(0x6D6B, 0x0102, 0x0001_0000)));
    let c = client.clone();
    let t0 = Instant::now();
    sim.set_aps_hook(Box::new(move |a: &SimAps<'_>| {
        if a.dst != NWK || a.cluster != hub_ota::server::CLUSTER {
            return Vec::new();
        }
        let now = t0.elapsed().as_millis() as u64;
        let frames = c.lock().unwrap().on_zcl(a.asdu, now);
        frames
            .into_iter()
            .map(|f| {
                indication(
                    NWK,
                    IEEE,
                    a.dst_ep,
                    a.src_ep,
                    0x0104,
                    hub_ota::server::CLUSTER,
                    &f,
                )
            })
            .collect()
    }));
    let joined = hub_ncp::zrhp::msg::network::EvtDeviceJoined {
        nwk: NWK,
        ieee: hub_ncp::zrhp::types::Ieee::from_u64(IEEE),
        parent_nwk: 0,
        join_type: 0,
        capability: 0x8E,
        decision: 0,
    };
    let sim = sim.clone();
    std::thread::Builder::new()
        .name("sim-ota".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            sim.inject_event(hub_ncp::zrhp::msg::ids::EVT_DEVICE_JOINED, hub_ncp::driver::encode_body(&joined).unwrap());
            std::thread::sleep(Duration::from_secs(2));
            let q = hub_ota::sim::frame(client.lock().unwrap().query());
            sim.inject_event(hub_ncp::zrhp::msg::ids::EVT_APS_DATA_INDICATION, indication(NWK, IEEE, 1, 1, 0x0104, hub_ota::server::CLUSTER, &q));
            log::info!("sim-ota: device 0x{NWK:04X} (zb:{IEEE:016x}) joined, OTA client 0x6D6B/0x0102 at 0x00010000");
            // WAIT_FOR_DATA delays.
            loop {
                std::thread::sleep(Duration::from_millis(100));
                let now = t0.elapsed().as_millis() as u64;
                for f in client.lock().unwrap().tick_zcl(now) {
                    sim.inject_event(hub_ncp::zrhp::msg::ids::EVT_APS_DATA_INDICATION, indication(NWK, IEEE, 1, 1, 0x0104, hub_ota::server::CLUSTER, &f));
                }
            }
        })
        .expect("sim-ota thread");
}
