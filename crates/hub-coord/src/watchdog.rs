//! NCP health watchdog: when an NCP whose link still answers stops
//! answering the hub (a Zigbee stack stuck in a loop, a dead task), the
//! backend resets it through its recovery path: the reset line where the
//! board has one (the S3's EN line to the H2, the Dongle Max's GPIO15 to
//! the MG24), else the backend's own reset (ZRHP `SYS_RESET`, EZSP a new
//! session, whose ASH reset restarts the NCP).
//!
//! [`Watchdog`] only decides; the backend feeds it and acts on its
//! [`Verdict`] about once a second, with time in milliseconds of its own
//! clock. It looks at objective signals only:
//!
//! - **timeouts**: [`WatchdogConfig::timeouts`] requests in a row that the
//!   NCP did not answer at all (no response within the backend's command
//!   timeout; a device that does not answer is not one), within
//!   [`WatchdogConfig::timeout_window`];
//! - **keepalive**: with the session ready and no answer for
//!   [`WatchdogConfig::probe_every`], the backend asks a cheap status
//!   (ZRHP `SYS_GET_STATUS`, EZSP `networkState`); [`WatchdogConfig::
//!   probe_misses`] unanswered in a row. A quiet network (no devices, no
//!   traffic) answers them, so it is never reset;
//! - **not ready**: the session down or not ready, or the hub's network
//!   formed but not up, for [`WatchdogConfig::not_ready`].
//!
//! It never judges during [`WatchdogConfig::grace`] after the start, a
//! reset or a hold, nor while the backend reports a hold (an NCP firmware
//! update, a trial image, a backup or restore, the NCP's lines taken by an
//! updater, see [`NcpLine::busy`]) or [`Health::Exempt`] (an incompatible
//! NCP, a stopped backend: `hub rom`). Resets back off: the first comes at
//! once, then at least [`WatchdogConfig::backoff_min`] apart, doubling up
//! to [`WatchdogConfig::backoff_max`], the highest rate; an NCP healthy for
//! [`WatchdogConfig::stable`] after its last reset starts from the minimum
//! again.

use std::fmt;
use std::io;
use std::sync::Mutex;
use std::time::Duration;

/// Thresholds. The defaults are conservative: a healthy NCP answers every
/// request within milliseconds, so they fire only after minutes without
/// any answer, and reset at most once an hour in the long run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchdogConfig {
    /// Requests in a row the NCP did not answer (default 5: with the
    /// backends' 10 s command timeout, ≥ 50 s without an answer).
    pub timeouts: u32,
    /// The first and the last of [`timeouts`](Self::timeouts) at most this
    /// far apart (default 2 min).
    pub timeout_window: Duration,
    /// A keepalive after this long without an answer while the session is
    /// ready (default 1 min).
    pub probe_every: Duration,
    /// How long a keepalive waits for its answer (default 10 s).
    pub probe_timeout: Duration,
    /// Keepalives in a row without an answer (default 3: about 3 min).
    pub probe_misses: u32,
    /// The session not ready, or the hub's network formed but not up, for
    /// this long (default 5 min).
    pub not_ready: Duration,
    /// Nothing is judged for this long after the start, a reset or the end
    /// of a hold (default 2 min: the NCP boots, the session resumes).
    pub grace: Duration,
    /// The wait after the first reset before another (default 5 min); it
    /// doubles with every reset.
    pub backoff_min: Duration,
    /// The longest wait between resets: the highest rate (default 1 h).
    pub backoff_max: Duration,
    /// Healthy this long after its last reset, the backoff starts from
    /// [`backoff_min`](Self::backoff_min) again (default 1 h).
    pub stable: Duration,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            timeouts: 5,
            timeout_window: Duration::from_secs(120),
            probe_every: Duration::from_secs(60),
            probe_timeout: Duration::from_secs(10),
            probe_misses: 3,
            not_ready: Duration::from_secs(300),
            grace: Duration::from_secs(120),
            backoff_min: Duration::from_secs(300),
            backoff_max: Duration::from_secs(3600),
            stable: Duration::from_secs(3600),
        }
    }
}

