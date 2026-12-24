//! The handoff between the hub application and its updater on the S3's
//! safeboot layout (`factory`: the updater, `firmware/safeboot`; `ota_0`:
//! the hub).
//!
//! The application never writes its own slot. To update, it stores a
//! [`Request`] in NVS ([`nvs::SB`]/[`nvs::REQUEST`]) and boots the updater
//! (`esp_ota_set_boot_partition(factory)`, which erases `otadata`, then a
//! restart). The updater reads the application's NVS and never writes it:
//! the request, the last release that ran well ([`Good`]), the Wi-Fi
//! settings and the API token ([`nvs::HUB`]). It installs (online: the
//! signed release from GitHub; upload: an image from a client over HTTP or
//! from the USB console), selects `ota_0` (the new image boots on trial)
//! and restarts. At its next boot the application clears the request and
//! reports what happened ([`outcome`]); once confirmed it records itself
//! as [`Good`].
//!
//! What the updater does when it starts: [`plan`]. A power cut anywhere
//! leaves the request in NVS, so the updater starts it again; an image that
//! never confirms itself makes the bootloader return to the updater, which
//! then offers (and after a while installs) the last good release instead
//! of the request again.

/// NVS namespaces and keys.
pub mod nvs {
    /// The S3 hub's settings (the updater reads them).
    pub const HUB: &str = "hub";
    /// Wi-Fi SSID.
    pub const WIFI_SSID: &str = "wifi_ssid";
    /// Wi-Fi password.
    pub const WIFI_PASS: &str = "wifi_pass";
    /// The API token (also the updater's).
    pub const TOKEN: &str = "api_token";
    /// The handoff (written by the application only).
    pub const SB: &str = "sb";
    /// The pending [`super::Request`].
    pub const REQUEST: &str = "req";
    /// The last release that confirmed itself ([`super::Good`]).
    pub const GOOD: &str = "good";
    /// The outcome of the last request, as the application found it.
    pub const LAST: &str = "last";
    /// The version the last request installed, until it confirms itself: a
    /// boot of another version without a request (the updater put the last
    /// good release back) reports that it did not.
    pub const INSTALLED: &str = "inst";
    /// Quick resets in a row (u8): resets before the application has run
    /// [`super::QUICK_RESET_UPTIME_S`]; [`super::QUICK_RESETS`] of them
    /// boot the updater.
    pub const QUICK: &str = "quick";
    /// Failed runs in a row (u8): the hub adds one when it starts a trial
    /// and when a crash loop sends it to the updater, and clears it once it
    /// has run healthy. The updater's idle exit waits longer for each
    /// ([`super::idle_exit_after_s`]); quick resets do not count.
    pub const FAILS: &str = "fails";
    /// An install of the updater itself under way ([`crate::factory::Record`]):
    /// stored before the hub erases anything of `factory`, removed once the
    /// new updater read back whole; one left at boot is checked against
    /// `factory` ([`crate::factory::boot_check`]). Kept in two keys,
    /// this and [`UPDATER2`], alternately ([`crate::factory::Records`]).
    pub const UPDATER: &str = "j0";
    /// The second key of the install's record ([`UPDATER`]).
    pub const UPDATER2: &str = "j1";
}

/// The updater's HTTP endpoints (port 80, as the hub's).
pub mod http {
    /// `GET`: the updater's state as JSON (no token needed).
    pub const STATUS: &str = "/status";
    /// `POST` an app image (body: the image; headers `Authorization:
    /// Bearer <token>`, optional `X-Image-Sha256: <hex>`).
    pub const UPLOAD: &str = "/upload";
    /// `POST`: install a release from GitHub (`?tag=hub-v…`, default the
    /// request's or the newest).
    pub const INSTALL: &str = "/install";
    /// `POST`: boot the application (if its slot holds a valid image).
    pub const BOOT: &str = "/boot";
}

/// Resets within this uptime count as quick.
pub const QUICK_RESET_UPTIME_S: u32 = 10;
/// Quick resets in a row that boot the updater.
pub const QUICK_RESETS: u8 = 6;

