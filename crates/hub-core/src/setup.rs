//! The setup access point (docs/setup.md "Setup without a network",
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
//! address, [`LINGER_CHANGED_MS`] when the page's Wi-Fi change brought it
//! (the page shows the new address meanwhile: [`ApPolicy::closes_in`]), or
//! at once when the owner chose Ethernet only. Without PSRAM it never opens
//! next to a running Ethernet interface: the firmware asks only while
//! Ethernet has no address and closes it with the Wi-Fi driver when
//! Ethernet comes back.
//!
//! **Captive portal.** While it runs, every DNS name is the access point's
//! address (`crate::dns::captive_reply`) and every HTTP request through it
//! that is not the page's goes to the page ([`probe`] names the phones'
//! connectivity checks): the phone shows its "sign in to network"
//! notification and opens the page itself. No DHCP option 114 (RFC 8910):
//! its Captive Portal API must be HTTPS (RFC 8908), which the images
//! without TLS cannot serve, and phones ignore an `http://` one.
//!
//! **Proof.** The access point is open (no password): anyone in range may
//! join it and read what crosses it, the page's requests and the Wi-Fi
//! password typed there included. So the page alone changes nothing, and
//! the API token never crosses it (no request returns it: the USB console's
//! `token` does, or the web UI on the LAN). A change (Wi-Fi credentials,
//! Ethernet only) travels **with** the page's request for a confirmation
//! ([`Proof::request`]); the owner holds the hub's button for 3–10 s
//! ([`gesture`]; a short press is always permit join), or types
//! `setup confirm` on the USB console, within [`PRESS_WINDOW_MS`]
//! ([`Proof::press`]), and that hold applies exactly the change waiting:
//! no follow-up request a sniffer could race. Only a change that was
//! waiting when the hold **began** counts: one asked for during the hold
//! (say right after the owner's expired) is voided, not applied. Another request in the
//! window (another change, another page, or the same session from another
//! station: its address and the MAC holding that address's DHCP lease,
//! [`Peer`]) voids the waiting one for the rest of the window, a hold
//! included: a stranger can only cancel, and the owner's page shows it.
//! The page's scans are rate-limited ([`ScanLimit`]).