/// Why the watchdog reset the NCP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stuck {
    /// Requests in a row without an answer.
    Timeouts,
    /// Keepalives in a row without an answer.
    Keepalive,
    /// The session or the hub's network not ready for too long.
    NotReady,
}

impl Stuck {
    /// The API's name (`network/diagnostics`, the network log).
    pub fn as_str(self) -> &'static str {
        match self {
            Stuck::Timeouts => "timeouts",
            Stuck::Keepalive => "keepalive",
            Stuck::NotReady => "not_ready",
        }
    }
}

impl fmt::Display for Stuck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Stuck::Timeouts => "requests in a row without an answer",
            Stuck::Keepalive => "keepalives in a row without an answer",
            Stuck::NotReady => "the session or the network not ready for too long",
        })
    }
}

/// What the backend sees now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    /// The session is ready (and the hub's network up, when it has one).
    Ready,
    /// No session, a session not ready yet, or the hub's network formed
    /// but not up.
    NotReady,
    /// Nothing to judge: an incompatible NCP, a stopped backend.
    Exempt,
}

/// What the backend does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing.
    Ok,
    /// Send a keepalive, then [`Watchdog::probed`].
    Probe,
    /// Reset the NCP, then [`Watchdog::reset_done`].
    Reset(Stuck),
}

/// The watchdog as `network/diagnostics` shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WatchdogReport {
    /// NCP resets it made.
    pub resets: u32,
    /// The reason of the last one.
    pub last_reason: Option<Stuck>,
    /// Seconds since the last one.
    pub last_reset_s: Option<u64>,
    /// Seconds until it may reset again (the backoff; 0: now).
    pub backoff_s: u64,
    /// Why it judges nothing now (`ncp update`, `restore`, …).
    pub held: Option<&'static str>,
    /// Requests in a row without an answer.
    pub timeouts: u32,
    /// Keepalives in a row without an answer.
    pub probe_misses: u32,
    /// Keepalives sent.
    pub probes: u32,
    /// Seconds the session or the network has not been ready.
    pub not_ready_s: Option<u64>,
    /// Stuck episodes it found while the backoff held a reset back.
    pub deferred: u32,
    /// Resets that failed (the line or the request).
    pub failed: u32,
    /// The board has a reset line (else the backend's soft reset).
    pub reset_line: bool,
}

/// The decision state ([module docs](self)).
#[derive(Debug, Clone)]
pub struct Watchdog {
    cfg: WatchdogConfig,
    /// No verdict but [`Verdict::Probe`] before this.
    judge_from: u64,
    timeouts: u32,
    first_timeout: u64,
    misses: u32,
    last_answer: u64,
    last_probe: u64,
    ready: bool,
    not_ready_since: Option<u64>,
    next_reset: u64,
    backoff: u64,
    last_reset: Option<(u64, Stuck)>,
    /// A stuck condition the backoff holds back now.
    waiting: bool,
    held: Option<&'static str>,
    resets: u32,
    probes: u32,
    deferred: u32,
    failed: u32,
}

fn ms(d: Duration) -> u64 {
    d.as_millis() as u64
}

impl Watchdog {
    /// Started at `now`: judges from `now` + grace.
    pub fn new(cfg: WatchdogConfig, now: u64) -> Self {
        let backoff = ms(cfg.backoff_min);
        Self {
            judge_from: now + ms(cfg.grace),
            timeouts: 0,
            first_timeout: 0,
            misses: 0,
            last_answer: now,
            last_probe: now,
            ready: false,
            not_ready_since: None,
            next_reset: 0,
            backoff,
            last_reset: None,
            waiting: false,
            held: None,
            resets: 0,
            probes: 0,
            deferred: 0,
            failed: 0,
            cfg,
        }
    }

