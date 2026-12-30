//! `--sim-demo`: the ten devices of a demo home behind the simulated NCP,
//! of well-known models, each with its own signal level and plausible
//! values, for screenshots (`tools/screenshots.py`) and trying a client.
//! They answer and act as `simdev_z2m`'s; the climate sensor and the plug
//! report every 20 s, the others every 2 minutes, when the two remotes send
//! a button press each.

use std::thread;
use std::time::{Duration, Instant};

use hub_devices::sim_device::SimDevice;
use hub_devices::transport::ApsIndication;
use hub_devices::zcl::{FrameType, TypedValue, ZclType, ZclValue};
use hub_devices::zdo::LogicalType::{self, EndDevice, Router};
use hub_ncp::lifecycle::Hub;
use hub_ncp::sim::SimNcp;

use crate::simdev_z2m::{answers, command, inject, join, spawn};

/// Short address, LQI, RSSI.
const SIGNAL: [(u16, u8, i8); 10] = [
    (0x1001, 236, -46),
    (0x1002, 178, -61),
    (0x1003, 212, -53),
    (0x1004, 122, -72),
    (0x1005, 187, -59),
    (0x1006, 143, -67),
    (0x1007, 62, -86),
    (0x1008, 168, -63),
    (0x1009, 104, -76),
    (0x100a, 196, -57),
];

fn uint(ty: ZclType, v: u64) -> TypedValue {
    TypedValue::uint(ty, v)
}
fn int(v: i64) -> TypedValue {
    TypedValue::int(ZclType::I16, v)
}
fn on(v: bool) -> TypedValue {
    TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(v)))
}

/// A battery device (Power Configuration, `percent` left).
fn battery(ieee: u64, nwk: u16, mfr: u16, dev: u16, inc: &[u16], out: &[u16]) -> SimDevice {
    SimDevice::new(ieee, nwk, EndDevice, false, mfr).endpoint(1, 0x0104, dev, inc, out)
}
fn level(d: SimDevice, decivolts: u64, percent: u64) -> SimDevice {
    d.attr(1, 0x0001, 0x0020, uint(ZclType::U8, decivolts))
        .attr(1, 0x0001, 0x0021, uint(ZclType::U8, percent * 2))
}
fn mains(ieee: u64, nwk: u16, mfr: u16, ep: u8, dev: u16, inc: &[u16]) -> SimDevice {
    let ty: LogicalType = Router;
    SimDevice::new(ieee, nwk, ty, true, mfr)
        .endpoint(ep, 0x0104, dev, inc, &[0x0019])
        .attr(ep, 0x0006, 0x0000, on(true))
}

/// Aqara's own cluster and manufacturer code.
const AQARA: (u16, u16) = (0xFCC0, 0x115F);

/// Aqara's heartbeat (0xFCC0/0x00F7): the battery's voltage and the chip's
/// temperature.
fn heartbeat(d: &SimDevice, millivolts: u16) -> ApsIndication {
    let [lo, hi] = millivolts.to_le_bytes();
    let tlv = vec![0x01, 0x21, lo, hi, 0x03, 0x28, 22];
    let v = TypedValue::new(ZclType::OCTET_STR, ZclValue::Octets(tlv));
    d.report(1, AQARA.0, Some(AQARA.1), &[(0x00F7, v)])
}

/// Motion seen, at `lux` (0xFCC0/0x0112).
fn motion_seen(d: &SimDevice, lux: u64) -> ApsIndication {
    let v = uint(ZclType::U32, 0x1_0000 + lux);
    d.report(1, AQARA.0, Some(AQARA.1), &[(0x0112, v)])
}

/// IAS Zone Status Change Notification: closed.
fn closed(d: &SimDevice) -> ApsIndication {
    let status = vec![0, 0, 0, 0, 0, 0];
    d.zcl(1, 0x0500, FrameType::Cluster, None, 1, 0, status)
}

