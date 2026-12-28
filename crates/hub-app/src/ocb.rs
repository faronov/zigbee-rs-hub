//! Open ZigBee Coordinator Backup (`zigpy/open-coordinator-backup` v1, the
//! format of zigpy/ZHA and zigbee-herdsman/Z2M; ZRHP spec 9.1/9.2) ⇄ the
//! coordinator backend's backup items ([`BackupItem`]; the backend encodes
//! them, ZRHP as record streams, spec 9.3).
//!
//! Encoding rules: IEEE, PAN ID, EPID and NWK addresses are big-endian hex
//! (reversed from the wire), keys are hex in key-byte order. Import
//! tolerates the known quirks: Z2M's unpadded PAN ID and NWK addresses,
//! `internal.date` instead of `creation_time`, no TCLK section (the default
//! `ZigBeeAlliance09` and an APS margin of 2²⁰, spec 9.4 rule 6).
//!
//! Byte order as zigpy reads every OCB file (`zigpy/backups.py`
//! `_open_coordinator_backup_to_network_backup`, which ZHA's backup upload
//! uses through `NetworkBackup.from_dict`): Z2M's files are read exactly
//! like zigpy's, with no byte-order detection or swap; zigpy's only Z2M
//! handling is `internal.date` (the backup time), the unpadded
//! `nwk_address`, the optional `is_child` and the default TCLK, as here.
//! The PAN ID is left-padded too, where zigpy refuses Z2M's unpadded one.
//!
//! EmberZNet backups follow bellows (zigpy/ZHA) and zigbee-herdsman's
//! ember adapter (Z2M): with hashed trust center link keys the TCLK is
//! `ZigBeeAlliance09` and its root key is `stack_specific.ezsp.hashed_tclk`;
//! `metadata.internal.ezspVersion` names the EZSP version (Z2M loads no
//! EmberZNet backup without it and `stack_specific.ezsp`). Z-Stack backups
//! follow zigpy-znp and zigbee-herdsman's z-stack adapter: the TCLK seed
//! is `stack_specific.zstack.tclk_seed`.
//!
//! The export is written as text directly (no JSON tree): a backup of a
//! hundred devices would otherwise need tens of kilobytes of heap on a hub
//! without PSRAM. Nothing here logs a key.

use std::fmt::Write as _;

use hub_coord::install_code::ember_hashed_key;
use hub_coord::{BackupChild, BackupDevice, BackupItem, BackupLinkKey, BackupSink, CoordError, NetworkIdentity, RestoreEncoder};
use hub_devices::record::wire::{R, W};
use hub_vecmap::VecSet;
use serde_json::Value as J;

/// `metadata.format`.
pub const FORMAT: &str = "zigpy/open-coordinator-backup";
/// The global default Trust Center link key.
pub const ZIGBEE_ALLIANCE_09: [u8; 16] = *b"ZigBeeAlliance09";
/// APS margin when the backup has no TCLK frame counter (spec 9.4 rule 6).
pub const UNKNOWN_APS_MARGIN: u32 = 1 << 20;

/// A backup converted for the backend's restore.
pub struct Restore {
    /// The backend's encoding of the items so far.
    pub encoder: Box<dyn RestoreEncoder>,
    /// The backup carries a TCLK frame counter (else use
    /// [`UNKNOWN_APS_MARGIN`]).
    pub tclk_counter_known: bool,
    /// The network key's frame counter in the backup.
    pub nwk_counter: u32,
    /// The highest APS frame counter in the backup (the TC link key's and
    /// the devices' link keys').
    pub aps_counter: u32,
    /// Coordinator IEEE (wire order).
    pub coordinator_ieee: [u8; 8],
    /// PAN ID.
    pub pan_id: u16,
    /// Extended PAN ID (wire order): the records are tagged with it before
    /// the NCP forms the network (`NcpNv`).
    pub ext_pan_id: [u8; 8],
    /// [`NetworkIdentity::key_id_for`] of the network key.
    pub key_id: [u8; 8],
    /// Channel.
    pub channel: u8,
    /// The TX power the operator had set, in a backup of this hub
    /// (`metadata.internal.zigbee_rs.tx_power`).
    pub tx_power_set: Option<i8>,
    /// Devices: IEEE (wire order) and NWK address.
    pub devices: Vec<([u8; 8], Option<u16>)>,
    /// Devices the hub knows to be routers (wire order): restored without a
    /// child entry whatever `is_child` says (see [`DevicePolicy`]).
    pub routers: VecSet<[u8; 8]>,
    /// The file has the root key EmberZNet makes link keys from.
    ember_root: bool,
    /// Device items held back until [`Restore::flush_devices`].
    pending: Option<Vec<BackupDevice>>,
    /// `provisioned_link_keys` of a backup of this hub (wire order), see
    /// [`key_origin`]; `None`: the file does not say.
    provisioned: Option<VecSet<[u8; 8]>>,
}

/// [`BackupLinkKey::origin`]: the trust center negotiated the key.
const GENERATED: u8 = 2;
/// [`BackupLinkKey::origin`]: given to the trust center by its host.
const PROVISIONED: u8 = 3;

/// The origin a device's link key is restored with. It decides what a
/// zigbee-rs trust center does when the device joins again factory-new: a
/// negotiated key is gone on its side, so the network key goes out under
/// the well-known key; a provisioned one (an install code's) stays the only
/// key the device is admitted with. OCB has no field for it. A backup of
/// this hub names the devices whose key is not known to be negotiated
/// (`metadata.internal.zigbee_rs.provisioned_link_keys`). Without that list
/// (hub 0.7.7 and earlier, Zigbee2MQTT, ZHA) every key counts as
/// provisioned: a key taken for a negotiated one by mistake would release a
/// device from its install code.
fn key_origin(provisioned: Option<&VecSet<[u8; 8]>>, ieee: &[u8; 8]) -> u8 {
    if provisioned.is_some_and(|p| !p.contains(ieee)) { GENERATED } else { PROVISIONED }
}

/// How [`to_restore`] places the backup's devices.
///
/// OCB has no capability: `is_child` (true when absent) becomes an rx-off
/// end-device child (capability 0x80, 256 min, spec 9.3). That is wrong
/// for a router that joined through the coordinator, which zigbee-rs-hub
/// 0.4.0 and earlier exported as `is_child: true` (a zigbee-rs NCP lists it
/// as a child): restored as a sleepy child, every unicast to it waits for
/// a data poll it never sends. A device in `routers` is therefore restored
/// as a plain device (key and address kept, no child entry); it finds the
/// coordinator again by Link Status. End devices, rx-on ones included,
/// stay children.
#[derive(Debug, Default)]
pub struct DevicePolicy {
    /// Routers the hub knows (wire order): the registry's node descriptors
    /// (`network/restore`), an import document's device types.
    pub routers: VecSet<[u8; 8]>,
    /// Hold the device items until [`Restore::flush_devices`]: an import's
    /// device types may come with later requests than its network part.
    pub defer: bool,
}

impl Restore {
    /// Write the held-back device items (no-op without [`DevicePolicy::defer`]
    /// or when done already). Call before the encoder is finished.
    pub fn flush_devices(&mut self) -> Result<(), String> {
        let pending = self.pending.take().unwrap_or_default();
        for d in pending {
            let d = place(&self.routers, d);
            push(&mut *self.encoder, BackupItem::Device(d))?;
        }
        Ok(())
    }

    /// Adds the devices of `known` (wire order, short address) the file does
    /// not name, without a key: for a radio that cannot use the file's
    /// EmberZNet root (Z-Stack), so that they are counted and named as those
    /// without a key. Such a file names few devices or none (Zigbee2MQTT).
    /// Nothing without a root. Call last, before the encoder is finished.
    pub fn add_rooted(&mut self, known: impl IntoIterator<Item = ([u8; 8], Option<u16>)>) -> Result<(), String> {
        for (ieee, nwk) in known.into_iter().filter(|_| self.ember_root) {
            if ieee != self.coordinator_ieee && !self.devices.iter().any(|(i, _)| *i == ieee) {
                let d = BackupDevice { ieee, nwk, is_child: false, child: None, link: None };
                push(&mut *self.encoder, BackupItem::Device(d))?;
            }
        }
        Ok(())
    }
}

/// A known router keeps no child entry.
fn place(routers: &VecSet<[u8; 8]>, d: BackupDevice) -> BackupDevice {
    if routers.contains(&d.ieee) {
        BackupDevice { is_child: false, child: None, ..d }
    } else {
        d
    }
}

fn unhex(s: &str) -> Result<Vec<u8>, String> {
    let s = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    let s: String = s.chars().filter(|c| *c != ':' && *c != '-').collect();
    if !s.len().is_multiple_of(2) {
        return Err(format!("odd hex length: {s:?}"));
    }
    // By bytes: a digit pair of a string with other characters may not
    // fall on character boundaries.
    let digit = |b: u8| char::from(b).to_digit(16).ok_or_else(|| format!("not hex: {s:?}"));
    s.as_bytes().chunks(2).map(|p| Ok((digit(p[0])? << 4 | digit(p[1])?) as u8)).collect()
}

/// Exactly `N` bytes in key-byte order.
fn key_bytes<const N: usize>(s: &str, what: &str) -> Result<[u8; N], String> {
    unhex(s)?.try_into().map_err(|_| format!("{what}: expected {N} bytes"))
}

/// Big-endian hex, left-padded (Z2M writes `toString(16)`), returned in
/// wire (little-endian) order.
fn be_wire<const N: usize>(s: &str, what: &str) -> Result<[u8; N], String> {
    let digits = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    let padded = format!("{digits:0>width$}", width = 2 * N);
    let mut b: [u8; N] = unhex(&padded)?.try_into().map_err(|_| format!("{what}: expected {N} bytes"))?;
    b.reverse();
    Ok(b)
}

fn path<'a>(v: Option<&'a J>, keys: &[&str]) -> Option<&'a J> {
    keys.iter().try_fold(v?, |v, k| v.get(k))
}

/// A required string field.
fn text<'a>(o: &'a J, k: &str) -> Result<&'a str, String> {
    o.get(k).and_then(J::as_str).ok_or_else(|| format!("{k}: missing or not a string"))
}

/// An optional unsigned field (`default` when absent or null).
fn uint(o: &J, k: &str, default: u64) -> Result<u64, String> {
    match o.get(k) {
        None | Some(J::Null) => Ok(default),
        Some(v) => v.as_u64().ok_or_else(|| format!("{k}: not a non-negative integer")),
    }
}

fn u32_of(o: &J, k: &str) -> Result<u32, String> {
    Ok(uint(o, k, 0)?.min(u64::from(u32::MAX)) as u32)
}

