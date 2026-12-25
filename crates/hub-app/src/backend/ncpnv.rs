//! The hub's records for a backend whose NCP keeps the network in its own
//! NVM (`OwnershipModel::NcpNv`: EZSP, ZNP). The backend only reports the
//! network it finds ([`NetworkOwnership::Observed`]); whether the hub's
//! network-scoped records belong to it is decided here, against the
//! ownership tag `hub/owner` (design §2.5, §2.7):
//!
//! | Start | Records | Gate |
//! |---|---|---|
//! | no tag, no stored ZRHP network, no network-scoped records | `untagged`; the first network-scoped write tags them `{backend, epid: null}` | open |
//! | no tag, a ZRHP image's stored network (`NetworkRecord`) | tagged as that image's migration does (`{zrhp, epid of the record}`), `foreign` | closed |
//! | no tag, network-scoped records of unknown origin | `unverified` until `network/registry/adopt` or `clear` | closed |
//! | this backend's tag naming no formed network (`epid: null`, or a network being formed: channel 0) | `owned` (`network/form` may take them) | open |
//! | this backend's tag of a formed network | `unverified` | read-only |
//! | another backend's tag, unreadable tag | `foreign` | closed |
//!
//! | The NCP reports | Records | Device traffic |
//! |---|---|---|
//! | `Observed` matching the tag (EPID, and the key ID when both are known), or no tag yet | `owned`; the tag written or its informative fields updated | allowed |
//! | `Observed` of another network | `foreign` (nothing written) | refused |
//! | `NoNetwork`, `Unknown` | unchanged | refused until the next match |
//! | nothing yet (start), session down | unchanged | waits up to [`TRAFFIC_HOLD`] for the next report ([`Records::deciding`]), then refused |
//! | anything, while the records' origin is unknown | `unverified`, closed | refused until adopted or cleared |
//!
//! Reports count only for the session they were made in: an `Ownership`
//! event decides only while the backend's status still shows it, with that
//! session's epoch ([`Records::reported`]), and device traffic opens with
//! a compare-and-swap on the epoch the backend stored for its session
//! ([`NcpNvRecords::traffic`]), so a late report about an earlier session
//! opens nothing.
//!
//! While the operator replaces the network (`network/reset`, `form`,
//! `restore`), reports decide nothing; the new network then becomes the
//! records' (the tag is rewritten, as ZRHP's adapter does).

use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hub_coord::watchdog::{WatchdogMemory, WatchdogStore};
use hub_coord::{
    BackendKind, CoordStatus, NetworkIdentity, NetworkOwnership, OwnerTag, OwnershipModel,
    RegistryState, SessionState,
};
use hub_store::kv::{self, scope};
use hub_store::{Gate, Guarded, HostState, JournalStats, Kv, KvStore, OWNER_KEY, Scope, Store};
use log::{info, warn};
use hub_devices::json;
use serde_json::Value as J;

use super::{Records, Report};

/// What the records know about the NCP's network.
#[derive(Debug, Default)]
struct State {
    registry: RegistryState,
    /// The NCP's network, as last reported in this session.
    observed: Option<NetworkIdentity>,
    /// The session of the last report.
    epoch: Option<u32>,
    /// The operator is replacing the network.
    replacing: bool,
    /// Network-scoped records of unknown origin (no tag, no stored
    /// network): closed, and decided only by the operator (adopt, clear,
    /// or a network formed or restored over them).
    hold: bool,
    /// Waiting since then for the ownership report of the backend's next
    /// session (the app started, or the session ended).
    pending: Option<Instant>,
    /// The network the backend's last session left down on the NCP, and
    /// why ([`NcpNvRecords::may_bring_up`]); `None`: none was held.
    held: Option<Held>,
}

/// A network an NCP stores, as its backend read it without bringing it up
/// (EZSP: the stack's node data token, before `networkInit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stored {
    /// The NCP stores no network.
    None,
    /// A stored network.
    Network {
        pan_id: u16,
        /// Wire order.
        ext_pan_id: [u8; 8],
        channel: u8,
        /// Used child table entries, when known.
        children: Option<u16>,
    },
    /// Not known (the NCP did not answer the read).
    Unknown,
}

/// A stored network a session held down ([`NcpNvRecords::may_bring_up`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Held {
    why: &'static str,
    stored: Stored,
}

/// What follows why a stored network is held (`network/info` `held.reason`).
const HELD_CHOICE: &str = ": kept off the air; network/adopt, network/reset or network/restore decides";

/// How long device traffic waits, after the app starts or the NCP's
/// session ends, for the next session's ownership report (instead of being
/// refused at once): the time an NCP takes to come back, and the app to
/// decide.
pub const TRAFFIC_HOLD: Duration = Duration::from_secs(3);

/// [`Records`] of an `NcpNv` backend in the hub's own store.
pub struct NcpNvRecords {
    backend: BackendKind,
    /// Locked before `state`.
    store: Mutex<Store>,
    state: Mutex<State>,
    /// `(epoch << 1) | open`: device traffic may go out in the backend's
    /// session `epoch` ([`Self::traffic`]).
    traffic: Arc<AtomicU32>,
    /// [`TRAFFIC_HOLD`].
    traffic_hold: Duration,
}

/// The [`NcpNvRecords::traffic`] value of session `epoch`, closed (as the
/// backend's worker writes it).
use hub_coord::worker::traffic_closed as closed;

/// This backend's tag that names no formed network: written before any
/// network (`epid: null`) or for one being formed (channel 0 until it is
/// up). `network/form` may take such records.
fn names_no_network(tag: &[u8], backend: BackendKind) -> bool {
    OwnerTag::decode(tag)
        .is_some_and(|t| t.backend == backend.as_str() && t.identity.is_none_or(|n| n.channel == 0))
}

/// The store while the records are untagged: the first network-scoped
/// write tags them as this backend's, with no network yet, so a restart
/// knows where they come from.
struct Tagging<'a> {
    store: &'a mut Store,
    backend: BackendKind,
    tagged: bool,
}

impl Kv for Tagging<'_> {
    fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.store.kv_get(key)
    }
    fn read(&self, key: &str) -> io::Result<Option<Vec<u8>>> {
        self.store.kv_read(key)
    }
    fn keys(&self, prefix: &str) -> Vec<String> {
        self.store.keys(prefix)
    }
    fn holds(&self, key: &str, value: &[u8]) -> bool {
        self.store.kv_holds(key, value)
    }
    fn put(&mut self, key: &str, value: &[u8]) -> io::Result<()> {
        self.put_freeing(key, value, 0)
    }
    fn put_freeing(&mut self, key: &str, value: &[u8], freed: usize) -> io::Result<()> {
        if !self.tagged && scope(key) == Scope::Network && self.store.kv_get(OWNER_KEY).is_none() {
            self.store.kv_put(OWNER_KEY, OwnerTag::new(self.backend, None).encode().as_bytes())?;
            self.tagged = true;
        }
        self.store.kv_put_freeing(key, value, freed)
    }
    fn delete(&mut self, key: &str) -> io::Result<()> {
        self.store.kv_delete(key)
    }
}

