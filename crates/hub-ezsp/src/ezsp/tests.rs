use super::command::{MulticastExtra, NULL_NODE_ID, id};
use super::frame::{self, CallbackType, HeaderError, ResponseFlags};
use super::version::{MAX_VERIFIED_VERSION, StackVersion};
use super::*;

const VERIFIED: [u8; 11] = [8, 9, 10, 11, 12, 13, 14, 16, 17, 18, 19];

fn v(n: u8) -> EzspVersion {
    EzspVersion::new(n)
}

fn hex(s: &str) -> Vec<u8> {
    s.split_whitespace()
        .map(|b| u8::from_str_radix(b, 16).unwrap())
        .collect()
}

fn aps() -> ApsFrame {
    ApsFrame {
        profile_id: 0x0104,
        cluster_id: 0x0006,
        source_endpoint: 1,
        destination_endpoint: 1,
        options: ApsOptions::RETRY | ApsOptions::ENABLE_ROUTE_DISCOVERY,
        group_id: 0,
        sequence: 0x42,
    }
}

fn tag_for(ver: EzspVersion) -> u16 {
    if ver.wide_message_tag() { 0xABCD } else { 0xAB }
}

fn ok(ver: EzspVersion, f: StatusFamily) -> Status {
    Status::for_version(ver, f, StatusKind::Success).unwrap()
}

fn commands(ver: EzspVersion) -> Vec<Command> {
    let tag = tag_for(ver);
    vec![
        Command::Version { desired: 13 },
        Command::GetConfigurationValue {
            id: ConfigId::STACK_PROFILE,
        },
        Command::SetConfigurationValue {
            id: ConfigId::APS_UNICAST_MESSAGE_COUNT,
            value: 0x1234,
        },
        Command::GetValue {
            id: ValueId::VERSION_INFO,
        },
        Command::SetValue {
            id: ValueId::MAXIMUM_INCOMING_TRANSFER_SIZE,
            value: vec![0x52, 0x00],
        },
        Command::AddEndpoint(Endpoint {
            endpoint: 1,
            profile_id: 0x0104,
            device_id: 0x0005,
            app_flags: 0,
            input_clusters: vec![0x0000, 0x0006],
            output_clusters: vec![0x0019],
        }),
        Command::NetworkInit {
            bitmask: NetworkInitBitmask::PARENT_INFO_IN_TOKEN,
        },
        Command::NetworkState,
        Command::GetNetworkParameters,
        Command::GetEui64,
        Command::GetNodeId,
        Command::PermitJoining { duration: 0xFE },
        Command::SendUnicast {
            kind: OutgoingMessageType::DIRECT,
            index_or_destination: 0x1234,
            aps: aps(),
            tag,
            message: vec![1, 2, 3],
        },
        Command::SendBroadcast {
            destination: 0xFFFD,
            extra: BroadcastExtra::none(ver),
            aps: aps(),
            radius: 0,
            tag,
            message: vec![9],
        },
        Command::SendMulticast {
            aps: aps(),
            hops: 0,
            extra: MulticastExtra::none(ver, 7),
            tag,
            message: vec![],
        },
        Command::SetMulticastTableEntry {
            index: 2,
            entry: MulticastTableEntry {
                multicast_id: 0x1001,
                endpoint: 1,
            },
        },
        Command::GetMulticastTableEntry { index: 2 },
        Command::SetManufacturerCode { code: 0x115F },
        Command::MaximumPayloadLength,
        Command::Nop,
    ]
}

#[test]
fn commands_round_trip_for_every_verified_version() {
    for n in VERIFIED {
        for cmd in commands(v(n)) {
            let params = cmd.encode_params(v(n)).unwrap();
            assert_eq!(
                Command::decode(cmd.frame_id(), v(n), &params),
                Ok(Some(cmd.clone())),
                "EZSP {n} {cmd:?}"
            );
        }
    }
    assert_eq!(Command::decode(0x7777, v(18), &[]), Ok(None));
}

#[test]
fn version_gated_layouts_match_the_sdk_byte_order() {
    let aps_bytes = "04 01 06 00 01 01 40 01 00 00 42";
    let unicast = |ver| {
        commands(v(ver))
            .into_iter()
            .find(|c| c.frame_id() == id::SEND_UNICAST)
            .unwrap()
    };
    assert_eq!(
        unicast(13).encode_params(v(13)).unwrap(),
        hex(&format!("00 34 12 {aps_bytes} AB 03 01 02 03"))
    );
    assert_eq!(
        unicast(14).encode_params(v(14)).unwrap(),
        hex(&format!("00 34 12 {aps_bytes} CD AB 03 01 02 03"))
    );

    let bcast = |ver| {
        commands(v(ver))
            .into_iter()
            .find(|c| c.frame_id() == id::SEND_BROADCAST)
            .unwrap()
    };
    assert_eq!(
        bcast(13).encode_params(v(13)).unwrap(),
        hex(&format!("FD FF {aps_bytes} 00 AB 01 09"))
    );
    assert_eq!(
        bcast(18).encode_params(v(18)).unwrap(),
        hex(&format!("FF FF FD FF 00 {aps_bytes} 00 CD AB 01 09"))
    );

    let mcast = |ver| {
        commands(v(ver))
            .into_iter()
            .find(|c| c.frame_id() == id::SEND_MULTICAST)
            .unwrap()
    };
    assert_eq!(
        mcast(13).encode_params(v(13)).unwrap(),
        hex(&format!("{aps_bytes} 00 07 AB 00"))
    );
    assert_eq!(
        mcast(16).encode_params(v(16)).unwrap(),
        hex(&format!("{aps_bytes} 00 FD FF FF FF 00 CD AB 00"))
    );

    let sent = |ver: u8, status| Callback::MessageSent {
        status,
        kind: OutgoingMessageType::DIRECT,
        index_or_destination: 0x1234,
        aps: aps(),
        tag: tag_for(v(ver)),
        message: vec![],
    };
    let s13 = Status::Ember(EmberStatus::DELIVERY_FAILED);
    let s18 = Status::Sl(SlStatus::ZIGBEE_DELIVERY_FAILED);
    assert_eq!(
        sent(13, s13).encode_params(v(13)).unwrap(),
        hex(&format!("00 34 12 {aps_bytes} AB 66 00"))
    );
    assert_eq!(
        sent(18, s18).encode_params(v(18)).unwrap(),
        hex(&format!("02 0C 00 00 00 34 12 {aps_bytes} CD AB 00"))
    );

    let info13 = RxPacketInfo {
        sender: 0x5678,
        binding_index: 0xFF,
        address_index: 0xFE,
        last_hop_lqi: 200,
        last_hop_rssi: -50,
        ..Default::default()
    };
    let info18 = RxPacketInfo {
        sender_eui64: Some(Eui64::from_u64(0x0011_2233_4455_6677)),
        last_hop_timestamp: Some(0x0102_0304),
        ..info13
    };
    let incoming = |info| Callback::IncomingMessage {
        kind: IncomingMessageType::UNICAST,
        aps: aps(),
        info,
        message: vec![0xAA],
    };
    assert_eq!(
        incoming(info13).encode_params(v(13)).unwrap(),
        hex(&format!("00 {aps_bytes} C8 CE 78 56 FF FE 01 AA"))
    );
    assert_eq!(
        incoming(info18).encode_params(v(18)).unwrap(),
        hex(&format!(
            "00 {aps_bytes} 78 56 77 66 55 44 33 22 11 00 FF FE C8 CE 04 03 02 01 01 AA"
        ))
    );
    assert_eq!(
        Callback::decode(
            id::INCOMING_MESSAGE_HANDLER,
            v(13),
            &incoming(info13).encode_params(v(13)).unwrap()
        ),
        Ok(incoming(info13))
    );

    // Statuses: u8 in 13, u32 from 14.
    let r = Response::NetworkInit {
        status: Status::Ember(EmberStatus::NOT_JOINED),
    };
    assert_eq!(r.encode_params(v(13)).unwrap(), vec![0x93]);
    let r = Response::NetworkInit {
        status: Status::Sl(SlStatus::NOT_JOINED),
    };
    assert_eq!(r.encode_params(v(14)).unwrap(), vec![0x17, 0, 0, 0]);
}

