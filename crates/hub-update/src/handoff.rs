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
/// The updater boots a valid application again after this long without a
/// client (it was entered without a request, or the request is done).
pub const IDLE_EXIT_S: u32 = 600;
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
fn pairs(s: &str) -> Result<impl Iterator<Item = (&str, &str)>, String> {
    let mut it = s.split(';');
    if it.next() != Some("v1") {
        return Err(format!("not a v1 record: {s:?}"));
    }
    Ok(it.filter_map(|p| p.split_once('=')))
}

fn clean(v: &str) -> Result<&str, String> {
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
/// select erases otadata, and the image would not be the one checked.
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
        IdleExit::Boot
    } else if can_fetch && !reinstalled {
        IdleExit::Reinstall
    } else {
        IdleExit::Stay
    }
}

#[cfg(test)]
mod tests {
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
        };
        assert_eq!(day(slot, false, false), (1, 0, 0));
        assert_eq!(day(slot, false, true), (1, 0, 1));
    }
}
