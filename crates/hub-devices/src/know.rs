//! Device knowledge read from the device's stored record when needed
//! (engine memory, `docs/no-psram.md` "Cold device data").
//!
//! What a device's frames, its entities, availability and the API's
//! device and entity records use every time stays in RAM: the device's
//! [`Ident`] (its identity strings, power and endpoint summary), the
//! attribute keys and the values other than [`cold_value`]'s, the entities
//! and their states, the resolution's layers. What the interview learnt
//! and only the interview, configure, resolution and diagnostics read is
//! [`Knowledge`]: the fingerprint, the node descriptor, the active
//! endpoints, the attribute values [`cold_value`] names, the configure
//! results and the catalog checks. Every part of it is in the device's
//! stored record (`crate::record`), so with [`DeviceRecords`] set (the
//! app's host store) a device's knowledge leaves RAM once the store holds
//! it unchanged and the engine keeps more than
//! [`HubConfig::cold_cache`](crate::hub::HubConfig::cold_cache) devices'
//! knowledge (least recently used first), and comes back from the record
//! when it is needed again: for a change ([`Device::k_mut`], kept), or
//! read once ([`Device::k`], dropped after use). Without a record source
//! every device keeps its knowledge (as before this module).
//!
//! A record that cannot be read or decoded when the knowledge is needed
//! gives knowledge rebuilt from the [`Ident`] (no clusters, attribute
//! values or configure results), marked [`Knowledge::degraded`]: the
//! device keeps working on what is in RAM, its record is not written from
//! that, and the device is interviewed again (`record_unreadable`
//! warning until then).

use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::device::Millis;
use crate::fingerprint::{EndpointFp, Fingerprint, GpFingerprint};
use crate::hub::{Hub, HubEvent};
use crate::intern::Sym;
use crate::model::PowerKind;
use crate::persist::{DeviceSnapshot, persistent_value};
use crate::transport::ZigbeeTransport;
use crate::vecmap::VecMap;
use crate::zcl::ZclValue;
use crate::zdo::{LogicalType, NodeDescriptor};

/// Where the engine reads the device records it does not keep in RAM (the
/// app's host store, keys `dev/<id>`).
pub trait DeviceRecords: Send + Sync {
    /// The stored record of device `id` (`crate::record` bytes).
    fn read(&self, id: &str) -> Option<Vec<u8>>;
    /// Whether the store holds exactly `bytes` as device `id`'s record
    /// (answered from the store's index, without reading the record).
    fn holds(&self, id: &str, bytes: &[u8]) -> bool;
}

/// Attribute values kept in the device's [`Knowledge`] rather than in RAM:
/// those of the stored record ([`persistent_value`]) that frames do not
/// need (Basic identity, descriptions, colour capabilities, thermostat
/// limits, battery ratings). The scaling attributes of metering and
/// electrical measurement (read with every report) and Basic's
/// manufacturer-specific attributes (Xiaomi's 0xFF01 heartbeat) stay.
pub fn cold_value(cluster: u16, attr: u16) -> bool {
    match cluster {
        0x0000 => attr < 0xF000,
        0x0702 | 0x0B04 => false,
        _ => persistent_value(cluster, attr),
    }
}

/// What the stored record holds of a device beyond what stays in RAM.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Knowledge {
    /// Fingerprint (3.2).
    pub fp: Fingerprint,
    /// Node descriptor.
    pub node_desc: Option<NodeDescriptor>,
    /// Endpoints from Active_EP_rsp.
    pub active_eps: Vec<u8>,
    /// Values of the [`cold_value`] attributes, by packed key
    /// (`crate::device::AttrCache`).
    pub(crate) values: VecMap<u64, ZclValue>,
    /// Hash of the current configure op list.
    pub configure_hash: Option<Sym>,
    /// Configure results by op key: `true` done.
    pub configure_done: VecMap<Sym, bool>,
    /// [`crate::templates::REVISION`] when it joined, until configured
    /// under a definition (then 0; also 0 when paired by a build before):
    /// a definition that comes later than that keeps the device's settings
    /// (3.4).
    pub paired: u32,
    /// Rebuilt from the [`Ident`] because the record could not be read or
    /// decoded: not written to the record.
    pub degraded: bool,
}

