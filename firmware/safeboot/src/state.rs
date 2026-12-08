//! What the updater is doing, for its page, `GET /status` and the idle exit.

use std::sync::Mutex;

use hub_update::handoff::{App, AppState, Good, Kind, Plan, Request};
use hub_update::json::quote;

/// Where the updater is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Nothing running.
    Idle,
    /// Waiting for an image.
    Waiting,
    /// Looking up the release (manifest, signature).
    Checking,
    /// An install attempt failed; the next starts in a minute unless an
    /// upload, a boot or another install takes over.
    Retrying,
    /// Writing an image into the app slot.
    Writing,
    /// The image is written and checked; booting it.
    Rebooting,
    /// The last install failed (see the message).
    Failed,
}

impl Phase {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Waiting => "waiting",
            Phase::Checking => "checking",
            Phase::Retrying => "retrying",
            Phase::Writing => "writing",
            Phase::Rebooting => "rebooting",
            Phase::Failed => "failed",
        }
    }
}

/// The updater's state.
pub struct State {
    /// The release manifest's board id of the hub's image here.
    pub board: String,
    /// The app slot at the start.
    pub app: App,
    /// The hub's request.
    pub request: Option<Request>,
    /// The last good release.
    pub good: Option<Good>,
    /// What it set out to do.
    pub plan: Plan,
    /// Now.
    pub phase: Phase,
    /// About the phase (an error for `failed`).
    pub message: String,
    /// Bytes written of `total`.
    pub done: u32,
    /// Size of the image being written.
    pub total: u32,
    /// The release being installed (`hub-v0.5.1`), if online.
    pub release: Option<String>,
    /// The release manifest's signature (`verified`, `unsigned`, `unchecked`);
    /// `unauthenticated` for an upload (nothing vouches for it).
    pub signature: Option<&'static str>,
    /// The app slot was written to (it holds no valid image until a write ends).
    pub slot_written: bool,
    /// Selecting the app slot failed (its image did not verify): the idle
    /// exit does not try again.
    pub select_failed: bool,
    /// TLS roots loaded: online installs possible (`/status` `online`).
    pub trust: bool,
    /// The hub's failed runs in a row (`sb/fails`): the idle exit waits
    /// `handoff::idle_exit_after_s` for them.
    pub fails: u8,
    /// Bumped by every install start: a retry of an older one stops.
    pub job: u32,
    /// A client acted (a request other than `GET /status`): no automatic reinstall.
    pub touched: bool,
    /// Uptime (s) of the last client request (`/status` too): the idle exit
    /// counts from it.
    pub seen_s: u64,
    /// The network: `sta <ip>`, `ap <ip>`, `none`.
    pub network: String,
}

pub static ST: Mutex<State> = Mutex::new(State::new());

impl State {
    const fn new() -> Self {
        State {
            board: String::new(),
            app: App { version: None, state: AppState::Empty },
            request: None,
            good: None,
            plan: Plan::Idle,
            phase: Phase::Idle,
            message: String::new(),
            done: 0,
            total: 0,
            release: None,
            signature: None,
            slot_written: false,
            select_failed: false,
            trust: false,
            fails: 0,
            job: 0,
            touched: false,
            seen_s: 0,
            network: String::new(),
        }
    }

    /// A new phase with its message.
    pub fn set(&mut self, phase: Phase, message: &str) {
        self.phase = phase;
        self.message = message.into();
    }

    /// An install or upload is running.
    pub fn busy(&self) -> bool {
        matches!(self.phase, Phase::Checking | Phase::Writing | Phase::Rebooting)
    }

    /// Seconds since the last client request (since the start without one).
    pub fn idle_s(&self) -> u32 {
        uptime_s().saturating_sub(self.seen_s) as u32
    }

    /// A client request: `acted` for anything but a status read.
    pub fn client(&mut self, acted: bool) {
        self.seen_s = uptime_s();
        self.touched |= acted;
    }

    /// `GET /status`.
    pub fn json(&self) -> String {
        let s = |v: &str| quote(v);
        let opt = |v: Option<&str>| v.map_or("null".into(), quote);
        let app_state = match self.app.state {
            AppState::Empty => "empty",
            AppState::Valid => "valid",
            AppState::Trial => "trial",
            AppState::Aborted => "not_confirmed",
        };
        let request = self.request.as_ref().map_or("null".into(), |r| {
            format!(
                "{{\"kind\":{},\"tag\":{},\"from\":{}}}",
                s(if r.kind == Kind::Online { "online" } else { "upload" }),
                s(&r.tag),
                s(&r.from)
            )
        });
        let plan = match &self.plan {
            Plan::Install(_) => "install",
            Plan::Reinstall(_) => "reinstall",
            Plan::Upload => "upload",
            Plan::Idle => "idle",
        };
        let can_boot = !self.slot_written && !self.select_failed && matches!(self.app.state, AppState::Valid | AppState::Aborted);
        let idle_exit = can_boot.then(|| hub_update::handoff::idle_exit_after_s(self.fails).saturating_sub(self.idle_s()));
        format!(
            "{{\"mode\":\"safeboot\",\"safeboot\":{},\"board\":{},\"app\":{{\"version\":{},\"state\":{}}},\"request\":{request},\
             \"good\":{},\"plan\":{},\"state\":{},\"message\":{},\"done\":{},\"total\":{},\"release\":{},\"signature\":{},\
             \"network\":{},\"online\":{},\"keys\":[{}],\"failed_runs\":{},\"idle_exit_s\":{},\"uptime_s\":{}}}",
            s(crate::VERSION),
            s(&self.board),
            opt(self.app.version.as_deref()),
            s(app_state),
            opt(self.good.as_ref().map(|g| g.version.as_str())),
            s(plan),
            s(self.phase.as_str()),
            s(&self.message),
            self.done,
            self.total,
            opt(self.release.as_deref()),
            opt(self.signature),
            s(&self.network),
            self.trust,
            crate::trusted_keys().iter().map(|k| s(k)).collect::<Vec<_>>().join(","),
            self.fails,
            idle_exit.map_or("null".into(), |v| v.to_string()),
            uptime_s(),
        )
    }
}

/// Seconds since the start.
pub fn uptime_s() -> u64 {
    (unsafe { esp_idf_svc::sys::esp_timer_get_time() } / 1_000_000) as u64
}