fn devices() -> Vec<SimDevice> {
    let bulb = mains(
        0x0ae2_14ff_fe10_0001,
        0x1001,
        0x117C,
        1,
        0x010C,
        &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0300],
    )
    .basic("IKEA of Sweden", "TRADFRI bulb E27 WS opal 980lm", 1)
    .attr(1, 0x0008, 0x0000, uint(ZclType::U8, 178))
    .attr(1, 0x0300, 0x0007, uint(ZclType::U16, 370))
    .attr(1, 0x0300, 0x0008, uint(ZclType::ENUM8, 2))
    .attr(1, 0x0300, 0x400A, uint(ZclType::MAP16, 0x0010))
    .attr(1, 0x0300, 0x400B, uint(ZclType::U16, 250))
    .attr(1, 0x0300, 0x400C, uint(ZclType::U16, 454));
    let remote = level(
        battery(
            0x0ae2_14ff_fe10_0002,
            0x1002,
            0x117C,
            0x0820,
            &[0x0000, 0x0001, 0x0003, 0x1000],
            &[0x0003, 0x0004, 0x0006, 0x0008, 0x1000],
        )
        .basic("IKEA of Sweden", "Remote Control N2", 3),
        29,
        87,
    );
    let outlet = mains(
        0x0ae2_14ff_fe10_0003,
        0x1003,
        0x117C,
        1,
        0x010A,
        &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006],
    )
    .basic("IKEA of Sweden", "TRADFRI control outlet", 1)
    .attr(1, 0x0006, 0x0000, on(false));
    let blind = level(
        SimDevice::new(0x0ae2_14ff_fe10_0004, 0x1004, EndDevice, false, 0x117C)
            .endpoint(
                1,
                0x0104,
                0x0202,
                &[0x0000, 0x0001, 0x0003, 0x0004, 0x0005, 0x0102],
                &[0x0019],
            )
            .basic("IKEA of Sweden", "FYRTUR block-out roller blind", 3)
            .attr(1, 0x0102, 0x0000, uint(ZclType::ENUM8, 0))
            .attr(1, 0x0102, 0x0007, uint(ZclType::MAP8, 0x0B))
            .attr(1, 0x0102, 0x0008, uint(ZclType::U8, 35)),
        74,
        68,
    );
    let climate = level(
        battery(
            0x0a4b_12ff_fe20_0001,
            0x1005,
            0x1286,
            0x0302,
            &[0x0000, 0x0001, 0x0003, 0x0020, 0x0402, 0x0405, 0xFC11],
            &[0x0019],
        )
        .basic("SONOFF", "SNZB-02D", 3)
        .attr(1, 0x0402, 0x0000, int(2160))
        .attr(1, 0x0405, 0x0000, uint(ZclType::U16, 4620))
        .attr(1, 0xFC11, 0x0003, int(2700))
        .attr(1, 0xFC11, 0x0004, int(1900))
        .attr(1, 0xFC11, 0x0005, uint(ZclType::U16, 4000))
        .attr(1, 0xFC11, 0x0006, uint(ZclType::U16, 6000))
        .attr(1, 0xFC11, 0x0007, uint(ZclType::U16, 0))
        .attr(1, 0xFC11, 0x2003, int(0))
        .attr(1, 0xFC11, 0x2004, int(0)),
        30,
        94,
    );
    let button = level(
        battery(
            0x0a4b_12ff_fe20_0002,
            0x1006,
            0x1286,
            0x0000,
            &[0x0000, 0x0001, 0x0003, 0x0020],
            &[0x0003, 0x0006, 0x0019],
        )
        .basic("eWeLink", "SNZB-01P", 3),
        30,
        100,
    );
    let door = battery(
        0x0a15_8d00_0130_0001,
        0x1007,
        0x115F,
        0x0402,
        &[0x0000, 0x0003, 0x0500, AQARA.0],
        &[0x0003],
    )
    .basic("LUMI", "lumi.magnet.acn001", 3)
    .attr(1, 0x0500, 0x0000, uint(ZclType::ENUM8, 0))
    .attr(1, 0x0500, 0x0001, uint(ZclType::ENUM16, 0x0015))
    .attr(1, 0x0500, 0x0002, uint(ZclType::MAP16, 0));
    let mut motion = battery(
        0x0a15_8d00_0130_0002,
        0x1008,
        0x115F,
        0x0107,
        &[0x0000, 0x0001, 0x0003, AQARA.0],
        &[0x0003, 0x0019],
    )
    .basic("LUMI", "lumi.motion.ac02", 3);
    // Detection interval (s), sensitivity, indicator light.
    for (attr, v) in [(0x0102, 30), (0x010C, 2), (0x0152, 1)] {
        motion
            .attrs
            .insert((1, AQARA.0, attr, Some(AQARA.1)), uint(ZclType::U8, v));
    }
    let plug = mains(
        0x0a4c_1380_0140_0001,
        0x1009,
        0x1141,
        1,
        0x0051,
        &[
            0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0702, 0x0B04, 0xE000, 0xE001,
        ],
    )
    .basic("_TZ3000_gjnozsaz", "TS011F", 1)
    .attr(1, 0x0000, 0x0001, uint(ZclType::U8, 77))
    .attr(1, 0x0006, 0x8001, uint(ZclType::ENUM8, 1))
    .attr(1, 0x0006, 0x8002, uint(ZclType::ENUM8, 2))
    .attr(1, 0x0006, 0x8000, on(false))
    .attr(1, 0xE001, 0xD030, uint(ZclType::ENUM8, 0))
    .attr(1, 0x0702, 0x0000, uint(ZclType::U48, 8641))
    .attr(1, 0x0702, 0x0301, uint(ZclType::U24, 1))
    .attr(1, 0x0702, 0x0302, uint(ZclType::U24, 100))
    .attr(1, 0x0B04, 0x0505, uint(ZclType::U16, 231))
    .attr(1, 0x0B04, 0x0508, uint(ZclType::U16, 1784))
    .attr(1, 0x0B04, 0x050B, int(412))
    .attr(1, 0x0B04, 0x0600, uint(ZclType::U16, 1))
    .attr(1, 0x0B04, 0x0601, uint(ZclType::U16, 1))
    .attr(1, 0x0B04, 0x0602, uint(ZclType::U16, 1))
    .attr(1, 0x0B04, 0x0603, uint(ZclType::U16, 1000))
    .attr(1, 0x0B04, 0x0604, uint(ZclType::U16, 1))
    .attr(1, 0x0B04, 0x0605, uint(ZclType::U16, 1));
    let lamp = mains(
        0x0a17_8801_0950_0001,
        0x100a,
        0x1166,
        1,
        0x010D,
        &[
            0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0300, 0x1000,
        ],
    )
    .basic("innr", "RB 285 C", 1)
    .attr(1, 0x0008, 0x0000, uint(ZclType::U8, 102))
    .attr(1, 0x0300, 0x0003, uint(ZclType::U16, 30015))
    .attr(1, 0x0300, 0x0004, uint(ZclType::U16, 26870))
    .attr(1, 0x0300, 0x0007, uint(ZclType::U16, 366))
    .attr(1, 0x0300, 0x0008, uint(ZclType::ENUM8, 2))
    .attr(1, 0x0300, 0x400A, uint(ZclType::MAP16, 0x001F))
    .attr(1, 0x0300, 0x400B, uint(ZclType::U16, 153))
    .attr(1, 0x0300, 0x400C, uint(ZclType::U16, 555));
    vec![
        bulb, remote, outlet, blind, climate, button, door, motion, plug, lamp,
    ]
}