/// The count of quick resets at a start ([`nvs::QUICK`] had `count`), and
/// whether the updater starts now. Only a reset by hand (the button, a power
/// cycle) counts: a crash has its own streak ([`after_crash`]), and the
/// updater's restart into the image it installed is none. A crash loop used
/// to leave the count at 5, so that image went back to the updater at its
/// first start.
pub fn quick_reset(count: u8, by_hand: bool) -> (u8, bool) {
    match count.saturating_add(u8::from(by_hand)) {
        n if by_hand && n >= QUICK_RESETS => (0, true),
        n => (n, false),
    }
}
/// The updater boots a valid application again after this long without a
/// client (it was entered without a request, or the request is done).
pub const IDLE_EXIT_S: u32 = 600;
/// The longest idle wait before booting an image whose runs keep failing
/// ([`idle_exit_after_s`]): at most some 6 selects (otadata erases) a day.
pub const IDLE_EXIT_MAX_S: u32 = 4 * 3600;

/// How long the updater waits without a client before it boots the
/// application, after `fails` failed runs in a row ([`nvs::FAILS`]):
/// [`IDLE_EXIT_S`] for none or one, doubled for each further one, at most
/// [`IDLE_EXIT_MAX_S`]. An image that fails every trial is booted again
/// ever more rarely instead of every cycle (each select erases otadata).
pub fn idle_exit_after_s(fails: u8) -> u32 {
    let doubled = u64::from(IDLE_EXIT_S) << u32::from(fails.saturating_sub(1).min(16));
    doubled.min(u64::from(IDLE_EXIT_MAX_S)) as u32
}
/// An image on trial confirms itself after this much uptime, once healthy.
pub const CONFIRM_AFTER_S: u32 = 60;
/// An image that has not confirmed itself by this uptime restarts
/// unconfirmed: the updater puts the last good release back.
pub const TRIAL_DEADLINE_S: u32 = 600;
/// A confirmation that failed is tried again after this long.
pub const CONFIRM_RETRY_S: u32 = 10;

/// What a running image does about its trial now ([`trial_step`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrialStep {
    Wait,
    Confirm,
    /// Past the deadline and not confirmed.
    GiveUp,
}

/// The step at `up_s` of uptime; `failed_s`: when the last confirmation
/// failed. Only one that succeeded ends the trial: a failed one leaves the
/// deadline in force.
pub fn trial_step(up_s: u32, failed_s: Option<u32>, healthy: impl FnOnce() -> bool) -> TrialStep {
    let due = up_s >= CONFIRM_AFTER_S
        && failed_s.is_none_or(|t| up_s >= t.saturating_add(CONFIRM_RETRY_S));
    if up_s >= TRIAL_DEADLINE_S && failed_s.is_some() {
        TrialStep::GiveUp
    } else if due && healthy() {
        TrialStep::Confirm
    } else if up_s >= TRIAL_DEADLINE_S {
        TrialStep::GiveUp
    } else {
        TrialStep::Wait
    }
}

/// The first recovery wait of a hub whose crash loop cannot go to its
/// updater (broken, or being installed): [`after_crash`].
pub const RECOVERY_WAIT_S: u32 = 600;

/// What a boot after a crash does on the safeboot layout ([`after_crash`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterCrash {
    /// Start the hub again (the crash may not repeat).
    Restart,
    /// A crash loop: the updater (it boots the hub again ever more rarely).
    Updater,
    /// A crash loop with the updater broken: start nothing that crashed for
    /// this many seconds (on the S3 the USB-Serial-JTAG port stays up for
    /// esptool and the console), then the hub again. Each wait in a row is
    /// twice the last.
    Wait(u32),
}

/// The plan after a crash: `streak` crashes in a row (this one included),
/// `max` restarts allowed before the loop counts, `updater_ok` (it may be
/// started), `waits` recovery waits in a row before. A broken updater thus
/// bounds the starts that crash: `max + 1` per wait, the waits growing from
/// [`RECOVERY_WAIT_S`] to [`IDLE_EXIT_MAX_S`] (about 6 a day at most).
pub fn after_crash(streak: u32, max: u32, updater_ok: bool, waits: u32) -> AfterCrash {
    if streak <= max {
        AfterCrash::Restart
    } else if updater_ok {
        AfterCrash::Updater
    } else {
        let s = u64::from(RECOVERY_WAIT_S) << waits.min(16);
        AfterCrash::Wait(s.min(u64::from(IDLE_EXIT_MAX_S)) as u32)
    }
}

/// The updater installs the last good release this long after it found
/// an image that never confirmed itself, unless a client acts first.
pub const REINSTALL_AFTER_S: u32 = 120;

/// What the updater is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Install a release from GitHub.
    Online,
    /// Wait for an image from a client or the console.
    Upload,
}