/// Append one item to the restore.
fn push(enc: &mut dyn RestoreEncoder, item: BackupItem) -> Result<(), String> {
    enc.push(&item).map_err(|e| e.to_string())
}

/// Validate a backup (OCB JSON value, spec 9.1/9.2) and convert it into
/// restore items, encoded by `encoder`. `devices` may be absent: a large
/// backup's devices can follow in batches ([`add_devices`]), so no request
/// needs the whole file in RAM. `policy` decides the children.
pub fn to_restore(o: &J, encoder: Box<dyn RestoreEncoder>, policy: DevicePolicy) -> Result<Restore, String> {
    let meta = o.get("metadata").ok_or("not an open coordinator backup (no metadata)")?;
    let (format, version) = (meta.get("format").and_then(J::as_str).unwrap_or(""), uint(meta, "version", 0)?);
    if format != FORMAT || version != 1 {
        return Err(format!("not an open coordinator backup v1 ({format} v{version})"));
    }
    let security_level = uint(o, "security_level", 5)?;
    if security_level != 5 {
        return Err(format!("security level {security_level} (only 5 is supported)"));
    }
    let channel = uint(o, "channel", 0)?;
    if !(11..=26).contains(&channel) {
        return Err(format!("channel {channel} outside 11–26"));
    }
    let channel = channel as u8;
    let ieee: [u8; 8] = be_wire(text(o, "coordinator_ieee")?, "coordinator_ieee")?;
    let pan_id = u16::from_le_bytes(be_wire(text(o, "pan_id")?, "pan_id")?);
    if pan_id == 0 || pan_id == 0xFFFF {
        return Err(format!("PAN ID 0x{pan_id:04X}"));
    }
    let epid: [u8; 8] = be_wire(text(o, "extended_pan_id")?, "extended_pan_id")?;
    if epid == [0; 8] || epid == [0xFF; 8] {
        return Err("extended PAN ID all zero or all ones".into());
    }
    let nk = o.get("network_key").filter(|k| k.is_object()).ok_or("the backup has no network key (incomplete backup)")?;
    let key: [u8; 16] = key_bytes(text(nk, "key")?, "network_key")?;
    if key == [0; 16] {
        return Err("all-zero network key (incomplete backup)".into());
    }
    let internal = meta.get("internal");
    let tclk = path(internal, &["network", "tc_link_key"]);
    let tclk_key = match tclk.and_then(|t| t.get("key")).and_then(J::as_str) {
        Some(k) => key_bytes(k, "tc_link_key")?,
        None => ZIGBEE_ALLIANCE_09,
    };
    let tclk_counter = tclk.and_then(|t| t.get("frame_counter")).and_then(J::as_u64);
    let tc_ieee = match path(internal, &["network", "tc_address"]).and_then(J::as_str) {
        Some(a) => be_wire(a, "tc_address")?,
        None => ieee,
    };
    // A backup of the hub (`metadata.source` "zigbee-rs-hub …") carries
    // the power the operator set as `zigbee_rs.tx_power`. Its `tx_power` is
    // the radio's power at the time, which can be a default (an EmberZNet
    // network the hub formed without a setting runs at 0 dBm): not applied,
    // the NCP keeps its own. Other backups' `tx_power` is their stack's
    // configured power (bellows, zigpy-znp, and the ZRHP adapters of Z2M
    // and ZHA, which write `zigbee_rs` too: spec 9.2).
    let hub = meta.get("source").and_then(J::as_str).is_some_and(|s| s.starts_with("zigbee-rs-hub"));
    let dbm = |p: Option<&J>| p.and_then(J::as_i64).map(|p| p.clamp(-128, 127) as i8);
    let tx_power_set = dbm(path(internal, &["zigbee_rs", "tx_power"])).filter(|_| hub);
    let provisioned = match path(internal, &["zigbee_rs", "provisioned_link_keys"]).and_then(J::as_array).filter(|_| hub) {
        Some(list) => {
            let mut set = VecSet::new();
            for i in list {
                set.insert(be_wire(i.as_str().unwrap_or_default(), "provisioned_link_keys")?);
            }
            Some(set)
        }
        None => None,
    };
    let tx_power = if hub { tx_power_set } else { dbm(path(internal, &["tx_power"])) };
    let mask = o
        .get("channel_mask")
        .and_then(J::as_array)
        .map_or(0, |a| a.iter().filter_map(J::as_u64).filter(|c| (11..=26).contains(c)).fold(0u32, |m, c| m | 1 << c));
    let tclk_tx = tclk_counter.map_or(0, |c| c.min(u64::from(u32::MAX)) as u32);
    let mut r = Restore {
        encoder,
        tclk_counter_known: tclk_counter.is_some(),
        nwk_counter: u32_of(nk, "frame_counter")?,
        aps_counter: tclk_tx,
        coordinator_ieee: ieee,
        pan_id,
        ext_pan_id: epid,
        key_id: NetworkIdentity::key_id_for(&key),
        channel,
        tx_power_set,
        devices: Vec::new(),
        routers: policy.routers,
        pending: policy.defer.then(Vec::new),
        provisioned,
        ember_root: false,
    };
    push(&mut *r.encoder, BackupItem::Node { ieee, ieee_override: true })?;
    push(
        &mut *r.encoder,
        BackupItem::Network {
            pan_id,
            ext_pan_id: epid,
            channel,
            channel_mask: if mask == 0 { 1 << channel } else { mask },
            nwk_update_id: uint(o, "nwk_update_id", 0)? as u8,
            nwk_manager: 0,
            security_level: 5,
            tx_power,
        },
    )?;
    let seq = uint(nk, "sequence_number", 0)? as u8;
    push(&mut *r.encoder, BackupItem::NetworkKey { key, seq, tx_counter: u32_of(nk, "frame_counter")?, active: true })?;
    push(
        &mut *r.encoder,
        BackupItem::TcLinkKey {
            key: tclk_key,
            tc_ieee,
            tx_counter: tclk_tx,
            hashed: false,
        },
    )?;
    let ss = o.get("stack_specific");
    if let Some(seed) = path(ss, &["ezsp", "hashed_tclk"]).and_then(J::as_str) {
        let root = key_bytes::<16>(seed, "hashed_tclk")?;
        r.ember_root = root != [0; 16];
        push(&mut *r.encoder, BackupItem::HashedTclkSeed(root))?;
    }
    // Only a Z-Stack NCP uses it: one that is not 16 bytes (Z2M writes a
    // placeholder for Z-Stack 1.2) is ignored, not an error.
    if let Some(seed) = path(ss, &["zstack", "tclk_seed"]).and_then(J::as_str).and_then(|s| key_bytes::<16>(s, "tclk_seed").ok()) {
        push(&mut *r.encoder, BackupItem::ZstackTclkSeed(seed))?;
    }
    if let Some(rs) = path(ss, &["zigbee_rs"]) {
        push(
            &mut *r.encoder,
            BackupItem::RsParams {
                fc_stride: u32_of(rs, "frame_counter_stride")?,
                table_epoch: u32_of(rs, "table_epoch")?,
                nwk_fc_limit: u32_of(rs, "nwk_frame_counter_limit")?,
                aps_fc_limit: u32_of(rs, "aps_frame_counter_limit")?,
                host_backed_tables: rs.get("host_backed_tables").and_then(J::as_bool).unwrap_or(false),
            },
        )?;
    }
    if let Some(devices) = o.get("devices").filter(|d| !d.is_null()) {
        add_devices(&mut r, devices)?;
    }
    Ok(r)
}

/// Append a batch of `devices[]` entries (spec 9.1: `nwk_address` may be
/// null, `is_child` defaults to true; a known router is no child,
/// [`DevicePolicy`]).
pub fn add_devices(r: &mut Restore, devices: &J) -> Result<(), String> {
    let list = devices.as_array().ok_or("devices: not a list")?;
    for d in list {
        let address = text(d, "ieee_address")?;
        let dev_ieee: [u8; 8] = be_wire(address, "ieee_address")?;
        if r.devices.iter().any(|(i, _)| *i == dev_ieee) {
            return Err(format!("the backup has device {address} twice"));
        }
        let nwk = d.get("nwk_address").and_then(J::as_str).map(|a| be_wire::<2>(a, "nwk_address").map(u16::from_le_bytes)).transpose()?;
        let is_child = d.get("is_child").and_then(J::as_bool).unwrap_or(true);
        let link = match d.get("link_key").filter(|l| l.is_object()) {
            Some(l) => Some(BackupLinkKey {
                key: key_bytes::<16>(text(l, "key")?, "link_key")?,
                key_seq: 0,
                attrs: 2,
                origin: key_origin(r.provisioned.as_ref(), &dev_ieee),
                tx_counter: u32_of(l, "tx_counter")?,
                rx_floor: u32_of(l, "rx_counter")?,
            }),
            None => None,
        };
        let d = BackupDevice {
            ieee: dev_ieee,
            nwk,
            is_child,
            // OCB has no capability: rx-off end device, 256 min (spec 9.3).
            child: is_child.then_some(BackupChild { capability: 0x80, timeout_exp: 8 }),
            link,
        };
        if let Some(l) = &d.link {
            r.aps_counter = r.aps_counter.max(l.tx_counter);
        }
        match &mut r.pending {
            Some(pending) => {
                pending.try_reserve(1).map_err(|_| "out of memory".to_string())?;
                pending.push(d);
            }
            None => push(&mut *r.encoder, BackupItem::Device(place(&r.routers, d)))?,
        }
        r.devices.try_reserve(1).map_err(|_| "out of memory".to_string())?;
        r.devices.push((dev_ieee, nwk));
    }
    Ok(())
}

/// Facts the export adds besides the NCP's items.
#[derive(Debug, Clone, Default)]
pub struct ExportInfo<'a> {
    /// `metadata.source` (`zigbee-rs-hub <version>`).
    pub source: String,
    /// `metadata.internal.creation_time` (RFC 3339), if the clock is set.
    pub creation_time: Option<String>,
    /// NCP firmware, chip and build ID (`metadata.internal.zigbee_rs`).
    pub ncp_fw: String,
    /// Chip ID.
    pub ncp_chip: u8,
    /// Build ID (hex).
    pub ncp_build_id: String,
    /// Devices the hub's registry knows: added without keys where the NCP
    /// did not export them, their short address where it exported none, and
    /// the sleepy end devices made the coordinator's children where it can
    /// be their only parent ([`adopt_end_devices`]).
    pub host_devices: Vec<HostDevice>,
    /// The hub's groups, a JSON array (`metadata.internal.zigbee_rs.groups`);
    /// empty: none written.
    pub groups: &'a str,
    /// The hub's Green Power bindings, likewise (`gp_bindings`).
    pub gp_bindings: &'a str,
    /// Paired Green Power devices. Their pairings (keys, frame counters) are
    /// not in the backup (`green_power_not_included`): after a restore onto
    /// another hub or radio they have to be paired again.
    pub gp_devices: &'a [String],
    /// Stored groups and bindings that could not be read: named, so that
    /// the file does not look complete (`unreadable`).
    pub unreadable: &'a [String],
    /// The EZSP protocol version of an EmberZNet NCP
    /// (`metadata.internal.ezspVersion`, as bellows and zigbee-herdsman
    /// write it: Z2M's ember adapter loads no backup without it).
    pub ezsp_version: Option<u8>,
    /// The Z-Stack product of a ZNP (`metadata.internal.znpVersion`, as
    /// zigbee-herdsman writes it: 1 is Z-Stack 3.x.0).
    pub znp_version: Option<u8>,
    /// The TX power the operator set (`metadata.internal.zigbee_rs.tx_power`,
    /// the one a restore applies; `tx_power` is the radio's).
    pub tx_power_set: Option<i8>,
}

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::with_capacity(2 * b.len()), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