#[test]
fn responses_round_trip_for_every_verified_version() {
    use StatusFamily::{Ember, Ezsp};
    for n in VERIFIED {
        let ver = v(n);
        let params = NetworkParameters {
            extended_pan_id: [1, 2, 3, 4, 5, 6, 7, 8],
            pan_id: 0x1A62,
            radio_tx_power: -3,
            radio_channel: 25,
            join_method: JoinMethod::USE_MAC_ASSOCIATION,
            nwk_manager_id: 0,
            nwk_update_id: 4,
            channels: 0x07FF_F800,
        };
        let responses = vec![
            Response::Version {
                protocol_version: n,
                stack_type: 2,
                stack_version: StackVersion(0x7450),
            },
            Response::GetConfigurationValue {
                status: ok(ver, Ezsp),
                value: 7,
            },
            Response::SetConfigurationValue {
                status: Status::for_version(ver, Ezsp, StatusKind::InvalidCall).unwrap(),
            },
            Response::GetValue {
                status: ok(ver, Ezsp),
                value: vec![1, 2, 3],
            },
            Response::SetValue {
                status: ok(ver, Ezsp),
            },
            Response::AddEndpoint {
                status: ok(ver, Ezsp),
            },
            Response::NetworkInit {
                status: Status::for_version(ver, Ember, StatusKind::NotJoined).unwrap(),
            },
            Response::NetworkState {
                state: NetworkStatus::JOINED_NETWORK,
            },
            Response::GetNetworkParameters {
                status: ok(ver, Ember),
                node_type: NodeType::COORDINATOR,
                parameters: params,
            },
            Response::GetEui64 {
                eui64: Eui64::from_u64(0x000B_57FF_FE12_3456),
            },
            Response::GetNodeId { node_id: 0 },
            Response::PermitJoining {
                status: ok(ver, Ember),
            },
            Response::SendUnicast {
                status: ok(ver, Ember),
                sequence: 9,
            },
            Response::SendBroadcast {
                status: Status::for_version(ver, Ember, StatusKind::MaxMessageLimitReached)
                    .unwrap(),
                sequence: 0,
            },
            Response::SendMulticast {
                status: ok(ver, Ember),
                sequence: 10,
            },
            Response::SetMulticastTableEntry {
                status: ok(ver, Ember),
            },
            Response::GetMulticastTableEntry {
                status: ok(ver, Ember),
                entry: MulticastTableEntry {
                    multicast_id: 5,
                    endpoint: 1,
                },
            },
            Response::MaximumPayloadLength { aps_length: 82 },
            Response::Nop,
            Response::InvalidCommand {
                reason: EzspStatus::ERROR_INVALID_FRAME_ID,
            },
        ];
        for r in responses {
            let bytes = r.encode_params(ver).unwrap();
            assert_eq!(
                Response::decode(r.frame_id(), ver, &bytes),
                Ok(r.clone()),
                "EZSP {n} {r:?}"
            );
        }
    }
}

#[test]
fn callbacks_round_trip_for_every_verified_version() {
    for n in VERIFIED {
        let ver = v(n);
        let wide = ver.alias_fields();
        let callbacks = vec![
            Callback::StackStatus {
                status: Status::for_version(ver, StatusFamily::Ember, StatusKind::NetworkUp)
                    .unwrap(),
            },
            Callback::MessageSent {
                status: ok(ver, StatusFamily::Ember),
                kind: OutgoingMessageType::BROADCAST,
                index_or_destination: 0xFFFC,
                aps: aps(),
                tag: tag_for(ver),
                message: vec![1, 2],
            },
            Callback::IncomingMessage {
                kind: IncomingMessageType::MULTICAST,
                aps: ApsFrame {
                    group_id: 0x1001,
                    ..aps()
                },
                info: RxPacketInfo {
                    sender: 0x4321,
                    sender_eui64: wide.then_some(Eui64::from_u64(1)),
                    binding_index: 0xFF,
                    address_index: 0xFF,
                    last_hop_lqi: 255,
                    last_hop_rssi: -90,
                    last_hop_timestamp: wide.then_some(77),
                },
                message: (0..82).collect(),
            },
            Callback::TrustCenterJoin {
                new_node_id: 0x4321,
                new_node_eui64: Eui64::from_u64(0x0015_8D00_0012_3456),
                status: DeviceUpdate::STANDARD_SECURITY_UNSECURED_JOIN,
                policy_decision: JoinDecision::USE_PRECONFIGURED_KEY,
                parent_of_new_node_id: 0,
            },
            Callback::ChildJoin {
                index: 0,
                joining: true,
                child_id: 0x4321,
                child_eui64: Eui64::from_u64(2),
                child_type: NodeType::SLEEPY_END_DEVICE,
            },
        ];
        for cb in callbacks {
            let bytes = cb.encode_params(ver).unwrap();
            assert_eq!(
                Callback::decode(cb.frame_id(), ver, &bytes),
                Ok(cb.clone()),
                "EZSP {n} {cb:?}"
            );
        }
    }
    assert_eq!(
        Callback::decode(0x00F0, v(18), &[1]),
        Ok(Callback::Unknown {
            frame_id: 0x00F0,
            params: vec![1]
        })
    );
}

