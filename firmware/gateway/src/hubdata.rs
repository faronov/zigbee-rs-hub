//! The lite edition's data partition, `hubdata` (256 KiB at 0x3C0000 in
//! both of its tables, `hub_core::layout::lite`): the host store journal
//! (its first 128 KiB) and the catalog's areas
//! (`hub_core::layout::HubdataMap::for_size`: catalog state, manifest,
//! fetched definitions, scratch; no converter banks, no web tools). No
//! Zigbee OTA image store: images are streamed from a client.
//!
//! The hub uses it only under the lite table ([`Verdict::Ok`] of
//! [`Layout::Lite`]); any other table (a 16 MB gateway's, a proxy board's)
//! keeps the hub's data in RAM, and the log, `hub` on the console and
//! `hub/system` `storage` say why.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use hub_core::layout::{HubdataMap, LITE_HUBDATA, Layout, Verdict};
use hub_store::{Flash, Joined};
use log::{info, warn};
use serde_json::{Value as J, json};
use zrh_espapp::flash::Region;

/// The partition and the window in it.
#[cfg(not(feature = "proxy-dongle-m"))]
const LABEL: &core::ffi::CStr = c"hubdata";
#[cfg(not(feature = "proxy-dongle-m"))]
const OFFSET: u32 = 0;
// Measurement only: the Dongle Max's `files` region, its Zigbee OTA image
// store's area (hub_core::layout::dongle_files::OTA_STORE).
#[cfg(feature = "proxy-dongle-m")]
const LABEL: &core::ffi::CStr = c"files";
#[cfg(feature = "proxy-dongle-m")]
const OFFSET: u32 = hub_core::layout::dongle_files::OTA_STORE.offset;

/// The hub uses the partition in this boot.
static IN_USE: AtomicBool = AtomicBool::new(false);
/// Why it does not (`None` before the boot's check).
static WHY_NOT: Mutex<Option<String>> = Mutex::new(None);

/// The hub keeps its data on the partition in this boot.
pub fn in_use() -> bool {
    IN_USE.load(Ordering::Relaxed)
}

fn size() -> Option<u32> {
    let total = zrh_espapp::flash::partition(LABEL).map(|p| unsafe { (*p).size })?;
    if cfg!(feature = "proxy-dongle-m") { (total > OFFSET + LITE_HUBDATA).then_some(LITE_HUBDATA) } else { Some(total) }
}

/// At boot, before the hub starts: whether the hub may keep its data on
/// the partition (the lite table, a `hubdata` of at least 256 KiB).
pub fn boot() -> bool {
    let (_, _, verdict) = crate::esp::partitions();
    #[cfg(feature = "proxy-dongle-m")]
    let verdict = if size().is_some() { Verdict::Ok(Layout::Lite) } else { verdict };
    let why = match (verdict, size()) {
        (Verdict::Ok(Layout::Lite), Some(n)) if n >= LITE_HUBDATA => None,
        (Verdict::Ok(Layout::Lite), n) => Some(format!("no hubdata partition of {} KiB ({n:?})", LITE_HUBDATA / 1024)),
        (v, _) => Some(format!("the partition table is not the lite edition's ({v:?}): flash firmware/lite/partitions-safeboot.csv")),
    };
    match &why {
        None => info!("hubdata: {} KiB, the hub's data", size().unwrap_or(0) / 1024),
        Some(w) => warn!("hubdata: {w}; the hub's data stay in RAM"),
    }
    IN_USE.store(why.is_none(), Ordering::Relaxed);
    *WHY_NOT.lock().unwrap() = why;
    in_use()
}

/// Why the hub's data are in RAM (`None`: on the partition).
pub fn ram_only_reason() -> Option<String> {
    if in_use() { None } else { Some(WHY_NOT.lock().unwrap().clone().unwrap_or_else(|| "not checked yet".into())) }
}

/// The host store journal: its region and base ring in sectors (the
/// journal and, on a larger partition, `journal_more` to extend into;
/// none in the lite map).
pub fn journal() -> Option<(Box<dyn Flash>, u32)> {
    let map = HubdataMap::for_size(size()?)?;
    let base = Region::find(LABEL, OFFSET + map.journal.offset, map.journal.size)?;
    let more = Some(map.journal_more).filter(|a| a.size > 0).and_then(|a| Region::find(LABEL, OFFSET + a.offset, a.size));
    let flash: Box<dyn Flash> = match more {
        Some(more) => Box::new(Joined::new(base, more)),
        None => Box::new(base),
    };
    Some((flash, map.journal.size / hub_store::SECTOR))
}

/// The catalog store (the whole partition, mapped; its areas after the
/// journal).
pub fn catalog() -> Option<zrh_espapp::catalog::HubData> {
    zrh_espapp::catalog::HubData::window(LABEL, OFFSET, size())
}

/// `hub/system` `storage`.
pub fn status_json() -> J {
    json!({
        "partition": "hubdata",
        "size": size(),
        "in_use": in_use(),
        "ram_only": ram_only_reason(),
    })
}

/// A line of the boot report and `info`.
pub fn describe() -> String {
    match (size(), ram_only_reason()) {
        (Some(n), None) => format!("hubdata ({} KiB): the hub's data", n / 1024),
        (Some(n), _) if WHY_NOT.lock().unwrap().is_none() => format!("hubdata ({} KiB): checked when the hub starts", n / 1024),
        (Some(n), Some(why)) => format!("hubdata ({} KiB): not used: {why}", n / 1024),
        (None, _) => "hubdata: none (the hub's data stay in RAM)".into(),
    }
}
