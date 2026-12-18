//! Support coverage of a device without a definition (spec 5.6): whether
//! the generic tier exposes everything the interview found (the device
//! record's `support`, API 1.13), and what it does not (`support_gaps`).
//!
//! The structural gaps are found when the device is resolved and kept with
//! its resolution ([`crate::resolve::Resolution::gaps`]); the record adds
//! those that change without a resolution (the interview's state, the
//! reporting the device refused). Small on purpose (the lite images): one
//! plain record type and one table-driven JSON encoder.

use serde_json::{Map, Value as J};

use crate::device::AttrCache;
use crate::fingerprint::Fingerprint;
use crate::generic::Support;
use crate::gp::GP_ENDPOINT;
use crate::gp::generic::SEEN_COMMANDS;
use crate::model::{Binding, EntityDef, GpBinding, Press};
use crate::resolve::ResolvedEntity;
use crate::zcl::{PROFILE_GP, cluster as cl};

/// Gaps listed in a device record, at most.
pub const MAX_GAPS: usize = 8;

/// What a [`Gap`] is (its `kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum GapKind {
    /// Interview not complete (in progress, partial or imported): what the
    /// device has is not known.
    InterviewIncomplete,
    /// Tuya EF00 datapoints (they need a definition): `ep`.
    TuyaEf00,
    /// A manufacturer-specific server cluster (0xFC00 and above): `ep`,
    /// `cluster`.
    MfrCluster,
    /// A standard server cluster no generic rule exposes: `ep`, `cluster`.
    UnmappedCluster,
    /// A manufacturer-specific attribute the device answered or reported:
    /// with a manufacturer code (`mfr`), or one in the IDs ZCL keeps from
    /// standard attributes (0x5000 and above, not a global one), as
    /// Xiaomi's 0xFF01 or Tuya's 0x80xx have: `ep`, `cluster`, `attr`.
    MfrAttribute,
    /// The device refused to report an attribute of `cluster` that an
    /// entity shows.
    ReportingRefused,
    /// A Green Power device with manufacturer-specific commands or device
    /// ID.
    GpManufacturer,
}

/// `kind` of each [`GapKind`], and the fields it has (bits: endpoint,
/// cluster, attribute and manufacturer).
const KINDS: [(&str, u8); 7] = [
    ("interview_incomplete", 0),
    ("tuya_ef00", 1),
    ("mfr_cluster", 3),
    ("unmapped_cluster", 3),
    ("mfr_attribute", 15),
    ("reporting_refused", 2),
    ("gp_manufacturer", 0),
];

/// Something of a device the generic tier does not expose; the fields its
/// [`GapKind`] does not name are 0.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    /// What it is.
    pub kind: GapKind,
    /// Endpoint.
    pub ep: u8,
    /// Cluster.
    pub cluster: u16,
    /// Attribute.
    pub attr: u16,
    /// Manufacturer code of the frames.
    pub mfr: Option<u16>,
}

impl Gap {
    /// A gap of `kind` on `ep`, `cluster`.
    pub fn new(kind: GapKind, ep: u8, cluster: u16) -> Self {
        Self {
            kind,
            ep,
            cluster,
            attr: 0,
            mfr: None,
        }
    }

    /// The gap in the device record.
    pub fn to_json(&self) -> J {
        let (kind, fields) = KINDS[self.kind as usize];
        let mut m = Map::new();
        m.insert("kind".into(), kind.into());
        let values = [
            Some(u16::from(self.ep)),
            Some(self.cluster),
            Some(self.attr),
            self.mfr,
        ];
        let names = ["endpoint", "cluster", "attribute", "manufacturer"];
        for (i, (name, v)) in names.into_iter().zip(values).enumerate() {
            if let Some(v) = v.filter(|_| fields >> i & 1 != 0) {
                m.insert(name.into(), v.into());
            }
        }
        J::Object(m)
    }
}

