//! The hub's link button (`hub/link/start`, API 1.12;
//! docs/device-support.md 14.6): a client on the LAN without the API token
//! (the web UI's login, Home Assistant's config flow) asks for it, and gets
//! it once someone at the hub holds its button for 3–10 s
//! ([`crate::setup::gesture`], the setup page's confirmation; a short press
//! stays permit join) within [`WINDOW_MS`]: physical presence instead of
//! the USB console's `token`, as a Hue bridge's link button. The firmware
//! takes requests only from the LAN: never through the open setup access
//! point, whose clients cannot reach the API at all.
//!
//! **Who may ask** ([`may_link`]): only a client on a subnet of one of the
//! hub's interfaces, whatever it sends (a routed client could send any
//! `Origin`); and, as a WebSocket is not subject to CORS (any page a
//! browser on the LAN loads, or one that rebinds its name to the hub's
//! address, could open the API and ask), a browser only when its `Origin`
//! is the hub itself (its address on that connection, `<host>`,
//! `<host>.local`): the hub's own page. A client without `Origin` (Home
//! Assistant, scripts) on the hub's subnet may ask. The cost: a client on
//! another subnet (Home Assistant or a browser on another VLAN) reads the
//! token on the console or in the web UI.
//!
//! One link waits at a time, and one hold answers it ([`Link::press`]):
//! one token per press. As with the setup page ([`crate::setup::Proof`]),
//! only a link that waited when the hold **began** counts (one asked for
//! during the hold is voided), and a second client asking while one waits
//! voids both for the rest of a window ([`Start::Conflict`]): a stranger on
//! the LAN can only cancel the owner's request, never take the token the
//! owner holds the button for (the owner's page shows the conflict).

/// A link waits this long for the hold (and two requests void every link
/// for this long).
pub const WINDOW_MS: u64 = 60_000;

/// What a request for a link got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start<S> {
    /// It waits for the hold, `left_ms` at most.
    Waiting { left_ms: u64 },
    /// The same client waits already (its first request stays).
    Busy,
    /// Another client's link waited (`voided`: it ends too) or two did
    /// within the window: none counts for `retry_ms`.
    Conflict { voided: Option<S>, retry_ms: u64 },
}

/// How a waiting link ended ([`Link::ended`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// A hold answered it: the client gets the token.
    Granted,
    /// Its window passed.
    TimedOut,
    /// It was asked for during the hold: voided, not granted.
    Voided,
}

/// What a hold did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// It granted the waiting link (its client gets the token once the API
    /// takes [`Link::ended`]).
    Granted,
    /// The link waiting was asked for after the hold began: voided.
    Voided,
    /// Nothing waited (or two requests voided each other).
    Nothing,
}

/// The link button's state (module docs); `S` is the API session.
#[derive(Debug, Clone)]
pub struct Link<S> {
    window_ms: u64,
    /// The waiting link and when it was asked for.
    pending: Option<(S, u64)>,
    /// A link that ended and its client not answered yet.
    ended: Option<(S, Outcome)>,
    /// Two requests in one window: every link void until.
    void_until: Option<u64>,
}

impl<S> Default for Link<S> {
    fn default() -> Self {
        Self::new(WINDOW_MS)
    }
}

impl<S> Link<S> {
    /// A link button whose links wait `window_ms` ([`WINDOW_MS`]).
    pub const fn new(window_ms: u64) -> Self {
        Self { window_ms, pending: None, ended: None, void_until: None }
    }
}

impl<S: Copy + PartialEq> Link<S> {
    /// How long a link waits.
    pub fn window_ms(&self) -> u64 {
        self.window_ms
    }

    /// A waiting link whose window passed ends as [`Outcome::TimedOut`]
    /// (once the last ended one was taken: none is lost).
    fn expire(&mut self, now_ms: u64) {
        if self.void_until.is_some_and(|t| now_ms >= t) {
            self.void_until = None;
        }
        if self.ended.is_none()
            && let Some((s, asked)) = self.pending
            && now_ms >= asked + self.window_ms
        {
            self.pending = None;
            self.ended = Some((s, Outcome::TimedOut));
        }
    }

