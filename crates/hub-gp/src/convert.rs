//! Between zigbee-gp's types and hub-coord's.

use hub_coord::gp::{self, GpSinkRecord, GpTranslation, TranslationPayload, frame_result};
use zigbee_gp::cluster::{Pairing, PairingSink};
use zigbee_gp::config::{TranslationRecord, TtPayload};
use zigbee_gp::proxy::SinkGroup;
use zigbee_gp::sink::{DEFAULT_SINK_COUNTER_PERSIST_STRIDE, SinkConfig, SinkDrop, SinkEntry, SinkOutcome};
use zigbee_gp::types::{CommunicationMode, GpdId, KeyType, SecurityLevel, derive_alias};

/// zigbee-gp keeps an IEEE address in wire order.
pub fn gpd_id(id: &GpdId) -> gp::GpdId {
    match *id {
        GpdId::SrcId(s) => gp::GpdId::SrcId(s),
        GpdId::Ieee { ieee, endpoint } => gp::GpdId::Ieee { ieee: u64::from_le_bytes(ieee), endpoint },
    }
}

pub fn sink_gpd_id(id: &gp::GpdId) -> GpdId {
    match *id {
        gp::GpdId::SrcId(s) => GpdId::SrcId(s),
        gp::GpdId::Ieee { ieee, endpoint } => GpdId::Ieee { ieee: ieee.to_le_bytes(), endpoint },
    }
}

/// The record as an NCP with its key export locked reports it: the key
/// stays in the sink.
pub fn record(e: &SinkEntry) -> GpSinkRecord {
    GpSinkRecord {
        gpd_id: gpd_id(&e.gpd_id),
        device_id: e.device_id,
        communication_mode: e.communication_mode as u8,
        group: e.groups.first().map_or(0xFFFF, |g| g.group),
        assigned_alias: e.assigned_alias.unwrap_or(0xFFFF),
        flags: u8::from(e.mac_seq_cap) | u8::from(e.rx_on_cap) << 1 | u8::from(e.fixed_location) << 2,
        security_level: e.security_level as u8,
        key_type: e.key_type as u8,
        key: None,
        frame_counter: e.frame_counter,
        groupcast_radius: e.groupcast_radius,
    }
}

/// The record of a stored entry for another sink, with its key. Its counter
/// covers the frames accepted since it was written.
pub fn keyed_record(e: &SinkEntry) -> GpSinkRecord {
    let unwritten = if e.counter_exact() || !e.security_level.is_protected() { 0 } else { DEFAULT_SINK_COUNTER_PERSIST_STRIDE };
    GpSinkRecord { key: e.key, frame_counter: e.frame_counter.saturating_add(unwritten), ..record(e) }
}

/// The entry of an NCP's record; `None`: its key is missing, or it is none
/// the sink can hold.
pub fn entry(r: &GpSinkRecord) -> Option<SinkEntry> {
    let level = SecurityLevel::from_bits(r.security_level);
    let mut e = SinkEntry::new(sink_gpd_id(&r.gpd_id));
    e.communication_mode = CommunicationMode::from_bits(r.communication_mode);
    e.device_id = r.device_id;
    e.mac_seq_cap = r.flags & 0x01 != 0;
    e.rx_on_cap = r.flags & 0x02 != 0;
    e.fixed_location = r.flags & 0x04 != 0;
    e.assigned_alias = (r.assigned_alias != 0xFFFF).then_some(r.assigned_alias);
    e.groupcast_radius = r.groupcast_radius;
    if e.communication_mode == CommunicationMode::CommissionedGroupcast {
        e.groups.push(SinkGroup { group: r.group, alias: None }).ok()?;
    }
    if level.is_protected() {
        e.security_level = level;
        e.key_type = KeyType::from_bits(r.key_type).ok()?;
        e.key = Some(r.key?);
    }
    e.frame_counter = r.frame_counter;
    Some(e)
}

/// Whether `r`, which has no key, can be under the key of `e`: the same
/// level and key type, and a counter that went on.
pub fn same_security(e: &SinkEntry, r: &GpSinkRecord) -> bool {
    e.security_level as u8 == r.security_level && e.key_type as u8 == r.key_type && r.frame_counter >= e.frame_counter
}

