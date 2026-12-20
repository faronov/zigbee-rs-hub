//! The data partition of the images on a safeboot table, `hubdata`: the
//! lite edition's 256 KiB at 0x3C0000 in both of its tables
//! (`hub_core::layout::lite`), the S3's 4 MB table's 256 KiB at the same
//! place (`firmware/hub/partitions-4mb.csv`, the Egony S3-MG21), or the
//! 16 MB table's 8 MiB at 0x800000 (`hub_core::layout::safeboot16`, the
//! AVATTO GW90-TI; on the S3 the SONOFF Dongle-MP10). The host
//! store journal (its first 128 KiB, and on 8 MiB the 192 KiB it extends
//! into) and the catalog's areas (`hub_core::layout::HubdataMap::for_size`:
//! catalog state, manifest, fetched definitions, scratch; on 8 MiB the
//! converter banks and the web tools too); on 8 MiB the Zigbee OTA image
//! store in the rest (feature `ota-store`), else images are streamed from
//! a client.
//!
//! The hub uses it only under its board's table ([`Verdict::Ok`] of
//! [`Layout::Lite`], or of [`Layout::Safeboot4`] or [`Layout::Safeboot16`]
//! for a board whose profile names that table); any other table (a 16 MB gateway's, a proxy
//! board's) keeps the hub's data in RAM, and the log, `hub` on the console
//! and `hub/system` `storage` say why.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use hub_core::layout::{GATEWAY_HUBDATA, HUBDATA_4MB, HubdataMap, LITE_HUBDATA, Layout, Verdict, safeboot16};
use hub_core::profile::FlashLayout;
use hub_store::{Flash, Joined};
use log::{info, warn};
use hub_devices::json;
use serde_json::Value as J;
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

/// The table this board's image runs on, its `hubdata`'s least size and
/// the table's file.
fn table() -> (Layout, u32, &'static str) {
    match crate::BOARD.get().map(|b| b.memory.layout) {
        Some(FlashLayout::Safeboot16) => {
            let csv = if cfg!(esp32s3) { "firmware/hub/partitions-16mb.csv" } else { "firmware/gw90/partitions.csv" };
            (Layout::Safeboot16, safeboot16::HUBDATA_SIZE, csv)
        }
        Some(FlashLayout::Safeboot4) => (Layout::Safeboot4, HUBDATA_4MB, "firmware/hub/partitions-4mb.csv"),
        _ => (Layout::Lite, LITE_HUBDATA, "firmware/lite/partitions-safeboot.csv"),
    }
}

/// At boot, before the hub starts: whether the hub may keep its data on
/// the partition (its board's table, a `hubdata` of that table's size).
pub fn boot() -> bool {
    let (_, _, verdict) = crate::esp::partitions();
    let (want, least, csv) = table();
    #[cfg(feature = "proxy-dongle-m")]
    let verdict = if size().is_some() { Verdict::Ok(want) } else { verdict };
    let why = match (verdict, size()) {
        (Verdict::Ok(l), Some(n)) if l == want && n >= least => None,
        (Verdict::Ok(l), n) if l == want => Some(format!("no hubdata partition of {} KiB ({n:?})", least / 1024)),
        (v, _) => Some(format!("the partition table is not this board's ({v:?}; only the app installed?): do the erase install of the release's full image ({csv})")),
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

/// The catalog store: the partition mapped up to the end of the catalog's
/// areas (the whole 256 KiB of the lite map; of 8 MiB the gateways'
/// 1 920 KiB window, the same areas: the classic ESP32's 4 MB of data
/// mappings hold no more next to the app's constants, and the OTA image
/// store is read through `esp_partition`); else why not (the partition
/// not the hub's in this boot, the mapping failed).
pub fn catalog() -> Result<zrh_espapp::catalog::HubData, String> {
    if let Some(why) = ram_only_reason() {
        return Err(format!("hubdata not used: {why}"));
    }
    let window = size().map(|n| if n > GATEWAY_HUBDATA { GATEWAY_HUBDATA } else { n });
    zrh_espapp::catalog::HubData::window(LABEL, OFFSET, window)
}

/// The Zigbee device OTA image store (the map's `ota_store`: none in the
/// lite map).
#[cfg(feature = "ota-store")]
pub fn ota_store() -> Option<Region> {
    let area = HubdataMap::for_size(size()?)?.ota_store;
    (area.size > 0).then(|| Region::find(LABEL, OFFSET + area.offset, area.size)).flatten()
}

/// `hub/system` `storage`; `warning` (the web UI's banner) while the
/// hub's data are in RAM.
pub fn status_json() -> J {
    let why = ram_only_reason();
    json!({
        "partition": "hubdata",
        "size": size(),
        "in_use": in_use(),
        "warning": why.as_deref().map(hub_app::platform::ram_only_warning),
        "ram_only": why,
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