    /// `who` asks for the token (the API).
    pub fn start(&mut self, now_ms: u64, who: S) -> Start<S> {
        self.expire(now_ms);
        if let Some(t) = self.void_until {
            return Start::Conflict { voided: None, retry_ms: t - now_ms };
        }
        match self.pending {
            Some((s, _)) if s == who => Start::Busy,
            Some((s, _)) => {
                self.pending = None;
                self.void_until = Some(now_ms + self.window_ms);
                Start::Conflict { voided: Some(s), retry_ms: self.window_ms }
            }
            // A timed-out link not answered yet still holds the button.
            None if self.ended.is_some() => Start::Conflict { voided: None, retry_ms: 1000 },
            None => {
                self.pending = Some((who, now_ms));
                Start::Waiting { left_ms: self.window_ms }
            }
        }
    }

    /// The hold, released `held_ms` after it began (the button held 3–10 s;
    /// 0 for the console's `link confirm`): grants the waiting link if it
    /// waited when the hold began, voids one asked for during the hold.
    pub fn press(&mut self, now_ms: u64, held_ms: u64) -> Press {
        self.expire(now_ms);
        if self.void_until.is_some() || self.ended.is_some() {
            return Press::Nothing;
        }
        let Some((s, asked)) = self.pending.take() else { return Press::Nothing };
        if asked > now_ms.saturating_sub(held_ms) {
            self.void_until = Some(now_ms + self.window_ms);
            self.ended = Some((s, Outcome::Voided));
            return Press::Voided;
        }
        self.ended = Some((s, Outcome::Granted));
        Press::Granted
    }

    /// The hold came while the setup page's change waited too (the
    /// firmware's choice: a hold confirms one request, and the owner may be
    /// at either): neither counts. The waiting link ends voided and none
    /// counts for a window.
    pub fn void(&mut self, now_ms: u64) {
        self.expire(now_ms);
        if let Some((s, _)) = self.pending.take() {
            self.ended = Some((s, Outcome::Voided));
        }
        self.void_until = Some(now_ms + self.window_ms);
    }

    /// Whether a link waits, or two requests voided each other: a hold
    /// then is for the link button too (the firmware voids a setup page's
    /// change that waits for the same hold).
    pub fn active(&mut self, now_ms: u64) -> bool {
        self.expire(now_ms);
        self.pending.is_some() || self.void_until.is_some()
    }

    /// Whether a link waits for the hold (the LED shows it while the button
    /// is held).
    pub fn waiting(&mut self, now_ms: u64) -> bool {
        self.expire(now_ms);
        self.pending.is_some()
    }

    /// The link that ended since (a hold granted it, its window passed, or
    /// the hold voided it): whose, and how. The API takes it each second.
    pub fn ended(&mut self, now_ms: u64) -> Option<(S, Outcome)> {
        let e = self.ended.take();
        self.expire(now_ms);
        e.or_else(|| self.ended.take())
    }

    /// `who` went away: its link ends unanswered.
    pub fn cancel(&mut self, who: S) {
        if self.pending.is_some_and(|(s, _)| s == who) {
            self.pending = None;
        }
        if self.ended.is_some_and(|(s, _)| s == who) {
            self.ended = None;
        }
    }

    /// Ms left of the waiting link (`who`'s).
    pub fn left_ms(&self, now_ms: u64, who: S) -> Option<u64> {
        let (s, asked) = self.pending?;
        (s == who).then(|| (asked + self.window_ms).saturating_sub(now_ms))
    }
}