/// The application's request ([`nvs::REQUEST`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// Online or upload.
    pub kind: Kind,
    /// The release (`hub-v0.5.1`); empty: the newest.
    pub tag: String,
    /// The release manifest's board id of the image to install
    /// (`thread-br-s3-hub-4mb-opi`).
    pub board: String,
    /// The app file's size and SHA-256 when the application knew them (from
    /// its own check of the release); the updater checks the signed
    /// manifest's against them.
    pub size: Option<u32>,
    /// See [`Request::size`].
    pub sha256: Option<[u8; 32]>,
    /// The version that made the request (`0.5.0`).
    pub from: String,
}

/// The last release that ran and confirmed itself ([`nvs::GOOD`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Good {
    /// Its version (`0.5.0`).
    pub version: String,
    /// Its board id.
    pub board: String,
}

impl Good {
    /// Its release tag.
    pub fn tag(&self) -> String {
        format!("hub-v{}", self.version)
    }
}

/// `k=v` pairs separated by `;`, after a `v1` field.
pub(crate) fn pairs(s: &str) -> Result<impl Iterator<Item = (&str, &str)>, String> {
    let mut it = s.split(';');
    if it.next() != Some("v1") {
        return Err(format!("not a v1 record: {s:?}"));
    }
    Ok(it.filter_map(|p| p.split_once('=')))
}

pub(crate) fn clean(v: &str) -> Result<&str, String> {
    if v.contains([';', '=']) {
        Err(format!("{v:?} holds ; or ="))
    } else {
        Ok(v)
    }
}

impl Request {
    /// The NVS string.
    pub fn encode(&self) -> Result<String, String> {
        let mut s = format!(
            "v1;kind={};tag={};board={};from={}",
            match self.kind {
                Kind::Online => "online",
                Kind::Upload => "upload",
            },
            clean(&self.tag)?,
            clean(&self.board)?,
            clean(&self.from)?
        );
        if let Some(n) = self.size {
            s += &format!(";size={n}");
        }
        if let Some(h) = self.sha256 {
            s += &format!(";sha256={}", crate::hex(&h));
        }
        Ok(s)
    }

    /// From its NVS string.
    pub fn parse(s: &str) -> Result<Request, String> {
        let mut r = Request {
            kind: Kind::Upload,
            tag: String::new(),
            board: String::new(),
            size: None,
            sha256: None,
            from: String::new(),
        };
        let mut kind = None;
        for (k, v) in pairs(s)? {
            match k {
                "kind" => {
                    kind = Some(match v {
                        "online" => Kind::Online,
                        "upload" => Kind::Upload,
                        _ => return Err(format!("kind {v:?}")),
                    })
                }
                "tag" => r.tag = v.into(),
                "board" => r.board = v.into(),
                "from" => r.from = v.into(),
                "size" => r.size = Some(v.parse().map_err(|_| format!("size {v:?}"))?),
                "sha256" => {
                    r.sha256 = Some(crate::unhex32(v).ok_or_else(|| format!("sha256 {v:?}"))?)
                }
                _ => {}
            }
        }
        r.kind = kind.ok_or("no kind")?;
        Ok(r)
    }

    /// The version of the release asked for (`0.5.1` of `hub-v0.5.1`);
    /// `None`: the newest, or an upload.
    pub fn version(&self) -> Option<&str> {
        (self.kind == Kind::Online && !self.tag.is_empty()).then(|| plain(&self.tag))
    }
}

impl Good {
    /// The NVS string.
    pub fn encode(&self) -> Result<String, String> {
        Ok(format!(
            "v1;version={};board={}",
            clean(&self.version)?,
            clean(&self.board)?
        ))
    }

    /// From its NVS string.
    pub fn parse(s: &str) -> Result<Good, String> {
        let mut g = Good {
            version: String::new(),
            board: String::new(),
        };
        for (k, v) in pairs(s)? {
            match k {
                "version" => g.version = v.into(),
                "board" => g.board = v.into(),
                _ => {}
            }
        }
        if g.version.is_empty() || g.board.is_empty() {
            return Err(format!("incomplete: {s:?}"));
        }
        Ok(g)
    }
}

/// A version without its prefix: `0.5.1` of `tbr-hub-0.5.1`, `hub-v0.5.1`
/// or `zrh-slzb06-0.5.1` (the first digit at the start or after `-` or `v`).
pub fn plain(v: &str) -> &str {
    let b = v.as_bytes();
    (0..b.len())
        .find(|&i| b[i].is_ascii_digit() && (i == 0 || matches!(b[i - 1], b'-' | b'v')))
        .map_or(v, |i| &v[i..])
}