fn be_hex(b: &[u8]) -> String {
    let mut r = b.to_vec();
    r.reverse();
    hex(&r)
}

/// JSON string literal (the producer strings are the only free text).
fn js(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// A device of the hub's registry (backup export).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostDevice {
    /// IEEE (wire order).
    pub ieee: [u8; 8],
    /// Short address.
    pub nwk: Option<u16>,
    /// Node descriptor logical type: end device (`Some(true)`), router
    /// (`Some(false)`), unknown (`None`).
    pub end_device: Option<bool>,
    /// Node descriptor RxOnWhenIdle.
    pub rx_on: Option<bool>,
}

/// Summary of an export (no keys), for logs and the UI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportSummary {
    /// Devices in the file.
    pub devices: usize,
    /// Devices with a link key.
    pub link_keys: usize,
    /// The NCP exported the keys (else the backup cannot be restored).
    pub complete: bool,
    /// [`NetworkIdentity::key_id_for`] of the exported network key.
    pub key_id: Option<[u8; 8]>,
    /// PAN ID.
    pub pan_id: u16,
    /// Channel.
    pub channel: u8,
    /// The network key's outgoing frame counter (0 without the key).
    pub nwk_fc: u32,
    /// The Trust Center link key's outgoing (APS) frame counter.
    pub aps_fc: u32,
    /// End devices made the coordinator's children ([`adopt_end_devices`]).
    pub adopted: usize,
}

/// Why [`from_export`] failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportError {
    /// The output buffer could not be reserved.
    NoMemory,
    /// The items are not a usable export.
    Invalid(String),
}

impl From<String> for ExportError {
    fn from(e: String) -> Self {
        Self::Invalid(e)
    }
}

impl From<&str> for ExportError {
    fn from(e: &str) -> Self {
        Self::Invalid(e.into())
    }
}

/// The items of a backup export (the last of each kind, every device), as
/// the backend delivers them; [`from_export`] writes the file.
#[derive(Debug, Default)]
pub struct Export {
    node: Option<BackupItem>,
    network: Option<BackupItem>,
    nkey: Option<BackupItem>,
    tclk: Option<BackupItem>,
    rs: Option<BackupItem>,
    seed: Option<BackupItem>,
    zstack_seed: Option<BackupItem>,
    devices: Vec<BackupDevice>,
}

impl BackupSink for Export {
    fn item(&mut self, item: &BackupItem) -> Result<(), CoordError> {
        let slot = match item {
            BackupItem::Node { .. } => &mut self.node,
            BackupItem::Network { .. } => &mut self.network,
            BackupItem::NetworkKey { .. } => &mut self.nkey,
            BackupItem::TcLinkKey { .. } => &mut self.tclk,
            BackupItem::RsParams { .. } => &mut self.rs,
            BackupItem::HashedTclkSeed(_) => &mut self.seed,
            BackupItem::ZstackTclkSeed(_) => &mut self.zstack_seed,
            BackupItem::Device(d) => {
                self.devices.push(*d);
                return Ok(());
            }
        };
        *slot = Some(*item);
        Ok(())
    }
}

/// `is_child` as an OCB file means it: a child the coordinator keeps for
/// an end device. OCB carries no capability, and every reader (this
/// file's import, zigpy, Zigbee2MQTT) restores a child as an end device —
/// here an rx-off one — so a router that joined through the coordinator,
/// which a zigbee-rs NCP lists as a child (capability bit 1, FFD), is
/// written as a plain device. Restored as a child it would get its frames
/// only through polls it never sends. It finds the coordinator again by
/// Link Status.
fn ocb_is_child(d: &BackupDevice) -> bool {
    d.is_child && d.child.is_none_or(|c| c.capability & 0x02 == 0)
}

/// Sleepy end devices (the registry's node descriptor says RxOnWhenIdle
/// clear) the NCP did not list as its children become the coordinator's
/// (rx-off children, 256 min) when it is the only parent they can have:
/// every other device of the export and of the registry is an end device
/// (the registry's node descriptor, or the NCP's child entry without the
/// FFD bit). An EmberZNet NCP's child table can lack a sleepy device that
/// still polls it (issue #376): exported as a plain device, it got no child
/// entry on the next NCP, which then served none of its polls. Where a
/// router could be its parent the device stays as the NCP exported it: a
/// coordinator that claims another router's child holds its frames for
/// polls that never come. An end device whose receiver stays on (or is not
/// known to sleep) is not adopted either: OCB's `is_child` carries no
/// capability, so every restore writes a child as rx-off, and its unicasts
/// would wait for polls it never sends. Returns how many were adopted.
fn adopt_end_devices(devices: &mut [BackupDevice], hosts: &[HostDevice]) -> usize {
    let host = |ieee: &[u8; 8]| hosts.iter().find(|h| h.ieee == *ieee);
    let end_device = |d: &BackupDevice| {
        host(&d.ieee).map_or(d.is_child && d.child.is_some_and(|c| c.capability & 0x02 == 0), |h| h.end_device == Some(true))
    };
    if !devices.iter().all(end_device) {
        return 0;
    }
    let mut adopted = 0;
    let sleepy = |d: &BackupDevice| host(&d.ieee).and_then(|h| h.rx_on) == Some(false);
    for d in devices.iter_mut().filter(|d| !d.is_child && d.nwk.is_some() && sleepy(d)) {
        d.is_child = true;
        d.child = Some(BackupChild { capability: 0x80, timeout_exp: 8 });
        adopted += 1;
    }
    adopted
}

/// Append the backup file for an export to `out` (its room is reserved
/// fallibly first).
pub fn from_export(export: Export, info: &ExportInfo<'_>, out: &mut String) -> Result<ExportSummary, ExportError> {
    let Export { node, network, nkey, tclk, rs, seed, zstack_seed, mut devices } = export;
    let Some(BackupItem::Node { ieee: node_ieee, .. }) = node else {
        return Err("no NODE record".into());
    };
    let Some(BackupItem::Network { pan_id, ext_pan_id, channel, channel_mask, nwk_update_id, security_level, tx_power, .. }) = network else {
        return Err("no NETWORK record".into());
    };
    for h in info.host_devices.iter().filter(|h| h.ieee != node_ieee) {
        match devices.iter_mut().find(|d| d.ieee == h.ieee) {
            Some(d) => d.nwk = d.nwk.or(h.nwk),
            None => {
                devices.try_reserve(1).map_err(|_| ExportError::NoMemory)?;
                devices.push(BackupDevice { ieee: h.ieee, nwk: h.nwk, is_child: false, child: None, link: None });
            }
        }
    }
    let adopted = adopt_end_devices(&mut devices, &info.host_devices);
    out.try_reserve(1200 + 230 * devices.len()).map_err(|_| ExportError::NoMemory)?;
    let coord = be_hex(&node_ieee);
    *out += "{\"metadata\":{\"format\":";
    *out += &js(FORMAT);
    *out += ",\"version\":1,\"source\":";
    *out += &js(&info.source);
    *out += ",\"internal\":{";
    if let Some(t) = &info.creation_time {
        let _ = write!(out, "\"creation_time\":{},", js(t));
    }
    let _ = write!(
        out,
        "\"zigbee_rs\":{{\"fw\":{},\"chip\":{},\"build_id\":{}{}{}{}{}",
        js(&info.ncp_fw),
        info.ncp_chip,
        js(&info.ncp_build_id),
        if info.groups.is_empty() { "" } else { ",\"groups\":" },
        info.groups,
        if info.gp_bindings.is_empty() { "" } else { ",\"gp_bindings\":" },
        info.gp_bindings
    );
    if !info.unreadable.is_empty() {
        let _ = write!(out, ",\"unreadable\":{}", hub_devices::json!(info.unreadable));
    }
    if !info.gp_devices.is_empty() {
        let _ = write!(out, ",\"green_power_not_included\":{}", hub_devices::json!(info.gp_devices));
    }
    if let Some(p) = info.tx_power_set {
        let _ = write!(out, ",\"tx_power\":{p}");
    }
    // 0: the well-known key itself, which the NCP recognizes.
    *out += ",\"provisioned_link_keys\":[";
    let mut sep = "";
    for d in devices.iter().filter(|d| d.link.is_some_and(|l| !matches!(l.origin, 0 | GENERATED | 4))) {
        let _ = write!(out, "{sep}\"{}\"", be_hex(&d.ieee));
        sep = ",";
    }
    *out += "]},\"node\":{\"ieee\":\"";
    *out += &coord;
    *out += "\",\"nwk\":\"0000\",\"type\":\"coordinator\"}";
    if let Some(BackupItem::TcLinkKey { key, tc_ieee, tx_counter, .. }) = &tclk {
        let _ = write!(
            out,
            ",\"network\":{{\"tc_link_key\":{{\"key\":\"{}\",\"frame_counter\":{}}},\"tc_address\":\"{}\",\"nwk_manager\":\"0000\"}}",
            hex(key),
            tx_counter,
            be_hex(tc_ieee)
        );
    }
    if let Some(p) = tx_power {
        let _ = write!(out, ",\"tx_power\":{}", p);
    }
    if let Some(v) = info.ezsp_version {
        let _ = write!(out, ",\"ezspVersion\":{v}");
    }
    if let Some(v) = info.znp_version {
        let _ = write!(out, ",\"znpVersion\":{v}");
    }
    if nkey.is_none() {
        *out += ",\"incomplete\":true";
    }
    *out += "}},\"stack_specific\":{";
    let mut first = true;
    if let Some(BackupItem::RsParams { fc_stride, table_epoch, nwk_fc_limit, aps_fc_limit, host_backed_tables }) = &rs {
        let _ = write!(
            out,
            "\"zigbee_rs\":{{\"version\":1,\"frame_counter_stride\":{},\"table_epoch\":{},\"nwk_frame_counter_limit\":{},\"aps_frame_counter_limit\":{},\"host_backed_tables\":{}}}",
            fc_stride,
            table_epoch,
            nwk_fc_limit,
            aps_fc_limit,
            host_backed_tables
        );
        first = false;
    }
    if let Some(BackupItem::HashedTclkSeed(s)) = &seed {
        let _ = write!(out, "{}\"ezsp\":{{\"hashed_tclk\":\"{}\"}}", if first { "" } else { "," }, hex(s));
        first = false;
    }
    if let Some(BackupItem::ZstackTclkSeed(s)) = &zstack_seed {
        let _ = write!(out, "{}\"zstack\":{{\"tclk_seed\":\"{}\"}}", if first { "" } else { "," }, hex(s));
    }
    let channels: Vec<String> = (11..=26u8).filter(|c| channel_mask & (1 << c) != 0).map(|c| c.to_string()).collect();
    let _ = write!(
        out,
        "}},\"coordinator_ieee\":\"{coord}\",\"pan_id\":\"{:04x}\",\"extended_pan_id\":\"{}\",\"nwk_update_id\":{},\"security_level\":{},\"channel\":{},\"channel_mask\":[{}],\"network_key\":",
        pan_id,
        be_hex(&ext_pan_id),
        nwk_update_id,
        security_level,
        channel,
        if channels.is_empty() { channel.to_string() } else { channels.join(",") }
    );
    match &nkey {
        Some(BackupItem::NetworkKey { key, seq, tx_counter, .. }) => {
            let _ = write!(
                out,
                "{{\"key\":\"{}\",\"sequence_number\":{},\"frame_counter\":{}}}",
                hex(key),
                seq,
                tx_counter
            );
        }
        _ => *out += "null",
    }
    *out += ",\"devices\":[";
    let key_id = match &nkey {
        Some(BackupItem::NetworkKey { key, .. }) => Some(NetworkIdentity::key_id_for(key)),
        _ => None,
    };
    let nwk_fc = match &nkey {
        Some(BackupItem::NetworkKey { tx_counter, .. }) => *tx_counter,
        _ => 0,
    };
    let aps_fc = match &tclk {
        Some(BackupItem::TcLinkKey { tx_counter, .. }) => *tx_counter,
        _ => 0,
    };
    let mut summary = ExportSummary { devices: devices.len(), link_keys: 0, complete: nkey.is_some(), key_id, pan_id, channel, nwk_fc, aps_fc, adopted };
    for (i, d) in devices.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let nwk = match d.nwk {
            Some(n) => format!("\"{n:04x}\""),
            None => "null".into(),
        };
        let _ = write!(
            out,
            "{{\"ieee_address\":\"{}\",\"nwk_address\":{nwk},\"is_child\":{}",
            be_hex(&d.ieee),
            ocb_is_child(d)
        );
        if let Some(l) = &d.link {
            summary.link_keys += 1;
            let _ = write!(
                out,
                ",\"link_key\":{{\"key\":\"{}\",\"tx_counter\":{},\"rx_counter\":{}}}",
                hex(&l.key),
                l.tx_counter,
                l.rx_floor
            );
        }
        out.push('}');
    }
    *out += "]}";
    Ok(summary)
}

