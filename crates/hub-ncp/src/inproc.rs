//! The reset guard of an NCP that runs **in process** (zrh-s31hub: the
//! zigbee-rs NCP on a thread of the hub's image, behind
//! [`transport::pipe`](crate::transport::pipe)). The NCP restarts by ending
//! its session and composing a new one on the same thread. A thread that
//! hangs in its teardown or in the new composition cannot report it, so a
//! guard restarts the chip when no new session serves within a deadline.
//!
//! [`ResetWatch`] is that guard's decision logic, without threads or
//! clocks, so it can be tested on the host. The firmware:
//!
//! - **arms** it at the end of **every** session ([`ResetWatch::arm`]):
//!   the hub's reset line ([`NcpControl`](crate::transport::NcpControl))
//!   and a host `SYS_RESET` alike;
//! - asks it what the hub's reset line does ([`ResetWatch::on_reset`]):
//!   end the running session, or, with no session running (a composition
//!   that may hang), only watch it;
//! - polls it from the guard thread ([`ResetWatch::poll`]).

/// Where the in-process NCP is, as its reset line sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// A session serves the host.
    Running,
    /// Between sessions: torn down, or a new one being composed (or the
    /// first one, at boot).
    Starting,
    /// The first session could not start: there is no NCP this boot (the
    /// hub runs without a radio).
    Failed,
}

/// What the hub's reset line does ([`ResetWatch::on_reset`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetPlan {
    /// Ask the running session to end (it is torn down and composed again);
    /// the watch is armed.
    EndSession,
    /// No session runs: one is being composed. The watch is armed (or was
    /// already); a composition that never serves restarts the chip.
    Watch,
}

/// The guard's verdict ([`ResetWatch::poll`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing to watch: park until armed.
    Idle,
    /// A new session served since the watch was armed: disarmed.
    Served,
    /// Waiting for a new session until this deadline (µs).
    Wait(u64),
    /// The deadline passed without a new session: restart the chip.
    Restart,
}

/// The reset guard's state: the sessions before the reset and the deadline
/// (µs) of the chip-restart fallback, when armed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResetWatch {
    armed: Option<(u32, u64)>,
    timeout_us: u64,
}

impl ResetWatch {
    /// A disarmed watch that allows `timeout_us` for a teardown and a new
    /// composition.
    pub const fn new(timeout_us: u64) -> Self {
        Self { armed: None, timeout_us }
    }

    /// Arms the watch: `sessions` started so far, `now_us`. A watch that is
    /// already armed keeps its deadline (repeated resets do not postpone the
    /// fallback).
    pub fn arm(&mut self, sessions: u32, now_us: u64) {
        if self.armed.is_none() {
            self.armed = Some((sessions, now_us.saturating_add(self.timeout_us)));
        }
    }

    /// Whether the watch waits for a new session.
    pub fn armed(&self) -> bool {
        self.armed.is_some()
    }