/// The application slot as the updater finds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppState {
    /// No valid image (never written, or a write cut short).
    Empty,
    /// A valid image: confirmed, installed over USB, or not selected.
    Valid,
    /// Selected and not booted yet, or on trial (`NEW`, `PENDING_VERIFY`).
    Trial,
    /// It booted on trial and never confirmed itself (`ABORTED`).
    Aborted,
}

/// The application slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// Its version (`tbr-hub-0.5.1`), if it holds an image.
    pub version: Option<String>,
    /// Its state.
    pub state: AppState,
}

/// What the updater does when it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Install a release from GitHub now (the request's).
    Install(Request),
    /// Install the last good release after [`REINSTALL_AFTER_S`] unless a
    /// client acts first.
    Reinstall(Good),
    /// Wait for an image (a client's upload, the console's).
    Upload,
    /// Nothing to do: wait, and boot the application after [`IDLE_EXIT_S`]
    /// without a client.
    Idle,
}

/// The updater's start: its plan and why (for its page and log).
pub fn plan(req: Option<&Request>, app: &App, good: Option<&Good>) -> (Plan, String) {
    let running = app.version.as_deref().map(plain);
    let reinstall = |why: String| match good {
        Some(g) if Some(g.version.as_str()) != running => (
            Plan::Reinstall(g.clone()),
            format!(
                "{why}; the last good release, {}, is installed in {REINSTALL_AFTER_S} s",
                g.version
            ),
        ),
        _ => (
            Plan::Upload,
            format!("{why}; upload an image or install a release"),
        ),
    };
    // An image that never confirmed itself: whatever the request was, it ran.
    if app.state == AppState::Aborted {
        return reinstall(format!(
            "{} did not confirm itself",
            running.unwrap_or("the hub firmware")
        ));
    }
    match req {
        Some(r) if r.kind == Kind::Online => {
            return (
                Plan::Install(r.clone()),
                format!(
                    "installing {}",
                    if r.tag.is_empty() {
                        "the newest release"
                    } else {
                        &r.tag
                    }
                ),
            );
        }
        Some(_) => return (Plan::Upload, "waiting for an image (upload)".into()),
        None => {}
    }
    if app.state == AppState::Empty {
        return match good {
            Some(g) => (
                Plan::Reinstall(g.clone()),
                format!(
                    "no valid hub firmware; {} is installed in {REINSTALL_AFTER_S} s",
                    g.version
                ),
            ),
            None => (
                Plan::Upload,
                "no valid hub firmware: upload an image or install a release".into(),
            ),
        };
    }
    (Plan::Idle, "entered without a request".into())
}

/// What the application finds at its boot after a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// A new image runs.
    pub installed: bool,
    /// For the log and `firmware/status`.
    pub message: String,
}

/// The request's outcome, `running` being the application's version.
pub fn outcome(req: &Request, running: &str) -> Outcome {
    let now = plain(running);
    let changed = now != plain(&req.from);
    let (installed, message) = match (req.kind, req.version()) {
        (Kind::Online, Some(want)) if want == now => (true, format!("installed {}", req.tag)),
        (Kind::Online, Some(_)) => (
            false,
            format!("the updater did not install {} (running {now})", req.tag),
        ),
        (Kind::Online, None) if changed => (true, format!("installed {now}")),
        (Kind::Online, None) => (false, format!("no other release installed (running {now})")),
        (Kind::Upload, _) if changed => (true, format!("installed {now} (upload)")),
        (Kind::Upload, _) => (false, format!("no new image installed (running {now})")),
    };
    Outcome { installed, message }
}

/// The application slot during the updater's run, for [`idle_exit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotNow {
    /// What it held at the updater's start, [`AppState::Empty`] once a
    /// write that did not finish erased its first sector.
    pub app: AppState,
    /// A write began and did not finish (cut short or refused): the slot no
    /// longer holds what it held, or holds an image that failed its checks.
    pub written: bool,
    /// Selecting it failed (its image did not verify): never tried again.
    pub select_failed: bool,
    /// The hub's failed runs in a row ([`nvs::FAILS`]).
    pub fails: u8,
}

/// What the updater does when no client has acted for [`IDLE_EXIT_S`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleExit {
    /// Nothing (not idle long enough, busy, or nothing it may do).
    Stay,
    /// Boot the application: the image it found at its start, untouched.
    Boot,
    /// Install the last good release: the slot holds nothing bootable.
    /// Once per start of the updater.
    Reinstall,
}