impl Knowledge {
    /// The knowledge a stored record gives.
    pub fn of(s: &DeviceSnapshot) -> Self {
        let mut values = VecMap::new();
        for (ep, cl, at, mfr, _, v) in &s.attrs {
            if let (true, Some(v)) = (cold_value(*cl, *at), v) {
                values.insert(crate::device::pack_key(&(*ep, *cl, *at, *mfr)), v.clone());
            }
        }
        Self {
            fp: s.fp.clone(),
            node_desc: s.node_desc,
            active_eps: s.active_eps.clone(),
            values,
            configure_hash: s.configure_hash.as_deref().map(Sym::new),
            configure_done: s
                .configure_done
                .iter()
                .map(|(k, v)| (Sym::new(k), *v))
                .collect(),
            paired: s.paired,
            degraded: false,
        }
    }

    /// What can be rebuilt from `ident` alone (a record that could not be
    /// read): the identity and the endpoints without their clusters.
    fn rebuilt(ident: &Ident) -> Self {
        let fp = Fingerprint {
            manufacturer_name: ident.manufacturer_name.as_deref().map(String::from),
            model_id: ident.model_id.as_deref().map(String::from),
            sw_build_id: ident.sw_build_id.as_deref().map(String::from),
            hw_version: ident.hw_version,
            power_source: ident.power_source,
            logical_type: ident.logical_type,
            rx_on_when_idle: ident.rx_on_when_idle,
            mac_mains: ident.mac_mains,
            mfr_code: ident.mfr_code,
            endpoints: ident
                .eps
                .iter()
                .map(|e| EndpointFp {
                    ep: e.ep,
                    profile: e.profile,
                    device_id: e.device_id,
                    in_clusters: Vec::new(),
                    out_clusters: Vec::new(),
                })
                .collect(),
            gp: ident.gp.clone(),
            ..Fingerprint::default()
        };
        Self {
            active_eps: if ident.active {
                ident.eps.iter().map(|e| e.ep).collect()
            } else {
                Vec::new()
            },
            fp,
            degraded: true,
            ..Self::default()
        }
    }
}

/// An endpoint as the device's frames need it ([`Ident::eps`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ep {
    /// Endpoint.
    pub ep: u8,
    /// Profile.
    pub profile: u16,
    /// Device ID (the catalog's index keys).
    pub device_id: u16,
    /// [`Ep::STUB`], [`Ep::BASIC`] … .
    pub flags: u16,
}

impl Ep {
    /// Known from frames only ([`crate::hub::is_stub`]).
    pub const STUB: u16 = 1;
    /// Basic is a server cluster.
    pub const BASIC: u16 = 1 << 1;
    /// Tuya (0xEF00) is a server cluster.
    pub const TUYA: u16 = 1 << 2;
    /// The zigbee-rs Device Schema cluster (0xFC6B) is a server cluster.
    pub const SCHEMA: u16 = 1 << 3;
    /// On/Off is a client cluster and not a server cluster (a remote).
    pub const ONOFF_CLIENT: u16 = 1 << 4;
    /// IAS Zone is a server cluster.
    pub const IAS: u16 = 1 << 5;
    /// OTA Upgrade (0x0019) is a client cluster.
    pub const OTA_CLIENT: u16 = 1 << 6;
    /// Groups is a server cluster.
    pub const GROUPS: u16 = 1 << 7;
    /// Scenes is a server cluster.
    pub const SCENES: u16 = 1 << 8;

    /// Whether `flag` is set.
    pub fn has(self, flag: u16) -> bool {
        self.flags & flag != 0
    }

    fn of(e: &EndpointFp) -> Self {
        use crate::zcl::cluster as cl;
        let server = |c: u16| e.in_clusters.contains(&c);
        let mut flags = 0;
        for (on, f) in [
            (crate::hub::is_stub(e), Self::STUB),
            (server(cl::BASIC), Self::BASIC),
            (server(cl::TUYA), Self::TUYA),
            (server(cl::ZRS_SCHEMA), Self::SCHEMA),
            (
                e.out_clusters.contains(&cl::ON_OFF) && !server(cl::ON_OFF),
                Self::ONOFF_CLIENT,
            ),
            (server(cl::IAS_ZONE), Self::IAS),
            (e.out_clusters.contains(&0x0019), Self::OTA_CLIENT),
            (server(cl::GROUPS), Self::GROUPS),
            (server(cl::SCENES), Self::SCENES),
        ] {
            if on {
                flags |= f;
            }
        }
        Self {
            ep: e.ep,
            profile: e.profile,
            device_id: e.device_id,
            flags,
        }
    }
}

