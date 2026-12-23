//! The restore-in-progress marker (`hub/restoring`): written before a
//! restore or an import changes anything on the radio, cleared once the
//! backend verified the restored network and its ownership was stored.
//! While it is set, the radio may hold a part of the restore only (its
//! identity and key, without the counters, children or link keys): a retry
//! restores the radio again whatever its identity says, its frame counters
//! start above those of the interrupted attempt, and `network/info` and
//! `hub/system` report it. A hub without the marker (an upgrade from 0.7.x)
//! behaves as before.

use super::*;
use hub_coord::{RestoreBlob, RestoreOptions, RestoreReport, RestoreStarts};

/// The marker's key (hub scope: written whatever the records' gate).
pub(crate) const KEY: &str = "hub/restoring";
/// The kind of a marker that cannot be read.
const UNKNOWN: &str = "unknown";
/// The margin over counters an unreadable marker does not tell, as for a
/// backup without an APS counter.
const UNKNOWN_MARGIN: u32 = 1 << 20;

/// A restore or an import that changed the radio and has not ended well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Marker {
    /// `restore` or `import`.
    pub(crate) kind: String,
    /// The restored network's extended PAN ID (big-endian hex).
    pub(crate) ext_pan_id: String,
    /// The first NWK frame counter an attempt may have used (the highest).
    pub(crate) nwk_start: u32,
    /// The first APS frame counter an attempt may have used (the highest).
    pub(crate) aps_start: u32,
    /// Attempts so far.
    pub(crate) attempts: u32,
    /// When the first attempt started (Unix seconds, 0: unknown).
    pub(crate) since: u64,
}

impl Marker {
    /// As `network/info` and `hub/system` report it (no counters).
    pub(crate) fn json(&self) -> J {
        json!({"kind": self.kind, "ext_pan_id": self.ext_pan_id, "attempts": self.attempts, "since": self.since})
    }

    fn stored(&self) -> J {
        let mut v = self.json();
        v["nwk_start"] = self.nwk_start.into();
        v["aps_start"] = self.aps_start.into();
        v
    }

    fn from_stored(v: &J) -> Option<Marker> {
        let n = |k: &str| v.get(k).and_then(J::as_u64);
        Some(Marker {
            kind: v.get("kind")?.as_str()?.into(),
            ext_pan_id: v.get("ext_pan_id")?.as_str()?.into(),
            nwk_start: u32::try_from(n("nwk_start")?).ok()?,
            aps_start: u32::try_from(n("aps_start")?).ok()?,
            attempts: n("attempts")
                .and_then(|a| u32::try_from(a).ok())
                .unwrap_or(1),
            since: n("since").unwrap_or(0),
        })
    }
}

/// The marker, if a restore or an import was interrupted. One that cannot
/// be read still counts: its counters as unknown (the highest).
pub(crate) fn get(records: &dyn Records) -> Option<Marker> {
    let b = kv::with(records, |s| s.get(KEY))?;
    let m = serde_json::from_slice::<J>(&b)
        .ok()
        .and_then(|v| Marker::from_stored(&v));
    Some(m.unwrap_or_else(|| {
        warn!(
            "admin: the restore's progress marker is unreadable: its counters are taken as unknown"
        );
        Marker {
            kind: UNKNOWN.into(),
            ext_pan_id: String::new(),
            nwk_start: 0,
            aps_start: 0,
            attempts: 1,
            since: 0,
        }
    }))
}

fn put(records: &dyn Records, m: &Marker) -> Result<(), ApiError> {
    let b = m.stored().to_string();
    kv::with(records, |s| s.put(KEY, b.as_bytes())).map_err(|e| {
        ApiError::new(
            "failed",
            format!("the restore's progress marker could not be stored ({e}): nothing was changed"),
        )
    })
}

/// Drops the marker: the restored network is verified and the hub's.
pub(crate) fn clear(records: &dyn Records) {
    if let Err(e) = kv::with(records, |s| s.delete(KEY)) {
        warn!("admin: the restore's progress marker was not removed: {e}");
    }
}