/// No address on any interface this long after boot opens the access
/// point (no Wi-Fi credentials stored).
pub const OPEN_AFTER_MS: u64 = 30_000;
/// The same with Wi-Fi credentials stored (the station tries first).
pub const OPEN_AFTER_CONFIGURED_MS: u64 = 120_000;
/// The access point stays this long after an interface got an address.
pub const LINGER_MS: u64 = 60_000;
/// ... this long when the page's Wi-Fi change brought it: the page shows
/// the hub's new address meanwhile.
pub const LINGER_CHANGED_MS: u64 = 120_000;
/// A page's change waits this long for the confirmation (and two
/// requests void every change for this long).
pub const PRESS_WINDOW_MS: u64 = 120_000;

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
    /// The page's change was applied while it was open.
    changed: bool,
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
        self.changed = false;
    }

    /// The page's change (Wi-Fi credentials) was applied: once the hub has
    /// an address the access point stays [`LINGER_CHANGED_MS`].
    pub fn page_change(&mut self) {
        self.changed = self.open;
    }

    fn linger(&self) -> u64 {
        if self.changed { LINGER_CHANGED_MS } else { LINGER_MS }
    }

    /// Ms until the open access point closes (an interface has an
    /// address), else None.
    pub fn closes_in(&self, now_ms: u64) -> Option<u64> {
        let since = self.up_since.filter(|_| self.open && !self.off)?;
        Some((since + self.linger()).saturating_sub(now_ms))
    }

    /// One step, `now_ms` since boot: what to do now.
    pub fn tick(&mut self, now_ms: u64, net: Net) -> ApAction {
        if net.up() {
            self.was_up = true;
            let since = *self.up_since.get_or_insert(now_ms);
            if self.open && (self.off || now_ms.saturating_sub(since) >= self.linger()) {
                self.mark_closed();
                return ApAction::Close;
            }
            return ApAction::Keep;
        }
        self.up_since = None;
        if self.off {
            if self.open {
                self.mark_closed();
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
/// The session alone crosses the open access point in clear: a request is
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
    /// Nothing asked (or the window passed).
    None,
    /// Its change waits for the hold of the button.
    Waiting,
    /// Its change was confirmed (and handed to the firmware).
    Done,
    /// Another station's change waits: a hold now would apply that one.
    Other,
    /// Two requests within one window: no change counts until it passes.
    Conflict,
}

impl ProofState {
    /// The setup page's word for it.
    pub fn as_str(self) -> &'static str {
        match self {
            ProofState::None => "none",
            ProofState::Waiting => "waiting",
            ProofState::Done => "done",
            ProofState::Other => "other",
            ProofState::Conflict => "conflict",
        }
    }
}

/// The physical proof for the setup page (module docs): the change a page
/// asked for (`C`: Wi-Fi credentials, Ethernet only) waits for one
/// confirmation (the button held 3–10 s, or `setup confirm` on the
/// console), which applies exactly it.
#[derive(Debug, Clone)]
pub struct Proof<C> {
    /// The change waiting for the confirmation, whose page, asked when.
    pending: Option<(Peer, C, u64)>,
    /// The page whose change was confirmed, shown until.
    done: Option<(Peer, u64)>,
    /// Two requests in one window: every change void until.
    void_until: Option<u64>,
}

impl<C> Default for Proof<C> {
    fn default() -> Self {
        Self { pending: None, done: None, void_until: None }
    }
}

impl<C: PartialEq> Proof<C> {
    /// `peer` asks for `change`. The same request again keeps it waiting;
    /// any other (another change, page or station) voids both for the rest
    /// of the window.
    pub fn request(&mut self, now_ms: u64, peer: Peer, change: C) -> ProofState {
        self.expire(now_ms);
        if self.void_until.is_some() {
            return ProofState::Conflict;
        }
        match &self.pending {
            Some((p, c, _)) if *p == peer && *c == change => ProofState::Waiting,
            Some(_) => {
                self.pending = None;
                self.void_until = Some(now_ms + PRESS_WINDOW_MS);
                ProofState::Conflict
            }
            None => {
                self.done = None;
                self.pending = Some((peer, change, now_ms));
                ProofState::Waiting
            }
        }
    }

    /// The confirmation, `held_ms` after the hold began (the button held
    /// 3–10 s; 0 for `setup confirm`): the waiting change, taken for the
    /// firmware to apply. None when nothing waits, or during a conflict (it
    /// stays until its window passes). A change asked for after the hold
    /// began is not the one the owner holds the button for: voided, as a
    /// conflict.
    pub fn press(&mut self, now_ms: u64, held_ms: u64) -> Option<C> {
        self.expire(now_ms);
        if self.void_until.is_some() {
            return None;
        }
        let began = now_ms.saturating_sub(held_ms);
        if self.pending.as_ref().is_some_and(|(_, _, asked)| *asked > began) {
            self.pending = None;
            self.void_until = Some(now_ms + PRESS_WINDOW_MS);
            return None;
        }
        let (peer, change, _) = self.pending.take()?;
        self.done = Some((peer, now_ms + PRESS_WINDOW_MS));
        Some(change)
    }

    /// The change waiting for the confirmation.
    pub fn pending(&mut self, now_ms: u64) -> Option<&C> {
        self.expire(now_ms);
        self.pending.as_ref().map(|(_, c, _)| c)
    }

    /// Ms left for `peer`'s waiting change.
    pub fn left_ms(&mut self, now_ms: u64, peer: Peer) -> Option<u64> {
        self.expire(now_ms);
        let (p, _, asked) = self.pending.as_ref()?;
        (*p == peer).then(|| (asked + PRESS_WINDOW_MS).saturating_sub(now_ms))
    }

    /// Whether a page waits for a confirmation (or two void each other).
    pub fn waiting(&mut self, now_ms: u64) -> bool {
        self.expire(now_ms);
        self.pending.is_some() || self.void_until.is_some()
    }

    /// Where `peer` stands.
    pub fn state(&mut self, now_ms: u64, peer: Peer) -> ProofState {
        self.expire(now_ms);
        match &self.pending {
            _ if self.void_until.is_some() => ProofState::Conflict,
            Some((p, _, _)) if *p == peer => ProofState::Waiting,
            Some(_) => ProofState::Other,
            None if self.done.is_some_and(|(p, _)| p == peer) => ProofState::Done,
            None => ProofState::None,
        }
    }

    /// The hold came while another request waited for it too (the link
    /// button's, `crate::link`): neither counts; the waiting change is
    /// voided and none counts for a window.
    pub fn void(&mut self, now_ms: u64) {
        self.expire(now_ms);
        self.pending = None;
        self.void_until = Some(now_ms + PRESS_WINDOW_MS);
    }

    /// Forget everything (the access point closed).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn expire(&mut self, now_ms: u64) {
        if self.pending.as_ref().is_some_and(|(_, _, asked)| now_ms >= asked + PRESS_WINDOW_MS) {
            self.pending = None;
        }
        if self.done.is_some_and(|(_, t)| now_ms >= t) {
            self.done = None;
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

/// The page's POST requests (`/setup/state` and `/setup` are GETs): a
/// change goes with its request for the confirmation (`/setup/confirm`),
/// so no request follows the hold. The API token has none: it never
/// crosses the open access point.
pub const POST_ROUTES: [&str; 2] = ["/setup/confirm", "/setup/scan"];

/// Whose connectivity check a request through the access point is: the
/// operating systems' probes, by path (and host where the path is
/// generic). The firmware sends every request through the access point
/// that is not the page's to the page (a `302`): a probe that expects
/// `204` or a known body then makes the phone show its sign-in
/// notification, which opens the page. Named in the log once per system
/// while the access point is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// Android, ChromeOS: `/generate_204`, `/gen_204`
    /// (`connectivitycheck.gstatic.com`, `clients3.google.com`, …).
    Android,
    /// iOS, macOS: `/hotspot-detect.html` (`captive.apple.com`),
    /// `/library/test/success.html`.
    Apple,
    /// Windows: `/connecttest.txt` (`www.msftconnecttest.com`),
    /// `/ncsi.txt` (`www.msftncsi.com`), and the page it opens then,
    /// `/redirect`.
    Windows,
    /// Firefox: `/canonical.html`, `/success.txt`
    /// (`detectportal.firefox.com`).
    Firefox,
    /// NetworkManager: `/check_network_status.txt` (`nmcheck.gnome.org`),
    /// `connectivity-check.ubuntu.com`.
    Linux,
}

impl Probe {
    /// Its name for the log.
    pub fn name(self) -> &'static str {
        match self {
            Probe::Android => "Android",
            Probe::Apple => "Apple",
            Probe::Windows => "Windows",
            Probe::Firefox => "Firefox",
            Probe::Linux => "Linux (NetworkManager)",
        }
    }
}

/// The probe a request for `path` (its query string ignored) with the
/// `Host` header `host` (a port ignored) is, if it is one ([`Probe`]).
pub fn probe(host: &str, path: &str) -> Option<Probe> {
    let host = host.split(':').next().unwrap_or("");
    let path = path.split('?').next().unwrap_or("");
    let on = |suffix: &str| {
        host.len() >= suffix.len() && host.as_bytes()[host.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
    };
    match path {
        "/generate_204" | "/gen_204" => Some(Probe::Android),
        "/hotspot-detect.html" | "/library/test/success.html" => Some(Probe::Apple),
        "/connecttest.txt" | "/ncsi.txt" => Some(Probe::Windows),
        "/redirect" if on("msftconnecttest.com") => Some(Probe::Windows),
        "/canonical.html" | "/success.txt" => Some(Probe::Firefox),
        "/check_network_status.txt" => Some(Probe::Linux),
        "/" if on("captive.apple.com") => Some(Probe::Apple),
        "/" if on("connectivity-check.ubuntu.com") => Some(Probe::Linux),
        _ => None,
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

    /// The page's Wi-Fi change: the access point stays two minutes after
    /// the station's address, and says when it closes.
    #[test]
    fn a_page_change_keeps_it_two_minutes() {
        let mut p = ApPolicy::new(false);
        assert_eq!(run(&mut p, 0, 40, |_| net(false, false, false)), [(30, ApAction::Open)]);
        assert_eq!(p.closes_in(40 * S), None, "no address yet");
        p.page_change();
        assert_eq!(run(&mut p, 40, 50, |t| net(false, t >= 45, true)), []);
        assert_eq!(p.closes_in(50 * S), Some(115 * S));
        assert_eq!(run(&mut p, 50, 300, |_| net(false, true, true)), [(165, ApAction::Close)]);
        assert_eq!(p.closes_in(170 * S), None);
        // A change asked while closed counts for nothing.
        let mut p = ApPolicy::new(false);
        p.page_change();
        assert_eq!(run(&mut p, 0, 400, |t| net(false, t >= 130, true)), [(120, ApAction::Open), (190, ApAction::Close)]);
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
    const HOME: &str = "wifi:home";
    const OTHER: &str = "wifi:other";

    #[test]
    fn the_hold_applies_the_change_the_page_asked_for() {
        let mut p = Proof::default();
        assert_eq!(p.state(0, A), ProofState::None);
        assert_eq!(p.press(0, 0), None, "a confirmation with no page waiting applies nothing");
        assert_eq!(p.request(1000, A, HOME), ProofState::Waiting);
        assert_eq!((p.left_ms(31_000, A), p.left_ms(31_000, B)), (Some(PRESS_WINDOW_MS - 30_000), None));
        assert!(p.waiting(2000));
        assert_eq!(p.pending(2000), Some(&HOME));
        // The page polls; asking the same again changes nothing.
        assert_eq!(p.request(2000, A, HOME), ProofState::Waiting);
        assert_eq!(p.press(3000, 0), Some(HOME));
        assert_eq!(p.state(3000, A), ProofState::Done);
        assert!(!p.waiting(3000));
        // One confirmation, one change: a second hold applies nothing.
        assert_eq!(p.press(4000, 0), None);
        // A change waits PRESS_WINDOW_MS for its confirmation.
        p.request(5000, A, HOME);
        assert_eq!(p.press(5000 + PRESS_WINDOW_MS, 0), None);
        assert_eq!(p.state(5000 + PRESS_WINDOW_MS, A), ProofState::None);
    }

    /// No request follows the hold, so nothing is left to race: whoever
    /// sends another request (a stranger, or a sniffer replaying the
    /// owner's session from its station or with the owner's address and
    /// MAC) only voids the waiting change, and the owner's page shows it.
    #[test]
    fn another_request_can_only_void_the_waiting_change() {
        let replay = Peer { ip: B.ip, mac: B.mac, ..A };
        let spoofed = A;
        for (who, change) in [(B, HOME), (B, OTHER), (replay, HOME), (Peer { mac: B.mac, ..A }, HOME), (spoofed, OTHER)] {
            let mut p = Proof::default();
            p.request(0, A, HOME);
            assert_eq!(p.request(1000, who, change), ProofState::Conflict, "{who:?} {change}");
            assert_eq!(p.state(1000, A), ProofState::Conflict);
            assert_eq!(p.press(2000, 0), None, "{who:?} {change}");
            // The conflict stays until its window passes, a hold included.
            assert_eq!(p.request(3000, A, HOME), ProofState::Conflict);
            assert_eq!(p.press(4000, 0), None);
            assert_eq!(p.request(1000 + PRESS_WINDOW_MS, A, HOME), ProofState::Waiting);
            assert_eq!(p.press(2000 + PRESS_WINDOW_MS, 0), Some(HOME));
        }
    }

    /// The owner asked at 0 and holds from 115 s; the request expires at
    /// 120 s, a sniffer asks for its own change at 121 s, the owner
    /// releases at 124 s: the hold began before that change existed, so it
    /// is voided, not applied. A change waiting before the hold began is.
    #[test]
    fn a_change_asked_for_during_the_hold_is_not_applied() {
        let mut p = Proof::default();
        p.request(0, A, HOME);
        assert_eq!(p.request(121 * S, B, OTHER), ProofState::Waiting);
        assert_eq!(p.press(124 * S, 9 * S), None);
        assert_eq!(p.state(124 * S, A), ProofState::Conflict);
        assert_eq!(p.pending(124 * S), None);
        // Within one window: asked at 5 s, the hold from 3 s to 8 s.
        let mut p = Proof::default();
        p.request(5 * S, A, HOME);
        assert_eq!(p.press(8 * S, 5 * S), None);
        // Asked at 5 s, held from 6 s: applied; the console (no hold) too.
        let mut p = Proof::default();
        p.request(5 * S, A, HOME);
        assert_eq!(p.press(10 * S, 4 * S), Some(HOME));
        p.request(11 * S, A, OTHER);
        assert_eq!(p.press(11 * S, 0), Some(OTHER));
    }

    /// While another station's change waits, every other page sees it:
    /// the owner does not hold the button for a change it did not ask for.
    #[test]
    fn a_page_sees_another_stations_change_waiting() {
        let mut p = Proof::default();
        assert_eq!(p.request(0, B, OTHER), ProofState::Waiting);
        assert_eq!(p.state(1000, A), ProofState::Other);
        assert_eq!(p.state(1000, B), ProofState::Waiting);
        // The owner's own request then voids the stranger's.
        assert_eq!(p.request(2000, A, HOME), ProofState::Conflict);
        assert_eq!(p.press(3000, 0), None);
        p.reset();
        assert!(!p.waiting(0));
        // A hold that another request (the link button's) waited for too.
        p.request(0, A, HOME);
        p.void(1000);
        assert_eq!(p.state(1000, A), ProofState::Conflict);
        assert_eq!(p.press(2000, 0), None);
        assert_eq!(p.request(1000 + PRESS_WINDOW_MS, A, HOME), ProofState::Waiting);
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

    /// The systems' connectivity checks, by path and host; anything else
    /// is not one (and is sent to the page all the same).
    #[test]
    fn connectivity_checks_are_named() {
        for (host, path, p) in [
            ("connectivitycheck.gstatic.com", "/generate_204", Probe::Android),
            ("clients3.google.com", "/generate_204?x=1", Probe::Android),
            ("www.google.com", "/gen_204", Probe::Android),
            ("captive.apple.com", "/hotspot-detect.html", Probe::Apple),
            ("Captive.Apple.com", "/", Probe::Apple),
            ("www.apple.com", "/library/test/success.html", Probe::Apple),
            ("www.msftconnecttest.com", "/connecttest.txt", Probe::Windows),
            ("www.msftncsi.com:80", "/ncsi.txt", Probe::Windows),
            ("www.msftconnecttest.com", "/redirect", Probe::Windows),
            ("detectportal.firefox.com", "/canonical.html", Probe::Firefox),
            ("detectportal.firefox.com", "/success.txt", Probe::Firefox),
            ("nmcheck.gnome.org", "/check_network_status.txt", Probe::Linux),
            ("connectivity-check.ubuntu.com", "/", Probe::Linux),
        ] {
            assert_eq!(probe(host, path), Some(p), "{host}{path}");
        }
        for (host, path) in [("192.168.71.1", "/"), ("example.com", "/redirect"), ("apple.com.evil", "/"), ("192.168.71.1", "/favicon.ico")] {
            assert_eq!(probe(host, path), None, "{host}{path}");
        }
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