/// First byte of a kept backup in its stored form ([`pack`]).
const PACKED: u8 = 0xBB;

/// One entry of the backup's `devices`, as [`from_export`] writes it.
struct PackedDevice {
    ieee: [u8; 8],
    nwk: Option<u16>,
    child: bool,
    link: Option<([u8; 16], u32, u32)>,
}

fn render_device(d: &PackedDevice, out: &mut String) {
    let nwk = d.nwk.map_or_else(|| "null".into(), |n| format!("\"{n:04x}\""));
    let _ = write!(out, "{{\"ieee_address\":\"{}\",\"nwk_address\":{nwk},\"is_child\":{}", hex(&d.ieee), d.child);
    if let Some((key, tx, rx)) = &d.link {
        let _ = write!(out, ",\"link_key\":{{\"key\":\"{}\",\"tx_counter\":{tx},\"rx_counter\":{rx}}}", hex(key));
    }
    out.push('}');
}

/// `out.len()` bytes of hex at the start of `s`, and the rest.
fn unhex_into<'a>(s: &'a str, out: &mut [u8]) -> Option<&'a str> {
    for (i, x) in out.iter_mut().enumerate() {
        *x = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    s.get(2 * out.len()..)
}

fn number(s: &str) -> Option<(u32, &str)> {
    let n = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    Some((s[..n].parse().ok()?, &s[n..]))
}

/// One device entry at the start of `s` (no check that it renders back).
fn parse_device(s: &str) -> Option<(PackedDevice, &str)> {
    let mut ieee = [0u8; 8];
    let s = unhex_into(s.strip_prefix("{\"ieee_address\":\"")?, &mut ieee)?;
    let s = s.strip_prefix("\",\"nwk_address\":")?;
    let (nwk, s) = match s.strip_prefix("null") {
        Some(s) => (None, s),
        None => {
            let mut n = [0u8; 2];
            let s = unhex_into(s.strip_prefix('"')?, &mut n)?;
            (Some(u16::from_be_bytes(n)), s.strip_prefix('"')?)
        }
    };
    let s = s.strip_prefix(",\"is_child\":")?;
    let (child, s) = match s.strip_prefix("true") {
        Some(s) => (true, s),
        None => (false, s.strip_prefix("false")?),
    };
    let (link, s) = match s.strip_prefix(",\"link_key\":{\"key\":\"") {
        None => (None, s),
        Some(s) => {
            let mut key = [0u8; 16];
            let s = unhex_into(s, &mut key)?;
            let (tx, s) = number(s.strip_prefix("\",\"tx_counter\":")?)?;
            let (rx, s) = number(s.strip_prefix(",\"rx_counter\":")?)?;
            (Some((key, tx, rx)), s.strip_prefix('}')?)
        }
    };
    Some((PackedDevice { ieee, nwk, child, link }, s.strip_prefix('}')?))
}

/// A kept backup's stored form: the file with its `devices` in ~30 B each
/// instead of ~160 (address, NWK address, child flag, link key and
/// counters), so that the journal's room does not shrink by 160 B per
/// device: `PACKED`, the text up to the list, the devices (a flags byte:
/// NWK address, child, link key; `END` after the last), the text after
/// them. A device is packed only when it renders back to its text (the
/// list's text from the first one that does not stays text); the file
/// as it is when that gains nothing.
#[inline(never)]
pub fn pack(file: &str) -> Vec<u8> {
    let Some(i) = file.rfind(DEVICES) else { return file.into() };
    let (head, mut rest) = file.split_at(i + DEVICES.len());
    let mut w = W(Vec::with_capacity(file.len() / 4));
    w.u8(PACKED);
    w.bytes(head.as_bytes());
    let (mut text, mut first) = (String::new(), true);
    loop {
        let after = if first { Some(rest) } else { rest.strip_prefix(',') };
        let Some((d, r)) = after.and_then(parse_device) else { break };
        text.clear();
        render_device(&d, &mut text);
        if !after.is_some_and(|a| a.starts_with(text.as_str())) {
            break;
        }
        (rest, first) = (r, false);
        w.u8(u8::from(d.nwk.is_some()) | u8::from(d.child) << 1 | u8::from(d.link.is_some()) << 2);
        w.raw(&d.ieee);
        if let Some(n) = d.nwk {
            w.u16(n);
        }
        if let Some((key, tx, rx)) = &d.link {
            w.raw(key);
            w.var((*tx).into());
            w.var((*rx).into());
        }
    }
    w.u8(END);
    w.raw(rest.as_bytes());
    if w.0.len() >= file.len() {
        return file.into();
    }
    w.0
}

/// The flags byte after a packed backup's last device.
const END: u8 = 0x80;

/// The next device of a packed backup; `None` after the last.
fn packed_device(r: &mut R<'_>) -> Option<PackedDevice> {
    let flags = r.u8();
    if flags == END || flags & !7 != 0 || r.left() == 0 {
        if flags != END {
            r.fail("device flags");
        }
        return None;
    }
    let ieee = r.array();
    let nwk = (flags & 1 != 0).then(|| r.u16());
    let link = (flags & 4 != 0).then(|| (r.array(), r.var32(), r.var32()));
    Some(PackedDevice { ieee, nwk, child: flags & 2 != 0, link })
}

/// The file of a stored backup ([`pack`]); `None` when it is damaged.
#[inline(never)]
pub fn unpack(b: &[u8]) -> Option<String> {
    let Some((&PACKED, b)) = b.split_first() else { return String::from_utf8(b.to_vec()).ok() };
    let r = &mut R::new(b);
    let head = r.bytes();
    let mut out = r.utf8(head);
    let mut first = true;
    while let Some(d) = packed_device(r) {
        if !first {
            out.push(',');
        }
        first = false;
        render_device(&d, &mut out);
    }
    let rest = r.take(r.left());
    out += &r.utf8(rest);
    r.finish().ok().map(|()| out)
}

/// Hands each device of a stored backup ([`pack`]) of the network
/// `ext_pan_id` (big-endian hex) to `f`: IEEE (wire order) and link key; the
/// EmberZNet root key of the file, if any. Nothing for another network's.
/// Read where it is: no copy of the file.
fn each_device(b: &[u8], ext_pan_id: &str, f: &mut dyn FnMut([u8; 8], Option<[u8; 16]>)) -> Option<[u8; 16]> {
    let text = |b| core::str::from_utf8(b).unwrap_or("");
    let packed = b.split_first().filter(|(t, _)| **t == PACKED);
    let r = &mut R::new(packed.map_or(&[], |(_, b)| b));
    let (head, mut rest) = match packed {
        Some(_) => (text(r.bytes()), ""),
        None => {
            let file = text(b);
            file.split_at(file.rfind(DEVICES).map_or(file.len(), |i| i + DEVICES.len()))
        }
    };
    if !head.contains(&format!("\"extended_pan_id\":\"{ext_pan_id}\"")) {
        return None;
    }
    // As written in the file: big-endian.
    let mut give = |mut d: PackedDevice| {
        d.ieee.reverse();
        f(d.ieee, d.link.map(|l| l.0));
    };
    if packed.is_some() {
        while let Some(d) = packed_device(r) {
            give(d);
        }
        rest = text(r.take(r.left()));
    }
    // Those the packing left as text.
    while let Some((d, r)) = parse_device(rest.trim_start_matches(',')) {
        give(d);
        rest = r;
    }
    let mut root = [0; 16];
    unhex_into(head.split_once("\"hashed_tclk\":\"")?.1, &mut root)?;
    Some(root).filter(|k| *k != [0; 16])
}