/// What the device's frames, availability and the API's device record
/// read of its fingerprint, kept in RAM ([`Device::ident`]); made from the
/// fingerprint whenever that changes.
///
/// [`Device::ident`]: crate::device::Device::ident
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ident {
    /// Basic 0x0004.
    pub manufacturer_name: Option<Sym>,
    /// Basic 0x0005.
    pub model_id: Option<Sym>,
    /// Basic 0x4000.
    pub sw_build_id: Option<Sym>,
    /// Basic 0x0003.
    pub hw_version: Option<u32>,
    /// Basic 0x0007.
    pub power_source: Option<u8>,
    /// Node descriptor logical type.
    pub logical_type: Option<LogicalType>,
    /// Node descriptor RxOnWhenIdle.
    pub rx_on_when_idle: Option<bool>,
    /// Node descriptor MAC "mains powered" bit.
    pub mac_mains: Option<bool>,
    /// Node descriptor manufacturer code.
    pub mfr_code: Option<u16>,
    /// The active endpoints are known.
    pub active: bool,
    /// The node descriptor is known.
    pub node_desc: bool,
    /// Fingerprint fields known that are not kept here ([`Ident::KNOWS_DATE_CODE`] …).
    pub knows: u8,
    /// The fingerprint's endpoints.
    pub eps: Box<[Ep]>,
    /// Green Power identity.
    pub gp: Option<Box<GpFingerprint>>,
}

impl Ident {
    /// Basic 0x0006 is known.
    pub const KNOWS_DATE_CODE: u8 = 1;
    /// Basic 0x0000 is known.
    pub const KNOWS_ZCL_VERSION: u8 = 1 << 1;
    /// Basic 0x0001 is known.
    pub const KNOWS_APP_VERSION: u8 = 1 << 2;
    /// Basic 0x0002 is known.
    pub const KNOWS_STACK_VERSION: u8 = 1 << 3;

    /// Whether it differs from what `k` gives.
    fn stale(&self, k: &Knowledge) -> bool {
        let fp = &k.fp;
        let s = |a: &Option<Sym>, b: &Option<String>| a.as_deref() != b.as_deref();
        s(&self.manufacturer_name, &fp.manufacturer_name)
            || s(&self.model_id, &fp.model_id)
            || s(&self.sw_build_id, &fp.sw_build_id)
            || self.hw_version != fp.hw_version
            || self.power_source != fp.power_source
            || self.logical_type != fp.logical_type
            || self.rx_on_when_idle != fp.rx_on_when_idle
            || self.mac_mains != fp.mac_mains
            || self.mfr_code != fp.mfr_code
            || self.active == k.active_eps.is_empty()
            || self.node_desc != k.node_desc.is_some()
            || self.knows != Self::knows_of(fp)
            || self.eps.len() != fp.endpoints.len()
            || self
                .eps
                .iter()
                .zip(&fp.endpoints)
                .any(|(a, b)| *a != Ep::of(b))
            || self.gp.as_deref() != fp.gp.as_deref()
    }

    fn knows_of(fp: &Fingerprint) -> u8 {
        let mut k = 0;
        for (on, f) in [
            (fp.date_code.is_some(), Self::KNOWS_DATE_CODE),
            (fp.zcl_version.is_some(), Self::KNOWS_ZCL_VERSION),
            (fp.app_version.is_some(), Self::KNOWS_APP_VERSION),
            (fp.stack_version.is_some(), Self::KNOWS_STACK_VERSION),
        ] {
            if on {
                k |= f;
            }
        }
        k
    }

    /// The identity `k` gives.
    pub fn of(k: &Knowledge) -> Self {
        let fp = &k.fp;
        let sym = |s: &Option<String>| s.as_deref().map(Sym::new);
        Self {
            manufacturer_name: sym(&fp.manufacturer_name),
            model_id: sym(&fp.model_id),
            sw_build_id: sym(&fp.sw_build_id),
            hw_version: fp.hw_version,
            power_source: fp.power_source,
            logical_type: fp.logical_type,
            rx_on_when_idle: fp.rx_on_when_idle,
            mac_mains: fp.mac_mains,
            mfr_code: fp.mfr_code,
            active: !k.active_eps.is_empty(),
            node_desc: k.node_desc.is_some(),
            knows: Self::knows_of(fp),
            eps: fp.endpoints.iter().map(Ep::of).collect(),
            gp: fp.gp.clone(),
        }
    }