/// The updater's idle exit, asked every few seconds: `idle_s` since the
/// last client request, `busy` while an install, upload or reboot runs,
/// `can_fetch` when it can install the last good release (it knows one and
/// trusts TLS roots), `reinstalled` once it tried that. A slot a write
/// touched, or one whose select failed, is never booted from here: every
/// select erases otadata, and the image would not be the one checked. A
/// bootable image is booted after [`idle_exit_after_s`] of the hub's
/// failed runs, so one that fails every trial does not wear otadata out.
pub fn idle_exit(
    slot: SlotNow,
    idle_s: u32,
    busy: bool,
    can_fetch: bool,
    reinstalled: bool,
) -> IdleExit {
    if busy || idle_s < IDLE_EXIT_S {
        return IdleExit::Stay;
    }
    let bootable = !slot.written
        && !slot.select_failed
        && matches!(slot.app, AppState::Valid | AppState::Aborted);
    if bootable {
        if idle_s >= idle_exit_after_s(slot.fails) {
            IdleExit::Boot
        } else {
            IdleExit::Stay
        }
    } else if can_fetch && !reinstalled {
        IdleExit::Reinstall
    } else {
        IdleExit::Stay
    }
}

/// A restart armed before the application hands itself to the updater
/// ([`hand_over`]): a thread that waits for the go-ahead.
pub trait Armed {
    /// Restart (after the reply to the client).
    fn go(self);
    /// No restart: the thread ends.
    fn cancel(self);
}

