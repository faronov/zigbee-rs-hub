//! Device registry persistence: what of a [`Device`] survives a hub
//! restart, as a serde record, and the engine side of saving/restoring it.
//!
//! Kept: identity and kind, the fingerprint, node descriptor and endpoints,
//! attribute support, the attribute values the resolution reads (Basic,
//! descriptions, colour capabilities, thermostat limits, metering and
//! electrical scaling: [`persistent_value`]), the self-description fragment
//! (as zdef CBOR, decoded again on restore), user settings (name, disabled,
//! pinned definition, hub options, entity name/enable overrides,
//! reporting overrides), the
//! configure hash and results (so a restart does not reconfigure) and the GP
//! sink record.
//!
//! Not kept, so that a snapshot only changes when the device's structure or
//! settings do (no flash write per report): entity states and measured
//! attribute values (they come back with the next report or refresh),
//! LQI/RSSI, frame counters, the Tuya sequence, runtime queues, orphaned
//! entities, diagnostics. A restored device starts available with
//! its availability timers from the restore on; its last values
//! ([`crate::last_values`]) then say when it was heard last, and how long
//! it had been silent.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value as J;

use crate::device::{Device, DeviceKind, GpState, InterviewStep, Millis};
use crate::expr::Value;
use crate::fingerprint::Fingerprint;
use crate::generic::Support;
use crate::gp::types::GpSinkRecord;
use crate::hub::{Hub, HubEvent, Purpose, SchemaDecoder};
use crate::know::Knowledge;
use crate::model::LayerSource;
use crate::reporting::ReportSetting;
use crate::transport::ZigbeeTransport;
use crate::vecmap::VecMap;
use crate::zcl::ZclValue;
use crate::zdo::NodeDescriptor;

/// The warning of a device whose record the host store refused (`storage
/// full`): the device is not saved, and gone after a restart. Not stored.
pub const NOT_SAVED: &str = "not_saved";

/// Prefix of the IAS zone IDs among a snapshot's `configure_done` keys
/// (`zone:<ep>=<zone ID>`): kept there so that the records stay readable
/// by builds before (they keep them as results of ops they do not run).
pub const ZONE_KEY: &str = "zone:";

/// The zone ID of configure key `k`: `(ep, zone ID)` of a [`ZONE_KEY`].
pub(crate) fn zone_of_key(k: &str) -> Option<(u8, u8)> {
    let (ep, id) = k.strip_prefix(ZONE_KEY)?.split_once('=')?;
    Some((ep.parse().ok()?, id.parse().ok().filter(|z| *z != 0xFF)?))
}

/// Format version of [`DeviceSnapshot`].
pub const SNAPSHOT_VERSION: u8 = 1;

/// Attribute values a snapshot keeps (the ones resolution and the generic
/// tier read); everything else keeps only its support flag.
pub fn persistent_value(cluster: u16, attr: u16) -> bool {
    match cluster {
        0x0000 => true,
        0x0001 => (0x0031..=0x0036).contains(&attr),
        0x0201 => matches!(attr, 0x0015 | 0x0016 | 0x001B),
        0x0202 => attr == 0x0001,
        // ZoneType: the generic tier names an IAS zone's entities by it.
        0x0500 => attr == 0x0001,
        0x0300 => (0x400A..=0x400C).contains(&attr),
        0x0702 => (0x0300..=0x0306).contains(&attr),
        0x0B04 => (0x0600..=0x0605).contains(&attr),
        _ => attr == 0x001C,
    }
}

/// One cached attribute: `(ep, cluster, attr, mfr, supported, value)`.
pub type AttrSnap = (u8, u16, u16, Option<u16>, bool, Option<ZclValue>);

/// User overrides of one entity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntitySnap {
    /// uid.
    pub uid: String,
    /// Name override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Enable override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// The reporting override of one attribute (device-support 5.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportSnap {
    /// Endpoint.
    pub ep: u8,
    /// Cluster.
    pub cluster: u16,
    /// Attribute.
    pub attr: u16,
    /// Manufacturer code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mfr: Option<u16>,
    /// Setting (`[min, max, change]`, `"off"`, `"revert"`).
    pub report: crate::reporting::ReportSetting,
}