    /// Endpoint `ep`.
    pub fn ep(&self, ep: u8) -> Option<Ep> {
        self.eps.iter().copied().find(|e| e.ep == ep)
    }

    /// The first endpoint with `flag` ([`Ep::BASIC`] …).
    pub fn ep_with(&self, flag: u16) -> Option<u8> {
        self.eps.iter().find(|e| e.has(flag)).map(|e| e.ep)
    }

    /// Power source: Basic PowerSource, else the Node descriptor
    /// ([`Fingerprint::power`]).
    pub fn power(&self) -> PowerKind {
        let fp = Fingerprint {
            power_source: self.power_source,
            mac_mains: self.mac_mains,
            rx_on_when_idle: self.rx_on_when_idle,
            ..Fingerprint::default()
        };
        if self.gp.is_some() {
            PowerKind::Battery
        } else {
            fp.power()
        }
    }

    /// Sleepy end device ([`Fingerprint::sleepy`]).
    pub fn sleepy(&self) -> bool {
        self.gp.is_none() && self.rx_on_when_idle == Some(false)
    }

    /// A lumi device (`hub::lumi`).
    pub fn is_lumi(&self) -> bool {
        self.model_id
            .as_deref()
            .is_some_and(|m| m.starts_with("lumi."))
    }

    /// The catalog's index keys of the device
    /// ([`crate::bankcat::fingerprint_keys`]: names, manufacturer code,
    /// endpoint profiles and device IDs, the GP identity).
    pub fn index_keys(&self) -> Vec<u64> {
        let fp = Fingerprint {
            manufacturer_name: self.manufacturer_name.as_deref().map(String::from),
            model_id: self.model_id.as_deref().map(String::from),
            mfr_code: self.mfr_code,
            endpoints: self
                .eps
                .iter()
                .map(|e| EndpointFp {
                    ep: e.ep,
                    profile: e.profile,
                    device_id: e.device_id,
                    in_clusters: Vec::new(),
                    out_clusters: Vec::new(),
                })
                .collect(),
            gp: self.gp.clone(),
            ..Fingerprint::default()
        };
        crate::bankcat::fingerprint_keys(&fp)
    }
}

/// The records a hub's devices read their knowledge from, and the counts
/// of those reads.
pub struct ColdSource {
    records: Box<dyn DeviceRecords>,
    /// Use order of the devices' knowledge.
    clock: AtomicU32,
    /// A device's knowledge was read into RAM since the last trim.
    pub(crate) loaded: AtomicBool,
    /// Records read and kept (for a change).
    pub loads: AtomicU32,
    /// Records read for one use and dropped.
    pub reads: AtomicU32,
    /// Records that could not be read or decoded.
    pub failed: AtomicU32,
}

impl ColdSource {
    /// A source of `records`.
    pub fn new(records: Box<dyn DeviceRecords>) -> Self {
        Self {
            records,
            clock: AtomicU32::new(1),
            loaded: AtomicBool::new(false),
            loads: AtomicU32::new(0),
            reads: AtomicU32::new(0),
            failed: AtomicU32::new(0),
        }
    }

    /// Whether the store holds `bytes` as device `id`'s record.
    pub fn holds(&self, id: &str, bytes: &[u8]) -> bool {
        self.records.holds(id, bytes)
    }

    fn tick(&self) -> u32 {
        self.clock.fetch_add(1, Ordering::Relaxed)
    }

    /// Device `id`'s knowledge from its record (`ident` rebuilds it when
    /// the record cannot be read or decoded).
    fn read(&self, id: &str, ident: &Ident) -> Knowledge {
        let decoded = self
            .records
            .read(id)
            .and_then(|b| crate::record::decode(&b).ok());
        match decoded {
            Some(s) if s.id == id => Knowledge::of(&s),
            _ => {
                self.failed.fetch_add(1, Ordering::Relaxed);
                Knowledge::rebuilt(ident)
            }
        }
    }
}

