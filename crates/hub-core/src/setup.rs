//! The setup access point (README "Setup without a network",
//! docs/lite-edition.md): when a hub with no network opens its own Wi-Fi
//! access point with a setup page ([`ApPolicy`]), and the physical proof
//! that guards what the page may do through it ([`Proof`]).
//!
//! **When.** The access point opens once no interface has had an address
//! for [`OPEN_AFTER_MS`] (no Ethernet address, no Wi-Fi credentials) or
//! [`OPEN_AFTER_CONFIGURED_MS`] (Wi-Fi credentials stored: the station had
//! its time to connect), counted from the boot, and only while the network
//! has not been up during the boot: a hub that had a network keeps its
//! radio quiet when the link drops (a restart without a network brings the
//! access point back). It closes [`LINGER_MS`] after an interface got an
//! address (the page shows the new address meanwhile), or at once when the
//! owner chose Ethernet only. Without PSRAM it never opens next to a
//! running Ethernet interface: the firmware asks only while Ethernet has no
//! address and closes it with the Wi-Fi driver when Ethernet comes back.
//!
//! **Proof.** The access point is open (no password): anyone in range may
//! join it, so the setup page alone changes nothing and never sees the API
//! token. Its changes (Wi-Fi credentials, Ethernet only) and the token's
//! display need a press of the hub's button (or `setup confirm` on its USB
//! console) after the page asked for one: the page asks
//! ([`Proof::request`]), the owner presses within [`PRESS_WINDOW_MS`]
//! ([`Proof::press`]), and that page's session may act for
//! [`GRANT_MS`] ([`Proof::granted`]). Two pages asking within one window
//! void both (whose press it was is unknown): the owner asks again.

/// No address on any interface this long after boot opens the access
/// point (no Wi-Fi credentials stored).
pub const OPEN_AFTER_MS: u64 = 30_000;
/// The same with Wi-Fi credentials stored (the station tries first).
pub const OPEN_AFTER_CONFIGURED_MS: u64 = 120_000;
/// The access point stays this long after an interface got an address.
pub const LINGER_MS: u64 = 60_000;
/// A page's request for a press waits this long.
pub const PRESS_WINDOW_MS: u64 = 120_000;
/// A press lets the page's session act this long.
pub const GRANT_MS: u64 = 600_000;

/// The network as the firmware sees it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Net {
    /// Ethernet has an address.
    pub eth_up: bool,
    /// The Wi-Fi station has an address.
    pub wifi_up: bool,
    /// Wi-Fi credentials are stored.
    pub wifi_configured: bool,
}

impl Net {
    /// Some interface has an address.
    pub fn up(&self) -> bool {
        self.eth_up || self.wifi_up
    }
}

/// What the firmware does with the access point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApAction {
    /// Nothing changes.
    Keep,
    /// Open it now.
    Open,
    /// Close it now.
    Close,
}

/// When the setup access point runs (module docs).
#[derive(Debug, Clone, Default)]
pub struct ApPolicy {
    open: bool,
    /// The owner chose Ethernet only (setting), or the image has no setup
    /// access point at all.
    off: bool,
    /// Some interface had an address during this boot.
    was_up: bool,
    /// Some interface has had an address since.
    up_since: Option<u64>,
}

impl ApPolicy {
    /// The policy at boot; `off`: never open (the owner chose Ethernet only).
    pub fn new(off: bool) -> Self {
        Self { off, ..Self::default() }
    }

    /// Whether the access point is open (as far as the policy knows).
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The owner chose Ethernet only (`true`) or let the access point open
    /// again (`false`); the next [`Self::tick`] closes it.
    pub fn set_off(&mut self, off: bool) {
        self.off = off;
    }

    /// The firmware closed it (its Wi-Fi driver stopped for Ethernet) or
    /// could not open it (no memory): the next tick may open it again.
    pub fn mark_closed(&mut self) {
        self.open = false;
    }