/// The link keys a stored backup has ([`Held::of`]): its devices with one of
/// their own, and the root key EmberZNet makes the others from.
pub struct Held {
    keyed: Vec<[u8; 8]>,
    root: Option<[u8; 16]>,
}

impl Held {
    /// Those of `b` ([`pack`]), a backup of the network `ext_pan_id`.
    pub fn of(b: &[u8], ext_pan_id: &str) -> Held {
        let mut keyed = Vec::new();
        let root = each_device(b, ext_pan_id, &mut |i, key| keyed.extend(key.map(|_| i)));
        Held { keyed, root }
    }

    /// The devices whose link key `old`, another backup of the network, has
    /// and this one lacks: neither theirs nor the root it is made from. The
    /// well-known key is none to keep a file for.
    pub fn lacks(&self, old: &[u8], ext_pan_id: &str) -> Vec<[u8; 8]> {
        let (mut own, mut keyless) = (Vec::new(), Vec::new());
        let root = each_device(old, ext_pan_id, &mut |i, key| match key {
            _ if self.keyed.contains(&i) => {}
            None => keyless.push(i),
            Some(k) if k == ZIGBEE_ALLIANCE_09 || self.root.is_some_and(|r| ember_hashed_key(&r, &i) == k) => {}
            Some(_) => own.push(i),
        });
        if root.is_some() && root != self.root {
            own.append(&mut keyless);
        }
        own
    }
}

/// What a backup's device list starts with.
const DEVICES: &str = ",\"devices\":[";