fn coordinator_commands() -> Vec<Command> {
    vec![
        Command::SetPolicy {
            policy: PolicyId::TRUST_CENTER_POLICY,
            decision: tc_policy::ALLOW_JOINS | tc_policy::ALLOW_UNSECURED_REJOINS,
        },
        Command::SetInitialSecurityState(InitialSecurityState {
            bitmask: security_bitmask::HAVE_NETWORK_KEY,
            preconfigured_key: [1; 16],
            network_key: [2; 16],
            network_key_sequence_number: 3,
            preconfigured_trust_center_eui64: Eui64::from_u64(4),
        }),
        Command::FormNetwork(NetworkParameters {
            extended_pan_id: [9; 8],
            pan_id: 0x1A62,
            radio_tx_power: 8,
            radio_channel: 15,
            ..NetworkParameters::default()
        }),
        Command::LeaveNetwork { options: 0 },
        Command::StartScan {
            scan_type: ScanType::ACTIVE_SCAN,
            channel_mask: 0x07FF_F800,
            duration: 3,
        },
        Command::StopScan,
        Command::SetRadioPower { power: -4 },
        Command::GetNeighbor { index: 1 },
        Command::NeighborCount,
        Command::GetRouteTableEntry { index: 2 },
        Command::GetChildData { index: 3 },
        Command::ReadCounters,
        Command::ReadAndClearCounters,
        Command::ExportKey(SecManContext::network_key()),
        Command::GetNetworkKeyInfo,
        Command::ImportTransientKey {
            eui64: Eui64([0xFF; 8]),
            key: *b"ZigBeeAlliance09",
            flags: 0,
        },
        Command::ClearTransientLinkKeys,
        Command::SetConcentrator {
            on: true,
            concentrator_type: concentrator::HIGH_RAM,
            min_time: 10,
            max_time: 60,
            route_error_threshold: 3,
            delivery_failure_threshold: 1,
            max_hops: 0,
        },
        Command::SetSourceRouteDiscoveryMode {
            mode: source_route_discovery::RESCHEDULE,
        },
        Command::EnergyScanRequest {
            target: 0xFFFF,
            channels: 1 << 20,
            duration: 0xFE,
            count: 0,
        },
        Command::GetRandomNumber,
        Command::GetMfgToken {
            token: MfgTokenId::BOARD_NAME,
        },
        Command::LookupNodeIdByEui64 {
            eui64: Eui64::from_u64(5),
        },
        Command::SetMfgToken {
            token: MfgTokenId::CUSTOM_EUI_64,
            data: vec![1, 2, 3, 4, 5, 6, 7, 8],
        },
        Command::GetCurrentSecurityState,
        Command::ExportLinkKeyByIndex { index: 2 },
        Command::ImportLinkKey {
            index: 1,
            eui64: Eui64::from_u64(6),
            key: [7; 16],
        },
        Command::ClearKeyTable,
        Command::FindKeyTableEntry {
            address: Eui64::from_u64(6),
            link_key: true,
        },
        Command::EraseKeyTableEntry { index: 1 },
        Command::RemoveDevice {
            dest_short: 0x5A01,
            dest_long: Eui64::from_u64(6),
            target_long: Eui64::from_u64(6),
        },
        Command::GetTokenData {
            token: token::CREATOR_STACK_RESTORED_EUI64,
            index: 0,
        },
        Command::SetTokenData {
            token: token::NVM3KEY_STACK_NETWORK_MANAGEMENT,
            index: 0,
            data: vec![0, 0x80, 0, 0, 0, 0, 3, 0],
        },
        Command::SetChildData {
            index: 0,
            data: ChildData {
                eui64: Eui64::from_u64(8),
                node_type: NodeType::SLEEPY_END_DEVICE,
                id: 0x4321,
                timeout: 8,
                ..ChildData::default()
            },
        },
        Command::GetKey {
            key_type: ember_key_type::CURRENT_NETWORK_KEY,
        },
        Command::GetKeyTableEntry { index: 1 },
        Command::SetKeyTableEntry {
            index: 1,
            eui64: Eui64::from_u64(6),
            link_key: true,
            key: [7; 16],
        },
        Command::AddTransientLinkKey {
            eui64: Eui64([0xFF; 8]),
            key: *b"ZigBeeAlliance09",
        },
    ]
}

#[test]
fn coordinator_frames_round_trip_for_every_verified_version() {
    use StatusFamily::{Ember, Ezsp};
    for n in VERIFIED {
        let ver = v(n);
        for cmd in coordinator_commands() {
            if !id::available(cmd.frame_id(), ver) {
                assert_eq!(
                    cmd.encode_params(ver),
                    Err(EncodeError::NotInVersion(cmd.frame_id()))
                );
                continue;
            }
            let params = cmd.encode_params(ver).unwrap();
            assert_eq!(
                Command::decode(cmd.frame_id(), ver, &params),
                Ok(Some(cmd.clone())),
                "EZSP {n} {cmd:?}"
            );
        }
        let sl_ok = Status::Sl(SlStatus::OK);
        let wide = ver.simplicity_layout();
        let responses = vec![
            Response::SetPolicy {
                status: ok(ver, Ezsp),
            },
            Response::SetInitialSecurityState {
                status: ok(ver, Ember),
            },
            Response::FormNetwork {
                status: ok(ver, Ember),
            },
            Response::LeaveNetwork {
                status: ok(ver, Ember),
            },
            Response::StartScan {
                status: if n >= 9 { sl_ok } else { ok(ver, Ember) },
            },
            Response::StopScan {
                status: ok(ver, Ember),
            },
            Response::SetRadioPower {
                status: ok(ver, Ember),
            },
            Response::GetNeighbor {
                status: ok(ver, Ember),
                entry: NeighborTableEntry {
                    short_id: 0x1234,
                    average_lqi: 200,
                    in_cost: 1,
                    out_cost: 3,
                    age: 2,
                    long_id: Eui64::from_u64(7),
                },
            },
            Response::NeighborCount { count: 4 },
            Response::GetRouteTableEntry {
                status: ok(ver, Ember),
                entry: RouteTableEntry {
                    destination: 0x1234,
                    next_hop: 0x5678,
                    status: 0,
                    age: 1,
                    concentrator_type: 0,
                    route_record_state: 0,
                },
            },
            Response::GetChildData {
                status: ok(ver, Ember),
                data: ChildData {
                    eui64: Eui64::from_u64(8),
                    node_type: NodeType::SLEEPY_END_DEVICE,
                    id: 0x4321,
                    phy: 0,
                    power: 0,
                    timeout: 8,
                    remaining_timeout: if n >= 10 { 1000 } else { 0 },
                },
            },
            Response::ReadCounters {
                values: (0..41).collect(),
            },
            Response::ReadAndClearCounters {
                values: vec![7; 42],
            },
            Response::ExportKey {
                status: sl_ok,
                key: [0x5A; 16],
                context: wide.then_some(SecManContext::network_key()),
            },
            Response::GetNetworkKeyInfo {
                status: sl_ok,
                info: NetworkKeyInfo {
                    network_key_set: true,
                    alternate_network_key_set: false,
                    network_key_sequence_number: 1,
                    alt_network_key_sequence_number: 0,
                    network_key_frame_counter: 0x0102_0304,
                },
            },
            Response::ImportTransientKey { status: sl_ok },
            Response::ClearTransientLinkKeys,
            Response::SetConcentrator {
                status: ok(ver, Ember),
            },
            Response::SetSourceRouteDiscoveryMode { remaining: 10_000 },
            Response::EnergyScanRequest {
                status: ok(ver, Ember),
            },
            Response::GetRandomNumber {
                status: ok(ver, Ember),
                value: 0xBEEF,
            },
            Response::GetMfgToken {
                data: b"SONOFF Dongle-M\0".to_vec(),
            },
            Response::LookupNodeIdByEui64 {
                status: wide.then_some(sl_ok),
                node_id: 0xFFFE,
            },
            Response::SetManufacturerCode {
                status: wide.then_some(sl_ok),
            },
            Response::SetMfgToken {
                status: ok(ver, Ember),
            },
            Response::GetCurrentSecurityState {
                status: ok(ver, Ember),
                state: CurrentSecurityState {
                    bitmask: 0x0094,
                    trust_center_long_address: Eui64::from_u64(9),
                },
            },
            Response::ExportLinkKeyByIndex {
                status: sl_ok,
                eui64: Eui64::from_u64(6),
                key: [7; 16],
                metadata: ApsKeyMetadata {
                    bitmask: key_bitmask::HAS_PARTNER_EUI64,
                    outgoing_frame_counter: 10,
                    incoming_frame_counter: 11,
                    ttl_in_seconds: 0,
                },
                context: wide.then_some(SecManContext {
                    core_key_type: 4,
                    key_index: 2,
                    eui64: Eui64::from_u64(6),
                    ..SecManContext::default()
                }),
            },
            Response::ImportLinkKey { status: sl_ok },
            Response::ClearKeyTable {
                status: ok(ver, Ember),
            },
            Response::FindKeyTableEntry { index: 0xFF },
            Response::EraseKeyTableEntry {
                status: ok(ver, Ember),
            },
            Response::RemoveDevice {
                status: ok(ver, Ember),
            },
            Response::GetTokenData {
                status: ok(ver, Ember),
                data: vec![0xFF; 8],
            },
            Response::SetTokenData {
                status: ok(ver, Ember),
            },
            Response::SetChildData {
                status: ok(ver, Ember),
            },
            Response::GetKey {
                status: ok(ver, Ember),
                key: KeyStruct {
                    bitmask: 0x0003,
                    key_type: ember_key_type::CURRENT_NETWORK_KEY,
                    key: Some([0x5A; 16]),
                    outgoing_frame_counter: 77,
                    incoming_frame_counter: 0,
                    sequence_number: 1,
                    partner_eui64: Eui64::default(),
                },
            },
            Response::GetKeyTableEntry {
                status: ok(ver, Ember),
                key: KeyStruct {
                    bitmask: 0x001A,
                    key_type: 5,
                    key: Some([7; 16]),
                    outgoing_frame_counter: 10,
                    incoming_frame_counter: 11,
                    sequence_number: 0,
                    partner_eui64: Eui64::from_u64(6),
                },
            },
            Response::SetKeyTableEntry {
                status: ok(ver, Ember),
            },
            Response::AddTransientLinkKey {
                status: ok(ver, Ember),
            },
        ];
        for r in responses {
            if !id::available(r.frame_id(), ver) {
                continue;
            }
            let bytes = r.encode_params(ver).unwrap();
            assert_eq!(
                Response::decode(r.frame_id(), ver, &bytes),
                Ok(r.clone()),
                "EZSP {n} {r:?}"
            );
        }
        let callbacks = vec![
            Callback::EnergyScanResult {
                channel: 15,
                max_rssi: -71,
            },
            Callback::NetworkFound {
                network: ZigbeeNetwork {
                    channel: 20,
                    pan_id: 0x1234,
                    extended_pan_id: [1, 2, 3, 4, 5, 6, 7, 8],
                    allowing_join: true,
                    stack_profile: 2,
                    nwk_update_id: 0,
                },
                last_hop_lqi: 180,
                last_hop_rssi: -60,
            },
            Callback::ScanComplete {
                channel: 0,
                status: ok(ver, Ember),
            },
            Callback::IncomingRouteRecord {
                source: 0x1234,
                source_eui64: Eui64::from_u64(9),
                last_hop_lqi: 200,
                last_hop_rssi: -50,
                relays: vec![0x1111, 0x2222],
            },
        ];
        for cb in callbacks {
            let bytes = cb.encode_params(ver).unwrap();
            assert_eq!(
                Callback::decode(cb.frame_id(), ver, &bytes),
                Ok(cb.clone()),
                "EZSP {n} {cb:?}"
            );
        }
    }
}

