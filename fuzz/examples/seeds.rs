//! Writes the seed corpora (`fuzz/seeds/<target>/`) from the crates' own
//! encoders, test vectors and golden files: `cargo +nightly run
//! --manifest-path fuzz/Cargo.toml --example seeds` (README.md). The
//! targets whose input is structured (`arbitrary`: `ash_link`, `zrhp_link`,
//! `zcl_engine`, `ota_file`, `zha_db`, `store_journal`, `ws_api`) have no
//! seeds: their harnesses build the valid state themselves.

use std::fs;
use std::path::{Path, PathBuf};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/..");

fn out(target: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("seeds")
        .join(target);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn write(dir: &Path, name: &str, bytes: &[u8]) {
    fs::write(dir.join(name), bytes).unwrap();
}

fn with(sel: u8, b: &[u8]) -> Vec<u8> {
    [&[sel][..], b].concat()
}

fn read(rel: &str) -> Vec<u8> {
    fs::read(Path::new(ROOT).join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// The raw string constant `name` of a test module (`const NAME: &str =
/// r#"…"#;`).
fn raw_const(rel: &str, name: &str) -> String {
    let src = String::from_utf8(read(rel)).unwrap();
    let start = src
        .find(&format!("const {name}: &str = r#\""))
        .unwrap_or_else(|| panic!("{rel}: {name}"));
    let body = &src[start..];
    let a = body.find("r#\"").unwrap() + 3;
    let b = body[a..].find("\"#").unwrap();
    body[a..a + b].to_string()
}

fn ash() {
    use hub_ezsp::ash::codec::Frame;
    let d = out("ash_frame");
    let version = hub_ezsp::ezsp::frame::legacy_version_command(0, 13);
    let frames = [
        ("rst", Frame::Rst),
        (
            "rstack",
            Frame::RstAck {
                version: 2,
                reset_code: 0x0B,
            },
        ),
        (
            "ack",
            Frame::Ack {
                ack_num: 1,
                not_ready: false,
            },
        ),
        (
            "nak",
            Frame::Nak {
                ack_num: 2,
                not_ready: true,
            },
        ),
        (
            "error",
            Frame::Error {
                version: 2,
                code: 0x51,
            },
        ),
        (
            "data",
            Frame::Data {
                frm_num: 0,
                re_tx: false,
                ack_num: 0,
                payload: version,
            },
        ),
    ];
    let mut stream = vec![hub_ezsp::ash::codec::CANCEL];
    for (name, f) in frames {
        let mut b = Vec::new();
        f.encode(true, &mut b);
        write(&d, name, &b);
        stream.extend(&b);
    }
    write(&d, "stream", &stream);
}

fn ezsp() {
    use hub_ezsp::ezsp::command::id::*;
    use hub_ezsp::ezsp::frame::{ResponseFlags, legacy_version_response, response};
    let d = out("ezsp_frame");
    write(
        &d,
        "version-legacy",
        &with(
            13,
            &legacy_version_response(0, ResponseFlags::default(), &[13, 2, 0x30, 0x74]),
        ),
    );
    let ids = [
        VERSION,
        NETWORK_INIT,
        NETWORK_STATE,
        STACK_STATUS_HANDLER,
        NETWORK_FOUND_HANDLER,
        SCAN_COMPLETE_HANDLER,
        CHILD_JOIN_HANDLER,
        TRUST_CENTER_JOIN_HANDLER,
        GET_EUI64,
        GET_NODE_ID,
        GET_NETWORK_PARAMETERS,
        SEND_UNICAST,
        MESSAGE_SENT_HANDLER,
        INCOMING_MESSAGE_HANDLER,
        ENERGY_SCAN_RESULT_HANDLER,
        GET_CHILD_DATA,
        GET_CONFIGURATION_VALUE,
        INCOMING_ROUTE_RECORD_HANDLER,
        READ_AND_CLEAR_COUNTERS,
        GET_CURRENT_SECURITY_STATE,
        GET_NEIGHBOR,
        GET_ROUTE_TABLE_ENTRY,
        ID_CONFLICT_HANDLER,
        INCOMING_NETWORK_STATUS_HANDLER,
        GET_VALUE,
        GET_TOKEN_DATA,
        EXPORT_LINK_KEY_BY_INDEX,
        EXPORT_KEY,
        GET_NETWORK_KEY_INFO,
        GPEP_INCOMING_MESSAGE_HANDLER,
        D_GP_SENT_HANDLER,
        GP_PROXY_TABLE_GET_ENTRY,
        GET_APS_KEY_INFO,
        INVALID_COMMAND,
    ];
    let cb = ResponseFlags {
        async_callback: true,
        ..ResponseFlags::default()
    };
    for v in [13u8, 18] {
        for id in ids {
            write(
                &d,
                &format!("v{v}-{id:04x}"),
                &with(v, &response(1, ResponseFlags::default(), id, &[0; 24])),
            );
            write(
                &d,
                &format!("v{v}-{id:04x}-cb"),
                &with(v, &response(2, cb, id, &[0; 40])),
            );
        }
    }
}

fn znp() {
    use hub_znp::command::id::*;
    use hub_znp::frame::{Frame, FrameType, subsystem as ss};
    let d = out("znp_frame");
    let ids = [
        (ss::SYS, SYS_PING),
        (ss::SYS, SYS_VERSION),
        (ss::SYS, SYS_GET_EXT_ADDR),
        (ss::SYS, SYS_OSAL_NV_READ_EXT),
        (ss::SYS, SYS_NV_READ),
        (ss::SYS, SYS_NV_LENGTH),
        (ss::SYS, SYS_RESET_IND),
        (ss::AF, AF_DATA_CONFIRM),
        (ss::AF, AF_INCOMING_MSG),
        (ss::AF, AF_INCOMING_MSG_EXT),
        (ss::ZDO, ZDO_MGMT_LQI_RSP),
        (ss::ZDO, ZDO_MGMT_RTG_RSP),
        (ss::ZDO, ZDO_STATE_CHANGE_IND),
        (ss::ZDO, ZDO_END_DEVICE_ANNCE_IND),
        (ss::ZDO, ZDO_SRC_RTG_IND),
        (ss::ZDO, ZDO_LEAVE_IND),
        (ss::ZDO, ZDO_TC_DEV_IND),
        (ss::ZDO, ZDO_PERMIT_JOIN_IND),
        (ss::ZDO, ZDO_MSG_CB_INCOMING),
        (ss::ZDO, ZDO_MGMT_NWK_UPDATE_NOTIFY),
        (ss::UTIL, UTIL_GET_DEVICE_INFO),
        (ss::UTIL, UTIL_ASSOC_GET_WITH_ADDRESS),
        (ss::UTIL, UTIL_ADDRMGR_NWK_ADDR_LOOKUP),
        (ss::APP_CNF, APP_CNF_BDB_COMMISSIONING_NOTIFICATION),
    ];
    let mut stream = Vec::new();
    for (s, i) in ids {
        for (ty, n) in [(FrameType::Srsp, 24), (FrameType::Areq, 40)] {
            let b = Frame::new(ty, s, i, vec![0; n]).encode().unwrap();
            write(&d, &format!("{s:02x}{i:02x}-{ty:?}"), &with(0, &b));
            stream.extend(&b);
        }
    }
    write(&d, "stream", &with(0x20, &stream));
    // NV items (mode 1): the NIB and key items as Z-Stack 3.x.0 stores them.
    write(&d, "nv-zeros", &with(1, &[0; 116]));
}

fn zrhp() {
    use hub_ncp::zrhp::msg::ids::*;
    use hub_ncp::zrhp::msg::network::EvtDeviceJoined;
    use hub_ncp::zrhp::msg::{Kind, MsgHeader};
    use hub_ncp::zrhp::types::Ieee;
    let d = out("zrhp_messages");
    let msg = |kind: Kind, msg_id: u16, body: &[u8]| {
        let h = MsgHeader {
            kind,
            retry: false,
            msg_id,
            tid: 1,
            len: body.len() as u16,
        };
        [&h.to_bytes()[..], body].concat()
    };
    let responses = [
        SYS_NEGOTIATE,
        SYS_GET_INFO,
        SYS_GET_STATUS,
        SYS_SET_CONFIG,
        NWK_INIT,
        NWK_GET_INFO,
        NWK_ENERGY_SCAN,
        NWK_CHANGE_CHANNEL,
        NWK_SET_TX_POWER,
        NWK_ACTIVE_SCAN,
        SEC_GET_NETWORK_KEY,
        SEC_GET_FRAME_COUNTERS,
        TBL_SYNC,
        TBL_READ,
        BKP_EXPORT_BEGIN,
        BKP_EXPORT_READ,
        BKP_RESTORE_BEGIN,
        BKP_RESTORE_PUT,
        BKP_RESTORE_COMMIT,
        DIAG_GET_COUNTERS,
        DIAG_GET_NEIGHBORS,
        DIAG_GET_ROUTES,
        DIAG_GET_CHILDREN,
        FW_BEGIN,
        FW_WRITE,
        FW_FINISH,
        FW_GET_SLOTS,
    ];
    let events = [
        EVT_NCP_READY,
        EVT_INDICATIONS_DROPPED,
        EVT_FATAL,
        EVT_NETWORK_STATE,
        EVT_DEVICE_JOINED,
        EVT_DEVICE_AUTHORIZED,
        EVT_DEVICE_LEFT,
        EVT_ADDRESS_CHANGED,
        EVT_PERMIT_JOIN_STATE,
        EVT_CHANNEL_CHANGED,
        EVT_ENERGY_SCAN_RESULT,
        EVT_SCAN_PROGRESS,
        EVT_CHILD_POLL,
        EVT_APS_DATA_INDICATION,
        EVT_APS_DATA_CONFIRM,
        EVT_FC_CHECKPOINT,
        EVT_LOG_RECORD,
        EVT_LOG_DROPPED,
        EVT_GP_FRAME,
        EVT_GP_COMMISSIONING,
        EVT_GP_COMMISSIONED,
    ];
    let mut batch = Vec::new();
    for (kind, ids) in [(Kind::Response, &responses[..]), (Kind::Event, &events[..])] {
        for &id in ids {
            let m = msg(kind, id, &[0u8; 32]);
            write(&d, &format!("{id:04x}"), &m);
            batch.extend(m);
        }
    }
    write(&d, "batch", &batch);
    let joined = EvtDeviceJoined {
        nwk: 0x1234,
        ieee: Ieee::from_u64(0x00158d0001a2b3c4),
        parent_nwk: 0,
        join_type: 0,
        capability: 0x80,
        decision: 0,
    };
    let body = hub_ncp::driver::encode_body(&joined).unwrap();
    write(
        &d,
        "device-joined",
        &msg(Kind::Event, EVT_DEVICE_JOINED, &body),
    );
}

fn zcl() {
    let d = out("zcl_frame");
    // Selector: cluster byte / ZCL type; then a ZCL frame (or a ZDO body).
    let frames: [(&str, u8, &[u8]); 10] = [
        // Report Attributes, OnOff 0x0000 bool true.
        (
            "report-onoff",
            0x06,
            &[0x18, 0x01, 0x0A, 0x00, 0x00, 0x10, 0x01],
        ),
        // Read Attributes Response, Basic model string "TS0601".
        (
            "read-rsp-basic",
            0x00,
            &[
                0x18, 0x02, 0x01, 0x05, 0x00, 0x00, 0x42, 0x06, b'T', b'S', b'0', b'6', b'0', b'1',
            ],
        ),
        // Default Response.
        ("default-rsp", 0x06, &[0x18, 0x03, 0x0B, 0x01, 0x00]),
        // Manufacturer-specific report (Aqara 0xFCC0, attr 0x00F7 octet string).
        (
            "lumi-f7",
            0xC0,
            &[
                0x1C, 0x5F, 0x11, 0x04, 0x0A, 0xF7, 0x00, 0x41, 0x05, 0x01, 0x21, 0xD1, 0x0B, 0x03,
            ],
        ),
        // Tuya EF00 data report: seq 1, DP 2 value 215.
        (
            "tuya-dp",
            0xEF,
            &[
                0x09, 0x05, 0x02, 0x00, 0x01, 0x02, 0x02, 0x00, 0x04, 0x00, 0x00, 0x00, 0xD7,
            ],
        ),
        // Configure Reporting Response, success.
        ("cfg-rsp", 0x06, &[0x18, 0x04, 0x07, 0x00]),
        // Read Reporting Configuration Response.
        (
            "read-cfg-rsp",
            0x06,
            &[
                0x18, 0x05, 0x09, 0x00, 0x00, 0x00, 0x00, 0x10, 0x01, 0x00, 0x2C, 0x01,
            ],
        ),
        // Write Attributes Response with a failure record.
        ("write-rsp", 0x02, &[0x18, 0x06, 0x05, 0x86, 0x10, 0x00]),
        // ZDO Node_Desc_rsp body (cluster 0x8002).
        (
            "zdo-node-desc",
            0x02,
            &[
                0x01, 0x00, 0x34, 0x12, 0x01, 0x40, 0x8E, 0x0B, 0x10, 0x52, 0x52, 0x00, 0x00, 0x2C,
                0x52, 0x00, 0x00,
            ],
        ),
        // ZDO Simple_Desc_rsp body (cluster 0x8004).
        (
            "zdo-simple-desc",
            0x04,
            &[
                0x02, 0x00, 0x34, 0x12, 0x0E, 0x01, 0x04, 0x01, 0x51, 0x00, 0x01, 0x02, 0x00, 0x00,
                0x06, 0x00, 0x01, 0x19, 0x00,
            ],
        ),
    ];
    for (name, sel, f) in frames {
        write(&d, name, &with(sel, f));
    }
}

fn backup() {
    let d = out("backup_import");
    let z2m = read("tools/hubctl/tests/fixtures/z2m_coordinator_backup.json");
    write(&d, "ocb-z2m", &with(0, &z2m));
    for (name, rel, c) in [
        ("ocb-zigpy", "crates/hub-app/src/ocb.rs", "ZIGPY"),
        ("ocb-bellows", "crates/hub-app/src/ocb.rs", "BELLOWS"),
        ("ocb-znp", "crates/hub-app/src/ocb.rs", "SAME_ZIGPY"),
        ("zigpy-backup", "tools/hubctl/src/import/zigpy.rs", "ZIGPY"),
    ] {
        write(&d, name, &with(0, raw_const(rel, c).as_bytes()));
    }
    let db = raw_const("tools/hubctl/src/import/z2m.rs", "DB");
    write(&d, "z2m-database", &with(2, db.as_bytes()));
    // The import document of Z2M's files (what `hubctl import z2m` sends).
    let names = hubctl::import::z2m::Names::default();
    let (devices, groups, _, _) = hubctl::import::z2m::database(&db, &names);
    let network: serde_json::Value = serde_json::from_slice(&z2m).unwrap();
    let doc = hubctl::import::document("z2m", "Zigbee2MQTT", Some(network), devices, groups);
    write(&d, "import-doc", &with(1, doc.to_string().as_bytes()));
    write(&d, "z2m-devices-yaml", &with(3, b"'0x00158d0001a2b3c4':\n  friendly_name: Kitchen\n0x00124b00c0ffee01:\n  friendly_name: 7\n"));
    write(
        &d,
        "z2m-groups-yaml",
        &with(
            9,
            b"'1':\n  friendly_name: Living room\n2:\n  ID: 2\n  friendly_name: Hall\n",
        ),
    );
    let reg = serde_json::json!({"data": {"devices": [{"identifiers": [["zha", "00:15:8d:00:01:a2:b3:c4"]], "name": "Plug", "name_by_user": "Kitchen plug", "area_id": "kitchen"}]}});
    write(&d, "ha-registry", &with(4, reg.to_string().as_bytes()));
}

fn zdef() {
    let d = out("zdef_bank");
    let mut items = Vec::new();
    for name in ["innr-sp120", "philips-rwl022-dimmer", "gp-zigbee-rs-switch"] {
        let cbor = read(&format!("crates/zdefc/tests/golden/{name}.cbor"));
        write(&d, &format!("def-{name}"), &with(1, &cbor));
        items.push(zdefc::bank::Item::new(name, cbor).unwrap());
    }
    let refs: Vec<&zdefc::bank::Item> = items.iter().collect();
    for format in [1u16, 2] {
        let params = zdefc::bank::BankParams {
            format,
            ..Default::default()
        };
        let b = zdefc::bank::build_bank(&refs, &params).unwrap();
        write(&d, &format!("bank-v{format}"), &with(0, &b.bytes));
        let key = zdefc::bank::SigningKey::from_seed([7; 32]);
        let signed = zdefc::bank::sign_bank(&b.bytes, &key).unwrap();
        write(&d, &format!("bank-v{format}-signed"), &with(0, &signed));
    }
    let (shards, content) = zdefc::bank::build_shards(&refs).unwrap();
    for (n, s) in shards.iter().take(3) {
        write(&d, &format!("shard-{n}"), &with(3, s));
    }
    let m = zdefc::bank::manifest(
        &Default::default(),
        &[],
        &shards,
        vec![],
        Some(content),
        vec![],
    );
    let key = zdefc::bank::SigningKey::from_seed([7; 32]);
    write(
        &d,
        "manifest",
        &with(2, &key.cose_sign1(&m.encode(), false)),
    );
    let files = vec![(
        "index.js".to_string(),
        "text/javascript".to_string(),
        zdefc::web::gzip(b"export default 1;"),
    )];
    write(
        &d,
        "webtools",
        &with(4, &zdef::webtools::build(&files).unwrap()),
    );
}

fn mdns() {
    let d = out("mdns");
    // A response: one question, an A record for radio.local (by a
    // compression pointer to the question's name), one for another name.
    let mut m = vec![
        0x00, 0x00, 0x84, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00,
    ];
    m.extend(b"\x05radio\x05local\x00\x00\x01\x00\x01");
    m.extend([
        0xC0, 0x0C, 0x00, 0x01, 0x80, 0x01, 0x00, 0x00, 0x00, 0x78, 0x00, 0x04, 192, 168, 1, 20,
    ]);
    m.extend(b"\x05other\xC0\x12\x00\x01\x00\x01\x00\x00\x00\x78\x00\x04\x0A\x00\x00\x01");
    write(&d, "response", &m);
}

/// The hub's own DNS: the first byte picks the room, the port (even:
/// mDNS's 5353) and whether the API is offered (bit 1 clear), then a
/// captive A query and mDNS queries for the host, the services and with a
/// known answer.
fn hub_dns() {
    let d = out("hub_dns");
    let q = |id: [u8; 2], names: &[(&str, u16)]| {
        let mut m = vec![id[0], id[1], 0x01, 0x00, 0x00, names.len() as u8, 0, 0, 0, 0, 0, 0];
        for (name, ty) in names {
            for l in name.split('.') {
                m.push(l.len() as u8);
                m.extend(l.as_bytes());
            }
            m.extend([0, 0, *ty as u8, 0, 1]);
        }
        m
    };
    write(&d, "captive_a", &with(32, &q([0x12, 0x34], &[("connectivitycheck.gstatic.com", 1)])));
    write(&d, "mdns_host", &with(200, &q([0, 0], &[("zrh-avatto-gw90-ab0c.local", 1)])));
    write(&d, "mdns_service", &with(201, &q([0xAB, 0xCD], &[("_http._tcp.local", 12), ("zrh-avatto-gw90-ab0c._http._tcp.local", 33)])));
    // Both services' PTRs, the web UI's known (RFC 6762 7.1), its names
    // pointers to the second question's (at 43).
    let mut m = q([0, 0], &[("_zigbee-rs-hub._tcp.local", 12), ("_http._tcp.local", 12)]);
    m[7] = 1;
    m.extend([0xC0, 43, 0, 12, 0, 1, 0, 0, 0x11, 0x94, 0, 23, 20]);
    m.extend(b"zrh-avatto-gw90-ab0c");
    m.extend([0xC0, 43]);
    write(&d, "mdns_known_answer", &with(200, &m));
}

fn records() {
    let d = out("device_record");
    let mut e = hub_fuzz::engine::Engine::new();
    for (i, id) in ["zb:00158d0000000002", "zb:00158d0000000003"]
        .iter()
        .enumerate()
    {
        let s = e.hub.snapshot_device(id).unwrap();
        write(
            &d,
            &format!("compact-{i}"),
            &with(5, &hub_devices::record::encode(&s)),
        );
        let snap = s.to_bytes();
        write(&d, &format!("snapshot-{i}"), &with(0, &snap));
        let deflated = miniz_oxide::deflate::compress_to_vec(&snap, 6);
        write(&d, &format!("snapshot-{i}-deflated"), &with(0, &deflated));
        e.now += 10_000;
        e.hub.tick(e.now);
        if let Some(v) = e.hub.last_values(id) {
            let compact = hub_devices::record::last::encode(&v);
            write(&d, &format!("last-values-{i}"), &with(1, &compact));
            let json = v.to_string();
            write(
                &d,
                &format!("last-values-{i}-json"),
                &with(1, json.as_bytes()),
            );
        }
    }
    write(
        &d,
        "ota-settings",
        &with(3, &hub_ota::server::Settings::default().to_bytes()),
    );
    let tag = hub_coord::OwnerTag {
        backend: "zrhp".into(),
        identity: None,
    };
    write(&d, "owner-tag", &with(4, tag.encode().as_bytes()));
}

/// Install codes and their QR and label texts (`hub-coord` tests).
fn install_code() {
    let d = out("install_code");
    let code = "83FED3407A939723A5C639B26916D505C3B5";
    let ieee = "0017880108A1B2C3";
    for (name, text) in [
        ("hex", code.to_string()),
        (
            "hex-groups",
            "83FE D340 7A93 9723 A5C6 39B2 6916 D505 C3B5".into(),
        ),
        ("code-6", "0102030405060EB8".into()),
        ("code-12", "0102030405060708090A0B0CA528".into()),
        ("pair", format!("{ieee},{code}")),
        ("pipe", format!("|{ieee}|{code}|")),
        ("csa", format!("Z:{ieee}$I:{code}%G$M:4100$S:1234AB$D:0")),
        (
            "aqara",
            format!("G$M:751$S:357S00001579$D:FF015734$A:{ieee}$I:{code}"),
        ),
        ("hue", format!("HUE:Z:{code} M:{ieee} D:H3K A:100B")),
        ("bosch", format!("RB01SG{}{ieee}DLK{code}", "0".repeat(34))),
        (
            "bosch-key",
            format!(
                "RB01SG{}{ieee}DLK66B6900981E1EE3CA4206B6B861C02BB",
                "0".repeat(34)
            ),
        ),
        ("ieee", "00:17:88:01:08:a1:b2:c3".into()),
    ] {
        write(&d, name, text.as_bytes());
    }
}

fn main() {
    install_code();
    ash();
    ezsp();
    znp();
    zrhp();
    zcl();
    backup();
    zdef();
    mdns();
    hub_dns();
    records();
}