/// RFC 3339 UTC time of a Unix timestamp (s); `None` before 2020 (the
/// hub's clock is not set).
pub fn rfc3339(unix_s: u64) -> Option<String> {
    if unix_s < 1_577_836_800 {
        return None;
    }
    let days = (unix_s / 86_400) as i64;
    let secs = unix_s % 86_400;
    // Civil from days (H. Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    Some(format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}+00:00", secs / 3600, secs / 60 % 60, secs % 60))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// zigpy's format, abbreviated from the OCB specification's example.
    const ZIGPY: &str = r#"{
      "metadata": {"version": 1, "format": "zigpy/open-coordinator-backup", "source": "zigpy-znp@0.5.1",
        "internal": {"creation_time": "2021-02-16T22:29:28+00:00",
          "network": {"tc_link_key": {"key": "5a6967426565416c6c69616e63653039", "frame_counter": 4096},
                      "tc_address": "00124b0012345678", "nwk_manager": "0000"},
          "tx_power": 4}},
      "stack_specific": {"zstack": {"tclk_seed": "abc"}},
      "coordinator_ieee": "00124b0012345678",
      "pan_id": "1a62",
      "extended_pan_id": "dddddddddddddddd",
      "nwk_update_id": 2,
      "security_level": 5,
      "channel": 15,
      "channel_mask": [15, 20, 25],
      "network_key": {"key": "37668fd64e35e03342e5ef9f35ccf4ab", "sequence_number": 1, "frame_counter": 112233},
      "devices": [
        {"nwk_address": "4d32", "ieee_address": "00158d00017c1a5b", "is_child": true,
         "link_key": {"key": "0fa2e6f9c6f6d3c5e9c8f3b2a1d0c9b8", "tx_counter": 120, "rx_counter": 6}},
        {"nwk_address": null, "ieee_address": "000b57fffe36b9a0", "is_child": false},
        {"ieee_address": "0017880100aabbcc", "nwk_address": "abc"}
      ]
    }"#;

    /// Z2M (herdsman `toUnifiedBackup`): unpadded hex, no TCLK section.
    const Z2M: &str = r#"{"metadata":{"format":"zigpy/open-coordinator-backup","version":1,"source":"zigbee-herdsman@0.50.0",
      "internal":{"date":"2024-01-01T00:00:00.000Z","znpVersion":2}},"stack_specific":{"zstack":{"tclk_seed":"00"}},
      "coordinator_ieee":"00124b00aabbccdd","pan_id":"a62","extended_pan_id":"00124b00aabbccdd","nwk_update_id":0,
      "security_level":5,"channel":11,"channel_mask":[11],
      "network_key":{"key":"01030507090b0d0f00020406080a0c0d","sequence_number":0,"frame_counter":5000},"devices":[]}"#;

    /// A restore encoder that keeps the items.
    #[derive(Clone, Default)]
    struct Items(std::sync::Arc<std::sync::Mutex<Vec<BackupItem>>>);

    impl RestoreEncoder for Items {
        fn push(&mut self, item: &BackupItem) -> Result<(), CoordError> {
            self.0.lock().unwrap().push(*item);
            Ok(())
        }

        fn finish(self: Box<Self>) -> hub_coord::RestoreBlob {
            hub_coord::RestoreBlob::default()
        }
    }

    fn import(o: &J) -> Result<(Restore, Vec<BackupItem>), String> {
        let items = Items::default();
        let r = to_restore(o, Box::new(items.clone()), DevicePolicy::default())?;
        let list = items.0.lock().unwrap().clone();
        Ok((r, list))
    }

    fn host(ieee: [u8; 8], nwk: Option<u16>, end_device: Option<bool>) -> HostDevice {
        HostDevice { ieee, nwk, end_device, rx_on: end_device.map(|e| !e) }
    }

    /// Issue #376: an EmberZNet NCP exported a sleepy device that polled it
    /// from its key table only (no short address, no child). The registry's
    /// address goes in; where the coordinator is the only parent it can
    /// have (no router, no device of unknown type), it becomes its child,
    /// and the restore gives it a child entry.
    #[test]
    fn end_devices_become_the_coordinators_children_where_it_is_their_only_parent() {
        const SED: [u8; 8] = [0x31; 8];
        const OTHER: [u8; 8] = [0x32; 8];
        let (_, items) = import(&serde_json::from_str(ZIGPY).unwrap()).unwrap();
        let mut items: Vec<BackupItem> = items.into_iter().filter(|i| !matches!(i, BackupItem::Device(_))).collect();
        let link = BackupLinkKey { key: [7; 16], key_seq: 0, attrs: 2, origin: 2, tx_counter: 5, rx_floor: 0 };
        items.push(BackupItem::Device(BackupDevice { ieee: SED, nwk: None, is_child: false, child: None, link: Some(link) }));
        let devices = |hosts: Vec<HostDevice>, extra: Option<BackupDevice>| {
            let mut items = items.clone();
            items.extend(extra.map(BackupItem::Device));
            let info = ExportInfo { host_devices: hosts, ..ExportInfo::default() };
            let (summary, text) = export(&items, &info);
            let v: J = serde_json::from_str(&text).unwrap();
            let (_, back) = import(&v).unwrap();
            let back: Vec<BackupDevice> = back.into_iter().filter_map(|i| if let BackupItem::Device(d) = i { Some(d) } else { None }).collect();
            (summary.adopted, back)
        };
        let sed = host(SED, Some(0x4D32), Some(true));
        let (adopted, back) = devices(vec![sed], None);
        assert_eq!(adopted, 1);
        assert_eq!((back[0].nwk, back[0].is_child, back[0].link.map(|l| l.key)), (Some(0x4D32), true, Some([7; 16])), "{back:?}");
        assert!(back[0].child.is_some(), "a child entry on the next NCP");
        // Another end device, the NCP's own sleepy child: adopted too.
        let child = BackupDevice { ieee: OTHER, nwk: Some(0x1111), is_child: true, child: Some(BackupChild { capability: 0x80, timeout_exp: 8 }), link: None };
        assert_eq!(devices(vec![sed], Some(child)).0, 1);
        // A router could be its parent: as the NCP exported it, the
        // registry's address filled in.
        for others in [
            vec![host(OTHER, Some(0x2222), Some(false))],
            vec![host(OTHER, Some(0x2222), None)],
        ] {
            let (adopted, back) = devices([vec![sed], others.clone()].concat(), None);
            assert_eq!((adopted, back[0].nwk, back[0].is_child), (0, Some(0x4D32), false), "{others:?}");
        }
        let ffd = BackupDevice { child: Some(BackupChild { capability: 0x8E, timeout_exp: 8 }), ..child };
        assert_eq!(devices(vec![sed], Some(ffd)).0, 0, "the NCP's router child");
        let unknown = BackupDevice { ieee: OTHER, nwk: Some(0x2222), is_child: false, child: None, link: None };
        assert_eq!(devices(vec![sed], Some(unknown)).0, 0, "a device the hub does not know");
        // No address anywhere: stays as it was.
        assert_eq!(devices(vec![host(SED, None, Some(true))], None).0, 0);
        // An end device whose receiver stays on, or that is not known to
        // sleep, is not: every restore writes a child as rx-off, and its
        // unicasts would wait for polls it never sends.
        for rx_on in [Some(true), None] {
            let (adopted, back) = devices(vec![HostDevice { rx_on, ..sed }], None);
            assert_eq!((adopted, back[0].nwk, back[0].is_child, back[0].child), (0, Some(0x4D32), false, None), "{rx_on:?}");
        }
        let listening = HostDevice { rx_on: Some(true), ..host(OTHER, Some(0x2222), Some(true)) };
        let (adopted, back) = devices(vec![sed, listening], None);
        let child = |ieee| back.iter().find(|d| d.ieee == ieee).map(|d| d.is_child);
        assert_eq!((adopted, child(SED), child(OTHER)), (1, Some(true), Some(false)), "{back:?}");
    }

    fn export(items: &[BackupItem], info: &ExportInfo) -> (ExportSummary, String) {
        let mut e = Export::default();
        for i in items {
            e.item(i).unwrap();
        }
        let mut text = String::new();
        let summary = from_export(e, info, &mut text).unwrap();
        (summary, text)
    }

    #[test]
    fn zigpy_backup_becomes_items_with_wire_byte_order() {
        let o: J = serde_json::from_str(ZIGPY).unwrap();
        let (r, items) = import(&o).unwrap();
        assert!(r.tclk_counter_known);
        assert_eq!(r.coordinator_ieee, [0x78, 0x56, 0x34, 0x12, 0x00, 0x4b, 0x12, 0x00]);
        assert_eq!((r.pan_id, r.channel), (0x1A62, 15));
        assert_eq!(items[0], BackupItem::Node { ieee: r.coordinator_ieee, ieee_override: true });
        assert!(matches!(items[1], BackupItem::Network { pan_id: 0x1A62, channel_mask, nwk_update_id: 2, tx_power: Some(4), .. } if channel_mask == (1 << 15 | 1 << 20 | 1 << 25)));
        assert!(matches!(items[2], BackupItem::NetworkKey { key, seq: 1, tx_counter: 112_233, active: true } if key[0] == 0x37 && key[15] == 0xab));
        assert!(matches!(items[3], BackupItem::TcLinkKey { key: ZIGBEE_ALLIANCE_09, tx_counter: 4096, hashed: false, .. }));
        let BackupItem::Device(d) = items[4] else { panic!() };
        assert_eq!((d.ieee[0], d.nwk), (0x5b, Some(0x4D32)));
        assert_eq!(d.child, Some(BackupChild { capability: 0x80, timeout_exp: 8 }));
        let l = d.link.unwrap();
        assert_eq!((l.key[0], l.key_seq, l.attrs, l.origin, l.tx_counter, l.rx_floor), (0x0f, 0, 2, 3, 120, 6));
        let BackupItem::Device(d) = items[5] else { panic!() };
        assert_eq!(d, BackupDevice { ieee: d.ieee, nwk: None, is_child: false, child: None, link: None }, "nwk null, not a child, no key");
        let BackupItem::Device(d) = items[6] else { panic!() };
        assert_eq!(d.nwk, Some(0x0ABC), "unpadded NWK");
        assert!(d.is_child, "is_child defaults to true");
        assert_eq!(r.devices.len(), 3);
    }

    #[test]
    fn z2m_backup_without_tclk_uses_the_default_and_the_large_margin() {
        let o: J = serde_json::from_str(Z2M).unwrap();
        let (r, items) = import(&o).unwrap();
        assert!(!r.tclk_counter_known);
        assert_eq!(r.pan_id, 0x0A62, "left-padded PAN ID");
        assert!(matches!(items[1], BackupItem::Network { tx_power: None, .. }));
        assert_eq!(items[3], BackupItem::TcLinkKey { key: ZIGBEE_ALLIANCE_09, tc_ieee: r.coordinator_ieee, tx_counter: 0, hashed: false });
    }

    #[test]
    fn invalid_backups_are_refused() {
        for (from, to) in [
            ("\"security_level\": 5", "\"security_level\": 1"),
            ("\"channel\": 15", "\"channel\": 27"),
            ("\"pan_id\": \"1a62\"", "\"pan_id\": \"ffff\""),
            ("\"37668fd64e35e03342e5ef9f35ccf4ab\"", "\"00000000000000000000000000000000\""),
            ("\"37668fd64e35e03342e5ef9f35ccf4ab\"", "\"3766\""),
            ("zigpy/open-coordinator-backup", "something/else"),
        ] {
            let o: J = serde_json::from_str(&ZIGPY.replace(from, to)).unwrap();
            assert!(import(&o).is_err(), "{to}");
        }
    }

    /// A character of more than one byte in a hex field split a digit pair
    /// across it: the slice panicked, and the app thread with it (found by
    /// the `backup_import` fuzz target; `network/restore`, `network/import`).
    #[test]
    fn hex_fields_with_other_characters_are_refused() {
        for (from, to) in [
            ("\"37668fd64e35e03342e5ef9f35ccf4ab\"", "\"3é668fd64e35e03342e5ef9f35ccf4ab\""),
            ("\"pan_id\": \"1a62\"", "\"pan_id\": \"1é2\""),
            ("\"00158d00017c1a5b\"", "\"0015€d00017c1a5b\""),
        ] {
            let text = ZIGPY.replace(from, to);
            assert_ne!(text, ZIGPY, "{from}");
            let o: J = serde_json::from_str(&text).unwrap();
            assert!(import(&o).is_err(), "{to}");
        }
    }

    #[test]
    fn export_round_trips_through_import() {
        let o: J = serde_json::from_str(ZIGPY).unwrap();
        let (r, a) = import(&o).unwrap();
        let info = ExportInfo {
            source: "zigbee-rs-hub 0.1.1".into(),
            creation_time: rfc3339(1_700_000_000),
            ncp_fw: "0.1.0".into(),
            ncp_chip: 1,
            ncp_build_id: "5151515151515151".into(),
            host_devices: vec![host([9; 8], Some(0x1234), None), host(r.devices[0].0, Some(0x4D32), None)],
            groups: r#"[{"id":1,"name":"Kitchen","members":[]}]"#,
            gp_bindings: r#"[{"id":3}]"#,
            gp_devices: &["gp:00000001".to_string()],
            unreadable: &["gpb/00000004".to_string()],
            ezsp_version: None,
            znp_version: None,
            tx_power_set: None,
        };
        let (summary, text) = export(&a, &info);
        let (pan_id, channel, nwk_fc, aps_fc) = (r.pan_id, r.channel, 112_233, 4096);
        assert_eq!(summary, ExportSummary { devices: 4, link_keys: 1, complete: true, key_id: Some(r.key_id), pan_id, channel, nwk_fc, aps_fc, adopted: 0 });
        let v: J = serde_json::from_str(&text).unwrap();
        assert_eq!(v["metadata"]["internal"]["creation_time"], "2023-11-14T22:13:20+00:00");
        assert_eq!(v["metadata"]["internal"]["zigbee_rs"]["groups"][0]["name"], "Kitchen");
        assert_eq!(v["metadata"]["internal"]["zigbee_rs"]["gp_bindings"][0]["id"], 3);
        assert_eq!(v["metadata"]["internal"]["zigbee_rs"]["unreadable"], hub_devices::json!(["gpb/00000004"]));
        assert_eq!(v["metadata"]["internal"]["zigbee_rs"]["green_power_not_included"], hub_devices::json!(["gp:00000001"]));
        assert_eq!(v["coordinator_ieee"], "00124b0012345678");
        assert_eq!(v["pan_id"], "1a62");
        assert_eq!(v["channel_mask"], hub_devices::json!([15, 20, 25]));
        assert_eq!(v["devices"][1]["nwk_address"], J::Null);
        assert_eq!(v["devices"][3]["ieee_address"], "0909090909090909");
        let back: J = serde_json::from_str(&text).unwrap();
        let (_, b) = import(&back).unwrap();
        // Same items apart from the host-only device and the TX power: a
        // backup of this hub restores only the operator's, none here.
        let mut a = a;
        if let BackupItem::Network { tx_power, .. } = &mut a[1] {
            assert_eq!(tx_power.take(), Some(4));
        }
        assert_eq!(&a[..], &b[..a.len()]);
        assert_eq!(b.len(), a.len() + 1);
    }

    /// A kept backup is stored with its devices packed and read back as
    /// the same text; anything else is stored as it is; damaged packed
    /// bytes read as nothing.
    #[test]
    fn kept_backups_pack_their_devices() {
        let (r, a) = import(&serde_json::from_str(ZIGPY).unwrap()).unwrap();
        let mut info = ExportInfo::default();
        info.host_devices = (0..50u8).map(|i| host([i; 8], (i % 3 != 0).then_some(u16::from(i) * 257), None)).collect();
        info.host_devices.push(host(r.devices[0].0, Some(0x4D32), None));
        let (_, text) = export(&a, &info);
        let packed = pack(&text);
        assert_eq!(packed[0], PACKED);
        assert!(packed.len() * 3 < text.len(), "{} B of {} B", packed.len(), text.len());
        assert_eq!(unpack(&packed).as_deref(), Some(text.as_str()));
        // The devices with a key, packed, as text, and part of each.
        let net = "dddddddddddddddd";
        let mixed = text.replacen("\"is_child\":false}", "\"is_child\":false }", 1);
        for b in [packed.clone(), text.clone().into(), pack(&mixed)] {
            assert_eq!(Held::of(&b, net).keyed, [r.devices[0].0]);
            assert!(Held::of(&b, "eeeeeeeeeeeeeeee").keyed.is_empty());
        }
        for other in [ZIGPY, "{}", r#"{"x":1,"devices":[{"ieee_address":"00"}]}"#, ""] {
            assert_eq!(pack(other), other.as_bytes(), "{other}");
        }
        for t in [ZIGPY, "{}", r#"{"x":1,"devices":[]}"#] {
            assert_eq!(pack(t), t.as_bytes(), "nothing to gain");
        }
        // Upper-case hex (another writer): kept as text.
        let upper = text.replacen("\"ieee_address\":\"00", "\"ieee_address\":\"0A", 1);
        assert_eq!(pack(&upper), upper.as_bytes());
        // From the device that does not render back on, the list stays text.
        let third = text.match_indices("\"ieee_address\":\"").nth(2).unwrap().0 + 16;
        let odd = format!("{}A{}", &text[..third], &text[third + 1..]);
        let p = pack(&odd);
        assert!(p[0] == PACKED && p.len() < odd.len());
        assert_eq!(unpack(&p).as_deref(), Some(odd.as_str()));
        for n in [1, packed.len() / 2, packed.len() - 1] {
            assert!(unpack(&packed[..n]).is_none_or(|t| t != text));
        }
    }

    /// What the EZSP backend exports (bellows' form; no real keys).
    fn ezsp_items() -> Vec<BackupItem> {
        let ieee = [0x01, 0x00, 0xAA, 0xFE, 0xFF, 0x57, 0x0B, 0x00];
        vec![
            BackupItem::Node { ieee, ieee_override: false },
            BackupItem::Network {
                pan_id: 0x1A62,
                ext_pan_id: [1, 2, 3, 4, 5, 6, 7, 8],
                channel: 15,
                channel_mask: 1 << 15,
                nwk_update_id: 3,
                nwk_manager: 0,
                security_level: 5,
                tx_power: Some(8),
            },
            BackupItem::NetworkKey { key: [0x11; 16], seq: 2, tx_counter: 50_000, active: true },
            BackupItem::HashedTclkSeed([0x22; 16]),
            BackupItem::TcLinkKey { key: ZIGBEE_ALLIANCE_09, tc_ieee: ieee, tx_counter: 700, hashed: true },
            BackupItem::Device(BackupDevice {
                ieee: [0x5B, 0x1A, 0x7C, 0x01, 0x00, 0x8D, 0x15, 0x00],
                nwk: Some(0x4D32),
                is_child: true,
                child: Some(BackupChild { capability: 0x80, timeout_exp: 8 }),
                link: None,
            }),
        ]
    }

    #[test]
    fn deferred_devices_take_router_types_that_come_later() {
        let mut o: J = serde_json::from_str(ZIGPY).unwrap();
        let devices = o["devices"].take();
        let items = Items::default();
        let policy = DevicePolicy { routers: VecSet::new(), defer: true };
        let mut r = to_restore(&o, Box::new(items.clone()), policy).unwrap();
        add_devices(&mut r, &devices).unwrap();
        let is_device = |i: &BackupItem| matches!(i, BackupItem::Device(_));
        assert!(!items.0.lock().unwrap().iter().any(is_device), "held back");
        // The first device's type arrives with a later request.
        let router = r.devices[0].0;
        r.routers.insert(router);
        r.flush_devices().unwrap();
        r.flush_devices().unwrap();
        let list = items.0.lock().unwrap().clone();
        let placed: Vec<_> = list
            .iter()
            .filter_map(|i| match i {
                BackupItem::Device(d) => Some(*d),
                _ => None,
            })
            .collect();
        assert_eq!(placed.len(), r.devices.len(), "written once");
        assert_eq!((placed[0].ieee, placed[0].is_child, placed[0].child), (router, false, None));
        assert!(placed[1..].iter().all(|d| d.ieee != router));
    }

    #[test]
    fn a_router_child_is_exported_as_a_plain_device() {
        // A zigbee-rs NCP lists a router that joined through it as a child
        // (FFD, rx-on); an end device child stays a child.
        let router = [0x2E, 0x1D, 0x0C, 0xFE, 0xFF, 0x02, 0x38, 0x40];
        let sleepy = [0x5B, 0x1A, 0x7C, 0x01, 0x00, 0x8D, 0x15, 0x00];
        let link = BackupLinkKey { key: [0x49; 16], key_seq: 0, attrs: 2, origin: 2, tx_counter: 16_384, rx_floor: 0 };
        let mut items = ezsp_items();
        items.retain(|i| !matches!(i, BackupItem::Device(_)));
        items.push(BackupItem::Device(BackupDevice {
            ieee: router,
            nwk: Some(0x2B6E),
            is_child: true,
            child: Some(BackupChild { capability: 0xCE, timeout_exp: 8 }),
            link: Some(link),
        }));
        items.push(BackupItem::Device(BackupDevice {
            ieee: sleepy,
            nwk: Some(0x4D32),
            is_child: true,
            child: Some(BackupChild { capability: 0x80, timeout_exp: 8 }),
            link: None,
        }));
        let (summary, text) = export(&items, &ExportInfo::default());
        assert_eq!(summary.link_keys, 1);
        let v: J = serde_json::from_str(&text).unwrap();
        assert_eq!(v["devices"][0]["ieee_address"], "403802fffe0c1d2e");
        assert_eq!(v["devices"][0]["is_child"], false, "a router is not an end device child");
        assert_eq!(v["devices"][1]["is_child"], true);
        // A restore of that file: the router keeps its key and address but
        // gets no rx-off child entry; the end device stays a child.
        let (_, back) = import(&v).unwrap();
        let devices: Vec<_> = back
            .iter()
            .filter_map(|i| match i {
                BackupItem::Device(d) => Some(*d),
                _ => None,
            })
            .collect();
        assert_eq!(
            devices[0],
            BackupDevice { ieee: router, nwk: Some(0x2B6E), is_child: false, child: None, link: Some(BackupLinkKey { origin: 3, ..link }) }
        );
        assert_eq!(devices[1].child, Some(BackupChild { capability: 0x80, timeout_exp: 8 }));
    }

    /// Issue #494: a key the trust center negotiated is restored as one, so
    /// that a zigbee-rs NCP lets its device join again factory-new; any
    /// other key, and every key of a file that does not say, stays bound.
    #[test]
    fn a_restored_link_key_keeps_its_standing() {
        let mut items = ezsp_items();
        items.retain(|i| !matches!(i, BackupItem::Device(_)));
        // Global, install code, generated, host-provisioned, hashed.
        for origin in 0..=4u8 {
            let link = BackupLinkKey { key: [0x40 | origin; 16], key_seq: 0, attrs: 2, origin, tx_counter: 700, rx_floor: 60 };
            items.push(BackupItem::Device(BackupDevice { ieee: [origin; 8], nwk: Some(0x1000), is_child: false, child: None, link: Some(link) }));
        }
        items.push(BackupItem::Device(BackupDevice { ieee: [9; 8], nwk: Some(0x1009), is_child: false, child: None, link: None }));
        let (_, text) = export(&items, &ExportInfo { source: "zigbee-rs-hub 0.8.0".into(), ..ExportInfo::default() });
        let origins = |v: &J| -> Vec<u8> {
            let (_, back) = import(v).unwrap();
            let links = back.iter().filter_map(|i| if let BackupItem::Device(d) = i { d.link } else { None });
            links
                .enumerate()
                .map(|(i, l)| {
                    assert_eq!((l.key, l.tx_counter, l.rx_floor), ([0x40 | i as u8; 16], 700, 60));
                    l.origin
                })
                .collect()
        };
        let mut v: J = serde_json::from_str(&text).unwrap();
        assert_eq!(v["metadata"]["internal"]["zigbee_rs"]["provisioned_link_keys"], hub_devices::json!(["01".repeat(8), "03".repeat(8)]));
        assert_eq!(origins(&v), [2, 3, 2, 3, 2]);
        // The kept backup in the store says the same.
        assert_eq!(unpack(&pack(&text)).as_deref(), Some(text.as_str()));
        // Another tool's file with the hub's section: not its word.
        v["metadata"]["source"] = "zigpy@1.0".into();
        assert_eq!(origins(&v), [3; 5]);
        // A backup of hub 0.7.7 and earlier.
        v["metadata"]["source"] = "zigbee-rs-hub 0.7.7".into();
        v["metadata"]["internal"]["zigbee_rs"].as_object_mut().unwrap().remove("provisioned_link_keys");
        assert_eq!(origins(&v), [3; 5]);
    }

    #[test]
    fn an_ezsp_export_carries_what_bellows_and_z2m_need() {
        let info = ExportInfo { source: "zigbee-rs-hub 0.2.0".into(), ezsp_version: Some(13), ..ExportInfo::default() };
        let (summary, text) = export(&ezsp_items(), &info);
        assert!(summary.complete);
        let v: J = serde_json::from_str(&text).unwrap();
        assert_eq!(v["metadata"]["internal"]["ezspVersion"], 13, "Z2M's ember adapter needs it");
        assert_eq!(v["stack_specific"]["ezsp"]["hashed_tclk"], "22".repeat(16));
        let tclk = &v["metadata"]["internal"]["network"]["tc_link_key"];
        assert_eq!(tclk["key"], "5a6967426565416c6c69616e63653039", "ZigBeeAlliance09 as bellows writes it");
        assert_eq!(tclk["frame_counter"], 700);
        assert_eq!(v["metadata"]["internal"]["network"]["tc_address"], "000b57fffeaa0001");
        assert_eq!(v["extended_pan_id"], "0807060504030201");
        assert_eq!(v["network_key"], hub_devices::json!({"key": "11".repeat(16), "sequence_number": 2, "frame_counter": 50_000}));
        // And back: the same items for the backend.
        let (r, back) = import(&v).unwrap();
        assert_eq!(r.ext_pan_id, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(r.tclk_counter_known);
        for item in ezsp_items().iter().filter(|i| !matches!(i, BackupItem::Node { .. } | BackupItem::TcLinkKey { .. } | BackupItem::Network { .. })) {
            assert!(back.contains(item), "{item:?}");
        }
        assert!(back.contains(&BackupItem::HashedTclkSeed([0x22; 16])));
        assert!(back.iter().any(|i| matches!(i, BackupItem::TcLinkKey { key: ZIGBEE_ALLIANCE_09, tx_counter: 700, .. })));
    }

    /// A restore applies the TX power the operator set, which a backup of
    /// this hub carries as `zigbee_rs.tx_power`, never the radio's power it
    /// also has as `tx_power` (a default of the hub's: an EmberZNet network
    /// it formed without a setting runs at 0 dBm). Other stacks' backups
    /// keep their configured power (bellows below, Z2M's ZRHP adapter here).
    /// Restored twice, a device would take two places in the radio's tables.
    #[test]
    fn a_device_listed_twice_is_refused() {
        let mut v: J = serde_json::from_str(Z2M).unwrap();
        let device = hub_devices::json!({"ieee_address": "00158d0001a2b3c4", "nwk_address": "1234"});
        v["devices"] = J::Array(vec![device.clone(), device]);
        let e = import(&v).err().unwrap();
        assert!(e.contains("00158d0001a2b3c4 twice"), "{e}");
    }

    #[test]
    fn a_backup_of_the_hub_restores_only_the_operators_tx_power() {
        let network_tx_power = |items: &[BackupItem]| {
            items.iter().find_map(|i| match i {
                BackupItem::Network { tx_power, .. } => Some(*tx_power),
                _ => None,
            })
        };
        for set in [None, Some(-3)] {
            let info = ExportInfo { source: "zigbee-rs-hub 0.4.3".into(), tx_power_set: set, ..ExportInfo::default() };
            let (_, text) = export(&ezsp_items(), &info);
            let v: J = serde_json::from_str(&text).unwrap();
            assert_eq!(v["metadata"]["internal"]["tx_power"], 8, "the radio's, as bellows writes it");
            assert_eq!(v["metadata"]["internal"]["zigbee_rs"].get("tx_power").and_then(J::as_i64), set.map(i64::from));
            let (r, back) = import(&v).unwrap();
            assert_eq!((r.tx_power_set, network_tx_power(&back)), (set, Some(set)));
        }
        // Z2M's and ZHA's ZRHP adapters write `zigbee_rs` too: their
        // `tx_power` is their configured power.
        let mut v: J = serde_json::from_str(Z2M).unwrap();
        v["metadata"]["internal"]["zigbee_rs"] = hub_devices::json!({"fw": "0.1.4", "chip": 12});
        v["metadata"]["internal"]["tx_power"] = 10.into();
        let (r, back) = import(&v).unwrap();
        assert_eq!((r.tx_power_set, network_tx_power(&back)), (None, Some(Some(10))));
    }

    /// bellows (zigpy 0.7x) on EZSP 13 and zigbee-herdsman's ember adapter
    /// (`toUnifiedBackup`), abbreviated, with generated keys.
    const BELLOWS: &str = r#"{"metadata":{"version":1,"format":"zigpy/open-coordinator-backup","source":"bellows@0.44.0",
      "internal":{"creation_time":"2025-01-01T00:00:00+00:00","node":{"ieee":"000b57fffeaa0001","nwk":"0000","type":"coordinator"},
        "network":{"tc_link_key":{"key":"5a6967426565416c6c69616e63653039","frame_counter":0},"tc_address":"000b57fffeaa0001","nwk_manager":"0000"},
        "link_key_seqs":{},"tx_power":8,"ezsp":{"stack_version":13,"can_burn_userdata_custom_eui64":true,"can_rewrite_custom_eui64":false},"ezspVersion":13}},
      "stack_specific":{"ezsp":{"hashed_tclk":"33333333333333333333333333333333"}},
      "coordinator_ieee":"000b57fffeaa0001","pan_id":"1a62","extended_pan_id":"0807060504030201","nwk_update_id":3,"security_level":5,
      "channel":15,"channel_mask":[11,15,20,25],"network_key":{"key":"44444444444444444444444444444444","sequence_number":0,"frame_counter":81920},
      "devices":[{"ieee_address":"00158d00017c1a5b","nwk_address":"4d32","is_child":true}]}"#;

    const Z2M_EMBER: &str = r#"{"metadata":{"format":"zigpy/open-coordinator-backup","version":1,"source":"zigbee-herdsman@3.2.0",
      "internal":{"date":"2025-01-01T00:00:00.000Z","ezspVersion":13}},"stack_specific":{"ezsp":{"hashed_tclk":"55555555555555555555555555555555"}},
      "coordinator_ieee":"000b57fffeaa0001","pan_id":"1a62","extended_pan_id":"0807060504030201","nwk_update_id":0,"security_level":5,
      "channel":15,"channel_mask":[15],"network_key":{"key":"66666666666666666666666666666666","sequence_number":0,"frame_counter":4096},"devices":[]}"#;

    /// One network (generated values), as zigpy writes it and as
    /// zigbee-herdsman (Z2M) writes it for Z-Stack and for EmberZNet:
    /// `internal.date`, unpadded PAN ID and NWK addresses, `is_child` left
    /// out, no TCLK section, the stack's own `stack_specific`.
    const SAME_ZIGPY: &str = r#"{"metadata":{"version":1,"format":"zigpy/open-coordinator-backup","source":"zigpy-znp@0.13.0",
      "internal":{"creation_time":"2025-03-01T10:00:00+00:00","node":{"ieee":"00124b00c0ffee01","nwk":"0000","type":"coordinator"},
        "network":{"tc_link_key":{"key":"5a6967426565416c6c69616e63653039","frame_counter":0},"tc_address":"00124b00c0ffee01","nwk_manager":"0000"}}},
      "stack_specific":{"zstack":{"tclk_seed":"77777777777777777777777777777777"}},
      "coordinator_ieee":"00124b00c0ffee01","pan_id":"0f3a","extended_pan_id":"a1b2c3d4e5f60718","nwk_update_id":4,"security_level":5,
      "channel":20,"channel_mask":[20],"network_key":{"key":"8899aabbccddeeff0011223344556677","sequence_number":3,"frame_counter":123456},
      "devices":[{"ieee_address":"00158d0003c4d5e6","nwk_address":"04b2","is_child":true,
                  "link_key":{"key":"0123456789abcdef0123456789abcdef","tx_counter":12,"rx_counter":34}},
                 {"ieee_address":"0017880100f1e2d3","nwk_address":"7a10","is_child":false}]}"#;

    const SAME_Z2M_ZSTACK: &str = r#"{"metadata":{"format":"zigpy/open-coordinator-backup","version":1,"source":"zigbee-herdsman@3.2.0",
      "internal":{"date":"2025-03-01T10:00:00.000Z","znpVersion":2}},"stack_specific":{"zstack":{"tclk_seed":"77777777777777777777777777777777"}},
      "coordinator_ieee":"00124b00c0ffee01","pan_id":"f3a","extended_pan_id":"a1b2c3d4e5f60718","nwk_update_id":4,"security_level":5,
      "channel":20,"channel_mask":[20],"network_key":{"key":"8899aabbccddeeff0011223344556677","sequence_number":3,"frame_counter":123456},
      "devices":[{"nwk_address":"4b2","ieee_address":"00158d0003c4d5e6",
                  "link_key":{"key":"0123456789abcdef0123456789abcdef","rx_counter":34,"tx_counter":12}},
                 {"nwk_address":"7a10","ieee_address":"0017880100f1e2d3","is_child":false}]}"#;

    const SAME_Z2M_EMBER: &str = r#"{"metadata":{"format":"zigpy/open-coordinator-backup","version":1,"source":"zigbee-herdsman@3.2.0",
      "internal":{"date":"2025-03-01T10:00:00.000Z","ezspVersion":13}},"stack_specific":{"ezsp":{"hashed_tclk":"88888888888888888888888888888888"}},
      "coordinator_ieee":"00124b00c0ffee01","pan_id":"f3a","extended_pan_id":"a1b2c3d4e5f60718","nwk_update_id":4,"security_level":5,
      "channel":20,"channel_mask":[20],"network_key":{"key":"8899aabbccddeeff0011223344556677","sequence_number":3,"frame_counter":123456},
      "devices":[{"nwk_address":"4b2","ieee_address":"00158d0003c4d5e6",
                  "link_key":{"key":"0123456789abcdef0123456789abcdef","rx_counter":34,"tx_counter":12}},
                 {"nwk_address":"7a10","ieee_address":"0017880100f1e2d3","is_child":false}]}"#;

    /// zigpy reads a Z2M file as its own (its `test_z2m_backup_parsing`):
    /// the same EPID, IEEEs, addresses, keys and devices, no byte swap.
    #[test]
    fn a_network_reads_the_same_from_zigpy_and_z2m_files() {
        let (zr, zigpy) = import(&serde_json::from_str(SAME_ZIGPY).unwrap()).unwrap();
        // Big-endian hex, reversed into wire order, in every form.
        assert_eq!(zr.ext_pan_id, [0x18, 0x07, 0xF6, 0xE5, 0xD4, 0xC3, 0xB2, 0xA1]);
        assert_eq!(zr.coordinator_ieee, [0x01, 0xEE, 0xFF, 0xC0, 0x00, 0x4B, 0x12, 0x00]);
        assert_eq!((zr.pan_id, zr.channel), (0x0F3A, 20));
        assert_eq!(zr.devices, [([0xE6, 0xD5, 0xC4, 0x03, 0x00, 0x8D, 0x15, 0x00], Some(0x04B2)), ([0xD3, 0xE2, 0xF1, 0x00, 0x01, 0x88, 0x17, 0x00], Some(0x7A10))]);
        // What differs between the forms: the TCLK section (Z2M has none:
        // the default key, the coordinator as the trust center, counter
        // unknown) and the stack's seed.
        let common = |items: &[BackupItem]| -> Vec<BackupItem> {
            items.iter().filter(|i| !matches!(i, BackupItem::TcLinkKey { .. } | BackupItem::HashedTclkSeed(_) | BackupItem::ZstackTclkSeed(_))).copied().collect()
        };
        for (form, text) in [("zstack", SAME_Z2M_ZSTACK), ("ember", SAME_Z2M_EMBER)] {
            let (r, z2m) = import(&serde_json::from_str(text).unwrap()).unwrap();
            assert_eq!((r.ext_pan_id, r.coordinator_ieee, r.pan_id, r.channel), (zr.ext_pan_id, zr.coordinator_ieee, zr.pan_id, zr.channel), "{form}");
            assert_eq!(r.devices, zr.devices, "{form}");
            assert_eq!(common(&z2m), common(&zigpy), "{form}");
            assert!(!r.tclk_counter_known && zr.tclk_counter_known, "{form}");
            assert!(z2m.contains(&BackupItem::TcLinkKey { key: ZIGBEE_ALLIANCE_09, tc_ieee: zr.coordinator_ieee, tx_counter: 0, hashed: false }), "{form}");
        }
        let (_, ember) = import(&serde_json::from_str(SAME_Z2M_EMBER).unwrap()).unwrap();
        assert!(ember.contains(&BackupItem::HashedTclkSeed([0x88; 16])));
        assert!(!zigpy.iter().any(|i| matches!(i, BackupItem::HashedTclkSeed(_))), "a Z-Stack seed is not EmberZNet's");
        // The Z-Stack seed, from zigpy-znp and zigbee-herdsman alike, and
        // back into an export.
        let (_, zstack) = import(&serde_json::from_str(SAME_Z2M_ZSTACK).unwrap()).unwrap();
        for items in [&zigpy, &zstack] {
            assert!(items.contains(&BackupItem::ZstackTclkSeed([0x77; 16])));
        }
        assert!(!ember.iter().any(|i| matches!(i, BackupItem::ZstackTclkSeed(_))));
        let (_, text) = export(&zigpy, &ExportInfo::default());
        let v: J = serde_json::from_str(&text).unwrap();
        assert_eq!(v["stack_specific"]["zstack"]["tclk_seed"], "77".repeat(16));
    }

    #[test]
    fn bellows_and_z2m_ember_backups_bring_their_hashed_link_key_root() {
        let (r, items) = import(&serde_json::from_str(BELLOWS).unwrap()).unwrap();
        assert!(r.tclk_counter_known, "bellows writes a TCLK frame counter");
        assert!(items.contains(&BackupItem::HashedTclkSeed([0x33; 16])));
        assert!(items.contains(&BackupItem::NetworkKey { key: [0x44; 16], seq: 0, tx_counter: 81_920, active: true }));
        assert!(matches!(items[1], BackupItem::Network { nwk_update_id: 3, tx_power: Some(8), .. }));
        let (r, items) = import(&serde_json::from_str(Z2M_EMBER).unwrap()).unwrap();
        assert!(!r.tclk_counter_known, "no TCLK section: the large APS margin");
        assert!(items.contains(&BackupItem::HashedTclkSeed([0x55; 16])));
        assert_eq!((r.pan_id, r.ext_pan_id), (0x1A62, [1, 2, 3, 4, 5, 6, 7, 8]));
    }

    #[test]
    fn export_without_keys_is_marked_incomplete() {
        let o: J = serde_json::from_str(ZIGPY).unwrap();
        let (_, items) = import(&o).unwrap();
        let items: Vec<BackupItem> =
            items.into_iter().filter(|i| !matches!(i, BackupItem::NetworkKey { .. } | BackupItem::TcLinkKey { .. })).collect();
        let (summary, text) = export(&items, &ExportInfo::default());
        assert!(!summary.complete);
        let v: J = serde_json::from_str(&text).unwrap();
        assert_eq!(v["network_key"], J::Null);
        assert_eq!(v["metadata"]["internal"]["incomplete"], true);
        assert!(import(&serde_json::from_str::<J>(&text).unwrap()).is_err());
    }

    #[test]
    fn export_needs_the_node_and_the_network() {
        let o: J = serde_json::from_str(ZIGPY).unwrap();
        let (_, items) = import(&o).unwrap();
        for (skip, why) in [(0, "no NODE record"), (1, "no NETWORK record")] {
            let mut e = Export::default();
            for (_, i) in items.iter().enumerate().filter(|(n, _)| *n != skip) {
                e.item(i).unwrap();
            }
            let r = from_export(e, &ExportInfo::default(), &mut String::new());
            assert_eq!(r, Err(ExportError::Invalid(why.into())));
        }
    }
}