/// Byte order of the coordinator frames whose layout changes between EZSP
/// 13 (Gecko SDK 4.4.6) and 14+ (Simplicity SDK 2024.6.0 / 2025.6.3).
#[test]
fn coordinator_frames_match_the_sdk_byte_order() {
    let leave = Command::LeaveNetwork { options: 0 };
    assert_eq!(leave.encode_params(v(13)).unwrap(), Vec::<u8>::new());
    assert_eq!(leave.encode_params(v(14)).unwrap(), vec![0x00]);
    assert!(matches!(
        Command::LeaveNetwork { options: 0x20 }.encode_params(v(13)),
        Err(EncodeError::WrongLayout(_))
    ));

    let transient = Command::ImportTransientKey {
        eui64: Eui64([0xFF; 8]),
        key: *b"ZigBeeAlliance09",
        flags: 0,
    };
    let zb09 = "5A 69 67 42 65 65 41 6C 6C 69 61 6E 63 65 30 39";
    assert_eq!(
        transient.encode_params(v(13)).unwrap(),
        hex(&format!("FF FF FF FF FF FF FF FF {zb09} 00"))
    );
    assert_eq!(
        transient.encode_params(v(18)).unwrap(),
        hex(&format!("FF FF FF FF FF FF FF FF {zb09}"))
    );

    // setSourceRouteDiscoveryMode: u8 mode, u32 remaining time, in every
    // version.
    for ver in [13, 18] {
        let mode = Command::SetSourceRouteDiscoveryMode {
            mode: source_route_discovery::RESCHEDULE,
        };
        assert_eq!(mode.encode_params(v(ver)).unwrap(), vec![0x02]);
        assert_eq!(mode.frame_id(), 0x005A);
        assert_eq!(
            Response::decode(0x005A, v(ver), &hex("10 27 00 00")).unwrap(),
            Response::SetSourceRouteDiscoveryMode { remaining: 10_000 }
        );
    }

    // exportKey: the context of the network key (type 1), 18 bytes.
    let ctx = "01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00";
    assert_eq!(
        Command::ExportKey(SecManContext::network_key())
            .encode_params(v(13))
            .unwrap(),
        hex(ctx)
    );
    let key = "5A 5A 5A 5A 5A 5A 5A 5A 5A 5A 5A 5A 5A 5A 5A 5A";
    let export = |ver: u8| {
        Response::decode(
            id::EXPORT_KEY,
            v(ver),
            &hex(&if ver == 13 {
                format!("{key} 00 00 00 00")
            } else {
                format!("00 00 00 00 {key} {ctx}")
            }),
        )
        .unwrap()
    };
    for ver in [13, 14] {
        assert!(
            matches!(export(ver), Response::ExportKey { status, key, .. } if status.is_success() && key == [0x5A; 16]),
            "EZSP {ver}"
        );
    }

    // exportLinkKeyByIndex (Gecko SDK 4.4.6 `ezspExportLinkKeyByIndex`:
    // eui, key, metadata, then the sl_status_t; Simplicity SDK
    // `sl_zigbee_ezsp_sec_man_export_link_key_by_index`: the status, the
    // context, the key, the metadata). Metadata: bitmask u16, outgoing
    // and incoming frame counters u32, TTL u16.
    let eui = "08 07 06 05 04 03 02 01";
    let meta = "08 00 0A 00 00 00 0B 00 00 00 00 00";
    let lk13 = Response::decode(
        id::EXPORT_LINK_KEY_BY_INDEX,
        v(13),
        &hex(&format!("{eui} {key} {meta} 00 00 00 00")),
    )
    .unwrap();
    let lk14 = Response::decode(
        id::EXPORT_LINK_KEY_BY_INDEX,
        v(14),
        &hex(&format!(
            "00 00 00 00 04 02 00 00 {eui} 00 03 00 00 00 00 {key} {meta}"
        )),
    )
    .unwrap();
    for r in [lk13, lk14] {
        let Response::ExportLinkKeyByIndex {
            status,
            eui64,
            key,
            metadata,
            ..
        } = r
        else {
            panic!("{r:?}")
        };
        assert!(status.is_success());
        assert_eq!(
            (eui64, key),
            (Eui64::from_u64(0x0102_0304_0506_0708), [0x5A; 16])
        );
        assert_eq!(
            (
                metadata.outgoing_frame_counter,
                metadata.incoming_frame_counter
            ),
            (10, 11)
        );
    }
    // importLinkKey: index, EUI64, key; sl_status_t in every version.
    assert_eq!(
        Command::ImportLinkKey {
            index: 1,
            eui64: Eui64::from_u64(0x0102_0304_0506_0708),
            key: [0x5A; 16],
        }
        .encode_params(v(13))
        .unwrap(),
        hex(&format!("01 {eui} {key}"))
    );
    // getCurrentSecurityState: EmberStatus (u8) in 13, then bitmask and
    // the trust center's EUI64.
    let sec = Response::decode(
        id::GET_CURRENT_SECURITY_STATE,
        v(13),
        &hex(&format!("00 94 00 {eui}")),
    )
    .unwrap();
    assert!(
        matches!(sec, Response::GetCurrentSecurityState { status: Status::Ember(EmberStatus::SUCCESS), state } if state.hashed_link_keys()),
        "{sec:?}"
    );
    // set/getTokenData: token and index u32, the data as u32 size + bytes;
    // setMfgToken: token ID, length-prefixed data.
    assert_eq!(
        Command::GetTokenData {
            token: token::CREATOR_STACK_RESTORED_EUI64,
            index: 0
        }
        .encode_params(v(13))
        .unwrap(),
        hex("2A E1 00 00 00 00 00 00")
    );
    assert_eq!(
        Response::decode(
            id::GET_TOKEN_DATA,
            v(13),
            &hex(&format!("00 08 00 00 00 {eui}"))
        ),
        Ok(Response::GetTokenData {
            status: Status::Ember(EmberStatus::SUCCESS),
            data: hex(eui)
        })
    );
    assert_eq!(
        Command::SetMfgToken {
            token: MfgTokenId::CUSTOM_EUI_64,
            data: hex(eui)
        }
        .encode_params(v(13))
        .unwrap(),
        hex(&format!("0C 08 {eui}"))
    );
    // A response with key material never shows it in an error text.
    let leak = crate::host::HostError::UnexpectedResponse(export(13)).to_string();
    assert!(!leak.contains("90, 90") && !leak.contains("5A"), "{leak}");

    // startScan answers sl_status_t already in EZSP 13; scanComplete's
    // status is an EmberStatus there.
    assert_eq!(
        Response::decode(id::START_SCAN, v(13), &hex("00 00 00 00")),
        Ok(Response::StartScan {
            status: Status::Sl(SlStatus::OK)
        })
    );
    assert_eq!(
        Callback::decode(id::SCAN_COMPLETE_HANDLER, v(13), &hex("0F 00")),
        Ok(Callback::ScanComplete {
            channel: 15,
            status: Status::Ember(EmberStatus::SUCCESS)
        })
    );
    assert_eq!(
        Callback::decode(id::SCAN_COMPLETE_HANDLER, v(14), &hex("0F 00 00 00 00")),
        Ok(Callback::ScanComplete {
            channel: 15,
            status: Status::Sl(SlStatus::OK)
        })
    );
    // setManufacturerCode: the code; no response parameters up to 13,
    // `sl_status_t` from 14.
    assert_eq!(
        Command::SetManufacturerCode { code: 0x115F }.encode_params(v(13)),
        Ok(hex("5F 11"))
    );
    assert_eq!(
        Response::decode(id::SET_MANUFACTURER_CODE, v(13), &[]),
        Ok(Response::SetManufacturerCode { status: None })
    );
    assert_eq!(
        Response::decode(id::SET_MANUFACTURER_CODE, v(14), &hex("00 00 00 00")),
        Ok(Response::SetManufacturerCode {
            status: Some(Status::Sl(SlStatus::OK))
        })
    );
    // lookupNodeIdByEui64: node ID only in 13, status first from 14.
    assert_eq!(
        Response::decode(id::LOOKUP_NODE_ID_BY_EUI64, v(13), &hex("34 12")),
        Ok(Response::LookupNodeIdByEui64 {
            status: None,
            node_id: 0x1234
        })
    );
    assert_eq!(
        Response::decode(
            id::LOOKUP_NODE_ID_BY_EUI64,
            v(16),
            &hex("00 00 00 00 34 12")
        ),
        Ok(Response::LookupNodeIdByEui64 {
            status: Some(Status::Sl(SlStatus::OK)),
            node_id: 0x1234
        })
    );
    // Initial security state: 43 bytes, bitmask first.
    let state = InitialSecurityState {
        bitmask: 0x1B84,
        ..InitialSecurityState::default()
    };
    let bytes = Command::SetInitialSecurityState(state)
        .encode_params(v(13))
        .unwrap();
    assert_eq!((bytes.len(), &bytes[..2]), (43, &[0x84, 0x1B][..]));
    // Counters: as many as the NCP sends (41 in 13, 42 in 18).
    match Response::decode(id::READ_COUNTERS, v(18), &[1; 84]).unwrap() {
        Response::ReadCounters { values } => assert_eq!(values.len(), 42),
        other => panic!("{other:?}"),
    }
}