    /// The thresholds.
    pub fn config(&self) -> &WatchdogConfig {
        &self.cfg
    }

    /// The NCP answered a request.
    pub fn answered(&mut self, now: u64) {
        self.timeouts = 0;
        self.misses = 0;
        self.last_answer = now;
    }

    /// The NCP did not answer a request.
    pub fn timed_out(&mut self, now: u64) {
        if self.timeouts == 0
            || now.saturating_sub(self.first_timeout) > ms(self.cfg.timeout_window)
        {
            self.timeouts = 1;
            self.first_timeout = now;
        } else {
            self.timeouts += 1;
        }
    }

    /// The outcome of a keepalive: `answered` (any answer, an error status
    /// too) or not.
    pub fn probed(&mut self, now: u64, answered: bool) {
        if answered {
            self.answered(now);
        } else {
            self.misses += 1;
        }
    }

    /// What the backend sees now.
    pub fn observe(&mut self, now: u64, health: Health) {
        self.ready = health == Health::Ready;
        match health {
            Health::Ready => self.not_ready_since = None,
            Health::NotReady => {
                self.not_ready_since.get_or_insert(now);
            }
            Health::Exempt => self.clear(now),
        }
    }

    fn clear(&mut self, now: u64) {
        self.timeouts = 0;
        self.misses = 0;
        self.not_ready_since = None;
        self.last_answer = now;
        self.waiting = false;
    }

    /// The verdict at `now`; `held`: why nothing may be judged now (the
    /// backend's holds), which also restarts the grace once it ends.
    pub fn poll(&mut self, now: u64, held: Option<&'static str>) -> Verdict {
        if held.is_some() {
            self.held = held;
            self.clear(now);
            self.judge_from = self.judge_from.max(now + ms(self.cfg.grace));
            return Verdict::Ok;
        }
        self.held = None;
        if now >= self.judge_from {
            let not_ready = self
                .not_ready_since
                .is_some_and(|t| now.saturating_sub(t) >= ms(self.cfg.not_ready));
            let stuck = if self.timeouts >= self.cfg.timeouts.max(1) {
                Some(Stuck::Timeouts)
            } else if self.misses >= self.cfg.probe_misses.max(1) {
                Some(Stuck::Keepalive)
            } else if not_ready {
                Some(Stuck::NotReady)
            } else {
                None
            };
            match stuck {
                Some(why) if now >= self.next_reset => return Verdict::Reset(why),
                Some(_) => {
                    if !self.waiting {
                        self.deferred += 1;
                    }
                    self.waiting = true;
                }
                None => {
                    self.waiting = false;
                    let healthy =
                        self.timeouts == 0 && self.misses == 0 && self.not_ready_since.is_none();
                    if healthy
                        && self
                            .last_reset
                            .is_some_and(|(t, _)| now.saturating_sub(t) >= ms(self.cfg.stable))
                    {
                        self.backoff = ms(self.cfg.backoff_min);
                    }
                }
            }
        }
        let quiet = now.saturating_sub(self.last_answer.max(self.last_probe));
        if self.ready && quiet >= ms(self.cfg.probe_every) {
            self.last_probe = now;
            self.probes += 1;
            return Verdict::Probe;
        }
        Verdict::Ok
    }

    /// The backend reset the NCP for `why` (`ok`: the line or request
    /// went through). The next reset waits for the backoff.
    pub fn reset_done(&mut self, now: u64, why: Stuck, ok: bool) {
        self.resets += 1;
        if !ok {
            self.failed += 1;
        }
        self.last_reset = Some((now, why));
        self.next_reset = now + self.backoff;
        self.backoff = (self.backoff * 2).clamp(1, ms(self.cfg.backoff_max).max(1));
        self.clear(now);
        self.last_probe = now;
        self.judge_from = now + ms(self.cfg.grace);
    }

