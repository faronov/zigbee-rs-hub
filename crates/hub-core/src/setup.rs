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
//! join it and read what crosses it, the page's requests and the Wi-Fi
//! password typed there included. So the page alone changes nothing, and
//! the API token never crosses it (no request returns it: the USB console's
//! `token` does, or the web UI on the LAN). A change (Wi-Fi credentials,
//! Ethernet only) needs a confirmation on the hub after the page asked:
//! the page asks ([`Proof::request`]); the owner holds the hub's button
//! for 3–10 s ([`gesture`]; a short press is always permit join), or types
//! `setup confirm` on the USB console, within [`PRESS_WINDOW_MS`]
//! ([`Proof::press`]); then that page, from the same station (its address
//! and the MAC holding that address's DHCP lease, [`Peer`]), may make
//! **one** change within [`GRANT_MS`] ([`Proof::take`]). Two pages asking
//! within one window (or one session from two stations) void both: the
//! owner asks again. The page's scans are rate-limited ([`ScanLimit`]).

/// No address on any interface this long after boot opens the access
/// point (no Wi-Fi credentials stored).
pub const OPEN_AFTER_MS: u64 = 30_000;
/// The same with Wi-Fi credentials stored (the station tries first).
pub const OPEN_AFTER_CONFIGURED_MS: u64 = 120_000;
/// The access point stays this long after an interface got an address.
pub const LINGER_MS: u64 = 60_000;
/// A page's request for a press waits this long.
pub const PRESS_WINDOW_MS: u64 = 120_000;
/// A confirmation lets the page make one change within this long.
pub const GRANT_MS: u64 = 120_000;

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

/// Who asks: the page's session and the station it came from (its address
/// on the access point and the MAC that holds that address's DHCP lease).
/// The session alone crosses the open access point in clear: a grant is
/// bound to all three.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer {
    pub session: Session,
    pub ip: [u8; 4],
    pub mac: [u8; 6],
}

/// Where a page stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofState {
    /// Nothing asked (or the window passed, or the grant was used).
    None,
    /// Waiting for the hold of the button.
    Waiting,
    /// Confirmed: the page may make one change.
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

/// The physical proof for the setup page (module docs): one confirmation
/// (the button held 3–10 s, or `setup confirm` on the console) lets the
/// page that asked, from the station that asked, make **one** change
/// within [`GRANT_MS`].
#[derive(Debug, Clone, Default)]
pub struct Proof {
    /// The page waiting for the confirmation, until.
    pending: Option<(Peer, u64)>,
    /// The page a confirmation granted one change, until.
    granted: Option<(Peer, u64)>,
    /// Two pages asked in one window: every request void until.
    void_until: Option<u64>,
}

impl Proof {
    /// `peer` asks for a confirmation.
    pub fn request(&mut self, now_ms: u64, peer: Peer) -> ProofState {
        self.expire(now_ms);
        if self.granted.is_some_and(|(g, _)| g == peer) {
            return ProofState::Granted;
        }
        if self.void_until.is_some() {
            return ProofState::Conflict;
        }
        match self.pending {
            // Another page, or the same session from another station (a
            // replay of what crossed the open access point): neither counts.
            Some((p, _)) if p != peer => {
                self.pending = None;
                self.void_until = Some(now_ms + PRESS_WINDOW_MS);
                ProofState::Conflict
            }
            _ => {
                self.pending = Some((peer, now_ms + PRESS_WINDOW_MS));
                ProofState::Waiting
            }
        }
    }

    /// The confirmation (the button held 3–10 s, `setup confirm`): grants
    /// the waiting page one change; true when there was one. One during a
    /// conflict ends it (the owner asks again).
    pub fn press(&mut self, now_ms: u64) -> bool {
        self.expire(now_ms);
        if self.void_until.take().is_some() {
            return false;
        }
        match self.pending.take() {
            Some((p, _)) => {
                self.granted = Some((p, now_ms + GRANT_MS));
                true
            }
            None => false,
        }
    }

    /// Whether a page waits for a confirmation.
    pub fn waiting(&mut self, now_ms: u64) -> bool {
        self.expire(now_ms);
        self.pending.is_some() || self.void_until.is_some()
    }

    /// Uses `peer`'s grant for one change: true once per confirmation, for
    /// that page from that station only.
    pub fn take(&mut self, now_ms: u64, peer: Peer) -> bool {
        self.expire(now_ms);
        if self.granted.is_some_and(|(g, _)| g == peer) {
            self.granted = None;
            return true;
        }
        false
    }

    /// Where `peer` stands.
    pub fn state(&mut self, now_ms: u64, peer: Peer) -> ProofState {
        self.expire(now_ms);
        if self.granted.is_some_and(|(g, _)| g == peer) {
            ProofState::Granted
        } else if self.void_until.is_some() {
            ProofState::Conflict
        } else if self.pending.is_some_and(|(p, _)| p == peer) {
            ProofState::Waiting
        } else {
            ProofState::None
        }
    }

    /// Forget everything (the access point closed).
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

/// What a press of the hub's button means, by how long it was held (the
/// gateway's button, the S3's BOOT button).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    /// Under 40 ms: a bounce.
    Ignore,
    /// Under 3 s: **always** permit join; never taken by the setup page (a
    /// stranger's pending request cannot swallow it).
    PermitJoin,
    /// 3–10 s: the setup page's confirmation ([`Proof::press`]).
    SetupConfirm,
    /// 10 s or more: nothing.
    TooLong,
}

/// A hold of this long confirms the setup page's change.
pub const CONFIRM_HOLD_MS: u64 = 3_000;
/// ... up to this long.
pub const CONFIRM_HOLD_MAX_MS: u64 = 10_000;