impl std::fmt::Debug for Gap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_json())
    }
}

/// Server clusters that need no entity: identity, addressing and
/// maintenance (Basic, Identify, Groups, Scenes, Alarms, Time,
/// Commissioning, Partition, OTA, Poll Control, Green Power, Keep-Alive,
/// Diagnostics, Touchlink), and those the generic tier exposes only when
/// the device has their optional attributes (Device Temperature).
fn infrastructure(c: u16) -> bool {
    matches!(
        c,
        cl::BASIC
            | cl::IDENTIFY
            | cl::GROUPS
            | cl::SCENES
            | 0x0009
            | cl::TIME
            | 0x0015
            | 0x0016
            | cl::OTA
            | cl::POLL_CONTROL
            | cl::GREEN_POWER
            | 0x0025
            | cl::DEVICE_TEMPERATURE
            | cl::DIAGNOSTICS
            | 0x1000
    )
}

fn bound(b: &Binding, c: u16) -> bool {
    match b {
        Binding::Zcl(z) => z.cluster == c,
        Binding::IasWarning => c == cl::IAS_WD,
        Binding::Gp(GpBinding::Report { cluster, .. }) => *cluster == c,
        _ => false,
    }
}

/// Whether generic entity `e` on its endpoint reads or writes `c` (the
/// generic tier's server-cluster entities bind it; commands of client
/// clusters are not looked at).
fn uses(e: &EntityDef, c: u16) -> bool {
    bound(&e.value.binding, c)
        || e.parts.iter().any(|(_, v)| bound(&v.binding, c))
        || matches!(e.press.as_deref(), Some(Press::Cmd { cluster, .. }) if *cluster == c)
}

/// The structural gaps of a device that only the generic tier serves:
/// its server clusters (fingerprint; for a GPD the announced ones and
/// those of the attributes it reported) against the generic entities, and
/// the manufacturer-specific attributes it answered or reported. A GPD's
/// manufacturer-specific device ID or commands (announced or seen) are
/// one gap.
/// `battery`: the device's effective power is a battery (Power
/// Configuration is then expected to give the battery entities).
pub fn structural_gaps(
    fp: &Fingerprint,
    entities: &[ResolvedEntity],
    attrs: &AttrCache,
    battery: bool,
) -> Box<[Gap]> {
    let mut v = Vec::new();
    let mut clusters: Vec<(u8, u16)> = Vec::new();
    if let Some(g) = &fp.gp {
        let mfr_cmd = |c: u8| (0xB0..=0xBF).contains(&c);
        if g.device_id == 0xFE
            || g.commands.iter().any(|&c| mfr_cmd(c))
            || attrs
                .keys()
                .any(|(e, c, a, _)| e == GP_ENDPOINT && c == SEEN_COMMANDS && mfr_cmd(a as u8))
        {
            v.push(Gap::new(GapKind::GpManufacturer, 0, 0));
        }
        clusters.extend(g.server_clusters.iter().map(|&c| (GP_ENDPOINT, c)));
        for (e, c, _, m) in attrs.keys() {
            // A manufacturer attribute of a standard cluster: below.
            if e == GP_ENDPOINT
                && c != SEEN_COMMANDS
                && (m.is_none() || c >= 0xFC00)
                && !clusters.contains(&(e, c))
            {
                clusters.push((e, c));
            }
        }
    } else {
        for epd in &fp.endpoints {
            if epd.ep != 0 && epd.profile != PROFILE_GP {
                // A battery button's On/Off server: its presses are the
                // `action` event's (`generic::remote_action`).
                let button = crate::generic::sends_on_off(epd, battery);
                clusters.extend(
                    epd.in_clusters
                        .iter()
                        .filter(|&&c| !(button && c == cl::ON_OFF))
                        .map(|&c| (epd.ep, c)),
                );
            }
        }
    }
    for (ep, c) in clusters {
        let kind = match c {
            cl::TUYA => GapKind::TuyaEf00,
            0xFC00.. => GapKind::MfrCluster,
            cl::POWER_CONFIG if !battery => continue,
            _ if infrastructure(c) || entities.iter().any(|e| e.ep == ep && uses(&e.def, c)) => {
                continue;
            }
            _ => GapKind::UnmappedCluster,
        };
        let cluster = if kind == GapKind::TuyaEf00 { 0 } else { c };
        v.push(Gap::new(kind, ep, cluster));
    }
    for ((ep, cluster, attr, mfr), a) in attrs.iter() {
        // Listed once with their cluster.
        if a.support == Support::Supported
            && cluster != cl::TUYA
            && cluster < 0xFC00
            && (mfr.is_some() || (0x5000..0xFFFD).contains(&attr))
        {
            v.push(Gap {
                kind: GapKind::MfrAttribute,
                ep,
                cluster,
                attr,
                mfr,
            });
        }
    }
    v.truncate(MAX_GAPS);
    v.into_boxed_slice()
}