    /// One step, `now_ms` since boot: what to do now.
    pub fn tick(&mut self, now_ms: u64, net: Net) -> ApAction {
        if net.up() {
            self.was_up = true;
            let since = *self.up_since.get_or_insert(now_ms);
            if self.open && (self.off || now_ms.saturating_sub(since) >= LINGER_MS) {
                self.open = false;
                return ApAction::Close;
            }
            return ApAction::Keep;
        }
        self.up_since = None;
        if self.off {
            if self.open {
                self.open = false;
                return ApAction::Close;
            }
            return ApAction::Keep;
        }
        let after = if net.wifi_configured { OPEN_AFTER_CONFIGURED_MS } else { OPEN_AFTER_MS };
        if !self.open && !self.was_up && now_ms >= after {
            self.open = true;
            return ApAction::Open;
        }
        ApAction::Keep
    }
}

/// A setup page's session: random bytes the page drew.
pub type Session = [u8; 8];

/// Parses a session id (16 hex digits).
pub fn parse_session(s: &str) -> Option<Session> {
    let b = s.as_bytes();
    if b.len() != 16 {
        return None;
    }
    let mut out = [0u8; 8];
    for (i, pair) in b.chunks(2).enumerate() {
        let d = |c: u8| (c as char).to_digit(16);
        out[i] = (d(pair[0])? * 16 + d(pair[1])?) as u8;
    }
    Some(out)
}

/// Where a session stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofState {
    /// Nothing asked (or the window passed).
    None,
    /// Waiting for the press.
    Waiting,
    /// Pressed: the session may act.
    Granted,
    /// Another page asked in the same window: neither counts; ask again.
    Conflict,
}

impl ProofState {
    /// The setup page's word for it.
    pub fn as_str(self) -> &'static str {
        match self {
            ProofState::None => "none",
            ProofState::Waiting => "waiting",
            ProofState::Granted => "granted",
            ProofState::Conflict => "conflict",
        }
    }
}

/// The physical proof for the setup page (module docs).
#[derive(Debug, Clone, Default)]
pub struct Proof {
    /// The session waiting for a press, until.
    pending: Option<(Session, u64)>,
    /// The session a press granted, until.
    granted: Option<(Session, u64)>,
    /// Two sessions asked in one window: every request void until.
    void_until: Option<u64>,
}

impl Proof {
    /// The page of `s` asks for a press.
    pub fn request(&mut self, now_ms: u64, s: Session) -> ProofState {
        self.expire(now_ms);
        if self.granted.is_some_and(|(g, _)| g == s) {
            return ProofState::Granted;
        }
        if self.void_until.is_some() {
            return ProofState::Conflict;
        }
        match self.pending {
            Some((p, _)) if p != s => {
                self.pending = None;
                self.void_until = Some(now_ms + PRESS_WINDOW_MS);
                ProofState::Conflict
            }
            _ => {
                self.pending = Some((s, now_ms + PRESS_WINDOW_MS));
                ProofState::Waiting
            }
        }
    }

    /// The button pressed (or `setup confirm` on the console): grants the
    /// waiting session; true when there was one. A press during a conflict
    /// ends it (the owner asks again).
    pub fn press(&mut self, now_ms: u64) -> bool {
        self.expire(now_ms);
        if self.void_until.take().is_some() {
            return false;
        }
        match self.pending.take() {
            Some((s, _)) => {
                self.granted = Some((s, now_ms + GRANT_MS));
                true
            }
            None => false,
        }
    }

    /// Whether a page asks for a press now (the button's press goes here,
    /// not to its usual function).
    pub fn waiting(&mut self, now_ms: u64) -> bool {
        self.expire(now_ms);
        self.pending.is_some() || self.void_until.is_some()
    }

    /// Whether `s` may act now.
    pub fn granted(&mut self, now_ms: u64, s: Session) -> bool {
        self.state(now_ms, s) == ProofState::Granted
    }