/// Byte order of the frames that differ in EZSP 8–12, from the generated
/// `command-functions.h` and `ezsp-frame-utilities.{c,h}` of Gecko SDK
/// 4.0.2 (8), 4.1.0 (9), 4.2.1 (10), 4.2.4 (11) and 4.3.1 (12).
#[test]
fn legacy_frames_match_the_sdk_byte_order() {
    let key = "5A 5A 5A 5A 5A 5A 5A 5A 5A 5A 5A 5A 5A 5A 5A 5A";
    let eui = "08 07 06 05 04 03 02 01";
    // getKey: keyType; EmberStatus, then `fetchEmberKeyStruct`: bitmask
    // u16, type, key (16), outgoing and incoming frame counters u32,
    // sequence, partner EUI64.
    let get = Command::GetKey {
        key_type: ember_key_type::CURRENT_NETWORK_KEY,
    };
    assert_eq!(get.frame_id(), 0x006A);
    assert_eq!(get.encode_params(v(8)).unwrap(), vec![0x03]);
    let net = |ver: u8| {
        Response::decode(
            id::GET_KEY,
            v(ver),
            &hex(&format!(
                "00 03 00 03 {key} 50 C3 00 00 00 00 00 00 02 00 00 00 00 00 00 00 00"
            )),
        )
        .unwrap()
    };
    for ver in [8, 9, 10, 11, 12] {
        let Response::GetKey { status, key: k } = net(ver) else {
            panic!("EZSP {ver}")
        };
        assert_eq!(status, Status::Ember(EmberStatus::SUCCESS));
        assert_eq!(
            (k.key, k.outgoing_frame_counter, k.sequence_number),
            (Some([0x5A; 16]), 50_000, 2)
        );
    }
    // A key in secure storage is a 4-byte PSA key ID
    // (`EMBER_KEY_HAS_PSA_ID` 0x0080), from Gecko SDK 4.2.0 (EmberZNet
    // 7.2.0), which is still EZSP 9; the bit is unused before.
    let psa = hex("00 83 00 03 01 00 08 00 50 C3 00 00 00 00 00 00 02 00 00 00 00 00 00 00 00");
    for ver in [8, 9, 10, 12] {
        match Response::decode(id::GET_KEY, v(ver), &psa).unwrap() {
            Response::GetKey { key, .. } => {
                assert_eq!((key.key, key.outgoing_frame_counter), (None, 50_000))
            }
            r => panic!("{r:?}"),
        }
    }
    // The key is never shown.
    let shown = format!("{:?}", net(8));
    assert!(!shown.contains("90") && net(8).has_secret(), "{shown}");
    // getKeyTableEntry: index; the same EmberKeyStruct.
    assert_eq!(
        Command::GetKeyTableEntry { index: 2 }
            .encode_params(v(8))
            .unwrap(),
        vec![0x02]
    );
    match Response::decode(
        id::GET_KEY_TABLE_ENTRY,
        v(12),
        &hex(&format!(
            "00 1E 00 05 {key} 0A 00 00 00 0B 00 00 00 00 {eui}"
        )),
    )
    .unwrap()
    {
        Response::GetKeyTableEntry { status, key: k } => {
            assert!(status.is_success());
            assert_eq!(k.partner_eui64, Eui64::from_u64(0x0102_0304_0506_0708));
            assert_eq!((k.incoming_frame_counter, k.bitmask), (11, 0x001E));
        }
        r => panic!("{r:?}"),
    }
    // setKeyTableEntry: index, address, linkKey, key; EmberStatus.
    assert_eq!(
        Command::SetKeyTableEntry {
            index: 1,
            eui64: Eui64::from_u64(0x0102_0304_0506_0708),
            link_key: true,
            key: [0x5A; 16],
        }
        .encode_params(v(11))
        .unwrap(),
        hex(&format!("01 {eui} 01 {key}"))
    );
    // addTransientLinkKey: partner, key; EmberStatus.
    assert_eq!(
        Command::AddTransientLinkKey {
            eui64: Eui64::from_u64(0x0102_0304_0506_0708),
            key: [0x5A; 16],
        }
        .encode_params(v(8))
        .unwrap(),
        hex(&format!("{eui} {key}"))
    );
    assert_eq!(
        Response::decode(id::ADD_TRANSIENT_LINK_KEY, v(8), &[0x00]),
        Ok(Response::AddTransientLinkKey {
            status: Status::Ember(EmberStatus::SUCCESS)
        })
    );
    // startScan: EmberStatus in 8, sl_status_t from 9.
    assert_eq!(
        Response::decode(id::START_SCAN, v(8), &[0x00]),
        Ok(Response::StartScan {
            status: Status::Ember(EmberStatus::SUCCESS)
        })
    );
    assert_eq!(
        Response::decode(id::START_SCAN, v(9), &hex("00 00 00 00")),
        Ok(Response::StartScan {
            status: Status::Sl(SlStatus::OK)
        })
    );
    // EmberChildData: 14 bytes in 8–9, `remainingTimeout` (u32) from 10.
    let child = format!("{eui} 04 21 43 00 00 08");
    match Response::decode(id::GET_CHILD_DATA, v(9), &hex(&format!("00 {child}"))).unwrap() {
        Response::GetChildData { data, .. } => {
            assert_eq!(
                (data.id, data.timeout, data.remaining_timeout),
                (0x4321, 8, 0)
            )
        }
        r => panic!("{r:?}"),
    }
    assert!(Response::decode(id::GET_CHILD_DATA, v(10), &hex(&format!("00 {child}"))).is_err());
    let set = Command::SetChildData {
        index: 0,
        data: ChildData {
            eui64: Eui64::from_u64(0x0102_0304_0506_0708),
            node_type: NodeType::SLEEPY_END_DEVICE,
            id: 0x4321,
            timeout: 8,
            remaining_timeout: 5,
            ..ChildData::default()
        },
    };
    assert_eq!(
        set.encode_params(v(8)).unwrap(),
        hex(&format!("00 {child}"))
    );
    assert_eq!(
        set.encode_params(v(10)).unwrap(),
        hex(&format!("00 {child} 05 00 00 00"))
    );
    // Which version has which frame (`ezsp-enum.h`).
    let has = |f: u16, ver: u8| id::available(f, v(ver));
    for ver in 8..=12 {
        assert!(has(id::GET_KEY, ver) && has(id::ADD_TRANSIENT_LINK_KEY, ver));
    }
    assert!(!has(id::GET_KEY, 13) && !has(id::GET_KEY_TABLE_ENTRY, 18));
    assert!(!has(id::GET_TOKEN_DATA, 8) && has(id::GET_TOKEN_DATA, 9));
    assert!(!has(id::EXPORT_KEY, 11) && has(id::EXPORT_KEY, 12) && has(id::EXPORT_KEY, 18));
    assert!(has(id::SET_CHILD_DATA, 8) && has(id::NETWORK_INIT, 8));
    assert_eq!(
        Command::GetNetworkKeyInfo.encode_params(v(11)),
        Err(EncodeError::NotInVersion(id::GET_NETWORK_KEY_INFO))
    );
    assert_eq!(Command::decode(id::GET_KEY, v(13), &[3]), Ok(None));
    // The other frames are framed in 8–12 as in 13.
    for cmd in coordinator_commands().into_iter().chain(commands(v(13))) {
        let (f, b13) = (cmd.frame_id(), cmd.encode_params(v(13)));
        for ver in 8..=12 {
            let same = f == id::SET_CHILD_DATA && ver < 10;
            if id::available(f, v(ver)) && b13.is_ok() && !same {
                assert_eq!(cmd.encode_params(v(ver)), b13, "EZSP {ver} {cmd:?}");
            }
        }
    }
}

