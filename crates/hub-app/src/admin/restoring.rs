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

/// The margins of an attempt: those asked, raised after an interrupted
/// attempt so that its counters start `margins` above the ones that
/// attempt may have used (a repeated restore never goes back below them).
pub(crate) fn margins(
    marker: Option<&Marker>,
    backup: (u32, u32),
    (nwk, aps): (u32, u32),
) -> (u32, u32) {
    let Some(m) = marker else { return (nwk, aps) };
    if m.kind == UNKNOWN {
        return (nwk.max(UNKNOWN_MARGIN), aps.max(UNKNOWN_MARGIN));
    }
    let raise = |start: u32, backup: u32, margin: u32| {
        let want = u64::from(start) + u64::from(margin);
        margin.max(
            want.saturating_sub(u64::from(backup))
                .min(u64::from(u32::MAX)) as u32,
        )
    };
    (
        raise(m.nwk_start, backup.0, nwk),
        raise(m.aps_start, backup.1, aps),
    )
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
        nwk: r.backup.0.saturating_add(o.nwk_margin),
        aps: r.backup.1.saturating_add(o.aps_margin),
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
        generation = r.net.leave_reset_in(generation, false, r.expect).map_err(|e| {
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