    /// The report at `now` (`reset_line`: false, the backend sets it).
    pub fn report(&self, now: u64) -> WatchdogReport {
        WatchdogReport {
            resets: self.resets,
            last_reason: self.last_reset.map(|(_, w)| w),
            last_reset_s: self.last_reset.map(|(t, _)| now.saturating_sub(t) / 1000),
            backoff_s: self.next_reset.saturating_sub(now).div_ceil(1000),
            held: self.held,
            timeouts: self.timeouts,
            probe_misses: self.misses,
            probes: self.probes,
            not_ready_s: self.not_ready_since.map(|t| now.saturating_sub(t) / 1000),
            deferred: self.deferred,
            failed: self.failed,
            reset_line: false,
        }
    }
}

/// Operations during which the watchdog judges nothing (a backup, a
/// restore, a network reset or formation), shared by a backend and its
/// callers: [`hold`](Self::hold) while one runs.
#[derive(Debug, Default)]
pub struct Holds(Mutex<Vec<&'static str>>);

impl Holds {
    /// Holds the watchdog for `why` until the guard is dropped.
    pub fn hold(&self, why: &'static str) -> Hold<'_> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).push(why);
        Hold(self, why)
    }

    /// The latest hold, if any.
    pub fn current(&self) -> Option<&'static str> {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .last()
            .copied()
    }
}

/// A hold of [`Holds::hold`].
#[derive(Debug)]
pub struct Hold<'a>(&'a Holds, &'static str);

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        let mut v = self.0.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(i) = v.iter().rposition(|w| *w == self.1) {
            v.remove(i);
        }
    }
}

/// A board's reset line to the NCP, for backends without a control of
/// their own (EZSP; ZRHP has `hub_ncp::transport::NcpControl`).
pub trait NcpLine: Send + Sync + fmt::Debug {
    /// Resets the NCP into its application.
    fn reset(&self) -> io::Result<()>;