/// The application hands itself to the updater: the restart is armed
/// first (`arm`: a thread waiting for the go-ahead, its stack taken now),
/// then the request is stored and `factory` selected (`select`), then the
/// restart goes ahead. A restart that cannot start changes nothing: otadata
/// must never point at the updater while the application keeps running (a
/// client would wait for a restart that never comes, and the next unrelated
/// reset would start the updater, waiting for an upload nobody sends). A
/// select that fails cancels the restart.
pub fn hand_over<A: Armed>(
    arm: impl FnOnce() -> Result<A, String>,
    select: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let armed = arm()?;
    match select() {
        Ok(()) => {
            armed.go();
            Ok(())
        }
        Err(e) => {
            armed.cancel();
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_trial_ends_only_by_a_confirmation_that_succeeded() {
        use super::TrialStep::{Confirm, GiveUp, Wait};
        use super::trial_step;
        // Healthy from the start: not before a minute.
        assert_eq!(trial_step(59, None, || true), Wait);
        assert_eq!(trial_step(60, None, || true), Confirm);
        // Never healthy: until the deadline.
        assert_eq!(trial_step(599, None, || false), Wait);
        assert_eq!(trial_step(600, None, || false), GiveUp);
        // Healthy only at the last moment still counts.
        assert_eq!(trial_step(600, None, || true), Confirm);
        // A failed confirmation: again after 10 s, and the deadline stays.
        assert_eq!(trial_step(69, Some(60), || true), Wait);
        assert_eq!(trial_step(70, Some(60), || true), Confirm);
        assert_eq!(trial_step(600, Some(60), || true), GiveUp);
        assert_eq!(trial_step(601, Some(600), || true), GiveUp);
    }

    #[test]
    fn only_resets_by_hand_count_as_quick_resets() {
        use super::{QUICK_RESETS, quick_reset};
        let mut n = 0;
        for i in 1..QUICK_RESETS {
            let (m, updater) = quick_reset(n, true);
            assert_eq!((m, updater), (i, false));
            n = m;
        }
        // A crash loop, then the updater's restart into a new image, also
        // over the count an older version left.
        assert_eq!(quick_reset(0, false), (0, false));
        assert_eq!(quick_reset(n, false), (n, false));
        assert_eq!(quick_reset(n, true), (0, true));
    }

    #[test]
    fn a_crash_loop_with_a_broken_updater_waits_ever_longer() {
        use super::{AfterCrash::*, IDLE_EXIT_MAX_S, RECOVERY_WAIT_S, after_crash};
        assert_eq!(after_crash(1, 3, false, 0), Restart);
        assert_eq!(after_crash(3, 3, false, 5), Restart);
        assert_eq!(after_crash(4, 3, true, 0), Updater);
        // Broken: no endless restarts, waits from 10 minutes doubling to 4 hours.
        assert_eq!(after_crash(4, 3, false, 0), Wait(RECOVERY_WAIT_S));
        assert_eq!(after_crash(4, 3, false, 1), Wait(2 * RECOVERY_WAIT_S));
        assert_eq!(after_crash(4, 3, false, 4), Wait(16 * RECOVERY_WAIT_S));
        assert_eq!(after_crash(4, 3, false, 5), Wait(IDLE_EXIT_MAX_S));
        assert_eq!(after_crash(9, 3, false, 40), Wait(IDLE_EXIT_MAX_S));
    }

    use super::*;

    fn online(tag: &str) -> Request {
        Request {
            kind: Kind::Online,
            tag: tag.into(),
            board: "thread-br-s3-hub-4mb-opi".into(),
            size: None,
            sha256: None,
            from: "0.5.0".into(),
        }
    }

    fn app(v: &str, state: AppState) -> App {
        App {
            version: Some(v.into()),
            state,
        }
    }

    #[test]
    fn records_round_trip() {
        let r = Request {
            size: Some(2_900_000),
            sha256: Some([0xAB; 32]),
            ..online("hub-v0.5.1")
        };
        let s = r.encode().unwrap();
        assert!(s.starts_with("v1;kind=online;tag=hub-v0.5.1;board=thread-br-s3-hub-4mb-opi;from=0.5.0;size=2900000;sha256=abab"));
        assert_eq!(Request::parse(&s), Ok(r));
        let u = Request {
            kind: Kind::Upload,
            tag: String::new(),
            ..online("")
        };
        assert_eq!(Request::parse(&u.encode().unwrap()), Ok(u));
        let g = Good {
            version: "0.5.0".into(),
            board: "thread-br-s3-hub-4mb".into(),
        };
        assert_eq!(Good::parse(&g.encode().unwrap()), Ok(g.clone()));
        assert_eq!(g.tag(), "hub-v0.5.0");
        // Unknown fields are skipped (a newer app); a value may not break the format.
        assert!(Request::parse("v1;kind=upload;later=1").is_ok());
        assert!(Request::parse("v2;kind=upload").is_err());
        assert!(Request::parse("v1;tag=x").is_err());
        assert!(online("a;b").encode().is_err());
        assert!(Good::parse("v1;version=0.5.0").is_err());
    }

    #[test]
    fn the_updater_follows_the_request() {
        let r = online("hub-v0.5.1");
        let good = Good {
            version: "0.5.0".into(),
            board: r.board.clone(),
        };
        let valid = app("tbr-hub-0.5.0", AppState::Valid);
        assert_eq!(
            plan(Some(&r), &valid, Some(&good)).0,
            Plan::Install(r.clone())
        );
        // A write cut short (power, reset): the request is still there, it starts again.
        assert_eq!(
            plan(
                Some(&r),
                &App {
                    version: None,
                    state: AppState::Empty
                },
                Some(&good)
            )
            .0,
            Plan::Install(r.clone())
        );
        let u = Request {
            kind: Kind::Upload,
            ..r.clone()
        };
        assert_eq!(plan(Some(&u), &valid, None).0, Plan::Upload);
        assert_eq!(plan(None, &valid, Some(&good)).0, Plan::Idle);
    }

    #[test]
    fn an_image_that_never_confirmed_brings_back_the_last_good_one() {
        let r = online("hub-v0.5.1");
        let good = Good {
            version: "0.5.0".into(),
            board: r.board.clone(),
        };
        let failed = app("tbr-hub-0.5.1", AppState::Aborted);
        // The request is not run again: it installed the image that failed.
        let (p, why) = plan(Some(&r), &failed, Some(&good));
        assert_eq!(p, Plan::Reinstall(good.clone()));
        assert!(why.contains("0.5.1 did not confirm itself"), "{why}");
        // The last good one is the one that failed (a crash loop after it confirmed once): wait.
        assert_eq!(
            plan(None, &app("tbr-hub-0.5.0", AppState::Aborted), Some(&good)).0,
            Plan::Upload
        );
        assert_eq!(plan(None, &failed, None).0, Plan::Upload);
        // Nothing valid in the slot, no request.
        assert_eq!(
            plan(
                None,
                &App {
                    version: None,
                    state: AppState::Empty
                },
                Some(&good)
            )
            .0,
            Plan::Reinstall(good)
        );
    }

    #[test]
    fn the_app_reports_the_outcome() {
        assert!(outcome(&online("hub-v0.5.1"), "tbr-hub-0.5.1").installed);
        let o = outcome(&online("hub-v0.5.1"), "tbr-hub-0.5.0");
        assert_eq!(
            (o.installed, o.message.as_str()),
            (
                false,
                "the updater did not install hub-v0.5.1 (running 0.5.0)"
            )
        );
        assert!(outcome(&online(""), "tbr-hub-0.5.2").installed);
        assert!(!outcome(&online(""), "tbr-hub-0.5.0").installed);
        let u = Request {
            kind: Kind::Upload,
            ..online("")
        };
        assert_eq!(
            outcome(&u, "tbr-hub-0.6.0").message,
            "installed 0.6.0 (upload)"
        );
        assert!(!outcome(&u, "tbr-hub-0.5.0").installed);
        assert_eq!(plain("hub-v0.5.1"), "0.5.1");
        assert_eq!(plain("zrh-slzb06-0.5.1"), "0.5.1");
        assert_eq!(plain("zrh-lite-0.5.0-rc.1"), "0.5.0-rc.1");
    }

    /// The updater's loop (every 5 s for a day) with the slot's select as
    /// the firmware does it: the image verified first, then otadata erased
    /// and the slot selected. Counts the selects tried, the otadata erases
    /// and the reinstalls started.
    fn day(mut slot: SlotNow, image_verifies: bool, can_fetch: bool) -> (u32, u32, u32) {
        let (mut selects, mut erases, mut reinstalls) = (0, 0, 0);
        let mut reinstalled = false;
        // A client acted at 0 (the upload); nobody after.
        for t in (0..24 * 3600).step_by(5) {
            match idle_exit(slot, t, false, can_fetch, reinstalled) {
                IdleExit::Stay => {}
                IdleExit::Boot => {
                    selects += 1;
                    if image_verifies {
                        erases += 1;
                        return (selects, erases, reinstalls);
                    }
                    slot.select_failed = true;
                }
                IdleExit::Reinstall => {
                    reinstalls += 1;
                    // It fails too (no network): the slot stays as it is.
                    reinstalled = true;
                }
            }
        }
        (selects, erases, reinstalls)
    }

    #[test]
    fn a_valid_image_boots_after_the_idle_time() {
        let slot = SlotNow {
            app: AppState::Valid,
            written: false,
            select_failed: false,
            fails: 0,
        };
        assert_eq!(
            idle_exit(slot, IDLE_EXIT_S - 1, false, true, false),
            IdleExit::Stay
        );
        assert_eq!(
            idle_exit(slot, IDLE_EXIT_S, true, true, false),
            IdleExit::Stay,
            "busy"
        );
        assert_eq!(
            idle_exit(slot, IDLE_EXIT_S, false, false, false),
            IdleExit::Boot
        );
        let aborted = SlotNow {
            app: AppState::Aborted,
            ..slot
        };
        assert_eq!(
            idle_exit(aborted, IDLE_EXIT_S, false, true, false),
            IdleExit::Boot
        );
        assert_eq!(day(slot, true, true), (1, 1, 0));
    }

    #[test]
    fn a_write_cut_short_or_refused_is_never_booted() {
        // An interrupted upload, or an image refused at its end (PSRAM
        // variant, SHA-256): the write erased the slot's first sector.
        let slot = SlotNow {
            app: AppState::Empty,
            written: true,
            select_failed: false,
            fails: 0,
        };
        assert_eq!(
            day(slot, false, true),
            (0, 0, 1),
            "the last good release, once"
        );
        assert_eq!(
            day(slot, false, false),
            (0, 0, 0),
            "nothing to install: it waits"
        );
        // The slot's state from the start is stale; the write counts.
        let stale = SlotNow {
            app: AppState::Valid,
            ..slot
        };
        assert_eq!(day(stale, true, false), (0, 0, 0));
    }

    #[test]
    fn a_failed_select_is_not_tried_again() {
        // Before: a select every 5 s, each erasing otadata (17 280 a day).
        let slot = SlotNow {
            app: AppState::Valid,
            written: false,
            select_failed: false,
            fails: 0,
        };
        assert_eq!(day(slot, false, false), (1, 0, 0));
        assert_eq!(day(slot, false, true), (1, 0, 1));
    }

    #[test]
    fn the_idle_wait_doubles_with_failed_runs() {
        let waits: Vec<u32> = (0..=8).map(idle_exit_after_s).collect();
        assert_eq!(
            waits,
            [600, 600, 1200, 2400, 4800, 9600, 14_400, 14_400, 14_400]
        );
        assert_eq!(idle_exit_after_s(u8::MAX), IDLE_EXIT_MAX_S);
    }

    /// An image that fails every trial, and no reinstall that helps (the
    /// last good release fails too, or no network): updater start, idle
    /// exit, select (one otadata erase), the hub's trial (it adds a failed
    /// run) failing after `trial_s`, the updater again. Selects in each of
    /// `days` days.
    fn failing_trials(days: u32, trial_s: u32, fails_counted: bool) -> Vec<u32> {
        let mut fails: u8 = 0;
        let mut t: u64 = 0;
        let mut per_day = vec![0; days as usize];
        let end = u64::from(days) * 86_400;
        while t < end {
            // The updater: nobody comes; every 5 s it asks.
            let slot = SlotNow {
                app: AppState::Aborted,
                written: false,
                select_failed: false,
                fails: if fails_counted { fails } else { 0 },
            };
            let mut idle = 0;
            while idle_exit(slot, idle, false, false, false) != IdleExit::Boot {
                idle += 5;
            }
            t += u64::from(idle);
            if t >= end {
                break;
            }
            per_day[(t / 86_400) as usize] += 1;
            // The hub on trial: one more failed run, then back.
            fails = fails.saturating_add(1);
            t += u64::from(trial_s);
        }
        per_day
    }

    #[test]
    fn an_image_failing_every_trial_is_booted_ever_more_rarely() {
        // Before: every cycle, some 75 to 140 selects a day (a crash at
        // once, or the 10-minute trial deadline).
        assert!(failing_trials(1, 30, false)[0] > 130);
        assert!(failing_trials(1, 600, false)[0] >= 70);
        for trial_s in [30, 600] {
            let days = failing_trials(30, trial_s, true);
            assert!(days[0] <= 12, "first day {days:?}");
            assert!(
                days[1..].iter().all(|&n| n <= 6),
                "then at most 6 a day: {days:?}"
            );
        }
    }

    #[test]
    fn a_healthy_run_brings_the_ten_minutes_back() {
        let slot = SlotNow {
            app: AppState::Valid,
            written: false,
            select_failed: false,
            fails: 5,
        };
        assert_eq!(
            idle_exit(slot, IDLE_EXIT_S, false, true, false),
            IdleExit::Stay
        );
        assert_eq!(
            idle_exit(slot, idle_exit_after_s(5), false, true, false),
            IdleExit::Boot
        );
        // The hub ran healthy and cleared the count.
        let healthy = SlotNow { fails: 0, ..slot };
        assert_eq!(
            idle_exit(healthy, IDLE_EXIT_S, false, true, false),
            IdleExit::Boot
        );
        // Nothing bootable: the last good release after 10 minutes whatever the count.
        let empty = SlotNow {
            app: AppState::Empty,
            ..slot
        };
        assert_eq!(
            idle_exit(empty, IDLE_EXIT_S, false, true, false),
            IdleExit::Reinstall
        );
    }

    /// What happened to an armed restart.
    #[derive(Debug, PartialEq)]
    enum Restart {
        Waiting,
        Go,
        Cancelled,
    }

    struct Fake<'a>(&'a std::cell::RefCell<Restart>);

    impl Armed for Fake<'_> {
        fn go(self) {
            *self.0.borrow_mut() = Restart::Go;
        }
        fn cancel(self) {
            *self.0.borrow_mut() = Restart::Cancelled;
        }
    }

    #[test]
    fn the_restart_is_armed_before_anything_points_at_the_updater() {
        let restart = std::cell::RefCell::new(Restart::Waiting);
        let selected = std::cell::Cell::new(false);
        let select = |ok: bool| {
            let selected = &selected;
            move || {
                selected.set(true);
                if ok {
                    Ok(())
                } else {
                    Err("NVS unavailable".to_string())
                }
            }
        };

        // The restart thread cannot start (no stack free): nothing selected.
        let r = hand_over(|| Err::<Fake<'_>, _>("no 8 KiB stack".into()), select(true));
        assert_eq!(r, Err("no 8 KiB stack".into()));
        assert!(!selected.get());

        // The select fails: the armed restart is cancelled.
        let r = hand_over(|| Ok(Fake(&restart)), select(false));
        assert_eq!(r, Err("NVS unavailable".into()));
        assert!(selected.get());
        assert_eq!(*restart.borrow(), Restart::Cancelled);

        // Both work: the restart goes ahead.
        *restart.borrow_mut() = Restart::Waiting;
        assert_eq!(hand_over(|| Ok(Fake(&restart)), select(true)), Ok(()));
        assert_eq!(*restart.borrow(), Restart::Go);
    }
}