/// The gesture of a press held `held_ms`.
pub fn gesture(held_ms: u64) -> Gesture {
    match held_ms {
        0..40 => Gesture::Ignore,
        40..CONFIRM_HOLD_MS => Gesture::PermitJoin,
        CONFIRM_HOLD_MS..CONFIRM_HOLD_MAX_MS => Gesture::SetupConfirm,
        _ => Gesture::TooLong,
    }
}

/// At most one scan the page asks for per this long (each one takes the
/// radio off the access point's channel for a moment).
pub const SCAN_EVERY_MS: u64 = 30_000;

/// The page's scans, rate-limited.
#[derive(Debug, Clone, Copy, Default)]
pub struct ScanLimit {
    last: Option<u64>,
}

impl ScanLimit {
    /// A scan now (`Ok`), or not before `Err(ms)` from now.
    pub fn allow(&mut self, now_ms: u64) -> Result<(), u64> {
        match self.last {
            Some(t) if now_ms < t + SCAN_EVERY_MS => Err(t + SCAN_EVERY_MS - now_ms),
            _ => {
                self.last = Some(now_ms);
                Ok(())
            }
        }
    }
}

/// The page's POST requests (`/setup/state` and `/setup` are GETs). The
/// API token has none: it never crosses the open access point.
pub const POST_ROUTES: [&str; 4] = ["/setup/confirm", "/setup/wifi", "/setup/ethernet", "/setup/scan"];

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

    const A: Peer = Peer { session: *b"pageAAAA", ip: [192, 168, 71, 2], mac: [2, 0, 0, 0, 0, 0xA] };
    const B: Peer = Peer { session: *b"pageBBBB", ip: [192, 168, 71, 3], mac: [2, 0, 0, 0, 0, 0xB] };

    #[test]
    fn a_confirmation_grants_one_change_to_the_page_that_asked() {
        let mut p = Proof::default();
        assert_eq!(p.state(0, A), ProofState::None);
        assert!(!p.press(0), "a confirmation with no page waiting grants nothing");
        assert_eq!(p.request(1000, A), ProofState::Waiting);
        assert!(p.waiting(2000));
        assert!(!p.take(2000, A), "nothing before the confirmation");
        assert!(p.press(3000));
        assert_eq!(p.state(3000, A), ProofState::Granted);
        assert!(!p.waiting(3000));
        // One confirmation, one change.
        assert!(p.take(4000, A));
        assert!(!p.take(4000, A));
        assert_eq!(p.state(4000, A), ProofState::None);
        // A grant not used within GRANT_MS lapses.
        p.request(5000, A);
        p.press(5000);
        assert!(!p.take(5000 + GRANT_MS, A));
    }

    /// The session crosses the open access point in clear: a grant holds
    /// only for the same session from the same address and the same MAC.
    #[test]
    fn a_grant_is_bound_to_the_station_that_asked() {
        let mut p = Proof::default();
        p.request(0, A);
        p.press(1000);
        // A sniffer replaying A's session from its own station.
        let replay = Peer { ip: B.ip, mac: B.mac, ..A };
        assert!(!p.take(2000, replay));
        assert_eq!(p.state(2000, replay), ProofState::None);
        // A's address taken by another station (its lease now another MAC).
        assert!(!p.take(2000, Peer { mac: B.mac, ..A }));
        assert!(!p.take(2000, Peer { ip: B.ip, ..A }));
        assert!(p.take(2000, A), "the grant is still A's");
        // The same session asking from a second station voids the request.
        let mut p = Proof::default();
        p.request(0, A);
        assert_eq!(p.request(1000, replay), ProofState::Conflict);
        assert!(!p.press(2000));
        assert!(!p.take(2000, A) && !p.take(2000, replay));
    }

    #[test]
    fn a_request_expires_unconfirmed() {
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
        // The confirmation ends the conflict and grants neither.
        assert!(!p.press(2000));
        assert!(!p.take(2000, A) && !p.take(2000, B));
        // The owner asks again and confirms.
        assert_eq!(p.request(3000, A), ProofState::Waiting);
        assert!(p.press(4000) && p.take(4000, A));
        // Unconfirmed, a conflict ends with its window.
        p.request(5000, A);
        p.request(5000, B);
        assert_eq!(p.state(5000 + PRESS_WINDOW_MS, B), ProofState::None);
        p.reset();
        assert!(!p.waiting(0));
    }

    /// A short press is permit join whatever the setup page does: only a
    /// hold of 3–10 s confirms, so a stranger's pending request never
    /// swallows the owner's press.
    #[test]
    fn a_short_press_is_always_permit_join() {
        for ms in [40, 100, 500, 2999] {
            assert_eq!(gesture(ms), Gesture::PermitJoin, "{ms} ms");
        }
        assert_eq!(gesture(39), Gesture::Ignore);
        for ms in [3000, 5000, 9999] {
            assert_eq!(gesture(ms), Gesture::SetupConfirm, "{ms} ms");
        }
        assert_eq!(gesture(10_000), Gesture::TooLong);
    }

    #[test]
    fn the_page_scans_at_most_every_30_s() {
        let mut l = ScanLimit::default();
        assert_eq!(l.allow(1000), Ok(()));
        assert_eq!(l.allow(2000), Err(SCAN_EVERY_MS - 1000));
        assert_eq!(l.allow(1000 + SCAN_EVERY_MS - 1), Err(1));
        assert_eq!(l.allow(1000 + SCAN_EVERY_MS), Ok(()));
    }

    /// No request of the page returns the API token.
    #[test]
    fn no_route_serves_the_token() {
        assert!(POST_ROUTES.iter().all(|r| r.starts_with("/setup/") && !r.contains("token")));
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