impl fmt::Debug for ColdSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ColdSource")
            .field("loads", &self.loads)
            .field("reads", &self.reads)
            .field("failed", &self.failed)
            .finish()
    }
}

/// A device's [`Ident`] and its [`Knowledge`], in RAM or in the record.
pub struct Know {
    ident: Ident,
    k: Option<Box<Knowledge>>,
    pub(crate) src: Option<Arc<ColdSource>>,
    /// Last use ([`ColdSource`]'s clock).
    used: AtomicU32,
    /// The [`hot_hash`](crate::persist::hot_hash) of the device when its
    /// knowledge left RAM or its record was last stored since.
    pub(crate) rec: u32,
}

impl Default for Know {
    fn default() -> Self {
        Self {
            ident: Ident::default(),
            k: Some(Box::default()),
            src: None,
            used: AtomicU32::new(0),
            rec: 0,
        }
    }
}

impl Clone for Know {
    fn clone(&self) -> Self {
        Self {
            ident: self.ident.clone(),
            k: self.k.clone(),
            src: self.src.clone(),
            used: AtomicU32::new(self.used.load(Ordering::Relaxed)),
            rec: self.rec,
        }
    }
}

impl fmt::Debug for Know {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Know")
            .field("ident", &self.ident)
            .field("k", &self.k)
            .finish()
    }
}

/// A device's knowledge for reading: in RAM, or read from its record for
/// this use.
pub enum KRef<'a> {
    /// Kept in RAM.
    Here(&'a Knowledge),
    /// Read from the record (dropped after use).
    Read(Box<Knowledge>),
}

impl Deref for KRef<'_> {
    type Target = Knowledge;
    fn deref(&self) -> &Knowledge {
        match self {
            Self::Here(k) => k,
            Self::Read(k) => k,
        }
    }
}

/// A device's knowledge for a change, kept in RAM: its [`Ident`] follows
/// the fingerprint when this is dropped.
pub struct KMut<'a> {
    know: &'a mut Know,
}

impl Deref for KMut<'_> {
    type Target = Knowledge;
    fn deref(&self) -> &Knowledge {
        self.know.k.as_deref().expect("knowledge in RAM")
    }
}

impl DerefMut for KMut<'_> {
    fn deref_mut(&mut self) -> &mut Knowledge {
        self.know.k.as_deref_mut().expect("knowledge in RAM")
    }
}

impl Drop for KMut<'_> {
    fn drop(&mut self) {
        self.know.sync();
    }
}

impl Know {
    /// The identity.
    pub fn ident(&self) -> &Ident {
        &self.ident
    }

    /// Whether the knowledge is in RAM.
    pub fn resident(&self) -> bool {
        self.k.is_some()
    }

    /// Whether the knowledge in RAM is what a record that could not be
    /// read left.
    pub fn degraded(&self) -> bool {
        self.k.as_ref().is_some_and(|k| k.degraded)
    }

    pub(crate) fn used(&self) -> u32 {
        self.used.load(Ordering::Relaxed)
    }

    fn touch(&self) {
        if let Some(s) = &self.src {
            self.used.store(s.tick(), Ordering::Relaxed);
        }
    }

    /// The knowledge of device `id`, read from its record when it is not
    /// in RAM (and not kept).
    pub fn get(&self, id: &str) -> KRef<'_> {
        match (&self.k, &self.src) {
            (Some(k), _) => {
                self.touch();
                KRef::Here(k)
            }
            (None, Some(s)) => {
                s.reads.fetch_add(1, Ordering::Relaxed);
                KRef::Read(Box::new(s.read(id, &self.ident)))
            }
            (None, None) => KRef::Read(Box::new(Knowledge::rebuilt(&self.ident))),
        }
    }

    /// The knowledge of device `id` for a change: read from its record
    /// into RAM when it is not there.
    pub fn get_mut(&mut self, id: &str) -> KMut<'_> {
        if self.k.is_none() {
            let k = match &self.src {
                Some(s) => {
                    s.loads.fetch_add(1, Ordering::Relaxed);
                    s.loaded.store(true, Ordering::Relaxed);
                    s.read(id, &self.ident)
                }
                None => Knowledge::rebuilt(&self.ident),
            };
            self.k = Some(Box::new(k));
        }
        self.touch();
        KMut { know: self }
    }

    /// Sets the knowledge (a restored or imported device).
    pub(crate) fn set(&mut self, k: Knowledge) {
        self.k = Some(Box::new(k));
        self.touch();
        self.sync();
        self.added();
    }

    /// The device joined the map of a hub with records ([`Know::src`]
    /// set): its knowledge counts for the next trim.
    pub(crate) fn added(&self) {
        if let (Some(s), true) = (&self.src, self.k.is_some()) {
            s.loaded.store(true, Ordering::Relaxed);
        }
    }

    /// The knowledge leaves RAM (its record holds it); `rec`: the device's
    /// hot hash.
    pub(crate) fn evict(&mut self, rec: u32) {
        self.k = None;
        self.rec = rec;
    }

    /// The identity from the fingerprint.
    fn sync(&mut self) {
        if let Some(k) = &self.k {
            if self.ident.stale(k) {
                self.ident = Ident::of(k);
            }
        }
    }
}