/// GP specifics.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GpSnap {
    /// Sink record.
    pub sink: Option<GpSinkRecord>,
    /// Security level of the last frame.
    pub security_level: u8,
    /// The pairing in the hub's own sink. The registry adds it when it
    /// writes the record and takes it out when it reads one: the engine,
    /// exports and the API never have it.
    #[serde(skip)]
    pub pairing: Option<GpPairing>,
}

/// A pairing of the hub's own Green Power sink as stored (`hub_gp`). It
/// holds the device's key.
#[derive(Clone, PartialEq)]
pub struct GpPairing(pub Vec<u8>);

impl std::fmt::Debug for GpPairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GpPairing({} bytes)", self.0.len())
    }
}

/// Self-description fragment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchemaSnap {
    /// 8-byte schema hash (Device Schema attribute 1).
    pub hash: Vec<u8>,
    /// zdef CBOR of the decoded fragment.
    pub cbor: Vec<u8>,
}

/// The persistent part of a device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceSnapshot {
    /// [`SNAPSHOT_VERSION`].
    pub v: u8,
    /// `zb:<ieee>` / `gp:<srcid>`.
    pub id: String,
    /// Kind (IEEE + NWK, or GPD ID).
    pub kind: DeviceKind,
    /// Fingerprint.
    pub fp: Fingerprint,
    /// Node descriptor.
    pub node_desc: Option<NodeDescriptor>,
    /// Active endpoints.
    pub active_eps: Vec<u8>,
    /// The interview finished (`Done`) or reached its configure; otherwise it
    /// restarts on restore.
    pub interviewed: bool,
    /// Some interview step could not complete.
    pub interview_partial: bool,
    /// Attribute knowledge.
    pub attrs: Vec<AttrSnap>,
    /// User name.
    pub user_name: Option<String>,
    /// Disabled by the user.
    pub disabled: bool,
    /// Pinned definition.
    pub pinned: Option<String>,
    /// Hub option values (JSON).
    pub options: VecMap<String, J>,
    /// Configure hash.
    pub configure_hash: Option<String>,
    /// Configure results by op key; also the IAS zone IDs the hub assigned
    /// ([`ZONE_KEY`]).
    pub configure_done: VecMap<String, bool>,
    /// [`crate::device::ConfigureState::paired`]; absent (0) from builds
    /// before.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub paired: u32,
    /// Failed reporting configs.
    pub unreportable: Vec<(u8, u16, u16)>,
    /// Warnings.
    pub warnings: Vec<String>,
    /// GP specifics.
    pub gp: Option<GpSnap>,
    /// Self-description.
    pub schema: Option<SchemaSnap>,
    /// Entity user overrides.
    pub entities: Vec<EntitySnap>,
    /// Reporting overrides; absent without any (and in snapshots of
    /// earlier builds, which ignore the field).
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "report_snaps"
    )]
    pub reporting: Vec<ReportSnap>,
    /// Imported from another coordinator's records, not verified yet
    /// ([`Device::imported`]); absent when 0 (and in snapshots of earlier
    /// builds).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub imported: u8,
    /// Catalog definitions the device matches that this firmware cannot run
    /// ([`Device::refused`]; `definition_approximate`); absent when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<crate::device::Refused>,
    /// The catalog version they were checked under
    /// ([`Device::refused_version`]).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub refused_version: u64,
    /// The shards checked under it ([`Device::refused_checked`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused_checked: Vec<u8>,
    /// To be checked again on all its shards ([`Device::refused_recheck`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused_recheck: bool,
}

