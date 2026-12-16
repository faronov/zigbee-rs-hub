//! Support coverage of a device without a definition (spec 5.6): whether
//! the generic tier exposes everything the interview found (the device
//! record's `support`, API 1.13), and what it does not (`support_gaps`).
//!
//! The structural gaps are found when the device is resolved and kept with
//! its resolution ([`crate::resolve::Resolution::gaps`]); the record adds
//! those that change without a resolution (the interview's state, the
//! reporting the device refused).

use serde_json::{Value as J, json};

use crate::device::AttrCache;
use crate::fingerprint::Fingerprint;
use crate::generic::Support;
use crate::model::{Binding, EntityDef, Press, TriggerSource};
use crate::resolve::ResolvedEntity;
use crate::zcl::{PROFILE_GP, cluster as cl};

/// Gaps listed in a device record, at most.
pub const MAX_GAPS: usize = 8;

/// Something of a device the generic tier does not expose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    /// Interview not complete (in progress, partial or imported): what
    /// the device has is not known.
    InterviewIncomplete,
    /// Tuya EF00 datapoints (they need a definition).
    TuyaEf00 {
        /// Endpoint.
        ep: u8,
    },
    /// A manufacturer-specific server cluster (0xFC00 and above).
    MfrCluster {
        /// Endpoint.
        ep: u8,
        /// Cluster.
        cluster: u16,
    },
    /// A standard server cluster no generic rule exposes.
    UnmappedCluster {
        /// Endpoint.
        ep: u8,
        /// Cluster.
        cluster: u16,
    },
    /// A manufacturer-specific attribute the device answered or reported:
    /// with a manufacturer code, or one in the IDs ZCL keeps from standard
    /// attributes (0x5000 and above, not a global one), as Xiaomi's 0xFF01
    /// or Tuya's 0x80xx have.
    MfrAttribute {
        /// Endpoint.
        ep: u8,
        /// Cluster.
        cluster: u16,
        /// Attribute.
        attr: u16,
        /// Manufacturer code of the frames.
        mfr: Option<u16>,
    },
    /// The device refused to report an attribute of this cluster that an
    /// entity shows.
    ReportingRefused {
        /// Cluster.
        cluster: u16,
    },
    /// A Green Power device with manufacturer-specific commands or device
    /// ID.
    GpManufacturer,
}

