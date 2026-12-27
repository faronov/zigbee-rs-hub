//! The coordinator backend the app runs on (`docs/coordinator-boundary.md`
//! §2, §6): its [`Coordinator`] and [`NetworkAdmin`], started on the app's
//! event queue, and the hub's own records in the backend's store with
//! whose they are ([`Records`]).
//!
//! | Backend | Feature | Records |
//! |---|---|---|
//! | ZRHP (`hub-ncp`) | `zrhp` | the host core's store; the backend decides ownership (`HostStore`) |
//! | EZSP (`hub-ezsp`) | `ezsp` | [`NcpNvRecords`]: the app decides ownership from what the NCP reports (`NcpNv`) |
//! | ZNP (`hub-znp`) | `znp` | [`NcpNvRecords`], as EZSP (`NcpNv`) |
//! | ZiGate (`hub-zigate`) | `zigate` | [`NcpNvRecords`], as EZSP (`NcpNv`) |
//!
//! [`select`]: which backend a board whose NCP firmware can change starts
//! (setting, probes, the restore after an NCP update).

use std::io;
use std::sync::Arc;

use hub_coord::{
    BackendConfig, BackendKind, CoordStatus, Coordinator, EventQueue, NetworkAdmin, NetworkOwnership,
    RadioControl, RegistryState,
};
use hub_store::KvStore;

#[cfg(feature = "ezsp")]
pub mod ezsp;
mod ncpnv;
pub mod select;
#[cfg(feature = "zigate")]
pub mod zigate;
#[cfg(feature = "znp")]
pub mod znp;
#[cfg(feature = "zrhp")]
mod zrhp;

pub use ncpnv::{NcpNvRecords, Stored};

/// What the backend reports about the NCP's network now: its ownership
/// and the epoch of the session it holds for. `None`: no session.
pub type Report<'a> = Option<(&'a NetworkOwnership, u32)>;

/// The hub's records in the backend's store, and whose the network-scoped
/// ones are (design §2.5, §2.7). The store's gate follows
/// [`registry`](Self::registry): foreign records are neither visible nor
/// writable through [`KvStore`], unverified ones are read-only.
pub trait Records: KvStore {
    /// Whose the network-scoped records are (`network/info.registry`).
    fn registry(&self) -> RegistryState;

    /// Keys of the stored device records the gate hides ([`Gate::Closed`](hub_store::Gate)):
    /// the engine loads them once a restore makes them this hub's.
    fn hidden_devices(&self) -> Vec<String> {
        Vec::new()
    }