fn is_zero(v: &u8) -> bool {
    *v == 0
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// [`DeviceSnapshot::reporting`] read through a JSON value: the value
/// parser is in the firmware anyway, a visitor of its own is not.
fn report_snaps<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<ReportSnap>, D::Error> {
    let v = J::deserialize(d)?;
    let bad = |m: String| serde::de::Error::custom(format!("reporting: {m}"));
    let J::Array(a) = v else {
        return Err(bad("an array".into()));
    };
    let int = |r: &J, k: &str, max: u16| {
        r.get(k)
            .and_then(J::as_u64)
            .filter(|x| *x <= u64::from(max))
            .map(|x| x as u16)
            .ok_or_else(|| format!("{k}: an integer 0–{max}"))
    };
    a.iter()
        .map(|r| {
            Ok(ReportSnap {
                ep: int(r, "ep", 0xFF)? as u8,
                cluster: int(r, "cluster", 0xFFFF)?,
                attr: int(r, "attr", 0xFFFF)?,
                mfr: match r.get("mfr") {
                    None | Some(J::Null) => None,
                    Some(_) => Some(int(r, "mfr", 0xFFFF)?),
                },
                report: ReportSetting::from_store(r.get("report").unwrap_or(&J::Null))?,
            })
        })
        .collect::<Result<_, String>>()
        .map_err(bad)
}

impl DeviceSnapshot {
    /// The persistent part of `d` (its knowledge read from its record when
    /// it is not in RAM).
    pub fn of(d: &Device) -> Self {
        Self::with(d, &d.k())
    }

    /// Drops all but the device's identity, name, options and disabled
    /// flag and its entities' names and flags: what is kept of a device
    /// that left by itself.
    pub fn keep_what_the_user_typed(&mut self) {
        let kind = self.kind.clone();
        let mut s = Self::of(&Device::new(std::mem::take(&mut self.id), kind, 0));
        s.user_name = self.user_name.take();
        s.disabled = self.disabled;
        s.options = std::mem::take(&mut self.options);
        s.entities = std::mem::take(&mut self.entities);
        *self = s;
    }

    /// The persistent part of `d` with knowledge `k`.
    pub(crate) fn with(d: &Device, k: &Knowledge) -> Self {
        // `not_saved` is the store's word on this record: not stored.
        let mut warnings = d.cold.warnings.clone();
        warnings.retain(|w| w != NOT_SAVED);
        #[cfg(not(feature = "cold-data"))]
        let _ = k;
        #[cfg(not(feature = "cold-data"))]
        let attrs = d
            .attrs
            .iter()
            .filter(|(_, e)| e.support != Support::Unknown)
            .map(|((ep, cl, at, mfr), e)| {
                let value = if persistent_value(cl, at) {
                    e.value.cloned()
                } else {
                    None
                };
                (ep, cl, at, mfr, e.support == Support::Supported, value)
            })
            .collect();
        #[cfg(feature = "cold-data")]
        let attrs = d
            .attrs
            .words()
            .filter(|(_, support, _)| *support != Support::Unknown)
            .map(|(key @ (ep, cl, at, mfr), support, cold)| {
                let value = if !persistent_value(cl, at) {
                    None
                } else if cold {
                    k.values.get(&crate::device::pack_key(&key)).cloned()
                } else {
                    d.attrs.get(&key).and_then(|e| e.value.cloned())
                };
                (ep, cl, at, mfr, support == Support::Supported, value)
            })
            .collect();
        let schema = match (&d.cold.schema.hash, &d.cold.schema.fragment) {
            (Some(hash), Some(frag)) => {
                frag.zdef
                    .as_ref()
                    .and_then(|z| z.encode().ok())
                    .map(|cbor| SchemaSnap {
                        hash: hash.clone(),
                        cbor,
                    })
            }
            _ => None,
        };
        Self {
            v: SNAPSHOT_VERSION,
            id: d.id.clone(),
            kind: d.kind.clone(),
            fp: k.fp.clone(),
            node_desc: k.node_desc,
            active_eps: k.active_eps.clone(),
            // An imported device that is being configured again keeps its
            // imported records: a restart verifies it again. One whose
            // interview reached its configure has its fingerprint: after a
            // restart it is done (a catalog fetch target), and its first
            // frame queues the ops without a result and retries the failed
            // ones.
            interviewed: d.interview.fingerprint_ready() || d.imported != 0,
            interview_partial: d.interview_partial,
            attrs,
            user_name: d.user_name.clone(),
            disabled: d.disabled,
            pinned: d.cold.pinned.clone(),
            options: d
                .cold
                .options
                .iter()
                .map(|(k, v)| (k.clone(), v.to_json()))
                .collect(),
            configure_hash: k.configure_hash.as_deref().map(String::from),
            paired: k.paired,
            configure_done: {
                let mut done: VecMap<String, bool> = k
                    .configure_done
                    .iter()
                    .map(|(k, v)| (k.to_string(), *v))
                    .collect();
                for (ep, z) in d.zones() {
                    done.insert(format!("{ZONE_KEY}{ep}={z}"), true);
                }
                done
            },
            unreportable: d.configure.unreportable.clone(),
            warnings,
            gp: d.gp.as_ref().map(|g| GpSnap {
                sink: g.sink.clone(),
                security_level: g.security_level,
                pairing: None,
            }),
            schema,
            entities: d
                .entities
                .iter()
                .filter(|e| {
                    !e.orphaned && (e.cold.user_name.is_some() || e.cold.user_enabled.is_some())
                })
                .map(|e| EntitySnap {
                    uid: e.uid(&d.id),
                    name: e.cold.user_name.clone(),
                    enabled: e.cold.user_enabled,
                })
                .chain(d.cold.later.iter().cloned())
                .collect(),
            reporting: d
                .cold
                .report_overrides
                .iter()
                .map(|(&(ep, cluster, attr, mfr), &report)| ReportSnap {
                    ep,
                    cluster,
                    attr,
                    mfr,
                    report,
                })
                .collect(),
            imported: d.imported,
            refused: d.cold.refused.clone(),
            refused_version: d.refused_version,
            refused_checked: d.refused_checked.clone(),
            refused_recheck: d.cold.refused_recheck,
        }
    }

    /// JSON bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("snapshot serializes")
    }

    /// Parse JSON bytes; refuses unknown format versions.
    pub fn from_bytes(b: &[u8]) -> Result<Self, String> {
        let s: Self = serde_json::from_slice(b).map_err(|e| e.to_string())?;
        if s.v != SNAPSHOT_VERSION {
            return Err(format!("device snapshot version {}", s.v));
        }
        Ok(s)
    }
}