/// Forms the network if needed and runs the devices.
pub fn start(hub: &Hub, sim: &SimNcp) -> Result<(), String> {
    spawn(hub, sim, run)
}

fn send(sim: &SimNcp, mut i: ApsIndication) {
    if let Some(&(_, lqi, rssi)) = SIGNAL.iter().find(|s| s.0 == i.src_nwk) {
        (i.lqi, i.rssi) = (lqi, rssi);
    }
    inject(sim, &i);
}

/// Query Next Image, of an image type no vendor has: the device's firmware
/// version is known, and there is nothing newer.
fn ota_query(d: &SimDevice, tsn: u8) -> Option<ApsIndication> {
    if !d.endpoints[0].out_clusters.contains(&0x0019) {
        return None;
    }
    let mut p = vec![0];
    p.extend(d.node.manufacturer_code.to_le_bytes());
    p.extend(0x7FE0u16.to_le_bytes());
    p.extend(0x0102_0304u32.to_le_bytes());
    Some(command(d, tsn, (0x0019, 0x01, &p)))
}

/// Rounds of 20 s between the slow reports.
const SLOW: usize = 6;

/// What the devices send, `n` rounds after the start.
fn reports(devs: &[SimDevice], n: usize) -> Vec<ApsIndication> {
    let wave = [0i64, 1, 3, 2, 4, 2, 1, -1][n % 8];
    let [
        bulb,
        remote,
        outlet,
        blind,
        climate,
        button,
        door,
        motion,
        plug,
        lamp,
    ] = devs
    else {
        return Vec::new();
    };
    let of = |d: &SimDevice, c: u16, a: u16| d.attrs[&(1, c, a, None)].clone();
    let mut v = vec![
        climate.report(1, 0x0402, None, &[(0x0000, int(2160 + 5 * wave))]),
        climate.report(
            1,
            0x0405,
            None,
            &[(0x0000, uint(ZclType::U16, (4620 - 10 * wave) as u64))],
        ),
        plug.report(1, 0x0B04, None, &[(0x050B, int(412 + 3 * wave))]),
        plug.report(
            1,
            0x0B04,
            None,
            &[(0x0508, uint(ZclType::U16, (1784 + 13 * wave) as u64))],
        ),
        plug.report(
            1,
            0x0702,
            None,
            &[(0x0000, uint(ZclType::U48, 8641 + n as u64 / 9))],
        ),
    ];
    if n.is_multiple_of(SLOW) {
        let state = |d: &SimDevice| d.report(1, 0x0006, None, &[(0x0000, of(d, 0x0006, 0))]);
        let tsn = n as u8;
        v.extend([
            state(bulb),
            state(outlet),
            state(lamp),
            blind.report(1, 0x0102, None, &[(0x0008, of(blind, 0x0102, 8))]),
            heartbeat(door, 3005),
            closed(door),
            heartbeat(motion, 2985),
            motion_seen(motion, 48),
            // The remote: On; the button: a single press (Toggle).
            command(remote, tsn, (0x0006, 0x01, &[])),
            command(button, tsn, (0x0006, 0x02, &[])),
        ]);
        v.extend(devs.iter().filter_map(|d| ota_query(d, tsn)));
    }
    v
}

fn run(sim: SimNcp) {
    let mut devs = devices();
    let mut seen = join(&sim, &devs);
    let mut next = Instant::now() + Duration::from_secs(20);
    let mut round = 0usize;
    loop {
        thread::sleep(Duration::from_millis(20));
        for i in answers(&sim, &mut devs, &mut seen) {
            send(&sim, i);
        }
        if Instant::now() >= next {
            next += Duration::from_secs(20);
            for i in reports(&devs, round) {
                send(&sim, i);
            }
            round += 1;
        }
    }
}
