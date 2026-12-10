//! The Zigbee radio of this image: **absent** (step H0). The ESP32-S31 has
//! an IEEE 802.15.4 radio; the zigbee-rs NCP running in process on it is a
//! later step of the hosted S31 track. Until then the hub runs its
//! application (web UI, API, catalog, registry) on a coordinator that
//! says so instead of pretending:
//!
//! - its session is `stopped` (`network/info` `session`), no NCP, no
//!   network, permit join 0;
//! - every request to it and every network administration request
//!   (form, scans, backup, restore, ...) fails `unsupported` with
//!   [`WHY`];
//! - `hub/system` `ncp` and `radio` say `absent` with the reason.
//!
//! `hub_app::Backend` names a backend kind (ZRHP, EZSP, ZNP) and has no
//! "none": it is ZRHP here, the protocol the in-process NCP is planned to
//! speak; nothing of ZRHP is linked (no `hub-ncp`, hub-app without its
//! backend features).

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hub_app::backend::{Report, StartCoordinator};
use hub_app::{Backend, Records};
use hub_coord::{
    BackendKind, CoordError, CoordStatus, Coordinator, NetState, NetworkAdmin, NetworkOwnership, RegistryState,
    Request, RequestId, SessionState,
};
use hub_store::{JournalStats, Kv, KvStore, Store};
use serde_json::{Value as J, json};

/// Why nothing reaches a radio.
pub const WHY: &str =
    "no Zigbee radio in this image: the ESP32-S31 hub's in-process NCP is a later step (docs/esp32-s31.md)";

/// `hub/system` `radio`.
pub fn status_json() -> J {
    json!({"state": "absent", "reason": WHY})
}

fn refused() -> CoordError {
    CoordError::described(CoordError::Unsupported, WHY)
}

/// The coordinator without a radio.
struct Absent;

impl Coordinator for Absent {
    fn submit(&mut self, _req: Request, _deadline: Option<Duration>) -> Result<RequestId, CoordError> {
        Err(refused())
    }

    fn cancel(&mut self, _id: RequestId) {}

    fn status(&self) -> CoordStatus {
        CoordStatus {
            session: SessionState::Stopped,
            epoch: None,
            ncp: None,
            caps: None,
            network_state: NetState::None,
            network: None,
            ownership: NetworkOwnership::Unknown,
            permit_join_s: 0,
        }
    }
}

/// Network administration without a radio: every request refused (the
/// trait's defaults are `Unsupported`; these say why).
struct NoAdmin;

impl NetworkAdmin for NoAdmin {
    fn form(&self, _p: hub_coord::FormParams) -> Result<hub_coord::NetworkParams, CoordError> {
        Err(refused())
    }
    fn leave_reset(&self, _announce: bool) -> Result<(), CoordError> {
        Err(refused())
    }
    fn energy_scan(&self, _mask: u32, _exp: u8) -> Result<Vec<hub_coord::EnergyChannel>, CoordError> {
        Err(refused())
    }
    fn active_scan(&self, _mask: u32, _exp: u8) -> Result<Vec<hub_coord::Beacon>, CoordError> {
        Err(refused())
    }
    fn change_channel(&self, _ch: u8) -> Result<hub_coord::ChannelChange, CoordError> {
        Err(refused())
    }
    fn set_tx_power(&self, _dbm: i8) -> Result<i8, CoordError> {
        Err(refused())
    }
}

/// The hub's records (registry, user definitions) in the `hubdata`
/// journal, of no network: untagged, never adopted.
struct NoRadioRecords(Mutex<Store>);

impl KvStore for NoRadioRecords {
    fn with_kv(&self, f: &mut dyn FnMut(&mut dyn Kv)) {
        self.0.with_kv(f)
    }
    fn stats(&self) -> JournalStats {
        self.0.stats()
    }
}

impl Records for NoRadioRecords {
    fn registry(&self) -> RegistryState {
        RegistryState::Untagged
    }
    fn adopt(&self, _now: Report<'_>) -> io::Result<RegistryState> {
        Err(io::Error::other(WHY))
    }
    fn clear(&self, _now: Report<'_>) -> io::Result<usize> {
        Err(io::Error::other(WHY))
    }
    fn may_form(&self) -> bool {
        false
    }
    fn may_restore(&self, _ext_pan_id: [u8; 8]) -> bool {
        false
    }
    fn adopt_refused(&self) -> Option<&'static str> {
        Some(WHY)
    }
    fn system(&self, _st: &CoordStatus) -> (J, J) {
        let s = self.0.stats();
        let store = json!({
            "sectors": s.sectors,
            "live_sectors": s.live_sectors,
            "used_bytes": s.used_bytes,
            "capacity_bytes": s.capacity_bytes,
            "refused": s.refused,
        });
        (store, json!({"state": "absent", "reason": WHY}))
    }
}

/// The backend of this image: the absent radio over the hub's `store`.
pub fn backend(store: Store) -> Backend {
    let coordinator: StartCoordinator = Box::new(|_cfg, _events| {
        let admin: Arc<dyn NetworkAdmin> = Arc::new(NoAdmin);
        (Box::new(Absent) as Box<dyn Coordinator>, admin)
    });
    Backend { coordinator, kv: Arc::new(NoRadioRecords(Mutex::new(store))), radio: None, kind: BackendKind::Zrhp }
}