/// The record's `support` and `support_gaps` (empty: none listed).
/// `definition`: a layer above the generic one; `incomplete`: the
/// interview is not complete; `unreportable`: the configure's refused
/// reporting (`(ep, cluster, attribute)`).
pub fn support(
    definition: bool,
    incomplete: bool,
    structural: &[Gap],
    unreportable: &[(u8, u16, u16)],
) -> (&'static str, Vec<J>) {
    if definition {
        return ("definition", Vec::new());
    }
    let mut gaps = Vec::new();
    if incomplete {
        gaps.push(Gap::new(GapKind::InterviewIncomplete, 0, 0).to_json());
    }
    gaps.extend(structural.iter().map(Gap::to_json));
    let mut refused: Vec<u16> = Vec::new();
    for &(_, cluster, _) in unreportable {
        if !refused.contains(&cluster) {
            refused.push(cluster);
            gaps.push(Gap::new(GapKind::ReportingRefused, 0, cluster).to_json());
        }
    }
    gaps.truncate(MAX_GAPS);
    let tier = if gaps.is_empty() {
        "generic_complete"
    } else {
        "generic_partial"
    };
    (tier, gaps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::EndpointFp;
    use crate::generic::{GenericInput, generic_entities};
    use crate::model::{LayerSource, PowerKind};
    use crate::zcl::{PROFILE_HA, ZclValue};
    use serde_json::json;
    use std::sync::Arc;

    fn fp(ins: &[u16], outs: &[u16]) -> Fingerprint {
        Fingerprint {
            endpoints: vec![EndpointFp {
                ep: 1,
                profile: PROFILE_HA,
                device_id: 0x0302,
                in_clusters: ins.to_vec(),
                out_clusters: outs.to_vec(),
            }],
            rx_on_when_idle: Some(false),
            ..Default::default()
        }
    }

    fn gaps_of(fp: &Fingerprint, attrs: &AttrCache) -> Box<[Gap]> {
        let ents: Vec<ResolvedEntity> = generic_entities(
            fp,
            &GenericInput {
                attrs,
                power: PowerKind::Battery,
            },
        )
        .into_iter()
        .map(|d| ResolvedEntity {
            ep: d.ep.unwrap_or(0),
            def: Arc::new(d),
            source: LayerSource::Generic,
        })
        .collect();
        structural_gaps(fp, &ents, attrs, true)
    }

    fn sensor_attrs() -> AttrCache {
        let mut a = AttrCache::default();
        a.set(1, cl::POWER_CONFIG, 0x0021, None, Some(ZclValue::Uint(200)));
        a.set(1, cl::TEMPERATURE, 0x0000, None, Some(ZclValue::Int(2150)));
        a.set(1, cl::HUMIDITY, 0x0000, None, Some(ZclValue::Uint(4000)));
        a
    }

    /// A standard temperature/humidity/battery sensor (the zigbee-rs
    /// ESP32-C6 sensor's clusters): everything generic.
    #[test]
    fn a_standard_sensor_is_generic_complete() {
        let f = fp(
            &[
                cl::BASIC,
                cl::POWER_CONFIG,
                cl::IDENTIFY,
                cl::DEVICE_TEMPERATURE,
                cl::POLL_CONTROL,
                cl::TEMPERATURE,
                cl::HUMIDITY,
            ],
            &[cl::OTA, cl::IDENTIFY],
        );
        let g = gaps_of(&f, &sensor_attrs());
        assert!(g.is_empty(), "{g:?}");
        assert_eq!(support(false, false, &g, &[]), ("generic_complete", vec![]));
        // Not while it is interviewed.
        assert_eq!(
            support(false, true, &g, &[]),
            (
                "generic_partial",
                vec![json!({"kind": "interview_incomplete"})]
            )
        );
    }

    /// A manufacturer cluster, Tuya EF00, a cluster no generic rule
    /// exposes, a manufacturer-specific attribute and refused reporting
    /// are gaps; a definition hides them.
    #[test]
    fn what_generic_does_not_expose_is_listed() {
        let f = fp(
            &[
                cl::BASIC,
                cl::POWER_CONFIG,
                cl::TEMPERATURE,
                cl::HUMIDITY,
                0x000D,
                cl::TUYA,
                0xFCC0,
            ],
            &[],
        );
        let mut a = sensor_attrs();
        a.set(
            1,
            cl::HUMIDITY,
            0x0010,
            Some(0x1037),
            Some(ZclValue::Uint(1)),
        );
        // Answered UNSUPPORTED_ATTRIBUTE: nothing to expose.
        a.set(1, cl::HUMIDITY, 0x0011, Some(0x1037), None);
        // Global: Cluster Revision.
        a.set(1, cl::HUMIDITY, 0xFFFD, None, Some(ZclValue::Uint(2)));
        let g = gaps_of(&f, &a);
        assert_eq!(
            &*g,
            &[
                Gap::new(GapKind::UnmappedCluster, 1, 0x000D),
                Gap::new(GapKind::TuyaEf00, 1, 0),
                Gap::new(GapKind::MfrCluster, 1, 0xFCC0),
                Gap {
                    kind: GapKind::MfrAttribute,
                    ep: 1,
                    cluster: cl::HUMIDITY,
                    attr: 0x0010,
                    mfr: Some(0x1037),
                },
            ]
        );
        let (tier, j) = support(false, false, &g, &[(1, cl::TEMPERATURE, 0)]);
        assert_eq!(tier, "generic_partial");
        assert_eq!(
            j[2],
            json!({"kind": "mfr_cluster", "endpoint": 1, "cluster": 0xFCC0})
        );
        assert_eq!(
            j[4],
            json!({"kind": "reporting_refused", "cluster": 0x0402})
        );
        assert_eq!(support(true, true, &g, &[]), ("definition", vec![]));
    }

    /// Power Configuration of a mains device needs no entity; a battery
    /// device's whose battery attributes the hub has not read yet is not
    /// exposed yet.
    #[test]
    fn power_configuration_counts_for_battery_devices_only() {
        let f = fp(&[cl::POWER_CONFIG, cl::TEMPERATURE], &[]);
        let mut a = AttrCache::default();
        a.set(1, cl::TEMPERATURE, 0x0000, None, Some(ZclValue::Int(2150)));
        assert_eq!(
            &*gaps_of(&f, &a),
            &[Gap::new(GapKind::UnmappedCluster, 1, cl::POWER_CONFIG)]
        );
        assert!(
            structural_gaps(&f, &[], &AttrCache::default(), false)
                .iter()
                .all(|g| *g != Gap::new(GapKind::UnmappedCluster, 1, cl::POWER_CONFIG))
        );
    }
}
