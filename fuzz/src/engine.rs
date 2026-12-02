//! The device engine (`hub-devices` `Hub`) with devices that finished their
//! interview, resolved against the example definitions (zdefc's golden
//! CBOR): a generic plug, Innr SP 120 (metering), a Tuya TRV (EF00 data
//! points), an Aqara motion sensor (`lumi` template, 0xFCC0) and a Philips
//! dimmer switch (manufacturer-specific frames).

use hub_coord::gp::{GpEvent, GpFrame, GpdId};
use hub_devices::device::Millis;
use hub_devices::model::{Definition, LayerSource};
use hub_devices::persist::DeviceSnapshot;
use hub_devices::resolve::MemoryCatalog;
use hub_devices::sim_device::{Sim, SimDevice};
use hub_devices::transport::{ApsDst, ApsIndication, MockTransport, Sent};
use hub_devices::zcl::{TypedValue, ZclType, ZclValue};
use hub_devices::zdo::LogicalType;
use hub_devices::{Hub, HubConfig};

/// Start of the clock (2026-11-19 12:00 UTC).
pub const T0: Millis = 1_795_089_600_000;

const GOLDEN: &[&[u8]] = &[
    include_bytes!("../../crates/zdefc/tests/golden/innr-sp120.cbor"),
    include_bytes!("../../crates/zdefc/tests/golden/tuya-ts0601-trv-me167.cbor"),
    include_bytes!("../../crates/zdefc/tests/golden/tuya-ts0601-th-sensor.cbor"),
    include_bytes!("../../crates/zdefc/tests/golden/aqara-rtcgq14lm-motion-p1.cbor"),
    include_bytes!("../../crates/zdefc/tests/golden/philips-rwl022-dimmer.cbor"),
    include_bytes!("../../crates/zdefc/tests/golden/philips-sml001-motion.cbor"),
    include_bytes!("../../crates/zdefc/tests/golden/efekta-co2-smart-monitor.cbor"),
    include_bytes!("../../crates/zdefc/tests/golden/gp-zigbee-rs-switch.cbor"),
    include_bytes!("../../crates/zdefc/tests/golden/gp-zigbee-rs-sensor.cbor"),
    include_bytes!("../../crates/zdefc/tests/golden/gp-enocean-ptm216z.cbor"),
];

fn bool_attr(d: SimDevice, cluster: u16, attr: u16) -> SimDevice {
    d.attr(
        1,
        cluster,
        attr,
        TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))),
    )
}

/// The simulated devices, by IEEE and NWK.
pub fn devices() -> Vec<SimDevice> {
    vec![
        bool_attr(
            SimDevice::new(
                0x00158d0000000001,
                0x1001,
                LogicalType::Router,
                true,
                0x100B,
            )
            .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0006], &[])
            .basic("ACME", "Plug", 0x01),
            0x0006,
            0x0000,
        ),
        bool_attr(
            SimDevice::new(
                0x00158d0000000002,
                0x1002,
                LogicalType::Router,
                true,
                0x1166,
            )
            .endpoint(
                1,
                0x0104,
                0x0051,
                &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0702, 0x0B04],
                &[0x0019],
            )
            .basic("innr", "SP 120", 0x01),
            0x0006,
            0x0000,
        ),
        SimDevice::new(
            0x00158d0000000003,
            0x1003,
            LogicalType::EndDevice,
            false,
            0x1002,
        )
        .endpoint(
            1,
            0x0104,
            0x0051,
            &[0x0000, 0x0004, 0x0005, 0xEF00],
            &[0x000A, 0x0019],
        )
        .basic("_TZE200_bvu2wnxz", "TS0601", 0x03),
        SimDevice::new(
            0x00158d0000000004,
            0x1004,
            LogicalType::EndDevice,
            false,
            0x115F,
        )
        .endpoint(
            1,
            0x0104,
            0x0107,
            &[0x0000, 0x0001, 0x0003, 0x0400, 0x0406, 0xFCC0],
            &[0x0019],
        )
        .basic("LUMI", "lumi.motion.ac02", 0x03),
        SimDevice::new(
            0x00158d0000000005,
            0x1005,
            LogicalType::EndDevice,
            false,
            0x100B,
        )
        .endpoint(
            1,
            0x0104,
            0x0820,
            &[0x0000, 0x0001, 0x0003, 0xFC00, 0x1000],
            &[0x0000, 0x0003, 0x0004, 0x0006, 0x0008, 0x0019],
        )
        .basic("Signify Netherlands B.V.", "RWL022", 0x03),
    ]
}