/// A hash of what `d`'s record holds besides its knowledge (its
/// identity, names and settings, attribute support …): with the
/// knowledge out of RAM, a change of it means a record to write
/// ([`Hub::record_current`]).
#[cfg(feature = "cold-data")]
pub fn hot_hash(d: &Device) -> u32 {
    static EMPTY: std::sync::OnceLock<Knowledge> = std::sync::OnceLock::new();
    let b = crate::record::encode(&DeviceSnapshot::with(
        d,
        EMPTY.get_or_init(Knowledge::default),
    ));
    b.iter().fold(0x811C_9DC5u32, |h, x| {
        (h ^ u32::from(*x)).wrapping_mul(0x0100_0193)
    })
}

impl<T: ZigbeeTransport> Hub<T> {
    /// The persistent part of device `id` (its knowledge read from its
    /// record when it is not in RAM).
    /// None while its knowledge is what a record that could not be read
    /// left (`crate::know`): that record stays until the device's interview
    /// again is done.
    pub fn snapshot_device(&self, id: &str) -> Option<DeviceSnapshot> {
        let d = self.devices.get(id)?;
        #[cfg(feature = "cold-data")]
        if crate::know::rebuilding(d) {
            return None;
        }
        let k = d.k();
        (!k.is_degraded()).then(|| DeviceSnapshot::with(d, &k))
    }

