//! The hub's data partition, `hubdata` (partitions.csv: 3 712 KiB at
//! 0xC60000): the gateways' map (`hub_core::layout::HubdataMap::for_size`):
//! the host store journal (128 KiB, extending into 192 KiB more), the
//! catalog's areas (state, manifest, converter banks, fetched definitions,
//! scratch, web tools) in the first 1 920 KiB, the Zigbee OTA image store
//! area in the rest (unused in H0: no radio). Without the partition (only
//! the app flashed over another table) the hub's data stay in RAM and
//! `hub/system` `storage` says why.

use std::sync::Mutex;

use hub_core::layout::{GATEWAY_HUBDATA, HubdataMap};
use hub_store::{Flash, Joined, Store};
use log::{info, warn};
use hub_devices::json;
use serde_json::Value as J;
use zrh_espapp::flash::Region;

const LABEL: &core::ffi::CStr = c"hubdata";

/// Why the hub's data are in RAM (`None`: on the partition).
static RAM_ONLY: Mutex<Option<String>> = Mutex::new(None);

fn size() -> Option<u32> {
    zrh_espapp::flash::partition(LABEL).map(|p| unsafe { (*p).size })
}

fn map() -> Result<HubdataMap, String> {
    let n = size().ok_or("no hubdata partition (flash the image with partitions.csv: docs/esp32-s31.md)")?;
    HubdataMap::for_size(n).ok_or_else(|| format!("hubdata of {n} B is too small"))
}

/// Opens the host store's journal (RAM only when it cannot).
pub fn open_store() -> Store {
    let journal = map().and_then(|m| {
        let base = Region::find(LABEL, m.journal.offset, m.journal.size).ok_or("journal area")?;
        let more = Some(m.journal_more).filter(|a| a.size > 0).and_then(|a| Region::find(LABEL, a.offset, a.size));
        let flash: Box<dyn Flash> = match more {
            Some(more) => Box::new(Joined::new(base, more)),
            None => Box::new(base),
        };
        Store::open_with_base(flash, m.journal.size / hub_store::SECTOR).map_err(|e| format!("journal unusable: {e}"))
    });
    match journal {
        Ok(s) => {
            info!("host store: hubdata journal {:?}", s.stats());
            s
        }
        Err(why) => {
            warn!("host store: {why}; the hub's data stay in RAM");
            let e = std::io::Error::other(why.clone());
            *RAM_ONLY.lock().unwrap() = Some(why);
            Store::unavailable_sectors(&e, hub_store::JOURNAL_BYTES / hub_store::SECTOR)
        }
    }
}

/// The catalog store: `hubdata` mapped up to the end of the catalog's
/// areas (the gateways' 1 920 KiB window).
pub fn catalog() -> Result<zrh_espapp::catalog::HubData, String> {
    let n = map()?;
    let window = n.web.end().max(GATEWAY_HUBDATA.min(size().unwrap_or(0)));
    zrh_espapp::catalog::HubData::window(LABEL, 0, Some(window))
}

/// `hub/system` `storage`.
pub fn status_json() -> J {
    let why = RAM_ONLY.lock().unwrap().clone();
    json!({
        "partition": "hubdata",
        "size": size(),
        "in_use": why.is_none(),
        "warning": why.as_deref().map(hub_app::platform::ram_only_warning),
        "ram_only": why,
    })
}