    /// `network/registry/adopt`: the records become this backend's, of the
    /// NCP's network as the backend reports it `now`.
    fn adopt(&self, now: Report<'_>) -> io::Result<RegistryState>;

    /// `network/registry/clear`: every network-scoped record deleted, the
    /// rest adopted (`now` as for [`adopt`](Self::adopt)); how many were
    /// deleted.
    fn clear(&self, now: Report<'_>) -> io::Result<usize>;

    /// The backend's [`NetworkOwnership`] report of its current session,
    /// `None` when the session ended. `HostStore` backends decided already;
    /// `NcpNv` records compare the NCP's network with the ownership tag here.
    fn observe(&self, report: Report<'_>) {
        let _ = report;
    }

    /// An `Ownership` event; `now` is the backend's status as the app
    /// handles it. `NcpNv` records [`observe`](Self::observe) it only while
    /// `now` still shows it: a report handled late, after an NCP restart,
    /// is about an earlier session and decides nothing.
    fn reported(&self, event: &NetworkOwnership, now: &CoordStatus) {
        let _ = (event, now);
    }

    /// Whether device traffic may go to the NCP: `NcpNv` records allow it
    /// only once the NCP's network of this session matches the tag.
    fn verified(&self) -> bool {
        true
    }

    /// While not [`verified`](Self::verified): whether device traffic waits
    /// instead of being refused. `NcpNv` records wait a few seconds, after
    /// the app starts or the NCP's session ends, for the next session's
    /// ownership report, which may verify them; the backend holds the
    /// requests meanwhile and sends them only once they are verified.
    fn deciding(&self) -> bool {
        false
    }

    /// Why `network/registry/adopt` and `clear` cannot make the records the
    /// running network's now (`None`: they can). ZRHP: an NCP that is not
    /// the store's ([`Ownership::Mismatch`](hub_coord::Ownership)) runs a
    /// network the store does not hold (keys, frame counters); only a
    /// restore or a network reset replaces it.
    fn adopt_refused(&self) -> Option<&'static str> {
        None
    }

    /// Whether `network/form` may take the records (it asks no
    /// confirmation): only the hub's own. `NcpNv`: no tag (and not records
    /// of unknown origin), or this backend's tag that names no formed
    /// network; a network the NCP lost needs `network/reset`.
    fn may_form(&self) -> bool {
        matches!(self.registry(), RegistryState::Untagged | RegistryState::Owned)
    }

    /// Whether `network/restore` may take the records for the backup's
    /// network `ext_pan_id` without `force` (its confirmation): `NcpNv`
    /// records that are untagged (and not of unknown origin), name no
    /// formed network, or are already that network's. `HostStore`
    /// backends decide in the backend (ZRHP rewrites the tag).
    fn may_restore(&self, ext_pan_id: [u8; 8]) -> bool {
        let _ = ext_pan_id;
        true
    }

    /// `network/info.ownership` when the hub decides it (`NcpNv`: owned or
    /// mismatch instead of the backend's `observed`); `None`: as reported.
    fn ownership(&self, reported: &NetworkOwnership) -> Option<NetworkOwnership> {
        let _ = reported;
        None
    }

    /// The operator replaces the NCP's network (`network/reset`,
    /// `network/restore`, `network/form`; on a job thread): until
    /// [`replaced`](Self::replaced), what the NCP reports decides nothing.
    fn replacing(&self) {}

    /// The operator's network is about to be formed with `ext_pan_id`
    /// (`None`: the backend picks one), after [`replacing`](Self::replacing);
    /// returns the extended PAN ID to form with. `NcpNv` records pick one
    /// when none is given and tag the records for it now (its key ID not
    /// known yet), so that the network that comes up is theirs even when
    /// the job is interrupted (a timeout, a reboot). `HostStore` backends
    /// keep it themselves (ZRHP stores the network before `NWK_FORM`).
    fn forming(&self, ext_pan_id: Option<[u8; 8]>) -> Option<[u8; 8]> {
        ext_pan_id
    }

    /// The replacement is over; `now` is what the backend reports then
    /// (`None`: it failed). The NCP's new network becomes the records'.
    /// `Err`: its ownership could not be saved (the operator's request
    /// fails: the next session may not bring the network up).
    fn replaced(&self, now: Report<'_>) -> io::Result<()> {
        let _ = now;
        Ok(())
    }

    /// The replacement made its network, but the radio no longer runs it
    /// (another network, another radio, a reconnect; the job is in doubt):
    /// what the NCP reports now or later binds nothing, not even through a
    /// tag [`forming`](Self::forming) left, until the operator decides.
    fn replaced_in_doubt(&self) {
        let _ = self.replaced(None);
    }

    /// The operator set the TX power (`network/set_tx_power`): backends
    /// that do not keep it themselves (EZSP) have it stored here.
    fn tx_power_set(&self, dbm: i8) {
        let _ = dbm;
    }

    /// The network stored on the NCP that the backend's session left down
    /// because these records do not own it (`NcpNv`, EZSP), for
    /// `network/info` `held` and `network/adopt`: `reason`, `stored`
    /// (`network`, `unknown`) and for a network its `channel`, `pan_id`
    /// and `children`. `None`: nothing held.
    fn held(&self) -> Option<serde_json::Value> {
        None
    }

    /// The held network in full (its extended PAN ID too), for the network
    /// token ([`crate::admin::network_token`]); `None`: nothing held.
    fn held_identity(&self) -> Option<String> {
        None
    }

    /// `hub/system`'s `store` and `ncp` objects.
    fn system(&self, st: &CoordStatus) -> (serde_json::Value, serde_json::Value);
}

/// Starts a backend's coordinator: given the hub's endpoints and the app's
/// event queue, the running [`Coordinator`] and its [`NetworkAdmin`]
/// (EZSP makes both from one worker).
pub type StartCoordinator = Box<
    dyn FnOnce(BackendConfig, Arc<EventQueue>) -> (Box<dyn Coordinator>, Arc<dyn NetworkAdmin>)
        + Send,
>;

/// A coordinator backend for [`App::start_backend`](crate::App::start_backend).
pub struct Backend {
    /// Starts the coordinator and its administration on the app's event
    /// queue.
    pub coordinator: StartCoordinator,
    /// The hub's records and their ownership.
    pub kv: Arc<dyn Records>,
    /// Wi-Fi coexistence, for the firmware's Wi-Fi callbacks
    /// ([`App::radio`](crate::App::radio)); `None`: the NCP has none.
    pub radio: Option<Arc<dyn RadioControl>>,
    /// Which backend.
    pub kind: BackendKind,
    /// The remote radio's link when the backend runs on one
    /// ([`Backend::remote`]): its status in `hub/info`, `network/info`,
    /// `network/diagnostics` and `hub/system`.
    #[cfg(feature = "remote-radio")]
    pub remote: Option<hub_link::TcpLink>,
}

#[cfg(feature = "remote-radio")]
impl Backend {
    /// This backend on a remote radio over `link`: no Wi-Fi coexistence
    /// (the radio is not wired to this board's Wi-Fi), the link's status
    /// reported.
    pub fn remote(mut self, link: hub_link::TcpLink) -> Backend {
        self.radio = None;
        self.remote = Some(link);
        self
    }
}

/// The host store's facts in `hub/system` (`store`): the journal and how
/// full its records make it (`state`: `ok`, `almost_full` from 80 %, `full`
/// at 100 % or while it refuses records; `unavailable` with the `error`
/// when it could not be opened); API 1.11: `error` (state and `error`)
/// while its compactions are stuck at a flash error, the values
/// quarantined, the compactions deferred and the wear since the start (RAM
/// counters).
pub fn store_facts(volatile: bool, j: &hub_store::JournalStats) -> serde_json::Value {
    let mut v = hub_devices::json!({
        "volatile": volatile,
        "journal_sectors": j.sectors,
        "journal_live_sectors": j.live_sectors,
        "journal_generation": j.generation,
        "journal_extended": j.extended,
        "used_bytes": j.used_bytes,
        "capacity_bytes": j.capacity_bytes,
        "fill_pct": j.fill_pct(),
        "refused": j.refused,
        "state": store_state(j, None),
        "quarantined": j.quarantined,
        "compactions_deferred": j.compactions_deferred,
        "compaction_error": j.compaction_error,
        "programmed_bytes": j.programmed_bytes,
        "copied_bytes": j.copied_bytes,
        "erased_sectors": j.erased_sectors,
    });
    if let Some(e) = store_error(j) {
        v["error"] = e.into();
    }
    v
}

/// [`JournalStats::read_only`](hub_store::JournalStats::read_only), and the way out.
pub const STORE_READ_ONLY: &str = "it is full since a hub version before 0.5.0 and takes no more writes: changes are lost at \
     the next restart. Download a backup now, then install the hub again with its flash erased and restore the backup";

/// Why the store is `unavailable` or in `error`.
pub fn store_error(j: &hub_store::JournalStats) -> Option<String> {
    j.unavailable
        .map(str::to_string)
        .or_else(|| j.read_only.then(|| STORE_READ_ONLY.into()))
        .or_else(|| j.compaction_error.map(|e| format!("compaction stuck at a flash error: {e}")))
}

/// `ok`, `almost_full` (from 80 %) or `full` (100 %, or a record as large
/// as the largest one refused would still be: the fill stays below 100 %, the
/// room kept for compacting and for what must be written); `was`: the
/// state before (back to `ok` below 75 %, not flapping). `unavailable`:
/// the store could not be opened (its records in RAM this boot). `error`
/// (API 1.11): its compactions are stuck at a flash error, records that
/// would take the room kept for them are refused (`storage full`), or it
/// takes no more writes ([`STORE_READ_ONLY`]).
pub fn store_state(j: &hub_store::JournalStats, was: Option<&'static str>) -> &'static str {
    if j.unavailable.is_some() {
        return "unavailable";
    }
    if j.compaction_error.is_some() || j.read_only {
        return "error";
    }
    if j.refusing {
        return "full";
    }
    match j.fill_pct() {
        100.. => "full",
        80.. => "almost_full",
        75.. if was.is_some_and(|w| w != "ok") => "almost_full",
        _ => "ok",
    }
}