/// The options of an attempt: after an interrupted one its first counters
/// start at least the margins above the highest the interrupted attempts
/// may have used ([`RestoreOptions::min_starts`], which every backend
/// enforces, whatever counters the backup holds); an unreadable marker
/// raises the margins to 2²⁰ instead.
pub(crate) fn options(marker: Option<&Marker>, mut o: RestoreOptions) -> RestoreOptions {
    let Some(m) = marker else { return o };
    if m.kind == UNKNOWN {
        o.nwk_margin = o.nwk_margin.max(UNKNOWN_MARGIN);
        o.aps_margin = o.aps_margin.max(UNKNOWN_MARGIN);
        return o;
    }
    o.min_starts = RestoreStarts {
        nwk: m.nwk_start.saturating_add(o.nwk_margin),
        aps: m.aps_start.saturating_add(o.aps_margin),
    };
    o
}

/// Removes the marker once the radio runs the restored network
/// (`ext_pan_id`, up); otherwise it stays and the request fails: the
/// restore is still pending.
pub(crate) fn finish(
    net: &dyn NetworkAdmin,
    records: &dyn Records,
    ext_pan_id: [u8; 8],
) -> Result<(), ApiError> {
    let runs = net.status().is_some_and(|s| {
        s.network_state == NetState::Up && s.network.is_some_and(|n| n.ext_pan_id == ext_pan_id)
    });
    if !runs {
        return Err(ApiError::new(
            "failed",
            "the restore ended, but the radio does not run the restored network: the restore stays pending; restore again",
        ));
    }
    clear(records);
    Ok(())
}

/// What a radio restore needs besides the backend.
pub(crate) struct Radio<'a> {
    pub(crate) net: &'a dyn NetworkAdmin,
    pub(crate) records: &'a dyn Records,
    /// The session generation the request was checked in.
    pub(crate) generation: u32,
    /// The network the NCP stores goes first (`NcpNv`, one stored).
    pub(crate) erase: bool,
    /// The radio's network that erase was decided on.
    pub(crate) expect: Option<Expected>,
    pub(crate) kind: &'static str,
    pub(crate) ext_pan_id: [u8; 8],
    /// The backup's NWK and highest APS frame counters.
    pub(crate) backup: (u32, u32),
    pub(crate) now_s: f64,
}