/// A [`DeviceRecords`] in RAM (tests, the memory probe): `holds` stores
/// what it is asked about, as if the registry had just written it.
#[cfg(any(test, feature = "sim"))]
#[derive(Debug, Default)]
pub struct MemRecords {
    /// Records by device ID.
    pub records: std::sync::Mutex<VecMap<String, Vec<u8>>>,
    /// Count of `read`s.
    pub reads: AtomicU32,
}

#[cfg(any(test, feature = "sim"))]
impl DeviceRecords for Arc<MemRecords> {
    fn read(&self, id: &str) -> Option<Vec<u8>> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.records.lock().unwrap().get(id).cloned()
    }
    fn holds(&self, id: &str, bytes: &[u8]) -> bool {
        self.records
            .lock()
            .unwrap()
            .insert(id.to_string(), bytes.to_vec());
        true
    }
}

/// The knowledge cache of a hub ([`Hub::cold_stats`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct ColdStats {
    /// Devices whose knowledge is in RAM.
    pub resident: usize,
    /// [`HubConfig::cold_cache`](crate::hub::HubConfig::cold_cache)
    /// (`None`: every device's).
    pub cache: Option<usize>,
    /// Records read into RAM (for a change).
    pub loads: u32,
    /// Records read for one use.
    pub reads: u32,
    /// Records that could not be read or decoded.
    pub failed: u32,
    /// Knowledge dropped from RAM (its record holds it).
    pub evictions: u64,
}

/// Warning of a device whose stored record could not be read when its
/// knowledge was needed: it is interviewed again.
pub const RECORD_UNREADABLE: &str = "record_unreadable";

impl<T: ZigbeeTransport> Hub<T> {
    /// Sets where the devices' knowledge is read from (the app's host
    /// store): with [`HubConfig::cold_cache`](crate::hub::HubConfig) the
    /// knowledge of the devices beyond it leaves RAM once their record
    /// holds it.
    pub fn set_device_records(&mut self, records: Box<dyn DeviceRecords>) {
        self.devices
            .set_source(Some(Arc::new(ColdSource::new(records))));
    }

    /// The knowledge cache.
    pub fn cold_stats(&self) -> ColdStats {
        let src = self.devices.source();
        let n = |a: Option<&AtomicU32>| a.map_or(0, |a| a.load(Ordering::Relaxed));
        ColdStats {
            resident: self.devices.values().filter(|d| d.know.resident()).count(),
            cache: self.cfg.cold_cache,
            loads: n(src.map(|s| &s.loads)),
            reads: n(src.map(|s| &s.reads)),
            failed: n(src.map(|s| &s.failed)),
            evictions: self.cold_evictions,
        }
    }

    /// More devices' knowledge in RAM than
    /// [`HubConfig::cold_cache`](crate::hub::HubConfig) (with records set).
    pub fn cold_over(&self) -> bool {
        match (self.cfg.cold_cache, self.devices.source()) {
            (Some(cap), Some(_)) => {
                self.devices.values().filter(|d| d.know.resident()).count() > cap
            }
            _ => false,
        }
    }

    /// [`Self::trim_cold`] when a device's knowledge was read into RAM
    /// since the last one.
    pub(crate) fn trim_if_loaded(&mut self) {
        if self
            .devices
            .source()
            .is_some_and(|s| s.loaded.load(Ordering::Relaxed))
        {
            self.trim_cold();
        }
    }

