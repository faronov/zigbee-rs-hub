//! The fallback when there is no Zigbee radio: the in-process NCP did not
//! start ([`crate::ncp`]: the radio, its RNG test, `zbnv` or the
//! composition failed), or (`radio` = `usb`) no USB dongle is attached or
//! none answered ([`crate::dongle`]): the hub runs
//! its application (web UI, API, catalog, registry) on a coordinator that
//! says so instead of pretending, with the NCP's error as the reason:
//!
//! - its session is `stopped` (`network/info` `session`), no NCP, no
//!   network, permit join 0;
//! - every request to it and every network administration request
//!   (form, scans, backup, restore, ...) fails `unsupported` with the
//!   reason;
//! - `hub/system` `radio` says `error` with the reason ([`crate::ncp`]).
//!
//! `hub_app::Backend` names a backend kind (ZRHP, EZSP, ZNP) and has no
//! "none": it is ZRHP here, the in-process NCP's protocol.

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

/// The coordinator without a radio, and why.
struct Absent(&'static str);

impl Coordinator for Absent {
    fn submit(&mut self, _req: Request, _deadline: Option<Duration>) -> Result<RequestId, CoordError> {
        Err(refused(self.0))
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
            fault: None,
            revision: 0,
        }
    }
}

fn refused(why: &'static str) -> CoordError {
    CoordError::described(CoordError::Unsupported, why)
}

/// Network administration without a radio: every request refused (the
/// trait's defaults are `Unsupported`; these say why).
struct NoAdmin(&'static str);

impl NetworkAdmin for NoAdmin {
    fn form(&self, _p: hub_coord::FormParams) -> Result<hub_coord::NetworkParams, CoordError> {
        Err(refused(self.0))
    }
    fn leave_reset(&self, _announce: bool) -> Result<(), CoordError> {
        Err(refused(self.0))
    }
    fn energy_scan(&self, _mask: u32, _exp: u8) -> Result<Vec<hub_coord::EnergyChannel>, CoordError> {
        Err(refused(self.0))
    }
    fn active_scan(&self, _mask: u32, _exp: u8) -> Result<Vec<hub_coord::Beacon>, CoordError> {
        Err(refused(self.0))
    }
    fn change_channel(&self, _ch: u8) -> Result<hub_coord::ChannelChange, CoordError> {
        Err(refused(self.0))
    }
    fn set_tx_power(&self, _dbm: i8) -> Result<i8, CoordError> {
        Err(refused(self.0))
    }
}

/// The hub's records (registry, user definitions) in the `hubdata`
/// journal, of no network: untagged, never adopted.
struct NoRadioRecords(Mutex<Store>, &'static str);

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
        Err(io::Error::other(self.1))
    }
    fn clear(&self, _now: Report<'_>) -> io::Result<usize> {
        Err(io::Error::other(self.1))
    }
    fn may_form(&self) -> bool {
        false
    }
    fn may_restore(&self, _ext_pan_id: [u8; 8]) -> bool {
        false
    }
    fn adopt_refused(&self) -> Option<&'static str> {
        Some(self.1)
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
        (store, json!({"state": "absent", "reason": self.1}))
    }
}

/// The fallback backend over the hub's `store`: no radio, because `why`.
pub fn backend(store: Store, why: String) -> Backend {
    // Once per boot (the hub's backend lives for the boot).
    let why: &'static str = Box::leak(format!("no Zigbee radio: {why}").into_boxed_str());
    let coordinator: StartCoordinator = Box::new(move |_cfg, _events| {
        let admin: Arc<dyn NetworkAdmin> = Arc::new(NoAdmin(why));
        (Box::new(Absent(why)) as Box<dyn Coordinator>, admin)
    });
    Backend { coordinator, kv: Arc::new(NoRadioRecords(Mutex::new(store), why)), radio: None, kind: BackendKind::Zrhp }
}