/// `pollHandler` (0x0044): the child ID only in EZSP 8–10 (Gecko SDK
/// 4.0.2 – 4.2.1 `command-functions.h`), then `transmitExpected` (4.2.2,
/// EZSP 11, through Simplicity SDK 2025.6.3, EZSP 18).
#[test]
fn poll_handler_layouts_match_the_sdk_byte_order() {
    for n in VERIFIED {
        let ver = v(n);
        let (bytes, transmit_expected) = if n >= 11 {
            (hex("21 4F 01"), Some(true))
        } else {
            (hex("21 4F"), None)
        };
        let cb = Callback::Poll {
            child_id: 0x4F21,
            transmit_expected,
        };
        assert_eq!(cb.frame_id(), 0x0044);
        assert_eq!(
            Callback::decode(id::POLL_HANDLER, ver, &bytes),
            Ok(cb.clone()),
            "EZSP {n}"
        );
        assert_eq!(cb.encode_params(ver).unwrap(), bytes, "EZSP {n}");
        // A layout of the other kind is not encoded.
        let other = Callback::Poll {
            child_id: 0x4F21,
            transmit_expected: if n >= 11 { None } else { Some(false) },
        };
        assert!(other.encode_params(ver).is_err(), "EZSP {n}");
    }
    assert_eq!(
        Callback::decode(id::POLL_HANDLER, v(13), &hex("21 4F 00")),
        Ok(Callback::Poll {
            child_id: 0x4F21,
            transmit_expected: Some(false)
        })
    );
    assert!(Callback::decode(id::POLL_HANDLER, v(13), &hex("21 4F")).is_err());
}

#[test]
fn encode_and_decode_errors() {
    let unicast = Command::SendUnicast {
        kind: OutgoingMessageType::DIRECT,
        index_or_destination: 0,
        aps: aps(),
        tag: 0x100,
        message: vec![],
    };
    assert_eq!(
        unicast.encode_params(v(13)),
        Err(EncodeError::TagTooWide(0x100))
    );
    assert!(unicast.encode_params(v(14)).is_ok());
    let bcast = Command::SendBroadcast {
        destination: 0xFFFC,
        extra: BroadcastExtra::V14 {
            alias: NULL_NODE_ID,
            nwk_sequence: 0,
        },
        aps: aps(),
        radius: 0,
        tag: 1,
        message: vec![],
    };
    assert_eq!(
        bcast.encode_params(v(13)),
        Err(EncodeError::WrongLayout("sendBroadcast"))
    );
    let long = Command::SetValue {
        id: ValueId::VERSION_INFO,
        value: vec![0; 256],
    };
    assert_eq!(long.encode_params(v(18)), Err(EncodeError::TooLong(256)));
    let r = Response::NetworkInit {
        status: Status::Sl(SlStatus::OK),
    };
    assert_eq!(r.encode_params(v(13)), Err(EncodeError::StatusWidth));
    let r = Response::AddEndpoint {
        status: Status::Ember(EmberStatus::SUCCESS),
    };
    assert_eq!(
        r.encode_params(v(13)),
        Err(EncodeError::StatusWidth),
        "addEndpoint uses EzspStatus in EZSP 13"
    );

    assert_eq!(
        Response::decode(id::GET_NODE_ID, v(18), &[0x00]),
        Err(DecodeError::Truncated { at: 0 })
    );
    assert_eq!(
        Response::decode(id::NETWORK_INIT, v(14), &[0x00]),
        Err(DecodeError::Truncated { at: 0 }),
        "u32 status"
    );
    assert_eq!(
        Response::decode(id::NETWORK_INIT, v(13), &[0x00, 0x00]),
        Err(DecodeError::Trailing { extra: 1 })
    );
}