/// The radio's part of a restore or an import, inside
/// [`replace`](super::backup::replace): the marker first (the counters the
/// attempt may use), then the erase of the network the NCP stores and the
/// restore, each bound to the session the request was checked in (the
/// backend's own reset carries it to the same radio only).
pub(crate) fn restore(
    r: &Radio<'_>,
    blob: RestoreBlob,
    o: RestoreOptions,
    starts: Option<RestoreStarts>,
) -> Result<RestoreReport, ApiError> {
    let before = get(r.records);
    let starts = starts.unwrap_or(RestoreStarts {
        nwk: r
            .backup
            .0
            .saturating_add(o.nwk_margin)
            .max(o.min_starts.nwk),
        aps: r
            .backup
            .1
            .saturating_add(o.aps_margin)
            .max(o.min_starts.aps),
    });
    let m = Marker {
        kind: r.kind.into(),
        ext_pan_id: be_hex(&r.ext_pan_id),
        nwk_start: before
            .as_ref()
            .map_or(starts.nwk, |b| b.nwk_start.max(starts.nwk)),
        aps_start: before
            .as_ref()
            .map_or(starts.aps, |b| b.aps_start.max(starts.aps)),
        attempts: before.as_ref().map_or(1, |b| b.attempts.saturating_add(1)),
        since: before.as_ref().map_or(r.now_s.max(0.0) as u64, |b| b.since),
    };
    put(r.records, &m)?;
    // Refused before anything changed (another session since the check):
    // a marker of this attempt alone goes again.
    let refused = |e: &CoordError, left: bool| {
        if before.is_none() && !left && hub_coord::is_session_changed(e) {
            clear(r.records);
        }
    };
    let mut generation = r.generation;
    let left = r.erase;
    if left {
        generation = r
            .net
            .leave_reset_in(generation, false, r.expect)
            .map_err(|e| {
                refused(&e, false);
                ncp_error("leave/reset", e)
            })?;
    }
    r.records.forming(Some(r.ext_pan_id));
    r.net.backup_restore_in(generation, blob, o).map_err(|e| {
        refused(&e, left);
        super::backup::restore_error(e)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NcpNvRecords;
    use hub_coord::{CoordStatus, NetworkParams};
    use hub_store::Store;

    fn marker(nwk: u32, aps: u32) -> Marker {
        Marker {
            kind: "restore".into(),
            ext_pan_id: "ee".repeat(8),
            nwk_start: nwk,
            aps_start: aps,
            attempts: 1,
            since: 0,
        }
    }

    /// A retry starts the margin above the interrupted attempt's starts as
    /// absolute minimums, whatever counters the backup holds (TC 1,000 and
    /// a device's 50,000 gave the same APS start twice with raised margins).
    #[test]
    fn a_retry_starts_above_the_interrupted_attempt() {
        let o = RestoreOptions::default();
        let r = options(Some(&marker(20_480, 12_288)), o);
        assert_eq!(
            r.min_starts,
            RestoreStarts {
                nwk: 30_480,
                aps: 22_288
            }
        );
        assert_eq!((r.nwk_margin, r.aps_margin), (o.nwk_margin, o.aps_margin));
        assert_eq!(options(None, o), o);
        let u = options(
            Some(&Marker {
                kind: UNKNOWN.into(),
                ..marker(0, 0)
            }),
            o,
        );
        assert_eq!(
            (u.nwk_margin, u.aps_margin),
            (UNKNOWN_MARGIN, UNKNOWN_MARGIN)
        );
    }

    struct Radio(CoordStatus);
    impl NetworkAdmin for Radio {
        fn status(&self) -> Option<CoordStatus> {
            Some(self.0.clone())
        }
    }

    /// The marker goes only when the radio runs the restored network, up.
    #[test]
    fn the_marker_stays_until_the_radio_runs_the_restored_network() {
        let records = NcpNvRecords::open(hub_coord::BackendKind::Ezsp, Store::volatile());
        put(&records, &marker(1, 1)).unwrap();
        let net = |state, epid| {
            Radio(CoordStatus {
                session: hub_coord::SessionState::Ready,
                epoch: Some(1),
                ncp: None,
                caps: None,
                network_state: state,
                network: Some(NetworkParams {
                    pan_id: 1,
                    ext_pan_id: [epid; 8],
                    channel: 15,
                    nwk_update_id: 0,
                    key_seq: 0,
                    tx_power: None,
                }),
                ownership: hub_coord::NetworkOwnership::Unknown,
                permit_join_s: 0,
                fault: None,
                revision: 0,
            })
        };
        assert!(
            finish(&net(NetState::Up, 0xDD), &records, [0xEE; 8]).is_err(),
            "another network"
        );
        assert!(
            finish(&net(NetState::FormedDown, 0xEE), &records, [0xEE; 8]).is_err(),
            "not up"
        );
        assert!(get(&records).is_some());
        finish(&net(NetState::Up, 0xEE), &records, [0xEE; 8]).unwrap();
        assert!(get(&records).is_none());
    }

    /// A job that made network X binds the records to X only while the
    /// radio runs X: a reconnect to another radio running Y between the
    /// formation and the binding binds nothing (in_doubt); X itself is
    /// bound.
    #[test]
    fn replace_binds_only_the_network_it_made() {
        use super::super::backup::{Made, replace};
        use hub_coord::{NetworkIdentity, NetworkOwnership, RegistryState};
        let params = |e: u8| NetworkParams { pan_id: u16::from(e), ext_pan_id: [e; 8], channel: 15, nwk_update_id: 0, key_seq: 0, tx_power: None };
        let radio = |e: u8| {
            let n = params(e);
            let id = NetworkIdentity { ext_pan_id: n.ext_pan_id, key_id: None, pan_id: n.pan_id, channel: 15, key_seq: 0, coordinator_ieee: [e; 8] };
            Radio(CoordStatus {
                session: hub_coord::SessionState::Ready,
                epoch: Some(u32::from(e)),
                ncp: None,
                caps: None,
                network_state: NetState::Up,
                network: Some(n),
                ownership: NetworkOwnership::Observed(id),
                permit_join_s: 0,
                fault: None,
                revision: 0,
            })
        };
        let x = params(0x11);
        let records = NcpNvRecords::open(hub_coord::BackendKind::Znp, Store::volatile());
        let r = replace(&radio(0x22), &records, || Ok(((), Made::of(&x, None))));
        assert_eq!(r.unwrap_err().code, "in_doubt");
        assert_eq!(records.registry(), RegistryState::Untagged, "Y was bound");
        replace(&radio(0x11), &records, || Ok(((), Made::of(&x, None)))).unwrap();
        assert_eq!(records.registry(), RegistryState::Owned);
    }
}