/// `EVT_GP_FRAME.result` of an accepted frame.
pub fn result(o: SinkOutcome) -> Option<u8> {
    Some(match o {
        SinkOutcome::Translated => frame_result::TRANSLATED,
        SinkOutcome::PassedThrough => frame_result::PASSED_THROUGH,
        SinkOutcome::Commissioned => frame_result::COMMISSIONED,
        SinkOutcome::CommissioningReplySent => frame_result::COMMISSIONING_REPLY_SENT,
        SinkOutcome::Decommissioned => frame_result::DECOMMISSIONED,
        SinkOutcome::CommissioningStep => frame_result::COMMISSIONING_STEP,
        SinkOutcome::ChannelConfigurationSent => frame_result::CHANNEL_CONFIGURATION_SENT,
        SinkOutcome::Dropped(_) => return None,
    })
}

/// `EVT_GP_COMMISSIONING_FAILED.reason`. A catch-all: zigbee-gp's
/// `involve-tc` adds a reason when another crate of the build enables it.
#[allow(unreachable_patterns)]
pub fn drop_reason(d: SinkDrop) -> u8 {
    match d {
        SinkDrop::Invalid => 1,
        SinkDrop::NotCommissioning => 2,
        SinkDrop::NoEntry => 3,
        SinkDrop::SecurityMismatch => 4,
        SinkDrop::AuthFailed => 5,
        SinkDrop::Stale => 6,
        SinkDrop::Duplicate => 7,
        SinkDrop::SecurityPolicy => 8,
        SinkDrop::NoKey => 9,
        SinkDrop::NoTempMaster => 10,
        SinkDrop::TableFull => 11,
        SinkDrop::Unsupported => 12,
        SinkDrop::QueueFull => 13,
        SinkDrop::DescriptionTimeout => 15,
        _ => 14,
    }
}

/// GP Pairing for `e`, as the sink sends it when it pairs a GPD.
pub fn pairing(e: &SinkEntry, own_nwk: u16, own_ieee: [u8; 8]) -> Pairing {
    let protected = e.security_level.is_protected();
    let sink = match e.communication_mode {
        CommunicationMode::DerivedGroupcast => PairingSink::Group(derive_alias(&e.gpd_id)),
        CommunicationMode::CommissionedGroupcast => PairingSink::Group(e.groups.first().map_or(0xFFFF, |g| g.group)),
        _ => PairingSink::Unicast { ieee: own_ieee, nwk: own_nwk },
    };
    let groupcast = matches!(sink, PairingSink::Group(_));
    Pairing {
        gpd_id: e.gpd_id,
        add_sink: true,
        remove_gpd: false,
        communication_mode: e.communication_mode,
        gpd_fixed: e.fixed_location,
        mac_seq_cap: e.mac_seq_cap,
        security_level: e.security_level,
        key_type: e.key_type,
        sink,
        device_id: Some(e.device_id),
        frame_counter: (e.mac_seq_cap || protected).then_some(e.frame_counter),
        key: e.key.filter(|_| protected),
        assigned_alias: e.assigned_alias,
        groupcast_radius: (groupcast && e.groupcast_radius != 0).then_some(e.groupcast_radius),
    }
}

/// The hub's sink before `gp/config` changes it: the defaults of the
/// zigbee-rs NCP's sink with the engine's (pre-commissioned groupcast to
/// `group`, unsecured GPDs allowed).
pub fn sink_config(group: u16) -> SinkConfig {
    SinkConfig {
        communication_mode: CommunicationMode::CommissionedGroupcast,
        commissioned_group: Some(group),
        security_level: 0,
        endpoint: None,
        counter_persist_stride: DEFAULT_SINK_COUNTER_PERSIST_STRIDE,
        ..SinkConfig::default()
    }
}

pub fn translation(t: &TranslationRecord<'_>) -> GpTranslation {
    GpTranslation {
        gpd_command: t.gpd_command,
        endpoint: t.endpoint,
        profile: t.profile,
        cluster: t.cluster,
        zcl_command: t.zcl_command,
        payload: match t.payload {
            TtPayload::Derived => TranslationPayload::Derived,
            TtPayload::CopyGpd => TranslationPayload::Copy,
            TtPayload::Fixed(p) => TranslationPayload::Fixed(p.to_vec()),
        },
    }
}

pub fn translation_record(t: &GpTranslation) -> TranslationRecord<'_> {
    TranslationRecord {
        index: 0xFF,
        gpd_command: t.gpd_command,
        endpoint: t.endpoint,
        profile: t.profile,
        cluster: t.cluster,
        zcl_command: t.zcl_command,
        payload: match &t.payload {
            TranslationPayload::Derived => TtPayload::Derived,
            TranslationPayload::Copy => TtPayload::CopyGpd,
            TranslationPayload::Fixed(p) => TtPayload::Fixed(p),
        },
        additional_info: None,
    }
}
