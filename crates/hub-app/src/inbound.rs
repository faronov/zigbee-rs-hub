//! Admission of the clients' request frames into the application's
//! mailbox: bytes waiting for the app thread, per session and for all
//! sessions together ([`InboundLimits`], `Resources::ws_in_client_bytes`).
//!
//! A transport reserves room for a frame before it reads (and allocates)
//! it ([`App::reserve`](crate::App::reserve)); the room is given back when
//! the app thread has handled the frame, or when the frame is dropped
//! unread. A frame that does not fit is refused, never waited for: the
//! transport closes its client (the ESP hubs: 1013) or reads it later (a
//! Linux connection's own thread). Control inputs (connections and
//! disconnections, the coordinator's doorbell, job results, shutdown)
//! take no room, so a client's requests never hold them up.

use std::sync::{Arc, Mutex};

use hub_core::resources::{Resources, WS_IN_OVERHEAD};
use hub_devices::api::SessionId;
use hub_vecmap::VecMap;

/// Request bytes that may wait for the app thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InboundLimits {
    /// One session's.
    pub session_bytes: usize,
    /// All sessions' together.
    pub total_bytes: usize,
}

impl InboundLimits {
    /// The WebSocket budgets of a resource profile.
    pub const fn of(r: &Resources) -> Self {
        Self { session_bytes: r.ws_in_client_bytes, total_bytes: r.ws_in_total_bytes }
    }
}

/// What waits now and what was refused (`hub/system` `app.inbound`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct InboundStats {
    /// Bytes waiting, frames and their overhead.
    pub queued: usize,
    /// The most that ever waited.
    pub high_water: usize,
    /// Frames refused for want of room.
    pub refused: u32,
}

#[derive(Default)]
struct State {
    stats: InboundStats,
    /// Bytes waiting per session; only sessions with some.
    per: VecMap<SessionId, usize>,
}

pub(crate) struct Inbound {
    limits: InboundLimits,
    state: Mutex<State>,
}

impl Inbound {
    pub(crate) fn new(limits: InboundLimits) -> Arc<Self> {
        Arc::new(Self { limits, state: Mutex::default() })
    }

    /// Room for a frame of `len` bytes from session `sid`, or `None`.
    pub(crate) fn reserve(self: &Arc<Self>, sid: SessionId, len: usize) -> Option<Reservation> {
        let cost = len.saturating_add(WS_IN_OVERHEAD);
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mine = s.per.get(&sid).copied().unwrap_or(0);
        if mine.saturating_add(cost) > self.limits.session_bytes
            || s.stats.queued.saturating_add(cost) > self.limits.total_bytes
        {
            s.stats.refused = s.stats.refused.saturating_add(1);
            return None;
        }
        s.per.insert(sid, mine + cost);
        s.stats.queued += cost;
        s.stats.high_water = s.stats.high_water.max(s.stats.queued);
        Some(Reservation { inbound: self.clone(), sid, cost })
    }

    fn release(&self, sid: SessionId, cost: usize) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        s.stats.queued -= cost;
        if let Some(n) = s.per.get_mut(&sid) {
            *n -= cost;
            if *n == 0 {
                s.per.remove(&sid);
            }
        }
    }

    pub(crate) fn stats(&self) -> InboundStats {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).stats
    }
}

/// Room for one request frame of a session, given back when dropped (the
/// app thread has handled the frame, or it was never read).
pub struct Reservation {
    inbound: Arc<Inbound>,
    sid: SessionId,
    cost: usize,
}

impl Reservation {
    /// The session the frame is from.
    pub fn session(&self) -> SessionId {
        self.sid
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.inbound.release(self.sid, self.cost);
    }
}

impl std::fmt::Debug for Reservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Reservation({}, {} B)", self.sid, self.cost)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_is_per_session_and_in_all_and_comes_back_when_dropped() {
        let o = WS_IN_OVERHEAD;
        let inbound = Inbound::new(InboundLimits { session_bytes: 100 + 2 * o, total_bytes: 250 + 4 * o });
        let a1 = inbound.reserve(1, 60).unwrap();
        let a2 = inbound.reserve(1, 40).unwrap();
        assert!(inbound.reserve(1, 1).is_none(), "session 1 is full");
        let b = inbound.reserve(2, 100).unwrap();
        assert!(inbound.reserve(3, 100).is_none(), "all are full");
        let c = inbound.reserve(3, 50).unwrap();
        let st = inbound.stats();
        assert_eq!((st.queued, st.refused), (250 + 4 * o, 2));
        drop(a1);
        let a3 = inbound.reserve(1, 60).unwrap();
        drop((a2, a3, b, c));
        let st = inbound.stats();
        assert_eq!((st.queued, st.high_water, st.refused), (0, 250 + 4 * o, 2));
        assert!(inbound.state.lock().unwrap().per.is_empty());
    }

    #[test]
    fn a_frame_larger_than_a_session_may_hold_never_fits() {
        let inbound = Inbound::new(InboundLimits { session_bytes: 1000, total_bytes: 4000 });
        assert!(inbound.reserve(1, 1000).is_none());
        assert!(inbound.reserve(1, usize::MAX).is_none());
        assert!(inbound.reserve(1, 1000 - WS_IN_OVERHEAD).is_some());
    }
}