    /// Why the NCP's lines or UART are not the backend's now (an NCP
    /// updater has them, the NCP waits in its bootloader): the watchdog
    /// holds meanwhile. `None`: they are.
    fn busy(&self) -> Option<&'static str> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> WatchdogConfig {
        WatchdogConfig {
            timeouts: 3,
            timeout_window: Duration::from_secs(60),
            probe_every: Duration::from_secs(10),
            probe_timeout: Duration::from_secs(1),
            probe_misses: 2,
            not_ready: Duration::from_secs(100),
            grace: Duration::from_secs(20),
            backoff_min: Duration::from_secs(300),
            backoff_max: Duration::from_secs(1200),
            stable: Duration::from_secs(3600),
        }
    }

    /// Runs `w` from `from` to `to` (1 s ticks) with `health`; keepalives
    /// answered when `answers`. The resets it asked for.
    fn run(
        w: &mut Watchdog,
        from: u64,
        to: u64,
        health: Health,
        answers: bool,
    ) -> Vec<(u64, Stuck)> {
        let mut resets = Vec::new();
        let mut t = from;
        while t < to {
            w.observe(t, health);
            match w.poll(t, None) {
                Verdict::Ok => {}
                Verdict::Probe => {
                    if !answers {
                        w.timed_out(t + 1000);
                    }
                    w.probed(t + 1000, answers);
                }
                Verdict::Reset(why) => {
                    resets.push((t, why));
                    w.reset_done(t, why, true);
                }
            }
            t += 1000;
        }
        resets
    }

    #[test]
    fn a_quiet_healthy_ncp_is_probed_and_never_reset() {
        let mut w = Watchdog::new(cfg(), 0);
        assert!(run(&mut w, 0, 24 * 3_600_000, Health::Ready, true).is_empty());
        let r = w.report(24 * 3_600_000);
        assert!(r.probes > 7000, "{r:?}");
        assert_eq!(
            (r.resets, r.probe_misses, r.timeouts, r.deferred),
            (0, 0, 0, 0)
        );
    }

    #[test]
    fn a_silent_ncp_is_reset_then_backs_off_up_to_the_highest_rate() {
        let mut w = Watchdog::new(cfg(), 0);
        let resets = run(&mut w, 0, 4 * 3_600_000, Health::Ready, false);
        // Keepalives at 10 s and 20 s (one in the grace) missed.
        assert_eq!(resets[0], (21_000, Stuck::Keepalive));
        let gaps: Vec<u64> = resets
            .windows(2)
            .map(|p| (p[1].0 - p[0].0) / 1000)
            .collect();
        assert_eq!(&gaps[..4], [300, 600, 1200, 1200]);
        assert!(gaps.iter().all(|g| *g >= 300 && *g <= 1200), "{gaps:?}");
        let r = w.report(4 * 3_600_000);
        assert_eq!(r.resets as usize, resets.len());
        assert!(r.last_reason.is_some() && r.deferred >= 3, "{r:?}");
    }

    #[test]
    fn timeouts_in_a_row_within_the_window_reset() {
        let mut w = Watchdog::new(cfg(), 0);
        w.observe(30_000, Health::Ready);
        w.timed_out(30_000);
        w.timed_out(40_000);
        w.answered(41_000);
        w.timed_out(50_000);
        w.timed_out(60_000);
        let v = w.poll(61_000, None);
        assert!(!matches!(v, Verdict::Reset(_)), "an answer between them");
        // Spread out: the window starts again.
        w.timed_out(200_000);
        assert_eq!(w.report(200_000).timeouts, 1);
        w.timed_out(210_000);
        w.timed_out(220_000);
        assert_eq!(w.poll(221_000, None), Verdict::Reset(Stuck::Timeouts));
    }

    #[test]
    fn not_ready_too_long_resets_and_exempt_never() {
        let mut w = Watchdog::new(cfg(), 0);
        let resets = run(&mut w, 0, 101_000, Health::NotReady, true);
        assert_eq!(resets, [(100_000, Stuck::NotReady)]);
        let mut w = Watchdog::new(cfg(), 0);
        assert!(run(&mut w, 0, 3_600_000, Health::Exempt, false).is_empty());
    }

    #[test]
    fn nothing_is_judged_during_a_hold_and_its_grace() {
        let mut w = Watchdog::new(cfg(), 0);
        let mut t = 0;
        while t < 600_000 {
            w.observe(t, Health::NotReady);
            assert_eq!(w.poll(t, Some("restore")), Verdict::Ok);
            t += 1000;
        }
        assert_eq!(w.report(t).held, Some("restore"));
        // Not ready since the hold ended: 100 s, not at once.
        let resets = run(&mut w, t, t + 200_000, Health::NotReady, true);
        assert_eq!(resets, [(t + 100_000, Stuck::NotReady)]);
        assert_eq!(w.report(t).held, None);
    }

    #[test]
    fn a_stable_ncp_starts_the_backoff_again() {
        let mut w = Watchdog::new(cfg(), 0);
        let first = run(&mut w, 0, 2_000_000, Health::Ready, false);
        assert!(first.len() >= 3);
        let healthy_until = 2_000_000 + 3_700_000;
        assert!(run(&mut w, 2_000_000, healthy_until, Health::Ready, true).is_empty());
        let again = run(
            &mut w,
            healthy_until,
            healthy_until + 400_000,
            Health::Ready,
            false,
        );
        assert_eq!(again.len(), 2);
        assert_eq!((again[1].0 - again[0].0) / 1000, 300);
    }

    #[test]
    fn holds_nest() {
        let h = Holds::default();
        assert_eq!(h.current(), None);
        let a = h.hold("backup");
        {
            let _b = h.hold("restore");
            assert_eq!(h.current(), Some("restore"));
        }
        assert_eq!(h.current(), Some("backup"));
        drop(a);
        assert_eq!(h.current(), None);
    }
}