impl Gap {
    /// The gap in the device record.
    pub fn to_json(&self) -> J {
        match *self {
            Gap::InterviewIncomplete => json!({"kind": "interview_incomplete"}),
            Gap::TuyaEf00 { ep } => json!({"kind": "tuya_ef00", "endpoint": ep}),
            Gap::MfrCluster { ep, cluster } => {
                json!({"kind": "mfr_cluster", "endpoint": ep, "cluster": cluster})
            }
            Gap::UnmappedCluster { ep, cluster } => {
                json!({"kind": "unmapped_cluster", "endpoint": ep, "cluster": cluster})
            }
            Gap::MfrAttribute {
                ep,
                cluster,
                attr,
                mfr,
            } => {
                let mut j = json!({
                    "kind": "mfr_attribute",
                    "endpoint": ep,
                    "cluster": cluster,
                    "attribute": attr,
                });
                if let Some(m) = mfr {
                    j["manufacturer"] = m.into();
                }
                j
            }
            Gap::ReportingRefused { cluster } => {
                json!({"kind": "reporting_refused", "cluster": cluster})
            }
            Gap::GpManufacturer => json!({"kind": "gp_manufacturer"}),
        }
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

/// Whether entity `e` on its endpoint reads, writes or listens to `c`.
fn uses(e: &EntityDef, c: u16) -> bool {
    let bound = |b: &Binding| match b {
        Binding::Zcl(z) => z.cluster == c,
        Binding::Struct { cluster, .. } => *cluster == c,
        Binding::IasWarning => c == cl::IAS_WD,
        Binding::Tuya { .. } => c == cl::TUYA,
        _ => false,
    };
    bound(&e.value.binding)
        || e.parts.iter().any(|(_, v)| bound(&v.binding))
        || e.triggers.iter().any(|t| match &t.source {
            TriggerSource::Cmd { cluster, .. } | TriggerSource::Attr { cluster, .. } => {
                *cluster == c
            }
            _ => false,
        })
        || matches!(e.press.as_deref(), Some(Press::Cmd { cluster, .. }) if *cluster == c)
}

/// The structural gaps of a device that only the generic tier serves:
/// its server clusters (fingerprint) against the generic entities, and
/// the manufacturer-specific attributes it answered or reported.
/// `battery`: the device's effective power is a battery (Power
/// Configuration is then expected to give the battery entities).
pub fn structural_gaps(
    fp: &Fingerprint,
    entities: &[ResolvedEntity],
    attrs: &AttrCache,
    battery: bool,
) -> Box<[Gap]> {
    let mut v = Vec::new();
    if let Some(g) = &fp.gp {
        if g.device_id == 0xFE || g.commands.iter().any(|c| (0xB0..=0xBF).contains(c)) {
            v.push(Gap::GpManufacturer);
        }
        return v.into_boxed_slice();
    }
    for epd in fp
        .endpoints
        .iter()
        .filter(|e| e.ep != 0 && e.profile != PROFILE_GP)
    {
        for &c in &epd.in_clusters {
            let ep = epd.ep;
            let exposed = || entities.iter().any(|e| e.ep == ep && uses(&e.def, c));
            let gap = match c {
                cl::TUYA => Gap::TuyaEf00 { ep },
                0xFC00.. => Gap::MfrCluster { ep, cluster: c },
                cl::POWER_CONFIG if !battery => continue,
                _ if infrastructure(c) || exposed() => continue,
                _ => Gap::UnmappedCluster { ep, cluster: c },
            };
            if !v.contains(&gap) {
                v.push(gap);
            }
        }
    }
    for ((ep, cluster, attr, mfr), a) in attrs.iter() {
        // Listed once with their cluster.
        if a.support != Support::Supported
            || cluster == cl::TUYA
            || cluster >= 0xFC00
            || (mfr.is_none() && !(0x5000..0xFFFD).contains(&attr))
        {
            continue;
        }
        v.push(Gap::MfrAttribute {
            ep,
            cluster,
            attr,
            mfr,
        });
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
    let mut gaps: Vec<Gap> = Vec::new();
    if incomplete {
        gaps.push(Gap::InterviewIncomplete);
    }
    gaps.extend_from_slice(structural);
    for &(_, cluster, _) in unreportable {
        let g = Gap::ReportingRefused { cluster };
        if !gaps.contains(&g) {
            gaps.push(g);
        }
    }
    gaps.truncate(MAX_GAPS);
    let tier = if gaps.is_empty() {
        "generic_complete"
    } else {
        "generic_partial"
    };
    (tier, gaps.iter().map(Gap::to_json).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::EndpointFp;
    use crate::generic::{GenericInput, generic_entities};
    use crate::model::{LayerSource, PowerKind};
    use crate::zcl::{PROFILE_HA, ZclValue};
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
                Gap::UnmappedCluster {
                    ep: 1,
                    cluster: 0x000D
                },
                Gap::TuyaEf00 { ep: 1 },
                Gap::MfrCluster {
                    ep: 1,
                    cluster: 0xFCC0
                },
                Gap::MfrAttribute {
                    ep: 1,
                    cluster: cl::HUMIDITY,
                    attr: 0x0010,
                    mfr: Some(0x1037)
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
            &[Gap::UnmappedCluster {
                ep: 1,
                cluster: cl::POWER_CONFIG
            }]
        );
        assert!(
            structural_gaps(&f, &[], &AttrCache::default(), false)
                .iter()
                .all(|g| *g
                    != Gap::UnmappedCluster {
                        ep: 1,
                        cluster: cl::POWER_CONFIG
                    })
        );
    }
}