/// Whether a WebSocket session may ask for the token (module docs):
/// `origin`, its handshake's `Origin` header; `local_ip`, the hub's
/// address the connection came to; `host`, the hub's host label;
/// `peer_on_lan`, whether the client's address is on a subnet of one of
/// the hub's interfaces, required in every case. An `Origin`, when there is
/// one, must be `http://` and name the hub (port 80 or none); `null` and
/// anything else are refused.
pub fn may_link(origin: Option<&str>, local_ip: [u8; 4], host: Option<&str>, peer_on_lan: bool) -> bool {
    if !peer_on_lan {
        return false;
    }
    let Some(origin) = origin else { return true };
    let Some(rest) = origin.get(..7).filter(|s| s.eq_ignore_ascii_case("http://")).map(|_| &origin[7..]) else { return false };
    let (name, port) = rest.split_once(':').unwrap_or((rest, "80"));
    if port != "80" || name.is_empty() || name.contains(['/', '@', '?', '#']) {
        return false;
    }
    let name = name.strip_suffix('.').unwrap_or(name);
    let mut ip = [0u8; 4];
    let mut parts = name.split('.');
    let literal = ip.iter_mut().all(|b| parts.next().and_then(|p| p.parse().ok()).map(|v| *b = v).is_some()) && parts.next().is_none();
    if literal {
        return ip == local_ip;
    }
    let Some(host) = host.filter(|h| !h.is_empty()) else { return false };
    let label = match name.len().checked_sub(6).filter(|&i| name.is_char_boundary(i) && name[i..].eq_ignore_ascii_case(".local")) {
        Some(i) => &name[..i],
        None => name,
    };
    label.eq_ignore_ascii_case(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1000;

    /// Only from the hub's subnets, whatever the `Origin` (a routed client
    /// can send the hub's); there the hub's own page (by address or name)
    /// may ask, another page in a browser may not (no CORS for WebSockets),
    /// nor a name that rebinds to the hub; a client without `Origin` may.
    #[test]
    fn only_the_hubs_own_page_or_a_client_on_its_subnet_may_ask() {
        const IP: [u8; 4] = [192, 168, 1, 50];
        const HOST: Option<&str> = Some("zrh-avatto-gw90-ab0c");
        for origin in [
            "http://192.168.1.50",
            "http://192.168.1.50:80",
            "HTTP://192.168.1.50",
            "http://zrh-avatto-gw90-ab0c.local",
            "http://ZRH-Avatto-GW90-AB0C.local.",
            "http://zrh-avatto-gw90-ab0c",
            "http://zrh-avatto-gw90-ab0c.LOCAL:80",
        ] {
            assert!(may_link(Some(origin), IP, HOST, true), "{origin}");
            assert!(!may_link(Some(origin), IP, HOST, false), "{origin} from another subnet");
        }
        for origin in [
            "http://192.168.1.51",
            "http://192.168.1.50:8080",
            "https://192.168.1.50",
            "http://evil.example",
            "http://zrh-avatto-gw90-ab0c.evil.example",
            "http://zrh-avatto-gw90-ab0c.local.evil.example",
            "http://zrh-avatto-gw90-ffff.local",
            "http://192.168.1.50.nip.io",
            "http://1.2.3.4.5",
            "http://user@192.168.1.50",
            "null",
            "",
            "http://",
            "file://",
        ] {
            assert!(!may_link(Some(origin), IP, HOST, true), "{origin}");
        }
        assert!(!may_link(Some("http://zrh-avatto-gw90-ab0c.local"), IP, None, true), "no host name yet");
        // Home Assistant, a script: no Origin, on a subnet of the hub's.
        assert!(may_link(None, IP, HOST, true));
        assert!(!may_link(None, IP, HOST, false), "routed from another subnet");
    }

    #[test]
    fn a_hold_gives_the_waiting_client_the_token_once() {
        let mut l = Link::default();
        assert_eq!(l.press(0, 5 * S), Press::Nothing, "nothing waits");
        assert_eq!(l.start(S, 7u64), Start::Waiting { left_ms: WINDOW_MS });
        assert!(l.waiting(2 * S));
        assert_eq!(l.left_ms(11 * S, 7), Some(50 * S));
        assert_eq!(l.left_ms(11 * S, 8), None);
        // The same client again: its first request stays.
        assert_eq!(l.start(3 * S, 7), Start::Busy);
        // Held from 4 s to 9 s.
        assert_eq!(l.press(9 * S, 5 * S), Press::Granted);
        assert!(!l.waiting(9 * S));
        assert_eq!(l.ended(10 * S), Some((7, Outcome::Granted)));
        assert_eq!(l.ended(10 * S), None);
        // One press, one token: another hold grants nothing.
        assert_eq!(l.press(20 * S, 4 * S), Press::Nothing);
        // The console's `link confirm` (no hold) grants a link that waits.
        l.start(30 * S, 8);
        assert_eq!(l.press(31 * S, 0), Press::Granted);
        assert_eq!(l.ended(31 * S), Some((8, Outcome::Granted)));
    }

    #[test]
    fn a_link_waits_one_window() {
        let mut l = Link::new(10 * S);
        l.start(0, 1u64);
        assert_eq!(l.ended(9 * S), None);
        assert!(l.waiting(9 * S));
        assert!(!l.waiting(10 * S));
        assert_eq!(l.press(11 * S, 4 * S), Press::Nothing, "too late");
        assert_eq!(l.ended(11 * S), Some((1, Outcome::TimedOut)));
        // A new request then waits again.
        assert_eq!(l.start(12 * S, 2), Start::Waiting { left_ms: 10 * S });
        // Ended before the next one asks: answered first, nothing lost.
        let mut l = Link::new(10 * S);
        l.start(0, 1u64);
        assert_eq!(l.start(15 * S, 2), Start::Conflict { voided: None, retry_ms: 1000 });
        assert_eq!(l.ended(15 * S), Some((1, Outcome::TimedOut)));
        assert_eq!(l.start(15 * S, 2), Start::Waiting { left_ms: 10 * S });
    }

    /// Only one link waits: a second client asking voids both for a
    /// window, so a stranger on the LAN can only cancel the owner's link.
    #[test]
    fn a_second_client_voids_both() {
        for (first, second) in [(1u64, 2u64), (2, 1)] {
            let mut l = Link::default();
            l.start(0, first);
            assert_eq!(l.start(S, second), Start::Conflict { voided: Some(first), retry_ms: WINDOW_MS });
            assert_eq!(l.press(5 * S, 4 * S), Press::Nothing, "a hold grants nothing during the conflict");
            assert!(l.active(5 * S) && !l.waiting(5 * S));
            assert_eq!(l.start(10 * S, first), Start::Conflict { voided: None, retry_ms: WINDOW_MS - 9 * S });
            assert!(!l.waiting(10 * S));
            assert_eq!(l.ended(10 * S), None);
            // The window passed: a link waits again.
            assert_eq!(l.start(S + WINDOW_MS, first), Start::Waiting { left_ms: WINDOW_MS });
        }
    }

    /// The owner holds from 2 s to 7 s; a link asked for at 3 s (during the
    /// hold) is not the one the owner holds the button for: voided.
    #[test]
    fn a_link_asked_for_during_the_hold_is_voided() {
        let mut l = Link::default();
        l.start(3 * S, 1u64);
        assert_eq!(l.press(7 * S, 5 * S), Press::Voided);
        assert_eq!(l.ended(7 * S), Some((1, Outcome::Voided)));
        assert!(matches!(l.start(8 * S, 1), Start::Conflict { voided: None, .. }));
    }

    /// A hold while a setup page's change waited too: the firmware voids
    /// both.
    #[test]
    fn a_hold_for_two_requests_voids_the_link() {
        let mut l = Link::default();
        l.start(0, 1u64);
        l.void(5 * S);
        assert_eq!(l.ended(5 * S), Some((1, Outcome::Voided)));
        assert!(matches!(l.start(6 * S, 1), Start::Conflict { voided: None, .. }));
        assert_eq!(l.start(5 * S + WINDOW_MS, 1), Start::Waiting { left_ms: WINDOW_MS });
    }

    #[test]
    fn a_client_that_went_away_gets_nothing() {
        let mut l = Link::default();
        l.start(0, 1u64);
        l.cancel(1);
        assert_eq!(l.press(5 * S, 4 * S), Press::Nothing);
        assert_eq!(l.ended(5 * S), None);
        // Granted, then gone before the API answered: dropped.
        l.start(6 * S, 2);
        assert_eq!(l.press(10 * S, 3 * S), Press::Granted);
        l.cancel(2);
        assert_eq!(l.ended(10 * S), None);
    }
}
