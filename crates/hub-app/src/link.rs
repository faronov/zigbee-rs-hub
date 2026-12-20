//! The hub's link button (`hub/link/start`, API 1.12; `hub_core::link`):
//! the firmware's button thread (or its console's `link confirm`) presses
//! it, the app thread answers the client that waits with the API token.
//!
//! The request comes before `auth` on a WebSocket session the firmware
//! accepted from the LAN (the ESP hubs close any session through the open
//! setup access point before `auth_required`); `auth_required` announces
//! the button (`link`: `press`, `window_s`). A hub without one (Linux)
//! answers `unsupported`.

use std::sync::Mutex;
use std::time::Instant;

use hub_core::link::{Link, Outcome, Press, Start};
use hub_devices::api::SessionId;
use hub_devices::json;
use serde_json::Value as J;

/// The link button (module docs), shared by the firmware and the app
/// (`AppConfig::link`).
#[derive(Debug)]
pub struct LinkButton {
    t0: Instant,
    /// How to press it, as the client shows it.
    press: &'static str,
    link: Mutex<Link<SessionId>>,
}

impl LinkButton {
    /// A link button pressed as `press` says (`hold the hub's button for
    /// 3–10 s`); a request waits `hub_core::link::WINDOW_MS`.
    pub fn new(press: &'static str) -> Self {
        Self::with_window(press, hub_core::link::WINDOW_MS)
    }

    /// The same with requests waiting `window_ms`.
    pub fn with_window(press: &'static str, window_ms: u64) -> Self {
        Self { t0: Instant::now(), press, link: Mutex::new(Link::new(window_ms)) }
    }

    fn now(&self) -> u64 {
        self.t0.elapsed().as_millis() as u64
    }

    /// The hold, released `held_ms` after it began (the button held 3–10 s;
    /// 0 for the console's `link confirm`): grants the waiting request (the
    /// app answers it within a second).
    pub fn press(&self, held_ms: u64) -> Press {
        self.link.lock().unwrap().press(self.now(), held_ms)
    }

    /// The hold came while the setup page's change waited too: neither
    /// counts (`hub_core::link::Link::void`).
    pub fn void(&self) {
        self.link.lock().unwrap().void(self.now());
    }

    /// Whether a request waits or two voided each other (a hold then is
    /// the link button's too: `hub_core::link::Link::active`).
    pub fn active(&self) -> bool {
        self.link.lock().unwrap().active(self.now())
    }

    /// Whether a request waits (the LED shows it while the button is held).
    pub fn waiting(&self) -> bool {
        self.link.lock().unwrap().waiting(self.now())
    }

    /// `auth_required`'s `link`.
    pub(crate) fn info(&self) -> J {
        let l = self.link.lock().unwrap();
        json!({"press": self.press, "window_s": l.window_ms() / 1000})
    }

    /// Session `sid` asks: first the request that ended before (to answer),
    /// then what this one got.
    pub(crate) fn start(&self, sid: SessionId) -> (Option<(SessionId, Outcome)>, Start<SessionId>) {
        let now = self.now();
        let mut l = self.link.lock().unwrap();
        let ended = l.ended(now);
        (ended, l.start(now, sid))
    }

    /// The request that ended since (granted, timed out, voided).
    pub(crate) fn ended(&self) -> Option<(SessionId, Outcome)> {
        self.link.lock().unwrap().ended(self.now())
    }

    /// Session `sid` went away.
    pub(crate) fn cancel(&self, sid: SessionId) {
        self.link.lock().unwrap().cancel(sid);
    }
}