    /// Where `s` stands.
    pub fn state(&mut self, now_ms: u64, s: Session) -> ProofState {
        self.expire(now_ms);
        if self.granted.is_some_and(|(g, _)| g == s) {
            ProofState::Granted
        } else if self.void_until.is_some() {
            ProofState::Conflict
        } else if self.pending.is_some_and(|(p, _)| p == s) {
            ProofState::Waiting
        } else {
            ProofState::None
        }
    }

    /// Forget every grant (the access point closed).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn expire(&mut self, now_ms: u64) {
        if self.pending.is_some_and(|(_, t)| now_ms >= t) {
            self.pending = None;
        }
        if self.granted.is_some_and(|(_, t)| now_ms >= t) {
            self.granted = None;
        }
        if self.void_until.is_some_and(|t| now_ms >= t) {
            self.void_until = None;
        }
    }
}

/// The access point's name: `zrh-<board id>-XXXX`, the last two bytes of
/// its MAC in hex (at most 32 bytes, an SSID's limit).
pub fn ap_ssid<'a>(board_id: &str, mac: [u8; 6], out: &'a mut [u8; 32]) -> &'a str {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let id = &board_id.as_bytes()[..board_id.len().min(32 - 9)];
    let mut n = 0;
    for &b in b"zrh-".iter().chain(id).chain(b"-") {
        out[n] = b;
        n += 1;
    }
    for b in [mac[4], mac[5]] {
        out[n] = HEX[usize::from(b >> 4)];
        out[n + 1] = HEX[usize::from(b & 15)];
        n += 2;
    }
    core::str::from_utf8(&out[..n]).unwrap_or("zrh-setup")
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1000;

    fn net(eth_up: bool, wifi_up: bool, wifi_configured: bool) -> Net {
        Net { eth_up, wifi_up, wifi_configured }
    }

    /// A simulated network, a tick a second: the actions the policy takes.
    fn run(p: &mut ApPolicy, from_s: u64, to_s: u64, n: impl Fn(u64) -> Net) -> std::vec::Vec<(u64, ApAction)> {
        (from_s..to_s).filter_map(|t| Some((t, p.tick(t * S, n(t)))).filter(|(_, a)| *a != ApAction::Keep)).collect()
    }

    #[test]
    fn opens_without_a_network_and_closes_once_one_is_up() {
        let mut p = ApPolicy::new(false);
        // No Ethernet, no Wi-Fi: open after 30 s.
        assert_eq!(run(&mut p, 0, 120, |_| net(false, false, false)), [(30, ApAction::Open)]);
        assert!(p.is_open());
        // The page stored credentials; the station is up at 130 s: closed a
        // minute later.
        assert_eq!(run(&mut p, 120, 300, |t| net(false, t >= 130, true)), [(190, ApAction::Close)]);
        assert!(!p.is_open());
        // The Wi-Fi drops later: no access point this boot.
        assert_eq!(run(&mut p, 300, 1000, |_| net(false, false, true)), []);
    }

    #[test]
    fn ethernet_at_boot_never_opens_it() {
        let mut p = ApPolicy::new(false);
        assert_eq!(run(&mut p, 0, 600, |t| net(t >= 8, false, false)), []);
        // The cable pulled later.
        assert_eq!(run(&mut p, 600, 2000, |_| net(false, false, false)), []);
    }

    #[test]
    fn stored_credentials_get_two_minutes_first() {
        let mut p = ApPolicy::new(false);
        assert_eq!(run(&mut p, 0, 300, |_| net(false, false, true)), [(120, ApAction::Open)]);
        // Ethernet plugged in: closed after the linger.
        assert_eq!(run(&mut p, 300, 400, |t| net(t >= 310, false, true)), [(370, ApAction::Close)]);
    }

    #[test]
    fn ethernet_only_keeps_it_closed() {
        let mut p = ApPolicy::new(true);
        assert_eq!(run(&mut p, 0, 600, |_| net(false, false, false)), []);
        let mut p = ApPolicy::new(false);
        assert_eq!(run(&mut p, 0, 40, |_| net(false, false, false)), [(30, ApAction::Open)]);
        // The page chose Ethernet only: closed at once.
        p.set_off(true);
        assert_eq!(run(&mut p, 40, 60, |_| net(false, false, false)), [(40, ApAction::Close)]);
        // Undone (console): opens again.
        p.set_off(false);
        assert_eq!(run(&mut p, 60, 70, |_| net(false, false, false)), [(60, ApAction::Open)]);
    }

    #[test]
    fn a_failed_open_is_tried_again() {
        let mut p = ApPolicy::new(false);
        assert_eq!(p.tick(31 * S, Net::default()), ApAction::Open);
        p.mark_closed();
        assert_eq!(p.tick(32 * S, Net::default()), ApAction::Open);
    }

    const A: Session = *b"pageAAAA";
    const B: Session = *b"pageBBBB";

    #[test]
    fn a_press_grants_the_page_that_asked() {
        let mut p = Proof::default();
        assert_eq!(p.state(0, A), ProofState::None);
        assert!(!p.press(0), "a press with no page waiting grants nothing");
        assert_eq!(p.request(1000, A), ProofState::Waiting);
        assert!(p.waiting(2000));
        assert!(!p.granted(2000, A));
        assert!(p.press(3000));
        assert!(p.granted(3000, A) && !p.granted(3000, B));
        assert!(!p.waiting(3000));
        assert_eq!(p.request(4000, A), ProofState::Granted);
        // The grant ends.
        assert!(p.granted(3000 + GRANT_MS - 1, A));
        assert!(!p.granted(3000 + GRANT_MS, A));
    }

    #[test]
    fn a_request_expires_unpressed() {
        let mut p = Proof::default();
        p.request(0, A);
        assert!(!p.press(PRESS_WINDOW_MS));
        assert_eq!(p.state(PRESS_WINDOW_MS, A), ProofState::None);
    }

    #[test]
    fn two_pages_in_one_window_void_both() {
        let mut p = Proof::default();
        p.request(0, A);
        assert_eq!(p.request(1000, B), ProofState::Conflict);
        assert_eq!(p.state(1000, A), ProofState::Conflict);
        assert!(p.waiting(1000));
        // The press ends the conflict and grants neither.
        assert!(!p.press(2000));
        assert!(!p.granted(2000, A) && !p.granted(2000, B));
        // The owner asks again and presses.
        assert_eq!(p.request(3000, A), ProofState::Waiting);
        assert!(p.press(4000) && p.granted(4000, A));
        // A conflict also voids an earlier grant of another page.
        let mut p = Proof::default();
        p.request(0, A);
        p.press(0);
        p.request(1000, B);
        assert_eq!(p.request(2000, *b"pageCCCC"), ProofState::Conflict);
        assert!(p.granted(2000, A), "a granted page keeps its grant");
        // Unpressed, the conflict ends with its window.
        assert_eq!(p.state(2000 + PRESS_WINDOW_MS, B), ProofState::None);
        p.reset();
        assert!(!p.granted(0, A));
    }

    #[test]
    fn sessions_and_names() {
        assert_eq!(parse_session("0123456789abcdef"), Some([0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF]));
        assert_eq!(parse_session("0123"), None);
        assert_eq!(parse_session("0123456789abcdeg"), None);
        let mut buf = [0u8; 32];
        assert_eq!(ap_ssid("hmg01-plus", [0, 1, 2, 3, 0xAB, 0x0C], &mut buf), "zrh-hmg01-plus-AB0C");
        let long = "a-board-id-far-longer-than-an-ssid";
        assert!(ap_ssid(long, [0; 6], &mut buf).len() <= 32);
    }
}