    /// The hub's reset line: `phase` and `sessions` read together.
    ///
    /// - `Running`: [`ResetPlan::EndSession`] (and armed).
    /// - `Starting`: [`ResetPlan::Watch`] (and armed). Refusing here would
    ///   leave a composition that hangs after a `SYS_RESET` with no way
    ///   back, because the hub's NCP watchdog only has this line.
    /// - `Failed`: `Err`, because there is no NCP this boot to reset.
    pub fn on_reset(&mut self, phase: Phase, sessions: u32, now_us: u64) -> Result<ResetPlan, &'static str> {
        match phase {
            Phase::Running => {
                self.arm(sessions, now_us);
                Ok(ResetPlan::EndSession)
            }
            Phase::Starting => {
                self.arm(sessions, now_us);
                Ok(ResetPlan::Watch)
            }
            Phase::Failed => Err("the in-process NCP did not start this boot"),
        }
    }

    /// The guard's check: `sessions` started so far, `now_us`.
    pub fn poll(&mut self, sessions: u32, now_us: u64) -> Verdict {
        match self.armed {
            None => Verdict::Idle,
            Some((before, _)) if sessions != before => {
                self.armed = None;
                Verdict::Served
            }
            Some((_, deadline)) if now_us >= deadline => Verdict::Restart,
            Some((_, deadline)) => Verdict::Wait(deadline),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 10_000_000;

    /// A minimal in-process NCP: the session count and the phase, as the
    /// firmware's NCP thread changes them, and the guard's watch.
    struct Ncp {
        phase: Phase,
        sessions: u32,
        watch: ResetWatch,
        /// The next composition never serves.
        hang: bool,
    }

    impl Ncp {
        fn serving() -> Self {
            Self { phase: Phase::Running, sessions: 1, watch: ResetWatch::new(T), hang: false }
        }

        /// The session ends (a host `SYS_RESET` or the reset line's request):
        /// armed at its `Break`, torn down, the next one composed unless it
        /// hangs.
        fn session_ends(&mut self, now: u64) {
            self.watch.arm(self.sessions, now);
            self.phase = Phase::Starting;
            if !self.hang {
                self.sessions += 1;
                self.phase = Phase::Running;
            }
        }
    }

    /// The review's case: a host `SYS_RESET`, then a composition that
    /// hangs. The hub's watchdog then uses the reset line, which used to
    /// fail with "not running" forever; now the reset line is accepted and
    /// the guard restarts the chip at the deadline.
    #[test]
    fn sys_reset_then_hanging_compose_restarts_the_chip() {
        let mut ncp = Ncp::serving();
        ncp.hang = true;
        ncp.session_ends(1_000);
        assert_eq!(ncp.phase, Phase::Starting);
        assert_eq!(ncp.watch.poll(ncp.sessions, 2_000), Verdict::Wait(1_000 + T));
        // The hub's NCP watchdog, much later: accepted, the deadline kept.
        assert_eq!(ncp.watch.on_reset(ncp.phase, ncp.sessions, 5_000_000), Ok(ResetPlan::Watch));
        assert_eq!(ncp.watch.poll(ncp.sessions, 5_000_001), Verdict::Wait(1_000 + T));
        assert_eq!(ncp.watch.poll(ncp.sessions, 1_000 + T), Verdict::Restart);
    }

    /// A hang without a `SYS_RESET` first (nothing armed, e.g. the first
    /// composition at boot): the reset line arms the watch.
    #[test]
    fn reset_line_while_starting_arms_the_watch() {
        let mut w = ResetWatch::new(T);
        assert_eq!(w.poll(0, 0), Verdict::Idle);
        assert_eq!(w.on_reset(Phase::Starting, 0, 100), Ok(ResetPlan::Watch));
        assert!(w.armed());
        assert_eq!(w.poll(0, 100 + T - 1), Verdict::Wait(100 + T));
        assert_eq!(w.poll(0, 100 + T), Verdict::Restart);
    }

    /// A composition that completes in time disarms the watch: no restart.
    #[test]
    fn a_new_session_disarms() {
        let mut ncp = Ncp::serving();
        ncp.session_ends(0);
        assert_eq!(ncp.phase, Phase::Running);
        assert_eq!(ncp.watch.poll(ncp.sessions, T * 5), Verdict::Served);
        assert_eq!(ncp.watch.poll(ncp.sessions, T * 6), Verdict::Idle);
    }

    /// The reset line on a running session asks it to end; the session's
    /// own `Break` arm keeps the reset line's deadline.
    #[test]
    fn reset_line_while_running_ends_the_session() {
        let mut ncp = Ncp::serving();
        assert_eq!(ncp.watch.on_reset(Phase::Running, ncp.sessions, 0), Ok(ResetPlan::EndSession));
        ncp.hang = true;
        ncp.session_ends(3_000_000);
        assert_eq!(ncp.watch.poll(ncp.sessions, 3_000_001), Verdict::Wait(T));
        assert_eq!(ncp.watch.poll(ncp.sessions, T), Verdict::Restart);
    }

    /// No NCP this boot: nothing to reset.
    #[test]
    fn failed_refuses() {
        let mut w = ResetWatch::new(T);
        assert!(w.on_reset(Phase::Failed, 0, 0).is_err());
        assert!(!w.armed());
    }
}