#[test]
fn status_kinds_are_version_independent() {
    use StatusKind as K;
    let kinds = [
        K::Success,
        K::NetworkUp,
        K::NetworkDown,
        K::NotJoined,
        K::NetworkOpened,
        K::NetworkClosed,
        K::DeliveryFailed,
        K::MaxMessageLimitReached,
        K::MessageTooLong,
        K::InvalidCall,
    ];
    for n in VERIFIED {
        for k in kinds {
            let s = Status::for_version(v(n), StatusFamily::Ember, k).unwrap();
            assert!(s.matches(v(n), StatusFamily::Ember));
            let expected = if n >= 14 && k == K::InvalidCall {
                K::EzspError
            } else {
                k
            };
            assert_eq!(s.kind(), expected, "EZSP {n} {k:?}");
        }
    }
    assert_eq!(Status::Ember(EmberStatus::NETWORK_UP).kind(), K::NetworkUp);
    assert_eq!(Status::Sl(SlStatus(0x0015)).kind(), K::NetworkUp);
    assert_eq!(Status::Sl(SlStatus(0x0C1E)).kind(), K::EzspError);
    assert_eq!(
        Status::Ezsp(EzspStatus::ERROR_INVALID_ID).kind(),
        K::InvalidId
    );
    assert_eq!(Status::Sl(SlStatus(0x1234)).kind(), K::Other);
    assert_eq!(
        format!("{:?}", Status::Sl(SlStatus::ZIGBEE_DELIVERY_FAILED)),
        "SlStatus::ZIGBEE_DELIVERY_FAILED"
    );
    assert_eq!(format!("{:?}", EmberStatus(0x42)), "EmberStatus(0x42)");
}

#[test]
fn version_policy() {
    let p = VersionPolicy::default();
    assert_eq!(p.check(7), Err(VersionError::TooOld { ncp: 7 }));
    assert_eq!(p.check(4), Err(VersionError::TooOld { ncp: 4 }));
    for n in VERIFIED {
        assert_eq!(p.check(n), Ok(v(n)));
    }
    assert_eq!(p.check(15), Err(VersionError::Unverified { ncp: 15 }));
    assert_eq!(
        p.check(MAX_VERIFIED_VERSION + 1),
        Err(VersionError::Unverified { ncp: 20 })
    );
    let open = VersionPolicy {
        accept_unverified: true,
    };
    assert_eq!(open.check(20), Ok(v(20)));
    assert_eq!(open.check(7), Err(VersionError::TooOld { ncp: 7 }));
    assert!(!v(13).uses_sl_status() && !v(13).wide_message_tag() && !v(13).alias_fields());
    assert!(v(12).legacy_keys() && !v(13).legacy_keys());
    assert!(!v(8).token_interface() && v(9).token_interface());
    assert!(!v(8).scan_sl_status() && v(9).scan_sl_status());
    assert!(!v(9).child_remaining_timeout() && v(10).child_remaining_timeout());
    assert!(v(11).runtime_packet_buffers() && !v(12).runtime_packet_buffers());
    assert!(
        v(13).is_hardware_verified()
            && v(9).is_hardware_verified()
            && v(19).is_hardware_verified()
            && !v(8).is_hardware_verified()
            && !v(12).is_hardware_verified()
    );
    assert!(v(14).uses_sl_status() && v(14).wide_message_tag() && v(14).alias_fields());
    assert_eq!(StackVersion(0x7450).to_string(), "7.4.5.0");
    assert_eq!(StackVersion(0x8231).to_string(), "8.2.3.1");
}

#[test]
fn frame_header_formats() {
    // UG101 §3 example payloads are legacy-format version frames.
    let legacy = hex("00 80 00 02 02 11 30");
    let (h, p) = frame::parse(&legacy).unwrap();
    assert!(h.is_legacy() && h.control.is_response());
    assert_eq!(
        (h.sequence, h.frame_id, p),
        (0, id::VERSION, &hex("02 02 11 30")[..])
    );
    assert_eq!(
        Response::decode(h.frame_id, v(13), p),
        Ok(Response::Version {
            protocol_version: 2,
            stack_type: 2,
            stack_version: StackVersion(0x3011),
        })
    );
    assert_eq!(frame::legacy_version_command(0, 2), hex("00 00 00 02"));
    assert_eq!(
        frame::command(7, id::GET_NETWORK_PARAMETERS, &[]),
        hex("07 00 01 28 00")
    );

    let callback = hex("07 B5 01 45 00 AA");
    let (h, p) = frame::parse(&callback).unwrap();
    assert_eq!((h.frame_id, p), (id::INCOMING_MESSAGE_HANDLER, &[0xAA][..]));
    let c = h.control;
    assert!(c.overflow() && !c.truncated() && c.callback_pending());
    assert_eq!(c.callback_type(), CallbackType::Async);
    assert_eq!(c.network_index(), 1);
    assert_eq!(
        frame::parse(&hex("07 01 01 05 00"))
            .unwrap()
            .0
            .control
            .sleep_mode(),
        1
    );

    assert_eq!(frame::parse(&hex("00 80")), Err(HeaderError::TooShort(2)));
    assert_eq!(
        frame::parse(&hex("00 80 01 05")),
        Err(HeaderError::TooShort(4))
    );
    assert_eq!(
        frame::parse(&hex("00 80 81 05 00")),
        Err(HeaderError::SecurityOrPadding { fc_high: 0x81 })
    );
    assert_eq!(
        frame::parse(&hex("00 80 41 05 00")),
        Err(HeaderError::SecurityOrPadding { fc_high: 0x41 })
    );
    assert_eq!(
        frame::parse(&hex("00 80 05 05 00")),
        Err(HeaderError::ReservedBits { fc_high: 0x05 })
    );
    assert_eq!(
        frame::parse(&hex("00 80 18 00")),
        Err(HeaderError::UnsupportedFormat { byte2: 0x18 })
    );
}

fn ncp_response(seq: u8, flags: ResponseFlags, r: &Response, ver: EzspVersion) -> Vec<u8> {
    frame::response(seq, flags, r.frame_id(), &r.encode_params(ver).unwrap())
}

#[test]
fn session_negotiates_with_a_legacy_first_frame() {
    let mut s = Session::new();
    assert_eq!(
        s.encode(&Command::NetworkState),
        Err(SessionError::VersionNotSet)
    );
    let (seq, bytes) = s.encode(&Command::Version { desired: 18 }).unwrap();
    assert_eq!(bytes, vec![0, 0x00, 0x00, 18], "legacy format");
    assert_eq!(s.encode(&Command::Nop), Err(SessionError::Busy));
    let legacy =
        frame::legacy_version_response(seq, ResponseFlags::default(), &[13, 2, 0x50, 0x74]);
    let Inbound::Response { response, .. } = s.on_frame(&legacy).unwrap() else {
        panic!()
    };
    assert_eq!(
        response,
        Response::Version {
            protocol_version: 13,
            stack_type: 2,
            stack_version: StackVersion(0x7450)
        }
    );

    let (seq, bytes) = s.encode(&Command::Version { desired: 13 }).unwrap();
    assert_eq!(
        bytes,
        vec![1, 0x00, 0x01, 0x00, 0x00, 13],
        "extended format afterwards"
    );
    let r = Response::Version {
        protocol_version: 13,
        stack_type: 2,
        stack_version: StackVersion(0x7450),
    };
    assert!(matches!(
        s.on_frame(&ncp_response(seq, ResponseFlags::default(), &r, v(13))),
        Ok(Inbound::Response { .. })
    ));
    s.set_version(v(13));

    let (seq, bytes) = s.encode(&Command::NetworkState).unwrap();
    assert_eq!(bytes, vec![2, 0x00, 0x01, 0x18, 0x00]);
    let resp = Response::NetworkState {
        state: NetworkStatus::JOINED_NETWORK,
    };
    assert_eq!(
        s.on_frame(&ncp_response(seq, ResponseFlags::default(), &resp, v(13))),
        Ok(Inbound::Response {
            sequence: 2,
            response: resp,
            flags: Flags::default()
        })
    );
    s.reset();
    let (_, bytes) = s.encode(&Command::Version { desired: 18 }).unwrap();
    assert_eq!(bytes.len(), 4, "legacy again after a reset");
}

