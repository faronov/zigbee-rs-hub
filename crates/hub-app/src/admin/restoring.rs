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
    /// The network the records were of before the first attempt (extended
    /// PAN ID), which tagged them with the restored one.
    pub(crate) of: Option<[u8; 8]>,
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
        v["of"] = self.of.map(u64::from_le_bytes).into();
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
            of: n("of").map(u64::to_le_bytes),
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
            of: None,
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
/// restore is still pending. Before it goes, the devices have the
/// addresses the job knows (`addresses`).
pub(crate) fn finish(
    net: &dyn NetworkAdmin,
    records: &dyn Records,
    ext_pan_id: [u8; 8],
    out: &Out,
    addresses: Addresses,
) -> Result<(), ApiError> {
    let runs = net.status().is_some_and(|s| {
        s.network_state == NetState::Up && s.network.is_some_and(|n| n.ext_pan_id == ext_pan_id)
    });
    if !runs {
        return Err(ApiError::new(
            "in_doubt",
            "the restore ended, but the radio does not run the restored network: the restore stays pending; restore again",
        ));
    }
    super::backup::hand_over(out, addresses);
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
    /// The radio's network the request was admitted on (the erase and,
    /// without one, the restore compare it).
    pub(crate) expect: Expected,
    pub(crate) kind: &'static str,
    pub(crate) ext_pan_id: [u8; 8],
    /// The network the records are of ([`super::backup::network_before`]).
    pub(crate) before: Option<[u8; 8]>,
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
        of: r.before,
    };
    put(r.records, &m)?;
    // Refused before anything changed (another session since the check):
    // a marker of this attempt alone goes again.
    let refused = |e: &CoordError, left: bool| {
        if before.is_none()
            && !left
            && (hub_coord::is_session_changed(e) || hub_coord::is_network_changed(e))
        {
            clear(r.records);
        }
    };
    // The restore finds the admitted network, or the blank one the erase
    // left in the session the backend verified after it.
    let (mut generation, mut expect) = (r.generation, r.expect);
    let left = r.erase;
    if left {
        let made = r
            .net
            .leave_reset_in(generation, false, Some(r.expect))
            .map_err(|e| {
                refused(&e, false);
                ncp_error("leave/reset", e)
            })?;
        (generation, expect) = (made.generation, made.network);
    }
    r.records.forming(Some(r.ext_pan_id));
    r.net.backup_restore_in(generation, expect, blob, o).map_err(|e| {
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
            of: None,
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
        // The app is told before the marker goes, and only then.
        let told = Arc::new(Mutex::new(0));
        let n = told.clone();
        let out: Out = Arc::new(move |_| *n.lock().unwrap() += 1);
        let none = || Addresses { named: Vec::new(), other: false };
        assert!(
            finish(&net(NetState::Up, 0xDD), &records, [0xEE; 8], &out, none()).is_err(),
            "another network"
        );
        assert!(
            finish(&net(NetState::FormedDown, 0xEE), &records, [0xEE; 8], &out, none()).is_err(),
            "not up"
        );
        assert!(get(&records).is_some());
        assert_eq!(*told.lock().unwrap(), 0);
        finish(&net(NetState::Up, 0xEE), &records, [0xEE; 8], &out, none()).unwrap();
        assert_eq!(*told.lock().unwrap(), 1);
        assert!(get(&records).is_none());
    }

    /// A job that made network X on coordinator A (the backend's [`Made`])
    /// binds the records to X only while the radio runs X with A, in that
    /// session: radio B running Y, and radio B running a network with X's
    /// extended PAN ID, PAN ID and channel but another coordinator, bind
    /// nothing (in_doubt); A running X is bound.
    #[test]
    fn replace_binds_only_the_network_it_made() {
        use super::super::backup::replace;
        use hub_coord::{Made, NcpInfo, NetworkIdentity, NetworkOwnership, RegistryState};
        use std::sync::Arc;
        let params = |e: u8| NetworkParams { pan_id: u16::from(e), ext_pan_id: [e; 8], channel: 15, nwk_update_id: 0, key_seq: 0, tx_power: None };
        let st = |e: u8, coordinator: u8| {
            let n = params(e);
            let id = NetworkIdentity { ext_pan_id: n.ext_pan_id, key_id: None, pan_id: n.pan_id, channel: 15, key_seq: 0, coordinator_ieee: [coordinator; 8] };
            CoordStatus {
                session: hub_coord::SessionState::Ready,
                epoch: Some(7),
                ncp: Some(Arc::new(NcpInfo {
                    fw: String::new(),
                    protocol: (0, 0),
                    build_id: [0; 8],
                    chip: 0,
                    ieee: Some([coordinator; 8]),
                    flash_size: 0,
                    board: String::new(),
                    product: String::new(),
                    baud: 0,
                    flow_control: false,
                })),
                caps: None,
                network_state: NetState::Up,
                network: Some(n),
                ownership: NetworkOwnership::Observed(id),
                permit_join_s: 0,
                fault: None,
                revision: 3,
            }
        };
        struct Gen(CoordStatus);
        impl NetworkAdmin for Gen {
            fn status(&self) -> Option<CoordStatus> {
                Some(self.0.clone())
            }
            fn admin_generation(&self) -> Option<u32> {
                Some(7)
            }
        }
        let made = Made::of(7, &st(0x11, 0xA1));
        let records = NcpNvRecords::open(hub_coord::BackendKind::Znp, Store::volatile());
        for (other, why) in [(st(0x22, 0xB2), "B running Y"), (st(0x11, 0xB2), "B with X's identity")] {
            let r = replace(&Gen(other), &records, || Ok(((), Some(made))));
            assert_eq!(r.unwrap_err().code, "in_doubt", "{why}");
            assert_eq!(records.registry(), RegistryState::Untagged, "{why} was bound");
        }
        let r = replace(&Gen(st(0x11, 0xA1)), &records, || Ok(((), None)));
        assert_eq!(r.unwrap_err().code, "in_doubt", "no report of what was made");
        replace(&Gen(st(0x11, 0xA1)), &records, || Ok(((), Some(made)))).unwrap();
        assert_eq!(records.registry(), RegistryState::Owned);

        // As a restore runs: the tag `forming` leaves (X's extended PAN ID
        // only), B with X's identity but another coordinator reported
        // meanwhile (a reconnect), then again: B's session never opens.
        let records = NcpNvRecords::open(hub_coord::BackendKind::Znp, Store::volatile());
        // B's session 7 (the backend's traffic word), as a reconnect starts it.
        records.traffic().store(hub_coord::worker::traffic_closed(7), std::sync::atomic::Ordering::SeqCst);
        let b = st(0x11, 0xB2);
        let r = replace(&Gen(b.clone()), &records, || {
            records.forming(Some([0x11; 8]));
            records.observe(Some((&b.ownership, 7)));
            Ok(((), Some(made)))
        });
        assert_eq!(r.unwrap_err().code, "in_doubt");
        assert!(!records.verified(), "B's traffic opened");
        records.traffic().store(hub_coord::worker::traffic_closed(8), std::sync::atomic::Ordering::SeqCst);
        records.observe(Some((&b.ownership, 8)));
        assert!(!records.verified(), "B's next session opened");
    }
}