    /// Drops the knowledge of the least recently used devices beyond
    /// [`HubConfig::cold_cache`](crate::hub::HubConfig) from RAM, of those
    /// whose stored record holds it (asked of the record source); returns
    /// the others (their record is to be written first).
    pub fn trim_cold(&mut self) -> Vec<String> {
        let Some(src) = self.devices.source().cloned() else {
            return Vec::new();
        };
        self.trim_cold_with(&|id, b| src.holds(id, b))
    }

    /// [`Self::trim_cold`] asking `holds(id, record)` whether the store
    /// holds a device's record (the registry, with the store locked).
    pub fn trim_cold_with(&mut self, holds: &dyn Fn(&str, &[u8]) -> bool) -> Vec<String> {
        let (Some(cap), Some(src)) = (self.cfg.cold_cache, self.devices.source().cloned()) else {
            return Vec::new();
        };
        src.loaded.store(false, Ordering::Relaxed);
        let mut resident: Vec<(u32, String)> = self
            .devices
            .values()
            .filter(|d| d.know.resident())
            .map(|d| (d.know.used(), d.id.clone()))
            .collect();
        let Some(over) = resident.len().checked_sub(cap).filter(|n| *n > 0) else {
            return Vec::new();
        };
        hub_vecmap::sort::sort_by_key(&mut resident, |r| r.0);
        resident.truncate(over);
        let mut unsaved = Vec::new();
        for (_, id) in resident {
            let Some(d) = self.devices.get_mut(&id) else {
                continue;
            };
            let k = d.k();
            if k.degraded {
                continue;
            }
            let bytes = crate::record::encode(&DeviceSnapshot::with(d, &k));
            drop(k);
            if holds(&id, &bytes) {
                let rec = crate::persist::hot_hash(d);
                d.know.evict(rec);
                self.cold_evictions += 1;
            } else {
                unsaved.push(id);
            }
        }
        unsaved
    }

    /// Whether the stored record of device `id` is the one the engine would
    /// write: its knowledge is out of RAM and nothing else the record holds
    /// changed since it was stored (the registry's sweep skips it: no
    /// record read).
    pub fn record_current(&self, id: &str) -> bool {
        self.devices
            .get(id)
            .is_some_and(|d| !d.know.resident() && crate::persist::hot_hash(d) == d.know.rec)
    }

    /// The registry stored [`Self::snapshot_device`] of device `id` (or
    /// found the store holding it).
    pub fn record_stored(&mut self, id: &str) {
        if let Some(d) = self.devices.get_mut(id)
            && !d.know.resident()
        {
            d.know.rec = crate::persist::hot_hash(d);
        }
    }

    /// Devices whose stored record could not be read when their knowledge
    /// was needed: a warning, and their interview again (what the record
    /// held is learnt anew; until then they keep their entities).
    pub(crate) fn cold_tick(&mut self, now: Millis) {
        // Interviewed again: the warning goes.
        let healed: Vec<String> = self
            .devices
            .values()
            .filter(|d| {
                d.interview == crate::device::InterviewStep::Done
                    && !d.know.degraded()
                    && d.cold.warnings.iter().any(|w| w == RECORD_UNREADABLE)
            })
            .map(|d| d.id.clone())
            .collect();
        for id in healed {
            if let Some(d) = self.devices.get_mut(&id) {
                d.cold.warnings.retain(|w| w != RECORD_UNREADABLE);
                self.emit(HubEvent::DeviceUpdated(id));
            }
        }
        let lost: Vec<String> = self
            .devices
            .values()
            .filter(|d| {
                d.know.degraded() && !d.cold.warnings.iter().any(|w| w == RECORD_UNREADABLE)
            })
            .map(|d| d.id.clone())
            .collect();
        for id in lost {
            let Some(d) = self.devices.get_mut(&id) else {
                continue;
            };
            if d.gp.is_some() {
                // A GP device's identity is all its fingerprint holds.
                d.k_mut().degraded = false;
                continue;
            }
            d.cold.warnings.push(RECORD_UNREADABLE.into());
            self.emit(HubEvent::DeviceUpdated(id.clone()));
            let _ = self.reinterview(&id, now);
        }
        self.trim_if_loaded();
    }
}