#[test]
fn session_correlates_and_classifies() {
    let mut s = Session::new();
    s.set_version(v(18));
    let state = Response::NetworkState {
        state: NetworkStatus::NO_NETWORK,
    };

    // A callback between command and response does not complete it.
    let (seq, _) = s.encode(&Command::NetworkState).unwrap();
    let cb = Callback::StackStatus {
        status: Status::Sl(SlStatus::NETWORK_UP),
    };
    let cb_frame = frame::response(
        seq.wrapping_sub(1),
        ResponseFlags {
            async_callback: true,
            ..Default::default()
        },
        cb.frame_id(),
        &cb.encode_params(v(18)).unwrap(),
    );
    assert_eq!(
        s.on_frame(&cb_frame),
        Ok(Inbound::Callback {
            callback: cb,
            flags: Flags::default(),
            trailing: 0,
        })
    );
    assert_eq!(s.outstanding(), Some(seq));
    let wrong_seq = ncp_response(seq.wrapping_add(5), ResponseFlags::default(), &state, v(18));
    assert!(matches!(
        s.on_frame(&wrong_seq),
        Ok(Inbound::Unexpected { .. })
    ));
    let flags = ResponseFlags {
        overflow: true,
        ..Default::default()
    };
    let Ok(Inbound::Response { flags, .. }) = s.on_frame(&ncp_response(seq, flags, &state, v(18)))
    else {
        panic!()
    };
    assert!(flags.overflow, "overflow surfaced");

    // invalidCommand answers the outstanding command by sequence.
    let (seq, _) = s
        .encode(&Command::Raw {
            frame_id: 0x7777,
            params: vec![],
        })
        .unwrap();
    let invalid = Response::InvalidCommand {
        reason: EzspStatus::ERROR_INVALID_FRAME_ID,
    };
    assert_eq!(
        s.on_frame(&ncp_response(
            seq,
            ResponseFlags::default(),
            &invalid,
            v(18)
        )),
        Ok(Inbound::Response {
            sequence: seq,
            response: invalid,
            flags: Flags::default()
        })
    );

    // Raw commands get raw responses.
    let (seq, bytes) = s
        .encode(&Command::Raw {
            frame_id: 0x0081,
            params: vec![1, 0xAA],
        })
        .unwrap();
    assert_eq!(&bytes[3..], &[0x81, 0x00, 1, 0xAA]);
    let echo = frame::response(seq, ResponseFlags::default(), 0x0081, &[1, 0xAA]);
    assert!(matches!(
        s.on_frame(&echo),
        Ok(Inbound::Response {
            response: Response::Raw {
                frame_id: 0x0081,
                ..
            },
            ..
        })
    ));

    // Truncated responses are reported, not decoded.
    let (seq, _) = s.encode(&Command::NetworkState).unwrap();
    let truncated = ncp_response(
        seq,
        ResponseFlags {
            truncated: true,
            ..Default::default()
        },
        &state,
        v(18),
    );
    assert!(matches!(
        s.on_frame(&truncated),
        Ok(Inbound::Truncated {
            frame_id: id::NETWORK_STATE,
            ..
        })
    ));

    // A late response after a timeout is unexpected.
    let (seq, _) = s.encode(&Command::NetworkState).unwrap();
    assert_eq!(s.abandon(), Some(seq));
    assert!(matches!(
        s.on_frame(&ncp_response(seq, ResponseFlags::default(), &state, v(18))),
        Ok(Inbound::Unexpected { .. })
    ));

    // A response that does not decode for the version.
    let (seq, _) = s
        .encode(&Command::NetworkInit {
            bitmask: NetworkInitBitmask::NO_OPTIONS,
        })
        .unwrap();
    let narrow = frame::response(seq, ResponseFlags::default(), id::NETWORK_INIT, &[0x00]);
    assert!(matches!(
        s.on_frame(&narrow),
        Ok(Inbound::BadResponse { .. })
    ));

    assert_eq!(
        s.on_frame(&hex("00 00 01 05 00")),
        Err(SessionError::WrongDirection)
    );
    assert_eq!(
        s.on_frame(&hex("00 98 01 19 00 00 00 00 00")),
        Err(SessionError::ReservedCallbackType)
    );
}

/// Frames from SONOFF's EmberZNet 7.4.5 NCP (Dongle Max, EZSP 13), as
/// captured: `incomingMessageHandler` of a device that joined in the NCP's
/// session carries one byte (0x02) after the message. The SDK host reads
/// the fields and ignores it; refusing the frame lost every response of the
/// device (its interview ended `partial` with nothing learned).
#[test]
fn incoming_messages_with_a_trailing_byte_are_taken() {
    let mut s = Session::new();
    s.set_version(v(13));
    // Node_Desc_rsp (ZDO 0x8002, TSN 1) from 0x3C5B, an end device.
    let node_desc = hex(
        "62 90 01 45 00 00 00 00 02 80 00 00 40 00 00 00 01 FF E7 5B 3C FF FF 11 \
         01 00 5B 3C 02 40 80 00 00 7F 7F 00 00 2C 7F 00 00 02",
    );
    match s.on_frame(&node_desc) {
        Ok(Inbound::Callback {
            callback:
                Callback::IncomingMessage {
                    kind,
                    aps,
                    info,
                    message,
                },
            trailing,
            ..
        }) => {
            assert_eq!(kind, IncomingMessageType::UNICAST);
            assert_eq!((aps.profile_id, aps.cluster_id), (0x0000, 0x8002));
            assert_eq!((aps.source_endpoint, aps.destination_endpoint), (0, 0));
            assert_eq!(aps.options, ApsOptions::RETRY);
            assert_eq!(aps.sequence, 1);
            assert_eq!((info.last_hop_lqi, info.last_hop_rssi), (0xFF, -25));
            assert_eq!(info.sender, 0x3C5B);
            assert_eq!(message.len(), 17);
            assert_eq!(
                &message[..4],
                &[0x01, 0x00, 0x5B, 0x3C],
                "TSN, status, NWK address"
            );
            assert_eq!(trailing, 1);
        }
        other => panic!("{other:?}"),
    }
    // Its Device_annce broadcast (ZDO 0x0013).
    let annce = hex(
        "62 90 01 45 00 04 00 00 13 00 00 00 00 00 00 00 00 FF E8 5B 3C FF FF 0C \
         F2 5B 3C 0C 0B 0A 00 00 F9 55 60 80 02",
    );
    assert!(matches!(
        s.on_frame(&annce),
        Ok(Inbound::Callback {
            callback: Callback::IncomingMessage { kind: IncomingMessageType::BROADCAST, ref message, .. },
            trailing: 1,
            ..
        }) if message.len() == 12 && message[3..11] == [0x0C, 0x0B, 0x0A, 0x00, 0x00, 0xF9, 0x55, 0x60]
    ));
    // A message that is cut short still fails.
    let cut = &node_desc[..node_desc.len() - 3];
    assert!(matches!(s.on_frame(cut), Ok(Inbound::BadCallback { .. })));
}