    /// Re-creates a device from its snapshot (hub start): resolves it with
    /// the current definitions, re-applies entity overrides and, when the
    /// interview had not finished, restarts it. Emits the usual
    /// `device_added`/`entity_added` events. A device the engine has (made
    /// before the hub's records were adopted) is replaced in place: its
    /// address and entities are kept, `device_updated` and the entities'
    /// changes are emitted, no removal; the interview it was in is
    /// dropped (late answers and timeouts find no request).
    pub fn restore_device(
        &mut self,
        mut s: DeviceSnapshot,
        decoder: Option<&dyn SchemaDecoder>,
        now: Millis,
    ) -> Result<(), String> {
        if self.full() && !self.devices.contains_key(&s.id) {
            self.full_refused += 1;
            return Err(format!(
                "not loaded: the hub holds its limit of {} devices",
                self.devices.len()
            ));
        }
        self.touch(&s.id);
        let mut d = Device::new(s.id.clone(), s.kind.clone(), now);
        let mut zones_before = Vec::new();
        let old = self.devices.get_mut(&s.id);
        let replaced = old.is_some();
        if let Some(old) = old {
            d.kind = old.kind.clone();
            // An import's snapshot has none: the zones keep their IDs.
            zones_before = old.zones().collect();
            d.entities = std::mem::take(&mut old.entities);
            let stale: Vec<(bool, u8)> = self
                .pending
                .iter()
                .filter(|(_, p)| p.device == s.id && matches!(p.purpose, Purpose::Interview(_)))
                .map(|(k, _)| *k)
                .collect();
            for k in stale {
                self.pending.remove(&k);
            }
        }
        // Not heard from yet: a sleepy device's requests wait for it.
        d.awake_until = 0;
        let mut zones: Vec<(u8, u8)> = s
            .configure_done
            .iter()
            .filter_map(|(k, _)| zone_of_key(k))
            .collect();
        d.know.restore(&mut s);
        if zones.is_empty() {
            zones = zones_before;
        }
        if !zones.is_empty() {
            d.set_zones(&zones);
        }
        d.interview = if s.interviewed {
            InterviewStep::Done
        } else {
            InterviewStep::NodeDesc
        };
        d.interview_partial = s.interview_partial;
        d.imported = s.imported;
        // A firmware that has gained features they need: what it can run
        // now is to be fetched (the catalog service checks the device's
        // shards again).
        // Names compare as this build names the codes (`feature N` saved
        // by a build that did not know code N).
        d.cold.refused = s.refused;
        d.refused_version = s.refused_version;
        d.refused_checked = s.refused_checked;
        d.cold.refused_recheck = s.refused_recheck;
        // Refused by other template code: what its templates lacked may
        // be implemented now.
        let features = &self.features;
        for r in &mut d.cold.refused {
            let other = r.templates != crate::templates::REVISION;
            r.requires = r
                .requires
                .iter()
                .map(|f| crate::zdef_adapter::canonical_feature(f))
                .filter(|f| {
                    let gained = features.iter().any(|x| x == f);
                    !(gained || other && crate::templates::implements(f))
                })
                .collect();
        }
        if d.cold.refused.iter().any(|r| r.requires.is_empty()) {
            d.cold.refused.retain(|r| !r.requires.is_empty());
            d.refused_version = 0;
            d.refused_checked.clear();
            d.cold.refused_recheck = true;
        }
        for (ep, cl, at, mfr, supported, value) in s.attrs {
            let support = if supported {
                Support::Supported
            } else {
                Support::Unsupported
            };
            let key = (ep, cl, at, mfr);
            if crate::know::cold_value(cl, at) {
                // The value is the knowledge's.
                d.attrs.set_cold(&key, support, value.is_some());
            } else {
                d.attrs
                    .insert(key, crate::device::AttrEntry { support, value });
            }
        }
        d.user_name = s.user_name;
        d.disabled = s.disabled;
        d.cold.report_overrides = s
            .reporting
            .into_iter()
            .map(|r| ((r.ep, r.cluster, r.attr, r.mfr), r.report))
            .collect();
        d.cold.pinned = s.pinned;
        d.cold.options = s
            .options
            .iter()
            .map(|(k, v)| (k.clone(), Value::from_json(v)))
            .collect();
        // An imported one is verified or configured by the import.
        d.configure_restored = s.interviewed && s.imported == 0;
        if !s.unreportable.is_empty() {
            d.configure.unreportable = s.unreportable;
        }
        d.cold.warnings = s.warnings;
        d.gp = s.gp.map(|g| {
            Box::new(GpState {
                frame_counter: g.sink.as_ref().map_or(0, |s| s.frame_counter),
                sink: g.sink.map(|s| GpSinkRecord { key: None, ..s }),
                security_level: g.security_level,
                contacts: 0,
                recent: Default::default(),
            })
        });
        // Another device's live fragment of the schema is shared, not
        // decoded again.
        if let Some(schema) = s.schema {
            if let Some(frag) = self.live_schema(&schema.hash) {
                d.cold.schema.hash = Some(schema.hash);
                d.cold.schema.fragment = Some(frag);
            } else if let Some(dec) = decoder {
                match dec.decode(&schema.cbor) {
                    Ok(mut frag) => {
                        use sha2::Digest;
                        frag.source = LayerSource::SelfDescription;
                        frag.content_hash =
                            Some(crate::expr::hex(&sha2::Sha256::digest(&schema.cbor)));
                        let frag = self.cache_schema(schema.hash.clone(), Arc::new(frag));
                        d.cold.schema.hash = Some(schema.hash);
                        d.cold.schema.fragment = Some(frag);
                    }
                    Err(e) => d.cold.schema.error = Some(format!("restore: {e}")),
                }
            }
        }
        let id = s.id.clone();
        let nwk = d.nwk().zip(d.ieee());
        let interviewed = s.interviewed;
        let is_zigbee = matches!(d.kind, DeviceKind::Zigbee { .. });
        self.devices.insert(id.clone(), d);
        if replaced {
            self.purge_schemas();
        }
        if let Some((nwk, ieee)) = nwk {
            self.index_nwk(nwk, ieee);
        }
        self.emit(if replaced {
            HubEvent::DeviceUpdated(id.clone())
        } else {
            HubEvent::DeviceAdded(id.clone())
        });
        self.resolve_device(&id, now);
        if let Some(d) = self.devices.get_mut(&id) {
            for o in s.entities {
                let dev = d.id.clone();
                if let Some(e) = d.entities.iter_mut().find(|e| e.is(&dev, &o.uid)) {
                    e.cold.user_name = o.name;
                    e.cold.user_enabled = o.enabled;
                } else {
                    d.cold.later.push(o);
                }
            }
            // Most devices have none of what it holds.
            d.cold.tidy();
        }
        if is_zigbee && !interviewed {
            let _ = self.reinterview(&id, now);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_round_trips_through_json() {
        let mut d = Device::new(
            "zb:00124b0001020304".into(),
            DeviceKind::Zigbee {
                ieee: 0x00124b0001020304,
                nwk: 0x1234,
            },
            5,
        );
        d.attr_set(
            1,
            0x0000,
            0x0005,
            None,
            Some(ZclValue::String("lumi.sensor".into())),
        );
        d.attr_set(1, 0x0402, 0x0000, None, None);
        d.user_name = Some("Kitchen".into());
        d.cold.options.insert("offset".into(), Value::Float(0.5));
        d.k_mut().configure_hash = Some("abc".into());
        d.k_mut().configure_done.insert("bind:1:0402".into(), true);
        let s = DeviceSnapshot::of(&d);
        let back = DeviceSnapshot::from_bytes(&s.to_bytes()).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.attrs.len(), 2);
        assert!(
            back.attrs
                .iter()
                .any(|a| a.2 == 0x0005 && a.4 && a.5.is_some())
        );
        // Measured values are not kept: a report does not change the snapshot.
        d.attr_set(1, 0x0402, 0x0000, None, Some(ZclValue::Int(2137)));
        let with_value = DeviceSnapshot::of(&d);
        d.attr_set(1, 0x0402, 0x0000, None, Some(ZclValue::Int(2250)));
        assert_eq!(DeviceSnapshot::of(&d), with_value);
        // `not_saved` (the store refused the record) is not stored.
        d.cold.warnings.push("configure_failed".into());
        d.cold.warnings.push(NOT_SAVED.into());
        assert_eq!(DeviceSnapshot::of(&d).warnings, ["configure_failed"]);
    }
}
