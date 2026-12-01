//! ZCL, ZDO, Tuya and Green Power payloads from devices (`hub-devices`):
//! the ZCL header, every foundation command parser, attribute values of
//! every type, the ZDO messages and descriptors, Tuya data points, GP
//! reports; the topology tables (`hub-app`). A ZCL frame that parses
//! encodes back to the same frame.
#![no_main]

use hub_devices::zcl::ZclFrame;
use hub_devices::zcl::frame as zf;
use hub_devices::zcl::types::{ZclType, decode_slice, encode_value};
use hub_devices::zdo::{self, NodeDescriptor, SimpleDescriptor, ZdoMessage};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&sel, p)) = data.split_first() else {
        return;
    };
    let cluster = u16::from(sel) << 8 | u16::from(sel);
    if let Ok(f) = ZclFrame::parse(p) {
        let again = ZclFrame::parse(&f.encode()).expect("an encoded frame parses");
        assert_eq!(again, f);
        let _ = hub_devices::console::decode_answer(&f);
    }
    let _ = zf::parse_read_attributes(p);
    if let Ok(recs) = zf::parse_read_attributes_rsp(p) {
        let _ = zf::read_attributes_rsp(&recs);
    }
    let _ = zf::parse_write_attributes(p);
    let _ = zf::parse_write_attributes_rsp(p);
    let _ = zf::parse_configure_reporting(p);
    let _ = zf::parse_read_reporting_config(p);
    if let Ok(recs) = zf::parse_read_reporting_config_rsp(p) {
        let _ = zf::read_reporting_config_rsp(&recs);
    }
    let _ = zf::parse_configure_reporting_rsp(p);
    let _ = zf::parse_report_attributes(p);
    let _ = zf::parse_report_lenient(cluster, p);
    let _ = zf::parse_default_rsp(p);

    let ty = ZclType(sel);
    if let Ok((v, n)) = decode_slice(ty, p) {
        assert!(n <= p.len());
        let mut out = Vec::new();
        let _ = encode_value(ty, &v, &mut out);
    }

    let _ = ZdoMessage::parse(cluster, p);
    let _ = ZdoMessage::parse(0x8000 | u16::from(sel), p);
    let _ = NodeDescriptor::parse(p);
    let _ = SimpleDescriptor::parse(p);
    let _ = zdo::parse_bind_req(p);
    let _ = hub_app::topology::parse_lqi_rsp(p);
    let _ = hub_app::topology::parse_rtg_rsp(p);

    if let Ok((seq, dps)) = hub_devices::tuya::parse_data(p) {
        let _ = hub_devices::tuya::encode_data(seq, &dps);
    }
    if let Some((&t, rest)) = p.split_first() {
        let _ = hub_devices::tuya::dp_value(t, rest);
    }
    let _ = hub_devices::gp::generic::decode_report(sel, p);
    let _ = hub_devices::codec::decode_tagged(p);
});