/// An engine with [`devices`] joined and interviewed.
pub struct Engine {
    pub hub: Hub<MockTransport>,
    pub sim: Sim,
    pub now: Millis,
}

/// What every engine starts from, made once per process: the loaded
/// definitions, and the snapshots of [`devices`] after their interview (an
/// engine restores them, as the hub does at start, instead of running five
/// interviews per input).
struct Template {
    defs: Vec<Definition>,
    snapshots: Vec<DeviceSnapshot>,
    sims: Vec<SimDevice>,
}

impl Template {
    fn build() -> Template {
        let defs: Vec<Definition> = GOLDEN
            .iter()
            .map(|c| {
                hub_devices::zdef_adapter::load_cbor(c, LayerSource::Catalog)
                    .expect("golden CBOR loads")
            })
            .collect();
        let mut e = Engine::with_defs(&defs);
        for d in devices() {
            let (ieee, nwk) = (d.ieee, d.nwk);
            e.sim.devices.push(d);
            e.hub.on_device_joined(ieee, nwk, e.now);
            e.settle();
        }
        let snapshots = e
            .sim
            .devices
            .iter()
            .map(|d| {
                e.hub
                    .snapshot_device(&hub_devices::hub::zigbee_id(d.ieee))
                    .expect("device joined")
            })
            .collect();
        Template {
            defs,
            snapshots,
            sims: e.sim.devices,
        }
    }
}

thread_local! {
    static TEMPLATE: Template = Template::build();
}

impl Engine {
    fn with_defs(defs: &[Definition]) -> Engine {
        let mut cat = MemoryCatalog::default();
        for d in defs {
            cat.insert(d.clone());
        }
        let hub = Hub::new(
            MockTransport::default(),
            HubConfig::default(),
            Box::new(cat),
        );
        Engine {
            hub,
            sim: Sim::default(),
            now: T0,
        }
    }

    /// The engine with the example definitions and no devices.
    pub fn empty() -> Engine {
        TEMPLATE.with(|t| Engine::with_defs(&t.defs))
    }

    /// [`Engine::empty`] with [`devices`] restored after their interview.
    pub fn new() -> Engine {
        TEMPLATE.with(|t| {
            let mut e = Engine::with_defs(&t.defs);
            for s in &t.snapshots {
                e.hub
                    .restore_device(s.clone(), None, e.now)
                    .expect("snapshot restores");
            }
            e.sim.devices = t.sims.clone();
            e.hub.transport.take();
            e
        })
    }

    /// Delivers the engine's traffic to the simulated devices and their
    /// answers back, a bounded number of rounds (a device can be made to
    /// talk for ever).
    pub fn settle(&mut self) {
        for _ in 0..64 {
            let sent = self.hub.transport.take();
            if sent.is_empty() {
                return;
            }
            let mut inds = Vec::new();
            for s in sent {
                if let Sent::Aps(req) = &s
                    && let ApsDst::Nwk(n) = req.dst
                    && let Some(d) = self.sim.devices.iter_mut().find(|d| d.nwk == n)
                {
                    inds.extend(d.answer(req));
                }
            }
            for i in inds {
                self.hub.on_aps_indication(i, self.now);
            }
        }
        self.hub.transport.take();
    }

    /// An indication from device `i` (by index; past the end: an unknown
    /// sender).
    pub fn indication(
        &self,
        i: usize,
        src_ep: u8,
        dst_ep: u8,
        profile: u16,
        cluster: u16,
        payload: Vec<u8>,
    ) -> ApsIndication {
        let (nwk, ieee) = match self.sim.devices.get(i) {
            Some(d) => (d.nwk, Some(d.ieee)),
            None => (0x7000 | i as u16, None),
        };
        ApsIndication {
            src_nwk: nwk,
            src_ieee: ieee,
            src_ep,
            dst_ep,
            group: None,
            profile,
            cluster,
            payload,
            lqi: 200,
            rssi: -60,
            last_hop: None,
            broadcast: false,
        }
    }

    /// A GP frame.
    pub fn gp_frame(
        &mut self,
        src_id: u32,
        origin: u8,
        device_id: u8,
        command_id: u8,
        payload: Vec<u8>,
    ) {
        let f = GpFrame {
            origin,
            result: 0,
            gpd_id: GpdId::SrcId(src_id),
            device_id,
            command_id,
            frame_counter: 1,
            security_level: 0,
            key_type: 0,
            flags: 0,
            proxy_nwk: 0xFFFF,
            gpp_gpd_link: 0,
            rssi: -60,
            lqi: 200,
            payload,
        };
        self.hub.on_gp_event(GpEvent::Frame(f), self.now);
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}