/// Access to the network-scoped records in `st`.
fn gate(st: &State) -> Gate {
    match st.registry {
        RegistryState::Foreign { .. } => Gate::Closed,
        RegistryState::Unverified if st.hold => Gate::Closed,
        RegistryState::Unverified => Gate::ReadOnly,
        RegistryState::Untagged | RegistryState::Owned => Gate::Open,
    }
}

/// A random extended PAN ID (the OS's random keys of `RandomState`, and
/// the time), neither all zeros nor all ones.
fn random_epid() -> [u8; 8] {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    let mut e = h.finish().to_le_bytes();
    if e == [0; 8] || e == [0xFF; 8] {
        e[0] = 0x5A;
    }
    e
}

/// The network a ZRHP image stored (its host records), as the identity
/// its ownership tag names (`hub_ncp::coord::owner::identity`): the key ID
/// is unknown when the network was adopted without the key (all zero).
fn zrhp_network(s: &HostState) -> Option<NetworkIdentity> {
    let n = s.network?;
    Some(NetworkIdentity {
        ext_pan_id: n.ext_pan_id,
        key_id: (n.network_key != [0; 16]).then(|| NetworkIdentity::key_id_for(&n.network_key)),
        pan_id: n.pan_id,
        channel: n.channel,
        key_seq: n.key_seq,
        coordinator_ieee: s.meta.ncp_ieee,
    })
}

impl NcpNvRecords {
    /// The records of `backend` in `store`, before the app loads them. An
    /// untagged store is never taken silently: a ZRHP image's records are
    /// tagged as that image would (and are another backend's), records of
    /// unknown origin wait for the operator.
    pub fn open(backend: BackendKind, mut store: Store) -> Self {
        let mut hold = false;
        let registry = if let Some(tag) = store.kv_get(OWNER_KEY) {
            if names_no_network(&tag, backend) {
                RegistryState::Owned
            } else {
                RegistryState::check(Some(&tag), backend, OwnershipModel::NcpNv, None)
            }
        } else if let Some(network) = zrhp_network(store.state()) {
            let tag = OwnerTag::new(BackendKind::Zrhp, Some(network)).encode();
            if let Err(e) = store.kv_put(OWNER_KEY, tag.as_bytes()) {
                warn!("hub: tagging the ZRHP network records: {e}");
            }
            RegistryState::check(Some(tag.as_bytes()), backend, OwnershipModel::NcpNv, None)
        } else if kv::has_network_records(&store) {
            warn!("hub: network records without an ownership tag: closed until adopted or cleared");
            hold = true;
            RegistryState::Unverified
        } else {
            RegistryState::Untagged
        };
        if let RegistryState::Foreign { backend, why } = registry {
            warn!("hub: network records not ours: {backend}, {why}");
        }
        let st = State { registry, hold, pending: Some(Instant::now()), ..State::default() };
        Self {
            backend,
            store: Mutex::new(store),
            state: Mutex::new(st),
            traffic: Arc::default(),
            traffic_hold: TRAFFIC_HOLD,
        }
    }

    /// A simulated NCP's network as the hub's own (`--sim`: the demo runs
    /// it at once): an empty store (no tag, no network-scoped records) is
    /// tagged with `network` as a hub that formed it has it. Whether it
    /// was tagged. A real radio's network is never taken this way.
    pub fn own_simulated(store: &mut Store, backend: BackendKind, network: NetworkIdentity) -> io::Result<bool> {
        if store.kv_get(OWNER_KEY).is_some() || kv::has_network_records(store) {
            return Ok(false);
        }
        store.kv_put(OWNER_KEY, OwnerTag::new(backend, Some(network)).encode().as_bytes())?;
        Ok(true)
    }

    /// How long device traffic waits for a new session's decision
    /// ([`TRAFFIC_HOLD`]; `EzspOptions::traffic_hold`).
    pub fn traffic_hold(&self) -> Duration {
        self.traffic_hold
    }

    #[cfg(test)]
    fn with_traffic_hold(mut self, hold: Duration) -> Self {
        self.traffic_hold = hold;
        self
    }

    /// Whether device traffic may go out, shared with the backend
    /// (`EzspOptions::traffic`): `(epoch << 1) | open`. The backend stores
    /// `epoch << 1` when its session `epoch` starts (before it reports the
    /// session's network) and 0 when it ends; the records open it with a
    /// compare-and-swap for the session whose network matched, so neither
    /// a request queued earlier nor a late report reaches a network not
    /// decided yet.
    pub fn traffic(&self) -> Arc<AtomicU32> {
        self.traffic.clone()
    }

    /// Opens device traffic for session `epoch`, if that is still the
    /// backend's session.
    fn open_traffic(&self, epoch: Option<u32>) {
        let Some(e) = epoch else { return };
        // Already open for this session (a later report of it, e.g. after
        // a channel change): nothing to say.
        if let Err(now) = self.traffic.compare_exchange(closed(e), closed(e) | 1, Ordering::SeqCst, Ordering::SeqCst)
            && now != closed(e) | 1
        {
            info!("hub: the NCP's session {e} is over: its network decides nothing");
        }
    }

    /// Whether a session may bring up the network `stored` on the NCP
    /// whose IEEE address is `ncp_ieee` (EZSP `networkInit`), read without
    /// bringing it up. Only these records' own network comes up: an NCP
    /// that comes from another host (a USB stick moved from another
    /// coordinator, a radio that ran other firmware) never comes up as this
    /// hub's coordinator of its stored network by itself.
    ///
    /// | Records | Stored network | Read | Decision |
    /// |---|---|---|---|
    /// | any | none | yes | up (`networkInit` answers `NOT_JOINED`) |
    /// | of unknown origin, no tag, a tag naming no network, unreadable, another backend's | a network, or unknown | | held |
    /// | this backend's tag, its coordinator this NCP | the tag's EPID | yes | up |
    /// | this backend's tag, its coordinator this NCP | another EPID | yes | held |
    /// | this backend's tag, its coordinator this NCP | unknown | no | up (as before the read existed) |
    /// | this backend's tag, coordinator unknown (0) or another NCP | the tag's EPID, PAN ID and channel (EPID alone for a network being formed: channel 0) | yes | up; the first match writes this NCP into the tag |
    /// | this backend's tag, coordinator unknown or another NCP | another network | yes | held |
    /// | this backend's tag, coordinator unknown or another NCP | unknown | no | held: `network/adopt` brings it up |
    ///
    /// Held, the operator decides: `network/adopt` (the stick's network
    /// becomes the hub's), `network/reset` (a new network) or
    /// `network/restore`. Remembered for `hub/system` (`ncp.network_held`,
    /// `ncp.held_network`) and `network/info` (`held`).
    pub fn may_bring_up(&self, ncp_ieee: [u8; 8], stored: &Stored) -> Result<(), &'static str> {
        let store = self.store();
        let mut st = self.state();
        let tag = store.kv_get(OWNER_KEY).map(|t| OwnerTag::decode(&t));
        let r = match (stored, tag) {
            (Stored::None, _) => Ok(()),
            _ if st.hold => Err("the hub's records are of unknown origin"),
            (_, None | Some(Some(OwnerTag { identity: None, .. }))) => Err("the hub owns no network"),
            (_, Some(None)) => Err("the hub's ownership tag is unreadable"),
            (_, Some(Some(t))) if t.backend != self.backend.as_str() => Err("the hub's records are another backend's"),
            (_, Some(Some(OwnerTag { identity: Some(n), .. }))) => {
                let ours = n.coordinator_ieee == ncp_ieee && ncp_ieee != [0; 8];
                match *stored {
                    // The tag's NCP: its EPID (the PAN ID and channel may
                    // have moved); another NCP or none named: the whole
                    // network (the EPID alone while it is being formed).
                    Stored::Network { ext_pan_id, pan_id, channel, .. }
                        if ext_pan_id == n.ext_pan_id
                            && (ours || n.channel == 0 || (pan_id == n.pan_id && channel == n.channel)) =>
                    {
                        Ok(())
                    }
                    Stored::Network { .. } => Err("another network than the hub's"),
                    _ if ours => Ok(()),
                    _ => Err("not readable, and the hub's network names another NCP"),
                }
            }
        };
        st.held = r.err().map(|why| Held { why, stored: *stored });
        r
    }

    /// The operator adopted the network the backend's session held
    /// (`network/adopt`; EZSP: in the backend's job, once the network is up
    /// and before it is reported): the tag names it, this NCP its
    /// coordinator, so that later sessions bring it up
    /// ([`Self::may_bring_up`]), and the records are the hub's.
    /// [`Records::replaced`] then confirms them. `Err`: nothing saved, the
    /// adopt fails and the network stays held.
    pub fn adopted_network(&self, network: &NetworkIdentity) -> io::Result<()> {
        let mut store = self.store();
        self.put_tag(&mut store, Some(*network))?;
        let mut st = self.state();
        st.registry = RegistryState::Owned;
        st.hold = false;
        Ok(())
    }

    /// What was read about the network a session held after the decision
    /// ([`Self::may_bring_up`]): its children.
    pub fn held_stored(&self, stored: &Stored) {
        if let Some(h) = &mut self.state().held {
            h.stored = *stored;
        }
    }

    /// The held network for `hub/system` and `network/info`: `reason`,
    /// `stored` (`network`, `unknown`), and for a network its `channel`,
    /// `pan_id` and `children` (null: not known). No keys. Written as text
    /// (the reasons are this file's, plain ASCII without quotes): the
    /// lite images' flash.
    fn held_json(&self) -> Option<J> {
        use std::fmt::Write as _;
        let h = self.state().held?;
        let mut t = format!(r#"{{"reason":"{}{HELD_CHOICE}","stored":"#, h.why);
        match h.stored {
            Stored::Network { pan_id, channel, children, .. } => {
                let _ = write!(t, r#""network","channel":{channel},"pan_id":{pan_id},"children":"#);
                match children {
                    Some(c) => {
                        let _ = write!(t, "{c}}}");
                    }
                    None => t.push_str("null}"),
                }
            }
            _ => t.push_str(r#""unknown"}"#),
        }
        serde_json::from_slice(t.as_bytes()).ok()
    }

    /// Closes device traffic; the backend's session stays as it is.
    fn close_traffic(&self) {
        let mut v = self.traffic.load(Ordering::SeqCst);
        while v & 1 == 1 {
            match self.traffic.compare_exchange(v, v & !1, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return,
                Err(now) => v = now,
            }
        }
    }

    /// The backend-scoped key of the operator's TX power.
    fn tx_power_key(&self) -> String {
        format!("{}/tx_power", self.backend.as_str())
    }

    /// The TX power the operator set ([`Records::tx_power_set`]).
    pub fn tx_power(&self) -> Option<i8> {
        let key = self.tx_power_key();
        self.store().kv_get(&key).and_then(|v| std::str::from_utf8(&v).ok()?.parse().ok())
    }

    fn store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The backend-scoped key of the NCP health watchdog's memory.
    fn watchdog_key(&self) -> String {
        format!("{}/watchdog", self.backend.as_str())
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The tag of `network`, keeping a key ID the tag had when the NCP
    /// does not export its key now.
    fn put_tag(&self, store: &mut Store, network: Option<NetworkIdentity>) -> io::Result<()> {
        let mut network = network;
        if let Some(n) = &mut network
            && n.key_id.is_none()
            && let Some(OwnerTag { identity: Some(t), .. }) = store.kv_get(OWNER_KEY).and_then(|t| OwnerTag::decode(&t))
            && t.ext_pan_id == n.ext_pan_id
        {
            n.key_id = t.key_id;
        }
        store.kv_put(OWNER_KEY, OwnerTag::new(self.backend, network).encode().as_bytes())
    }

    /// The NCP runs `network`: the records' state against the tag (`force`:
    /// the operator made it, it becomes the records' network). `Err`: the
    /// tag could not be written (traffic closed).
    fn decide(&self, store: &mut Store, st: &mut State, network: NetworkIdentity, epoch: Option<u32>, force: bool) -> io::Result<()> {
        st.observed = Some(network);
        st.epoch = epoch;
        if st.hold && !force {
            self.close_traffic();
            return Ok(());
        }
        let tag = store.kv_get(OWNER_KEY);
        let state = match tag {
            _ if force => RegistryState::Owned,
            None => RegistryState::Owned,
            Some(t) => RegistryState::check(Some(&t), self.backend, OwnershipModel::NcpNv, Some(&network)),
        };
        match state {
            RegistryState::Owned => match self.put_tag(store, Some(network)) {
                Ok(()) => {
                    if st.registry != RegistryState::Owned {
                        info!("hub: network records owned (EPID {:02X?})", network.ext_pan_id);
                    }
                    st.registry = RegistryState::Owned;
                    st.hold = false;
                    self.open_traffic(epoch);
                }
                Err(e) => {
                    warn!("hub: writing the ownership tag: {e}");
                    self.close_traffic();
                    return Err(e);
                }
            },
            foreign @ RegistryState::Foreign { backend, why } => {
                if st.registry != foreign {
                    warn!("hub: the NCP's network is not the records': {backend}, {why}");
                }
                st.registry = foreign;
                self.close_traffic();
            }
            RegistryState::Untagged | RegistryState::Unverified => self.close_traffic(),
        }
        Ok(())
    }
}

impl std::fmt::Debug for NcpNvRecords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NcpNvRecords").field("backend", &self.backend).finish_non_exhaustive()
    }
}

/// The NCP health watchdog's backoff across hub restarts
/// (`<backend>/watchdog`, written at each reset).
impl WatchdogStore for NcpNvRecords {
    fn load(&self) -> Option<WatchdogMemory> {
        self.store().kv_get(&self.watchdog_key()).and_then(|m| WatchdogMemory::decode(&m))
    }

    fn save(&self, m: &WatchdogMemory) {
        let key = self.watchdog_key();
        if let Err(e) = self.store().kv_put(&key, &m.encode()) {
            warn!("hub: {key}: {e}");
        }
    }
}

impl KvStore for NcpNvRecords {
    /// Network-scoped records behind the gate of [`Records::registry`].
    fn with_kv(&self, f: &mut dyn FnMut(&mut dyn Kv)) {
        let mut store = self.store();
        // The state is not held while `f` runs.
        let (g, untagged) = {
            let st = self.state();
            (gate(&st), st.registry == RegistryState::Untagged)
        };
        if untagged {
            let mut t = Tagging { store: &mut store, backend: self.backend, tagged: false };
            f(&mut t);
            if t.tagged {
                info!("hub: network records tagged as {}'s (no network yet)", self.backend.as_str());
                self.state().registry = RegistryState::Owned;
            }
            return;
        }
        match g {
            Gate::Open => f(&mut *store),
            g => f(&mut Guarded::new(&mut *store, g)),
        }
    }

    fn stats(&self) -> JournalStats {
        self.store().stats()
    }
}

impl Records for NcpNvRecords {
    fn hidden_devices(&self) -> Vec<String> {
        let store = self.store();
        let closed = gate(&self.state()) == Gate::Closed;
        if closed { store.kv_keys(crate::registry::DEV) } else { Vec::new() }
    }

    fn registry(&self) -> RegistryState {
        self.state().registry
    }

    fn adopt(&self, now: Report<'_>) -> io::Result<RegistryState> {
        let mut store = self.store();
        let mut st = self.state();
        // What the backend reports now, not an earlier session's network.
        let (network, epoch) = match now {
            Some((NetworkOwnership::Observed(n) | NetworkOwnership::Owned(n), e)) => (Some(*n), Some(e)),
            Some((_, e)) => (None, Some(e)),
            None => (None, None),
        };
        self.put_tag(&mut store, network)?;
        (st.observed, st.epoch) = (network, epoch);
        st.registry = RegistryState::Owned;
        st.hold = false;
        st.pending = None;
        match network {
            Some(_) => self.open_traffic(epoch),
            None => self.close_traffic(),
        }
        Ok(st.registry)
    }

    fn clear(&self, now: Report<'_>) -> io::Result<usize> {
        let keys: Vec<String> = {
            let store = self.store();
            store.state().kv.keys().filter(|k| scope(&k.as_str()) == Scope::Network).map(|k| k.to_string()).collect()
        };
        {
            let mut store = self.store();
            for k in &keys {
                store.kv_delete(k)?;
            }
        }
        self.adopt(now)?;
        Ok(keys.len())
    }

    fn observe(&self, report: Report<'_>) {
        let mut store = self.store();
        let mut st = self.state();
        // A report decides; the end of a session waits for the next one.
        st.pending = report.is_none().then(Instant::now);
        if matches!(report, Some((NetworkOwnership::Observed(_) | NetworkOwnership::Owned(_), _))) {
            // A network up: nothing is held.
            st.held = None;
        }
        match report {
            Some((NetworkOwnership::Observed(n) | NetworkOwnership::Owned(n), e)) if !st.replacing => {
                // Logged; the next report tries again.
                let _ = self.decide(&mut store, &mut st, *n, Some(e), false);
            }
            Some((NetworkOwnership::Observed(n) | NetworkOwnership::Owned(n), e)) => {
                (st.observed, st.epoch) = (Some(*n), Some(e));
                self.close_traffic();
            }
            Some((_, e)) => {
                (st.observed, st.epoch) = (None, Some(e));
                self.close_traffic();
            }
            None => {
                (st.observed, st.epoch) = (None, None);
                self.close_traffic();
            }
        }
    }

    fn reported(&self, event: &NetworkOwnership, now: &CoordStatus) {
        match now.epoch {
            Some(e) if now.session == SessionState::Ready && now.ownership == *event => self.observe(Some((event, e))),
            _ => info!("hub: ownership report {} of an earlier session ignored", event.as_str()),
        }
    }

    fn verified(&self) -> bool {
        self.traffic.load(Ordering::SeqCst) & 1 == 1
    }

    fn deciding(&self) -> bool {
        let st = self.state();
        // Records the next report may verify: not another backend's or
        // network's, not of unknown origin, not being replaced.
        let may_match = !st.replacing && !st.hold && !matches!(st.registry, RegistryState::Foreign { .. });
        may_match && st.pending.is_some_and(|t| t.elapsed() < self.traffic_hold)
    }

    fn may_form(&self) -> bool {
        let store = self.store();
        let st = self.state();
        !st.hold && store.kv_get(OWNER_KEY).is_none_or(|t| names_no_network(&t, self.backend))
    }

    fn may_restore(&self, ext_pan_id: [u8; 8]) -> bool {
        let store = self.store();
        let st = self.state();
        !st.hold
            && store.kv_get(OWNER_KEY).is_none_or(|t| {
                names_no_network(&t, self.backend)
                    || OwnerTag::decode(&t).is_some_and(|t| {
                        t.backend == self.backend.as_str() && t.identity.is_some_and(|n| n.ext_pan_id == ext_pan_id)
                    })
            })
    }

    fn ownership(&self, reported: &NetworkOwnership) -> Option<NetworkOwnership> {
        let NetworkOwnership::Observed(n) = reported else { return None };
        let st = self.state();
        match st.registry {
            _ if self.verified() => Some(NetworkOwnership::Owned(*n)),
            RegistryState::Foreign { why, .. } => Some(NetworkOwnership::Mismatch { found: Some(*n), why: why.into() }),
            _ => None,
        }
    }

    fn replacing(&self) {
        let mut st = self.state();
        st.replacing = true;
        self.close_traffic();
    }

    fn forming(&self, ext_pan_id: Option<[u8; 8]>) -> Option<[u8; 8]> {
        let epid = ext_pan_id.unwrap_or_else(random_epid);
        let mut store = self.store();
        let mut st = self.state();
        // The key ID is unknown until the network is up: the EPID alone
        // decides meanwhile; informative fields follow at the first match.
        let network = NetworkIdentity {
            ext_pan_id: epid,
            key_id: None,
            pan_id: 0,
            channel: 0,
            key_seq: 0,
            coordinator_ieee: st.observed.map_or([0; 8], |n| n.coordinator_ieee),
        };
        match store.kv_put(OWNER_KEY, OwnerTag::new(self.backend, Some(network)).encode().as_bytes()) {
            Ok(()) => {
                st.registry = RegistryState::Owned;
                st.hold = false;
            }
            Err(e) => warn!("hub: tagging the network being formed: {e}"),
        }
        Some(epid)
    }

    fn replaced(&self, now: Report<'_>) -> io::Result<()> {
        let mut store = self.store();
        let mut st = self.state();
        st.replacing = false;
        match now {
            Some((NetworkOwnership::Observed(n) | NetworkOwnership::Owned(n), e)) => {
                st.held = None;
                self.decide(&mut store, &mut st, *n, Some(e), true)
            }
            Some((NetworkOwnership::NoNetwork, e)) => {
                (st.observed, st.epoch) = (None, Some(e));
                Ok(())
            }
            // Failed: what the NCP reported meanwhile decides as usual.
            _ => {
                if let Some(n) = st.observed {
                    let e = st.epoch;
                    let _ = self.decide(&mut store, &mut st, n, e, false);
                }
                Ok(())
            }
        }
    }

    fn replaced_in_doubt(&self) {
        let mut st = self.state();
        st.replacing = false;
        st.hold = true;
        self.close_traffic();
    }

    fn tx_power_set(&self, dbm: i8) {
        let key = self.tx_power_key();
        if let Err(e) = self.store().kv_put(&key, dbm.to_string().as_bytes()) {
            warn!("hub: {key}: {e}");
        }
    }

    fn system(&self, st: &CoordStatus) -> (J, J) {
        let (volatile, j) = {
            let s = self.store();
            (s.is_volatile(), s.stats())
        };
        let store = super::store_facts(volatile, &j);
        let mut ncp = json!({
            "backend": self.backend.as_str(),
            "fw": st.ncp.as_ref().map(|n| n.fw.clone()),
        });
        if let Some(h) = self.held_json() {
            ncp["network_held"] = h["reason"].clone();
            ncp["held_network"] = h;
        }
        (store, ncp)
    }

    fn held(&self) -> Option<J> {
        self.held_json()
    }

    fn held_identity(&self) -> Option<String> {
        self.state().held.map(|h| format!("{h:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(epid: u8, key: Option<u8>) -> NetworkIdentity {
        NetworkIdentity {
            ext_pan_id: [epid, 2, 3, 4, 5, 6, 7, 8],
            key_id: key.map(|k| NetworkIdentity::key_id_for(&[k; 16])),
            pan_id: 0x1A62,
            channel: 15,
            key_seq: 0,
            coordinator_ieee: [0x11; 8],
        }
    }

    fn observed(n: NetworkIdentity) -> NetworkOwnership {
        NetworkOwnership::Observed(n)
    }

    fn tag(r: &NcpNvRecords) -> Option<OwnerTag> {
        r.store().kv_get(OWNER_KEY).and_then(|t| OwnerTag::decode(&t))
    }

    fn put(r: &NcpNvRecords, k: &str) -> io::Result<()> {
        kv::with(r, |s| s.put(k, b"{}"))
    }

    /// The records of `store`, the backend's session 1 started.
    fn open(store: Store) -> NcpNvRecords {
        let r = NcpNvRecords::open(BackendKind::Ezsp, store);
        r.traffic().store(closed(1), Ordering::SeqCst);
        r
    }

    /// The backend reports `o` in session 1.
    fn see(r: &NcpNvRecords, o: NetworkOwnership) {
        r.observe(Some((&o, 1)));
    }

    /// What the backend reports now: `o` in session 1.
    fn now(o: &NetworkOwnership) -> Report<'_> {
        Some((o, 1))
    }

    /// A copy of the records' store, as a restart finds it.
    fn reopen(r: &NcpNvRecords) -> NcpNvRecords {
        let mut s = Store::volatile();
        let st = r.store();
        for k in st.state().kv.keys() {
            let k = k.as_str();
            s.kv_put(&k, &st.kv_get(&k).unwrap()).unwrap();
        }
        open(s)
    }

    /// A stored network of `epid` (the first byte of [`id`]'s), PAN ID and
    /// channel, with two children.
    fn stored(epid: u8, pan_id: u16, channel: u8) -> Stored {
        Stored::Network { pan_id, ext_pan_id: [epid, 2, 3, 4, 5, 6, 7, 8], channel, children: Some(2) }
    }

    fn held(r: &NcpNvRecords) -> J {
        r.system(&status(&NetworkOwnership::Unknown, 1)).1
    }

    /// [`NcpNvRecords::may_bring_up`]'s table: only the hub's own network
    /// comes up; what is held is reported (channel, children; no keys).
    #[test]
    fn only_the_hubs_own_stored_network_is_brought_up() {
        let stick = [0x11; 8];
        let mine = stored(4, 0x1A62, 15);
        // A fresh hub owns no network: a stick's stored network stays down,
        // also one it cannot read; a blank stick comes up (NOT_JOINED).
        let r = open(Store::volatile());
        assert!(r.may_bring_up(stick, &mine).is_err());
        let h = held(&r);
        assert!(h["network_held"].as_str().is_some_and(|w| w.contains("network/adopt")), "{h}");
        let n = &h["held_network"];
        assert_eq!((n["stored"].as_str(), n["channel"].as_u64(), n["children"].as_u64()), (Some("network"), Some(15), Some(2)), "{h}");
        assert_eq!(n["pan_id"].as_u64(), Some(0x1A62), "{h}");
        assert_eq!(r.held().as_ref(), Some(n));
        assert!(r.may_bring_up(stick, &Stored::Unknown).is_err());
        assert_eq!(held(&r)["held_network"]["stored"], "unknown");
        assert_eq!(r.may_bring_up(stick, &Stored::None), Ok(()));
        assert!(held(&r).get("network_held").is_none() && r.held().is_none());
        // The children read after the decision.
        assert!(r.may_bring_up(stick, &stored(4, 0x1A62, 15)).is_err());
        r.held_stored(&Stored::Network { pan_id: 0x1A62, ext_pan_id: [4, 2, 3, 4, 5, 6, 7, 8], channel: 15, children: None });
        assert!(held(&r)["held_network"]["children"].is_null());
        // Records of unknown origin, a ZRHP image's, an unreadable tag:
        // held, whatever the stick stores.
        let mut s = Store::volatile();
        s.kv_put("dev/zb:1", b"{}").unwrap();
        assert!(open(s).may_bring_up(stick, &mine).is_err());
        let mut s = Store::volatile();
        s.kv_put(OWNER_KEY, OwnerTag::new(BackendKind::Zrhp, Some(id(4, Some(1)))).encode().as_bytes()).unwrap();
        assert!(open(s).may_bring_up(stick, &mine).is_err());
        let mut s = Store::volatile();
        s.kv_put(OWNER_KEY, b"\xff").unwrap();
        assert!(open(s).may_bring_up(stick, &mine).is_err());
        // A network being formed (its coordinator not known yet): its EPID.
        let r = open(Store::volatile());
        r.forming(Some([4, 2, 3, 4, 5, 6, 7, 8]));
        assert_eq!(r.may_bring_up(stick, &stored(4, 0x7777, 25)), Ok(()));
        assert!(r.may_bring_up(stick, &stored(5, 0x1A62, 15)).is_err());
        assert!(r.may_bring_up(stick, &Stored::Unknown).is_err());
        // The hub's network, its coordinator this stick: up (the PAN ID or
        // channel may have moved), also unread and after a restart; another
        // network on it: held.
        let r = open(Store::volatile());
        see(&r, observed(id(4, Some(1))));
        assert_eq!(r.registry(), RegistryState::Owned);
        assert_eq!(r.may_bring_up(stick, &mine), Ok(()));
        assert!(r.held().is_none());
        assert_eq!(r.may_bring_up(stick, &stored(4, 0x2B3C, 20)), Ok(()));
        assert_eq!(r.may_bring_up(stick, &Stored::Unknown), Ok(()));
        assert!(r.may_bring_up(stick, &stored(5, 0x1A62, 15)).is_err());
        let r = reopen(&r);
        assert_eq!(r.may_bring_up(stick, &mine), Ok(()));
        // Another stick: only with the hub's network (EPID, PAN ID and
        // channel) on it; unread: held for the operator.
        let other = [0x22; 8];
        assert!(r.may_bring_up(other, &stored(5, 0x1A62, 15)).is_err());
        assert!(r.may_bring_up(other, &stored(4, 0x2B3C, 15)).is_err(), "another PAN ID");
        assert!(r.may_bring_up(other, &stored(4, 0x1A62, 20)).is_err(), "another channel");
        assert!(r.may_bring_up(other, &Stored::Unknown).is_err());
        assert_eq!(r.may_bring_up(other, &mine), Ok(()));
        // Its first report writes it into the tag: unread, it comes up then.
        see(&r, observed(NetworkIdentity { coordinator_ieee: other, ..id(4, Some(1)) }));
        assert_eq!(tag(&r).and_then(|t| t.identity).map(|n| n.coordinator_ieee), Some(other));
        assert_eq!(r.may_bring_up(other, &Stored::Unknown), Ok(()));
        // A network up clears what was held.
        assert!(r.may_bring_up(other, &stored(5, 0x1A62, 15)).is_err());
        see(&r, observed(NetworkIdentity { coordinator_ieee: other, ..id(4, Some(1)) }));
        assert!(r.held().is_none());
    }

    /// An ownership tag written before the guard (the same `v` 1 format,
    /// stored as text) whose coordinator is unknown: the stick's matching
    /// network comes up and the stick is written into the tag; another
    /// network stays down.
    #[test]
    fn a_tag_without_the_stick_matches_the_stored_network() {
        let old = br#"{"v":1,"backend":"ezsp","epid":"0807060504030204","key_id":null,"pan_id":6754,"channel":15,"key_seq":0,"coordinator":"0000000000000000"}"#;
        let mut s = Store::volatile();
        s.kv_put(OWNER_KEY, old).unwrap();
        s.kv_put("dev/zb:1", b"{}").unwrap();
        let r = open(s);
        assert_eq!(r.registry(), RegistryState::Unverified);
        let stick = [0x11; 8];
        assert!(r.may_bring_up(stick, &stored(5, 0x1A62, 15)).is_err());
        assert!(r.may_bring_up(stick, &Stored::Unknown).is_err());
        assert_eq!(r.may_bring_up(stick, &stored(4, 0x1A62, 15)), Ok(()));
        see(&r, observed(id(4, Some(1))));
        assert_eq!(r.registry(), RegistryState::Owned);
        assert!(r.verified());
        assert_eq!(tag(&r).and_then(|t| t.identity).map(|n| n.coordinator_ieee), Some(stick));
        assert_eq!(reopen(&r).may_bring_up(stick, &Stored::Unknown), Ok(()));
    }

    #[test]
    fn a_fresh_store_is_tagged_at_the_first_network() {
        let r = open(Store::volatile());
        assert_eq!(r.registry(), RegistryState::Untagged);
        assert!(!r.verified());
        see(&r, NetworkOwnership::NoNetwork);
        assert_eq!((r.registry(), r.verified(), tag(&r)), (RegistryState::Untagged, false, None));
        assert!(r.may_form());
        // Rules made while the NCP has no network are kept, tagged as this
        // backend's (no network yet).
        put(&r, "auto/r1").unwrap();
        assert_eq!((r.registry(), tag(&r)), (RegistryState::Owned, Some(OwnerTag::new(BackendKind::Ezsp, None))));
        assert!(r.may_form());
        see(&r, observed(id(4, Some(1))));
        assert_eq!((r.registry(), r.verified()), (RegistryState::Owned, true));
        assert_eq!(tag(&r), Some(OwnerTag::new(BackendKind::Ezsp, Some(id(4, Some(1))))));
        put(&r, "dev/zb:1").unwrap();
        // The session ends: traffic waits for the next match.
        r.observe(None);
        assert!(!r.verified());
        assert_eq!(r.registry(), RegistryState::Owned);
    }

    #[test]
    fn a_restart_reads_the_records_once_the_ncp_matches_the_tag() {
        let mut s = Store::volatile();
        s.kv_put(OWNER_KEY, OwnerTag::new(BackendKind::Ezsp, Some(id(4, Some(1)))).encode().as_bytes()).unwrap();
        s.kv_put("dev/zb:1", b"{}").unwrap();
        let r = open(s);
        assert_eq!(r.registry(), RegistryState::Unverified);
        assert_eq!(kv::with(&r, |s| (s.gate(), s.get("dev/zb:1").is_some())), (Gate::ReadOnly, true));
        assert!(put(&r, "dev/zb:2").is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied));
        // PAN ID, channel, key sequence and coordinator are informative;
        // the key is not exportable now: the EPID decides, the key ID stays.
        let moved = NetworkIdentity { pan_id: 0x2B3C, channel: 25, key_seq: 1, coordinator_ieee: [9; 8], key_id: None, ..id(4, Some(1)) };
        see(&r, observed(moved));
        assert_eq!((r.registry(), r.verified()), (RegistryState::Owned, true));
        let t = tag(&r).unwrap().identity.unwrap();
        assert_eq!((t.pan_id, t.channel, t.key_seq, t.key_id), (0x2B3C, 25, 1, id(4, Some(1)).key_id));
        put(&r, "dev/zb:2").unwrap();
    }

    #[test]
    fn another_network_or_backend_is_foreign_until_adopted_or_cleared() {
        for other in [id(5, Some(1)), id(4, Some(2))] {
            let mut s = Store::volatile();
            let mine = OwnerTag::new(BackendKind::Ezsp, Some(id(4, Some(1)))).encode();
            s.kv_put(OWNER_KEY, mine.as_bytes()).unwrap();
            s.kv_put("dev/zb:1", b"{}").unwrap();
            let r = open(s);
            see(&r, observed(other));
            assert_eq!(r.registry().as_str(), "foreign");
            assert!(!r.verified());
            assert!(!kv::with(&r, |s| s.get("dev/zb:1").is_some()), "hidden");
            assert_eq!(r.store().kv_get(OWNER_KEY).as_deref(), Some(mine.as_bytes()), "nothing written");
            assert_eq!(r.adopt(now(&observed(other))).unwrap(), RegistryState::Owned);
            assert!(r.verified());
            assert_eq!(tag(&r).unwrap().identity, Some(other));
            assert!(kv::with(&r, |s| s.get("dev/zb:1").is_some()));
        }
        let mut s = Store::volatile();
        s.kv_put(OWNER_KEY, OwnerTag::new(BackendKind::Zrhp, Some(id(4, Some(1)))).encode().as_bytes()).unwrap();
        for k in ["dev/zb:1", "st/zb:1", "auto/r", "udef/a", "cfg/tz"] {
            s.kv_put(k, b"{}").unwrap();
        }
        let r = open(s);
        assert!(matches!(r.registry(), RegistryState::Foreign { backend: "zrhp", .. }));
        see(&r, observed(id(4, Some(1))));
        assert!(!r.verified() && r.registry().as_str() == "foreign", "another backend's records");
        assert_eq!(r.clear(now(&observed(id(4, Some(1))))).unwrap(), 3);
        assert_eq!((r.registry(), r.verified()), (RegistryState::Owned, true));
        let left: Vec<String> = r.store().state().kv.keys().map(|k| k.to_string()).collect();
        assert_eq!(left, ["cfg/tz", OWNER_KEY, "udef/a"]);
    }

    #[test]
    fn the_tx_power_is_kept_under_the_backends_key() {
        let r = open(Store::volatile());
        assert_eq!(r.tx_power(), None);
        r.tx_power_set(-3);
        assert_eq!(r.tx_power(), Some(-3));
        assert_eq!(r.store().kv_get("ezsp/tx_power").as_deref(), Some(&b"-3"[..]));
    }

    fn zrhp_store(network: bool, kv: &[&str]) -> Store {
        use hub_store::{Change, Meta, NetworkRecord};
        let mut s = Store::volatile();
        s.commit(Change::Meta(Meta { ncp_ieee: [0x5A, 0x51, 0, 0, 0, 0, 1, 2], ..Meta::default() })).unwrap();
        if network {
            let n = NetworkRecord {
                pan_id: 0x1A2B,
                ext_pan_id: [4, 3, 2, 1, 0, 0x4B, 0x12, 0],
                channel: 15,
                channel_mask: 1 << 15,
                network_key: [0x42; 16],
                key_seq: 0,
                nwk_update_id: 0,
                tx_power: 8,
                nwk_manager: 0,
            };
            s.commit(Change::Network(n)).unwrap();
        }
        for k in kv {
            s.kv_put(k, b"{}").unwrap();
        }
        s
    }

    /// (a) A ZRHP image's store without the tag (written before #71): tagged
    /// as the ZRHP migration does, so another backend's records.
    #[test]
    fn a_zrhp_stored_network_makes_untagged_records_foreign() {
        for kv in [&["dev/zb:1", "auto/r1"][..], &[]] {
            let r = open(zrhp_store(true, kv));
            // The tag ZRHP's own migration writes for the same store.
            let mut zrhp = zrhp_store(true, kv);
            assert_eq!(hub_ncp::coord::owner::open(&mut zrhp, true), RegistryState::Owned);
            assert_eq!(r.store().kv_get(OWNER_KEY), zrhp.kv_get(OWNER_KEY), "{kv:?}");
            assert_eq!(
                r.registry(),
                RegistryState::Foreign { backend: "zrhp", why: "another coordinator backend" }
            );
            assert_eq!(kv::with(&r, |s| (s.gate(), s.get("dev/zb:1").is_some())), (Gate::Closed, false));
            // The NCP runs the same network: still another backend's.
            let n = zrhp_network(r.store().state()).unwrap();
            see(&r, observed(n));
            assert!(!r.verified() && r.registry().as_str() == "foreign");
            assert_eq!(r.ownership(&observed(n)).map(|o| o.as_str()), Some("mismatch"));
            assert!(!r.may_form());
            assert_eq!(r.adopt(now(&observed(n))).unwrap(), RegistryState::Owned);
            assert!(r.verified());
            assert_eq!(tag(&r), Some(OwnerTag::new(BackendKind::Ezsp, Some(n))));
        }
    }

    /// (b) Network-scoped records without a tag or a stored network:
    /// unverified and closed whatever the NCP runs, until the operator
    /// decides; nothing written.
    #[test]
    fn untagged_records_of_unknown_origin_wait_for_the_operator() {
        let fresh = || open(zrhp_store(false, &["auto/r1", "udef/a"]));
        let r = fresh();
        assert_eq!(r.registry(), RegistryState::Unverified);
        assert_eq!(tag(&r), None);
        assert!(!r.may_form());
        let denied = |e: io::Error| e.kind() == io::ErrorKind::PermissionDenied;
        assert_eq!(kv::with(&r, |s| (s.gate(), s.get("auto/r1").is_some(), s.get("udef/a").is_some())), (Gate::Closed, false, true));
        assert!(put(&r, "auto/r2").is_err_and(denied));
        see(&r, observed(id(4, Some(1))));
        assert_eq!((r.registry(), r.verified(), tag(&r)), (RegistryState::Unverified, false, None));
        r.replacing();
        r.replaced(None).unwrap();
        assert_eq!((r.registry(), r.verified()), (RegistryState::Unverified, false), "a failed replacement decides nothing");
        assert_eq!(r.adopt(now(&observed(id(4, Some(1))))).unwrap(), RegistryState::Owned);
        assert!(r.verified());
        assert_eq!(tag(&r).unwrap().identity, Some(id(4, Some(1))));
        assert!(kv::with(&r, |s| s.get("auto/r1").is_some()));

        // Cleared instead: the records go.
        let r = fresh();
        see(&r, observed(id(4, Some(1))));
        assert_eq!(r.clear(now(&observed(id(4, Some(1))))).unwrap(), 1);
        assert_eq!((r.registry(), r.verified()), (RegistryState::Owned, true));
        // A network formed over them takes them, as with ZRHP.
        let r = fresh();
        r.replacing();
        r.replaced(now(&observed(id(6, Some(3))))).unwrap();
        assert_eq!((r.registry(), r.verified()), (RegistryState::Owned, true));
        assert!(kv::with(&r, |s| s.get("auto/r1").is_some()));
    }

    /// The network being formed is tagged before `form` (its EPID, the key
    /// ID unknown, channel 0): a form that times out with the network
    /// coming up later, or a reboot in between, leaves the records the new
    /// network's; one that failed leaves them to the next `network/form`.
    #[test]
    fn the_network_being_formed_is_tagged_before_it_comes_up() {
        let r = open(Store::volatile());
        see(&r, observed(id(4, Some(1))));
        r.replacing();
        see(&r, NetworkOwnership::NoNetwork);
        let epid = r.forming(None).unwrap();
        assert_ne!(epid, id(4, None).ext_pan_id);
        let pre = tag(&r).unwrap().identity.unwrap();
        assert_eq!((pre.ext_pan_id, pre.key_id), (epid, None));
        assert_eq!(r.forming(Some([7; 8])), Some([7; 8]), "the operator's EPID is kept");
        let epid = [7; 8];
        // The form job timed out.
        r.replaced(None).unwrap();
        let new = NetworkIdentity { ext_pan_id: epid, ..id(0, Some(9)) };
        // The network comes up later.
        see(&r, observed(new));
        assert_eq!((r.registry(), r.verified()), (RegistryState::Owned, true));
        assert_eq!(tag(&r).unwrap().identity, Some(new), "filled at the match");

        // A reboot between forming and the network: the tag decides.
        let r2 = open(Store::volatile());
        r2.replacing();
        r2.forming(Some(epid));
        let mut s = Store::volatile();
        s.kv_put(OWNER_KEY, &r2.store().kv_get(OWNER_KEY).unwrap()).unwrap();
        let r3 = open(s);
        assert_eq!(r3.registry(), RegistryState::Owned, "the hub's own, of no formed network");
        assert_eq!(kv::with(&r3, |s| s.gate()), Gate::Open);
        // The form failed (the NCP has no network): formed again.
        see(&r3, NetworkOwnership::NoNetwork);
        assert!(r3.may_form());
        see(&r3, observed(new));
        assert_eq!((r3.registry(), r3.verified()), (RegistryState::Owned, true));
        assert!(!r3.may_form(), "the network is up");
    }

    /// The backend shares the traffic flag and clears it itself.
    #[test]
    fn traffic_is_the_flag_the_backend_shares() {
        let r = open(Store::volatile());
        see(&r, observed(id(4, Some(1))));
        assert!(r.verified());
        r.traffic().store(0, Ordering::SeqCst);
        assert!(!r.verified());
    }

    /// The backend's status as the app handles an event: session `epoch`
    /// ready, reporting `o`.
    fn status(o: &NetworkOwnership, epoch: u32) -> CoordStatus {
        CoordStatus {
            session: SessionState::Ready,
            epoch: Some(epoch),
            ncp: None,
            caps: None,
            network_state: hub_coord::NetState::Up,
            network: None,
            ownership: o.clone(),
            permit_join_s: 0,
            fault: None,
            revision: 0,
        }
    }

    /// A report counts for its session only: one the app handles late,
    /// after the NCP restarted (on whatever network), opens nothing.
    #[test]
    fn a_late_report_of_an_earlier_session_opens_nothing() {
        let r = open(Store::volatile());
        let (a, b) = (observed(id(4, Some(1))), observed(id(5, Some(1))));
        r.reported(&a, &status(&a, 1));
        assert!(r.verified());
        // The NCP restarts on network B: the backend ends session 1 and
        // starts session 2 before the app handles session 1's report.
        r.traffic().store(0, Ordering::SeqCst);
        r.traffic().store(closed(2), Ordering::SeqCst);
        r.reported(&a, &status(&b, 2));
        assert!(!r.verified(), "session 1's report, handled in session 2");
        assert_eq!(r.registry(), RegistryState::Owned);
        r.reported(&b, &status(&b, 2));
        assert_eq!(r.registry().as_str(), "foreign");
        // Session 3, network A again: session 2's reports decide nothing.
        r.traffic().store(closed(3), Ordering::SeqCst);
        r.observe(Some((&a, 2)));
        assert!(!r.verified(), "an earlier session's network opens nothing");
        assert_eq!(r.adopt(Some((&a, 2))).unwrap(), RegistryState::Owned);
        assert!(!r.verified(), "nor adopting it");
        r.reported(&a, &status(&a, 3));
        assert!(r.verified());
        assert_eq!(r.traffic().load(Ordering::SeqCst), closed(3) | 1);
    }

    /// Records the hub makes before its first network (rules, groups) are
    /// tagged as this backend's: after a restart they are still the hub's
    /// own, and `network/form` may take them.
    #[test]
    fn records_made_before_the_first_network_stay_the_hubs() {
        let r = open(Store::volatile());
        see(&r, NetworkOwnership::NoNetwork);
        put(&r, "auto/r1").unwrap();
        put(&r, "grp/1").unwrap();
        let r = reopen(&r);
        assert_eq!(r.registry(), RegistryState::Owned);
        assert_eq!(kv::with(&r, |s| (s.gate(), s.get("auto/r1").is_some())), (Gate::Open, true));
        see(&r, NetworkOwnership::NoNetwork);
        assert!(r.may_form());
        put(&r, "auto/r2").unwrap();
        // The first network becomes theirs.
        see(&r, observed(id(4, Some(1))));
        assert_eq!((r.registry(), r.verified()), (RegistryState::Owned, true));
        assert_eq!(tag(&r).unwrap().identity, Some(id(4, Some(1))));
    }

    /// `network/form` (no confirmation) takes only the hub's records of no
    /// formed network: a network the NCP lost needs `network/reset`.
    #[test]
    fn form_takes_only_records_of_no_formed_network() {
        let r = open(Store::volatile());
        see(&r, observed(id(4, Some(1))));
        see(&r, NetworkOwnership::NoNetwork);
        assert_eq!(r.registry(), RegistryState::Owned);
        assert!(!r.may_form(), "the NCP lost the network mid-run");
        let r = reopen(&r);
        see(&r, NetworkOwnership::NoNetwork);
        assert_eq!(r.registry(), RegistryState::Unverified);
        assert!(!r.may_form(), "after a restart");
        let mut s = Store::volatile();
        s.kv_put(OWNER_KEY, b"garbage").unwrap();
        assert!(!open(s).may_form(), "an unreadable tag");
        let mut s = Store::volatile();
        s.kv_put(OWNER_KEY, OwnerTag::new(BackendKind::Zrhp, None).encode().as_bytes()).unwrap();
        assert!(!open(s).may_form(), "another backend's");
    }

    /// After the start or the end of a session, the records wait a few
    /// seconds for the next session's report (device traffic waits instead
    /// of being refused); a report, or the hold running out, ends it.
    #[test]
    fn traffic_waits_for_the_next_sessions_report_for_a_while() {
        let tagged = || {
            let mut s = Store::volatile();
            s.kv_put(OWNER_KEY, OwnerTag::new(BackendKind::Ezsp, Some(id(4, Some(1)))).encode().as_bytes()).unwrap();
            s
        };
        for s in [Store::volatile(), tagged()] {
            let r = open(s);
            assert!(!r.verified() && r.deciding(), "before the first report");
        }
        let r = open(tagged());
        see(&r, observed(id(4, Some(1))));
        assert!(r.verified());
        r.observe(None);
        assert!(!r.verified() && r.deciding(), "the session ended");
        see(&r, NetworkOwnership::NoNetwork);
        assert!(!r.deciding(), "no network: decided");
        r.observe(None);
        r.replacing();
        assert!(!r.deciding(), "the operator replaces the network");
        r.replaced(None).unwrap();
        see(&r, observed(id(5, Some(1))));
        assert_eq!(r.registry().as_str(), "foreign");
        r.observe(None);
        assert!(!r.deciding(), "foreign records do not wait");
        assert!(!open(zrhp_store(false, &["auto/r1"])).deciding(), "records of unknown origin");
        assert!(!open(zrhp_store(true, &[])).deciding(), "another backend's");
        let r = open(tagged()).with_traffic_hold(Duration::from_millis(20));
        assert!(r.deciding());
        std::thread::sleep(Duration::from_millis(40));
        assert!(!r.deciding(), "bounded");
    }

    #[test]
    fn a_replaced_network_becomes_the_records_network() {
        let r = open(Store::volatile());
        see(&r, observed(id(4, Some(1))));
        r.replacing();
        assert!(!r.verified());
        see(&r, NetworkOwnership::NoNetwork);
        // The new network's report may come before the job ends.
        see(&r, observed(id(6, Some(3))));
        assert_eq!(r.registry(), RegistryState::Owned, "undecided while replacing");
        assert!(!r.verified());
        r.replaced(now(&observed(id(6, Some(3))))).unwrap();
        assert_eq!((r.registry(), r.verified()), (RegistryState::Owned, true));
        assert_eq!(tag(&r).unwrap().identity, Some(id(6, Some(3))));
        // A failed replacement: the reports decide as usual.
        r.replacing();
        see(&r, observed(id(7, Some(3))));
        r.replaced(None).unwrap();
        assert_eq!(r.registry().as_str(), "foreign");
    }
}
