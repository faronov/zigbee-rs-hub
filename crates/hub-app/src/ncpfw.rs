//! The NCP's own firmware update over ZRHP `FW_*` (spec 7.9): a signed
//! zigbee-rs NCP release goes into the NCP's inactive A/B slot while the
//! NCP keeps running, boots once as a trial and is confirmed only once the
//! hub has its network back. One code path for every hub whose radio is a
//! zigbee-rs ZRHP NCP with `NCP_FW_UPDATE`: the S3's H2 (firmware/hub
//! `ncpflash`, which keeps its ROM loader as the recovery path), a USB
//! radio of the Linux hub or `hubctl serve` ([`Hook`]).
//!
//! **The file** is the release's in-band update file (`…-fw-signed.bin`,
//! manifest `fw_update.file`, statement role `fw_update`): the app in an
//! imgtool/MCUboot envelope signed with the NCP's trusted key. Before a
//! byte goes to the NCP the hub checks ([`crate::espncp::Staging`]):
//!
//! - where it came from: its release statement (an upload's `release`,
//!   checked against the release keys compiled in), or the release
//!   manifest and its signature (the hub's own download, [`download`]),
//!   and the file's SHA-256 against either. An upload without either is
//!   `unauthenticated`: still taken (the offline path, as the hub's own
//!   update), the NCP's signature check stays the gate;
//! - what it is: an MCUboot envelope with its TLV areas, around an ESP
//!   image for this board's chip that is a zigbee-rs NCP built for this
//!   board, the envelope's version the image's;
//! - the version against the running one ([`version_check`]): an older
//!   image only with `allow_downgrade` (the NCP then gets `FW_BEGIN` flags
//!   bit0, which only a development NCP build honours), the same one only
//!   with `reinstall`.
//!
//! **The job** ([`run`]): `FW_GET_SLOTS` (not while a trial image runs),
//! the network backed up with its keys and kept (`network/backup` `keep`,
//! as before a ROM-loader flash), then `FW_BEGIN`, the `FW_WRITE`s in the
//! NCP's `max_chunk` with two in flight (the link's flow control does the
//! rest), `FW_FINISH`, `FW_ACTIVATE`. The NCP reboots into the trial image;
//! `hub_ncp` sees the new session, checks the running slot and version,
//! resumes the network and sends `FW_CONFIRM` only with the network the
//! hub owns up and its NWK frame counter not below the one before the
//! activation. Without it the NCP goes back to the previous image by
//! itself (a reset, or its 10-minute trial window): the job reports the
//! rollback. A transfer that fails is `FW_ABORT`ed; an activation the NCP
//! did not reboot into is aborted too.
//!
//! **The choice** ([`choose`]): `FW_*` when the staged file is the in-band
//! update file and the NCP running now is a zigbee-rs NCP for this board
//! and chip with `NCP_FW_UPDATE`, answering, not on trial; otherwise the
//! platform's recovery path (the S3's ROM loader writes the envelope's ESP
//! image), or a refusal where there is none.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hub_coord::FwUpdateMethod;
use hub_coord::{FwImage, FwPhase, FwSource, FwTimings, NetworkAdmin, SessionState};
use hub_devices::hub::ApiError;
use hub_update::fetch::{self, Fetch};
use hub_update::release::{self, NCP_REPO, Signature, Spec, Want};
use hub_update::statement::{Provenance, Statement};
use log::{info, warn};
use hub_devices::json;
use serde_json::Value as J;

use crate::App;
use crate::backend::select::{self, BeforeFlash};
use crate::espncp::{self, Part, Staging, Target};
use crate::local::Local;
use crate::selfupdate::{LOCK, NCP_UPDATE};

/// `SYS_GET_INFO.product` of a zigbee-rs NCP.
pub const PRODUCT: &str = "zigbee-rs-ncp";
/// `FW_BEGIN.format`: an ESP application image (in its envelope).
pub const FORMAT_ESP_APP: u8 = 1;
/// `FW_BEGIN.flags` bit0: a downgrade (development NCP builds only).
pub const FLAG_ALLOW_DOWNGRADE: u8 = 0x01;
/// How long the trial image may take to come back with the network and
/// be confirmed: the NCP's own trial window is 10 minutes.
pub const CONFIRM_WAIT: Duration = Duration::from_secs(13 * 60);
/// An activation the NCP has not rebooted into after this is aborted.
pub const RESTART_WAIT: Duration = Duration::from_secs(120);

/// An update's options (`ncp/update/start`, `ncp/update/online`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Opts {
    /// An older image (`FW_BEGIN` flags bit0: a development NCP build only).
    pub allow_downgrade: bool,
    /// The version the NCP runs, again (into its other slot).
    pub reinstall: bool,
    /// No backup when the NCP's network cannot be backed up.
    pub force: bool,
}

impl Opts {
    /// From a request's flags.
    pub fn from_request(req: &J) -> Self {
        let flag = |k: &str| req[k].as_bool().unwrap_or(false);
        Opts { allow_downgrade: flag("allow_downgrade"), reinstall: flag("reinstall"), force: flag("force") }
    }
}

/// `0xMMmmrrrr` of a version text (`0.1.9`, `zigbee-rs NCP 0.1.10-dev`).
pub fn version_word(text: &str) -> Option<u32> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let mut parts = text[start..].split(|c: char| !c.is_ascii_digit() && c != '.').next()?.split('.');
    let mut next = || parts.next().map_or(Some(0), |p| p.parse::<u32>().ok());
    let (major, minor, rev) = (next()?, next()?, next()?);
    (major <= 0xFF && minor <= 0xFF && rev <= 0xFFFF).then_some(major << 24 | minor << 16 | rev)
}

/// `major.minor.revision` of a version word.
pub fn version_text(word: u32) -> String {
    format!("{}.{}.{}", word >> 24, (word >> 16) & 0xFF, word & 0xFFFF)
}

/// The anti-rollback rule, as the hub's own update: an older image only
/// with `allow_downgrade`, the running version only with `reinstall`.
/// The `FW_BEGIN` flags.
pub fn version_check(running: Option<u32>, offered: u32, o: &Opts) -> Result<u8, ApiError> {
    let Some(running) = running else { return Ok(0) };
    if offered < running {
        if !o.allow_downgrade {
            return Err(ApiError::new(
                "downgrade",
                format!(
                    "the NCP runs {}, this image is {}: an older image is not installed (send allow_downgrade; a release NCP \
                     build refuses it all the same, only a development build takes one)",
                    version_text(running),
                    version_text(offered)
                ),
            ));
        }
        return Ok(FLAG_ALLOW_DOWNGRADE);
    }
    if offered == running && !o.reinstall {
        return Err(ApiError::new(
            "same_version",
            format!("the NCP runs {} already: send reinstall to install it again (into its other slot)", version_text(running)),
        ));
    }
    Ok(0)
}

/// The NCP running now, as far as `FW_*` goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    /// Its firmware text (`SYS_NEGOTIATE.fw`).
    pub fw: String,
    /// Its version word, from that text.
    pub version: Option<u32>,
    /// Its `SYS_GET_INFO.board`.
    pub board: String,
}

/// `espimage` chip id of a ZRHP `SYS_NEGOTIATE.chip`.
fn zrhp_chip(chip: u8) -> Option<u16> {
    use hub_core::espimage::chip as c;
    match chip {
        1 => Some(c::ESP32H2),
        2 => Some(c::ESP32C6),
        _ => None,
    }
}

/// Why the running NCP takes no `FW_*` now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotReady {
    /// For the API.
    pub why: String,
    /// A state that passes (a session resyncing, resuming, the NCP
    /// restarting): wait for it ([`wait_ready`]) rather than take the
    /// recovery path. Otherwise the NCP cannot take `FW_*` as it is (no
    /// `NCP_FW_UPDATE`, another product, board or chip, no common
    /// protocol).
    pub transient: bool,
}

impl NotReady {
    fn transient(why: String) -> Self {
        NotReady { why, transient: true }
    }

    fn permanent(why: String) -> Self {
        NotReady { why, transient: false }
    }
}

/// How long a session that is not ready (a link resync, the NCP
/// restarting) is waited for before the NCP counts as not answering.
pub const SESSION_WAIT: Duration = Duration::from_secs(30);

/// Whether the NCP running now takes `FW_*` for `target` (no I/O): the
/// running NCP, or why not.
pub fn zrhp_check(net: &dyn NetworkAdmin, target: &Target) -> Result<Running, NotReady> {
    if net.firmware().is_none() {
        return Err(NotReady::permanent("this backend updates no NCP over its link".into()));
    }
    let st = net.status().ok_or_else(|| NotReady::transient("the backend reports no NCP status".into()))?;
    match st.session {
        SessionState::Ready => {}
        SessionState::Incompatible | SessionState::Stopped => {
            return Err(NotReady::permanent(format!("the NCP does not answer the hub (session {:?})", st.session)));
        }
        s => return Err(NotReady::transient(format!("the NCP does not answer the hub (session {s:?})"))),
    }
    let ncp = st.ncp.as_ref().ok_or_else(|| NotReady::transient("the NCP has not described itself".into()))?;
    let running = Running { fw: ncp.fw.clone(), version: version_word(&ncp.fw), board: ncp.board.clone() };
    if st.caps.as_ref().and_then(|c| c.fw_update) != Some(FwUpdateMethod::ZrhpAb) {
        return Err(NotReady::permanent(format!("the NCP ({}) does not offer FW_* (no NCP_FW_UPDATE)", ncp.fw)));
    }
    if ncp.product != PRODUCT {
        return Err(NotReady::permanent(format!("the NCP is {:?}, not a zigbee-rs NCP", ncp.product)));
    }
    if !target.boards.iter().any(|b| *b == ncp.board.as_bytes()) {
        return Err(NotReady::permanent(format!("the NCP is built for {:?}, not {}", ncp.board, target.name)));
    }
    if zrhp_chip(ncp.chip).is_some_and(|c| c != target.chip) {
        return Err(NotReady::permanent(format!(
            "the NCP reports another chip (ZRHP chip {}) than {}",
            ncp.chip, target.name
        )));
    }
    Ok(running)
}

/// [`zrhp_check`], its reason only.
pub fn zrhp_ready(net: &dyn NetworkAdmin, target: &Target) -> Result<Running, String> {
    zrhp_check(net, target).map_err(|e| e.why)
}

/// [`zrhp_check`] until it is ready or not for a lasting reason, or `max`
/// passed (then the transient reason, as the NCP not answering for `max`).
pub fn wait_ready(net: &dyn NetworkAdmin, target: &Target, max: Duration) -> Result<Running, NotReady> {
    let t0 = Instant::now();
    loop {
        match zrhp_check(net, target) {
            Err(e) if e.transient && t0.elapsed() < max => std::thread::sleep(Duration::from_millis(250)),
            Err(e) if e.transient => {
                return Err(NotReady::transient(format!("{} for {} s", e.why, max.as_secs())));
            }
            r => return r,
        }
    }
}

/// How a staged image goes onto the NCP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    /// Over the NCP's own link: `FW_*` into its other slot.
    Zrhp(Running),
    /// Not now, for a reason that passes (a link resync, the NCP
    /// restarting): wait ([`wait_ready`]), then choose again. Not a reason
    /// for the recovery path, which checks neither the version policy nor
    /// the NCP's signature.
    Wait(String),
    /// Not over `FW_*`, for this lasting reason: the platform's recovery
    /// path.
    Recovery(String),
}

impl Method {
    /// As in the API.
    pub fn as_str(&self) -> &'static str {
        match self {
            Method::Zrhp(_) => "zrhp",
            Method::Wait(_) => "auto",
            Method::Recovery(_) => "rom",
        }
    }
}

/// `FW_*` for the in-band update file when the running NCP takes it;
/// otherwise why not.
pub fn choose(net: &dyn NetworkAdmin, set: &Staging) -> Method {
    if set.fw_update().is_none() {
        return Method::Recovery("the staged file is an app (…-app.bin): FW_* takes the signed in-band update file (…-fw-signed.bin)".into());
    }
    // A layout change goes through the ROM loader with the whole set.
    let (flash, fault) = layout_facts(net);
    if let Err(e) = set.layout_check(flash, fault, false) {
        return Method::Recovery(e.message);
    }
    match zrhp_check(net, set.target()) {
        Ok(r) => Method::Zrhp(r),
        Err(NotReady { why, transient: true }) => Method::Wait(why),
        Err(NotReady { why, .. }) => Method::Recovery(why),
    }
}

/// The job under way, or the last one: shared with the status.
#[derive(Debug, Clone, Default)]
pub struct Job {
    /// It runs.
    pub running: bool,
    /// What it does.
    pub phase: &'static str,
    /// `zrhp` or `rom`.
    pub method: &'static str,
    /// The image's version.
    pub version: String,
    /// Its size.
    pub total: u32,
    /// How it ended: `confirmed`, `rolled_back`, `failed`.
    pub result: Option<&'static str>,
    /// What happened, in words.
    pub message: String,
    /// The steps' times.
    pub timings: FwTimings,
    /// The network kept before it (its extended PAN ID).
    pub backup_epid: Option<String>,
}

/// [`Job`] behind a lock (a `static` on the ESP hubs).
#[derive(Debug, Default)]
pub struct JobCell(Mutex<Option<Job>>);

impl JobCell {
    /// No job yet.
    pub const fn new() -> Self {
        JobCell(Mutex::new(None))
    }

    fn with<R>(&self, f: impl FnOnce(&mut Job) -> R) -> R {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        f(g.get_or_insert_with(Job::default))
    }

    /// What the job does now.
    pub fn phase(&self, p: &'static str) {
        info!("ncp fw: {p}");
        self.with(|j| j.phase = p);
    }

    /// A job runs.
    pub fn running(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|j| j.running)
    }

    /// Marks a job started (`false`: one runs).
    pub fn start(&self, version: String, total: u32) -> bool {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_some_and(|j| j.running) {
            return false;
        }
        *g = Some(Job { running: true, phase: "starting", method: "zrhp", version, total, ..Job::default() });
        true
    }

    /// Ends a step that is not the update (a download) without a result:
    /// the job slot is free again.
    pub fn pause(&self, phase: &'static str, message: String) {
        self.with(|j| {
            j.running = false;
            j.phase = phase;
            j.message = message;
            j.result = None;
        });
    }

    /// Ends the job with `r`.
    pub fn end(&self, r: &Result<String, String>, timings: FwTimings) {
        self.with(|j| {
            j.running = false;
            j.timings = timings;
            match r {
                Ok(m) => {
                    j.phase = "done";
                    j.result = Some("confirmed");
                    j.message = m.clone();
                }
                Err(m) => {
                    j.phase = "failed";
                    if j.result.is_none() {
                        j.result = Some("failed");
                    }
                    j.message = m.clone();
                }
            }
        });
    }

    /// The job for the API, its transfer's progress live from `net`.
    pub fn json(&self, net: Option<&dyn NetworkAdmin>) -> J {
        let Some(j) = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return J::Null };
        let fw = net.and_then(|n| n.firmware());
        // Sent in full once it went past the transfer.
        let (mut sent, mut phase) = (if matches!(j.result, Some("confirmed" | "rolled_back")) { j.total } else { 0 }, j.phase);
        if j.running
            && let Some(fw) = fw
        {
            match fw.pending() {
                FwPhase::Staging { written, .. } => {
                    sent = written;
                    phase = "sending";
                }
                FwPhase::Verifying { .. } => {
                    sent = j.total;
                    phase = "verifying (the NCP)";
                }
                FwPhase::Activated { .. } => {
                    sent = j.total;
                    phase = "restarting into the new image";
                }
                _ => {}
            }
        }
        let t = if j.running { fw.map_or(j.timings, |f| f.timings()) } else { j.timings };
        json!({
            "running": j.running,
            "method": j.method,
            "phase": phase,
            "version": j.version,
            "sent": sent,
            "total": j.total,
            "result": j.result,
            "message": j.message,
            "backup_epid": j.backup_epid,
            "timings": timings_json(&t),
        })
    }
}

fn timings_json(t: &FwTimings) -> J {
    json!({
        "transfer_ms": t.transfer_ms,
        "verify_ms": t.verify_ms,
        "verify_silence_ms": t.verify_silence_ms,
        "activate_ms": t.activate_ms,
        "activate_silence_ms": t.activate_silence_ms,
        "restart_ms": t.restart_ms,
        "link_resyncs": t.link_resyncs,
    })
}

/// The staged file's bytes for `FW_WRITE`.
struct Bytes<'a>(&'a [u8]);

impl FwSource for Bytes<'_> {
    fn read_at(&mut self, offset: u32, buf: &mut [u8]) -> std::io::Result<usize> {
        let data = self.0.get(offset as usize..).unwrap_or(&[]);
        let n = data.len().min(buf.len());
        buf[..n].copy_from_slice(&data[..n]);
        Ok(n)
    }
}

/// Releases [`LOCK`] when dropped.
struct Locked;

impl Drop for Locked {
    fn drop(&mut self) {
        LOCK.give(NCP_UPDATE);
    }
}

fn secs(ms: u32) -> String {
    format!("{:.1} s", f64::from(ms) / 1000.0)
}

/// The update of `set`'s in-band update file over `FW_*` (module docs),
/// on the caller's thread; `job` was [`JobCell::start`]ed. Its message, or
/// why it failed (the NCP then runs its previous image).
pub fn run(app: &App, set: &Staging, opts: &Opts, job: &JobCell) -> Result<String, String> {
    let net = app.network_admin();
    let r = run_inner(app, &*net, set, opts, job);
    let timings = net.firmware().map(|f| f.timings()).unwrap_or_default();
    match &r {
        Ok(m) => warn!("ncp fw: {m}"),
        Err(m) => warn!("ncp fw: update failed: {m}"),
    }
    job.end(&r, timings);
    r
}

fn run_inner(app: &App, net: &dyn NetworkAdmin, set: &Staging, opts: &Opts, job: &JobCell) -> Result<String, String> {
    job.phase("checking");
    let (staged, envelope) = set.fw_update().ok_or("no in-band update file (fw_update) staged")?;
    let fw = net.firmware().ok_or("this backend updates no NCP over its link")?;
    let running = match zrhp_check(net, set.target()) {
        Err(e) if e.transient => {
            // A link resync or an NCP restarting: not a reason to fail.
            job.phase("waiting for the NCP");
            warn!("ncp fw: {}: waiting up to {} s", e.why, SESSION_WAIT.as_secs());
            wait_ready(net, set.target(), SESSION_WAIT).map_err(|e| e.why)?
        }
        r => r.map_err(|e| e.why)?,
    };
    // Not over FW_* when the layout changes (also after a download).
    let (flash, fault) = layout_facts(net);
    set.layout_check(flash, fault, false).map_err(|e| e.message)?;
    job.phase("checking");
    // The running slot's version is the NCP's own word for it.
    let slots = fw.slots().map_err(|e| format!("FW_GET_SLOTS: {e}"))?;
    let run_slot = slots.iter().find(|s| matches!(s.state, 1 | 2)).copied();
    if run_slot.is_some_and(|s| s.state == 2) {
        return Err("the NCP runs a trial image that is not confirmed yet: its other slot is the rollback target".into());
    }
    let running_version = run_slot.map(|s| s.version).filter(|v| *v != 0).or(running.version);
    let version = envelope.version_word();
    let flags = version_check(running_version, version, opts).map_err(|e| e.message)?;
    if <[u8; 32]>::from(<sha2::Sha256 as sha2::Digest>::digest(&staged.data)) != staged.sha256 {
        return Err("the staged file is damaged in RAM: upload it again".into());
    }
    let image = FwImage { size: staged.data.len() as u32, sha256: staged.sha256, version, format: FORMAT_ESP_APP, flags };
    fw.preflight(&image).map_err(|e| e.to_string())?;
    LOCK.take(NCP_UPDATE).map_err(|h| format!("{h} is running"))?;
    let _locked = Locked;

    // The network, backed up with its keys and kept first.
    job.phase("backing up the network");
    let mut local = Local::open(app)?;
    let info = local.call("network/info", json!({}), Duration::from_secs(10))?;
    match select::before_flash(Some(&info), false, opts.force) {
        BeforeFlash::Refuse(why) => return Err(why),
        BeforeFlash::Skip => {}
        BeforeFlash::Backup { required } => {
            let r = local.call("network/backup", json!({"keys": true, "keep": true}), Duration::from_secs(120));
            if let Some(epid) = select::backed_up(required, r)? {
                warn!("ncp fw: network {epid} backed up and kept");
                job.with(|j| j.backup_epid = Some(epid));
            }
        }
    }
    drop(local);

    job.phase("sending");
    warn!(
        "ncp fw: {} B of zigbee-rs NCP {} ({}) over FW_* (running {})",
        image.size,
        envelope.version_text(),
        staged.authenticity.text(),
        running.fw
    );
    let slot = fw.update(&image, &mut Bytes(&staged.data)).map_err(|e| {
        // The step that failed, in the backend's words (`FW_FINISH: …`).
        let step = match fw.pending() {
            FwPhase::Failed(w) => w,
            _ => e.to_string(),
        };
        let hint = if step.contains("SecurityError") {
            " (the NCP's check of the image failed: its hash or signature)"
        } else if step.contains("AccessDenied") {
            " (the NCP refused it: not signed with a key it trusts, or a downgrade it does not take)"
        } else {
            ""
        };
        format!("{step}{hint}: nothing was activated, the NCP keeps {}", running.fw)
    })?;

    job.phase("restarting into the new image");
    let t0 = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(250));
        match fw.pending() {
            FwPhase::Confirmed { version: v } if v == version => {
                job.phase("confirmed");
                let t = fw.timings();
                return Ok(format!(
                    "zigbee-rs NCP {} runs from slot {slot} and is confirmed, the network is back: {} B sent in {}, verified by the \
                     NCP in {} (its link silent {} at most), activated in {} (silent {}), restarted in {}",
                    envelope.version_text(),
                    image.size,
                    secs(t.transfer_ms),
                    secs(t.verify_ms),
                    secs(t.verify_silence_ms),
                    secs(t.activate_ms),
                    secs(t.activate_silence_ms),
                    secs(t.restart_ms)
                ));
            }
            FwPhase::Confirmed { version: v } => {
                return Err(format!("the NCP confirmed {} instead of {}", version_text(v), envelope.version_text()));
            }
            FwPhase::RolledBack { expected, running } => {
                job.with(|j| j.result = Some("rolled_back"));
                return Err(format!(
                    "the NCP went back to {} (the trial image {} did not come back with the network, or it was reset before \
                     its confirmation); the network kept as before",
                    version_text(running),
                    version_text(expected)
                ));
            }
            FwPhase::Failed(why) => {
                return Err(why);
            }
            FwPhase::Activated { .. } if t0.elapsed() > RESTART_WAIT => {
                // Still the old image, confirmed: the activation was lost.
                if let Ok(slots) = fw.slots()
                    && slots.iter().any(|s| s.state == 1 && Some(s.slot) == run_slot.map(|r| r.slot))
                {
                    let _ = fw.abort();
                    return Err(format!(
                        "the NCP did not restart into the new image within {} s: aborted, it keeps {}",
                        RESTART_WAIT.as_secs(),
                        running.fw
                    ));
                }
            }
            _ => {}
        }
        if t0.elapsed() > CONFIRM_WAIT {
            return Err(format!(
                "no confirmation within {} minutes: the trial image rolls back by itself at its next reset",
                CONFIRM_WAIT.as_secs() / 60
            ));
        }
    }
}

/// What [`download`] staged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Downloaded {
    /// The release's tag.
    pub tag: String,
    /// Its version.
    pub version: String,
    /// The file.
    pub name: String,
}

/// The hub's own download of a zigbee-rs NCP release's in-band update file
/// for `set`'s board into `set` (`tag`: that release; `None`: the newest,
/// not older than `running`): the manifest and its signature checked
/// against the release keys compiled in, the file against the manifest's
/// size and SHA-256 as it arrives (staged `verified`). An unsigned release
/// is refused while this hub has release keys.
pub fn download(f: &dyn Fetch, set: &mut Staging, tag: Option<&str>, running: Option<&str>, app_max: u32) -> Result<Downloaded, String> {
    download_with(f, &release::releases_url(NCP_REPO), &release::release_keys(), set, tag, running, app_max)
}

/// [`download`] from `base` with `keys` (tests).
pub fn download_with(
    f: &dyn Fetch,
    base: &str,
    keys: &[[u8; 32]],
    set: &mut Staging,
    tag: Option<&str>,
    running: Option<&str>,
    app_max: u32,
) -> Result<Downloaded, String> {
    let target = set.target();
    // The image built for the NCP's flash (a 2 MB H2 needs its own).
    let board = target.release_board_for(set.ncp_flash()).ok_or_else(|| target.no_image_for(set.ncp_flash()))?;
    let floor: Vec<&str> = running.into_iter().collect();
    let spec = Spec { repo: NCP_REPO, prefix: "ncp-v", board, current: running, tag, floor: &floor };
    f.ready()?;
    let r = (|| {
        let offer = release::check_direct_for(f, base, &spec, keys, Want::FwUpdate)?;
        let key_id = match offer.signature {
            Signature::Verified(id) => Some(id),
            Signature::Unchecked => None,
            Signature::Unsigned => return Err(format!("{}: the release's manifest is not signed: not installed", offer.tag)),
        };
        let file = &offer.file;
        let statement = Statement {
            repository: NCP_REPO.into(),
            tag: offer.tag.clone(),
            board: board.into(),
            role: Part::FwUpdate.as_str().into(),
            name: file.name.clone(),
            size: file.size,
            sha256: file.sha256,
        };
        set.begin_with(Part::FwUpdate, file.size, Some(file.sha256), app_max, Provenance::vouched(statement, key_id))
            .map_err(|e| e.message)?;
        info!("ncp fw: downloading {} of {}", file.name, offer.tag);
        let got = fetch::download(f, &file.url, "application/octet-stream", &fetch::Expect::exact(file.size.into(), file.sha256), 4096, &mut |at, b| {
            set.chunk(at, b).map(|_| ()).map_err(|e| e.message)
        });
        if let Err(e) = got {
            set.abort();
            return Err(e);
        }
        set.end().map_err(|e| e.message)?;
        Ok(Downloaded { tag: offer.tag, version: offer.version, name: file.name.clone() })
    })();
    f.finished();
    r
}

/// The status of a hub without a ROM loader ([`Hook`]), and the part the
/// S3's `ncp/update/status` adds: whether `FW_*` is offered and why not.
pub fn zrhp_json(net: &dyn NetworkAdmin, target: &Target, job: &JobCell) -> J {
    let ready = zrhp_ready(net, target);
    json!({
        "supported": ready.is_ok(),
        "why_not": ready.as_ref().err(),
        "running": ready.as_ref().ok().map(|r| r.fw.clone()),
        "release_board": target.release_board_for(ncp_flash(net)),
        "job": job.json(Some(net)),
    })
}

/// The NCP's flash as it reports it (0: unknown) and whether its running
/// firmware does not fit it (layout mismatch), for
/// [`Staging::layout_check`].
pub fn layout_facts(net: &dyn NetworkAdmin) -> (u32, bool) {
    let st = net.status();
    let fault = st.as_ref().is_some_and(|s| matches!(s.fault, Some(hub_coord::NcpFault::LayoutMismatch { .. })));
    (ncp_flash(net), fault)
}

/// The NCP's flash size as it reports it (0: unknown).
pub fn ncp_flash(net: &dyn NetworkAdmin) -> u32 {
    net.status().and_then(|s| s.ncp.map(|n| n.flash_size)).filter(|f| *f >= 1 << 20).unwrap_or(0)
}

/// `ncp/update/status` `release_board` (the image for the NCP's flash;
/// null: none known for it) and, without one, `release_board_why`.
pub fn release_json(target: &Target, flash: u32, o: &mut J) {
    let board = target.release_board_for(flash);
    o["release_board"] = board.into();
    if board.is_none() {
        o["release_board_why"] = target.no_image_for(flash).into();
    }
}

/// `ncp/update/*` of a hub whose radio has no ROM-loader updater here (the
/// Linux hub, `hubctl serve`): the in-band update file only, over `FW_*`.
/// Its board comes from the NCP ([`espncp::target_for`]) unless given.
pub struct Hook {
    state: Arc<HookState>,
}

struct HookState {
    app: App,
    fixed: Option<&'static Target>,
    fetch: Option<Arc<dyn Fetch + Send + Sync>>,
    /// The job thread's stack: the HTTPS client's needs and the job's.
    stack: usize,
    staging: Mutex<Option<Box<Staging>>>,
    job: JobCell,
    /// `ncp/status`'s answer (the platform's).
    status: Option<Arc<dyn Fn() -> J + Send + Sync>>,
}

/// Largest decoded upload chunk.
pub const CHUNK_MAX: usize = 4096;
/// The job's own stack (its download's HTTPS client adds its own).
pub const JOB_STACK: usize = 16 * 1024;

fn api(code: &str, msg: impl Into<String>) -> ApiError {
    ApiError::new(code, msg)
}

impl Hook {
    /// For `app`'s NCP (`target`: its board; `None`: as the NCP says),
    /// downloading releases itself with `fetch` (`None`: the client
    /// uploads them; its `stack` sizes the job's thread), answering
    /// `ncp/status` with `status`.
    pub fn new(
        app: &App,
        target: Option<&'static Target>,
        fetch: Option<crate::catalog::FetchSetup>,
        status: Option<Arc<dyn Fn() -> J + Send + Sync>>,
    ) -> Self {
        let stack = fetch.as_ref().map_or(0, |f| f.stack) + JOB_STACK;
        Hook {
            state: Arc::new(HookState {
                app: app.clone(),
                fixed: target,
                fetch: fetch.map(|f| f.fetch),
                stack,
                staging: Mutex::new(None),
                job: JobCell::new(),
                status,
            }),
        }
    }
}

impl HookState {
    fn net(&self) -> Arc<dyn NetworkAdmin> {
        self.app.network_admin()
    }

    fn target(&self) -> Result<&'static Target, ApiError> {
        if let Some(t) = self.fixed {
            return Ok(t);
        }
        let net = self.net();
        let board = net.status().and_then(|s| s.ncp.map(|n| n.board.clone())).unwrap_or_default();
        espncp::target_for(&board).ok_or_else(|| {
            api(
                "unsupported",
                if board.is_empty() {
                    "the NCP does not answer: its board is unknown".to_string()
                } else {
                    format!("no zigbee-rs NCP release is known for the board {board:?}")
                },
            )
        })
    }

    /// The flash size the slot sizes come from (4 MB when unknown).
    fn app_max(&self) -> u32 {
        let flash = self.net().status().and_then(|s| s.ncp.map(|n| n.flash_size)).filter(|f| *f >= 1 << 20).unwrap_or(4 << 20);
        espncp::app_slot(flash)
    }

    fn staging<R>(&self, target: &'static Target, f: impl FnOnce(&mut Staging) -> R) -> R {
        let flash = ncp_flash(&*self.net());
        let mut g = self.staging.lock().unwrap_or_else(|e| e.into_inner());
        let s = g.get_or_insert_with(|| Box::new(Staging::new(target)));
        if s.target() != target {
            **s = Staging::new(target);
        }
        s.set_ncp_flash(flash);
        f(s)
    }

    fn status(&self) -> J {
        let net = self.net();
        let target = self.target().ok();
        let (image, upload) = match target {
            Some(t) => self.staging(t, |s| (s.image_json(), s.uploading().map(|(p, w, n)| json!({"part": p.as_str(), "written": w, "size": n})))),
            None => (J::Null, None),
        };
        let found = net.status().and_then(|s| s.ncp.map(|n| format!("zigbee-rs NCP {} ({:?})", n.fw, s.session)));
        let zrhp = match target {
            Some(t) => zrhp_json(&*net, t, &self.job),
            None => json!({"supported": false, "why_not": "no known board", "job": self.job.json(Some(&*net))}),
        };
        let job = self.job.json(Some(&*net));
        let mut o = json!({
            "flasher": "zrhp",
            "chip": target.map(|t| hub_core::espimage::chip::name(t.chip)),
            "backend": {"running": "zrhp", "found": found},
            "image": image,
            "upload": upload,
            "job": job,
            "zrhp": zrhp,
            "online": self.fetch.is_some(),
            "store": {"size": self.app_max(), "available": true, "memory": "RAM (lost at a restart)"},
            "chunk": CHUNK_MAX,
        });
        match target {
            Some(t) => release_json(t, ncp_flash(&*net), &mut o),
            None => o["release_board"] = J::Null,
        }
        o
    }

    fn begin(&self, req: &J) -> Result<J, ApiError> {
        if self.job.running() {
            return Err(api("busy", "an NCP update runs"));
        }
        let part = match req["part"].as_str() {
            None | Some("fw_update") => Part::FwUpdate,
            Some(p) => {
                return Err(api(
                    "unsupported",
                    format!("{p}: this hub updates its NCP over FW_* only: upload the release's in-band update file (part fw_update)"),
                ));
            }
        };
        let size = req["size"].as_u64().ok_or_else(|| api("invalid_format", "size missing"))?;
        let size = u32::try_from(size).unwrap_or(u32::MAX);
        let expect = match req["sha256"].as_str() {
            Some(h) => Some(hub_update::unhex32(h).ok_or_else(|| api("invalid_value", "sha256: 64 hex digits"))?),
            None => None,
        };
        let target = self.target()?;
        let provenance = crate::provenance::from_request(req, &espncp::expect_for(target), size, expect)?;
        let expected = provenance.expected();
        let app_max = self.app_max();
        self.staging(target, |s| s.begin_with(part, size, expect, app_max, provenance)).map_err(|e| api(e.code, e.message))?;
        let mut r = json!({"chunk": CHUNK_MAX, "store": app_max, "part": part.as_str()});
        crate::provenance::add(&mut r, &expected);
        Ok(r)
    }

    fn chunk(&self, req: &J) -> Result<J, ApiError> {
        use base64::Engine;
        let offset = req["offset"].as_u64().ok_or_else(|| api("invalid_format", "offset missing"))?;
        let data = req["data"].as_str().ok_or_else(|| api("invalid_format", "data missing"))?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| api("invalid_value", format!("data: {e}")))?;
        if bytes.len() > CHUNK_MAX {
            return Err(api("invalid_value", format!("chunk of {} B: at most {CHUNK_MAX}", bytes.len())));
        }
        let target = self.target()?;
        let written = self.staging(target, |s| s.chunk(offset, &bytes)).map_err(|e| api(e.code, e.message))?;
        Ok(json!({"written": written}))
    }

    fn end(&self) -> Result<J, ApiError> {
        let target = self.target()?;
        let (_, mut image) = self.staging(target, |s| s.end().map(|p| (p, s.image_json()))).map_err(|e| api(e.code, e.message))?;
        image["note"] = "the in-band update file: ncp/update/start installs it over FW_*".into();
        Ok(image)
    }

    /// The staged set taken for a job (given back if it fails).
    fn take_set(&self) -> Option<Box<Staging>> {
        let mut g = self.staging.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_none_or(|s| s.fw_update().is_none() || s.uploading().is_some()) {
            return None;
        }
        g.take()
    }

    fn give_back(&self, set: Box<Staging>) {
        let mut g = self.staging.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_none_or(|s| s.app().is_none()) {
            *g = Some(set);
        }
    }
}

/// Starts the job on its own thread (`set` from the staging, or `None`:
/// download first with `tag`).
fn spawn_job(st: &Arc<HookState>, set: Option<Box<Staging>>, tag: Option<String>, opts: Opts) -> Result<J, ApiError> {
    let target = st.target()?;
    if let Some(s) = &set {
        let net = st.net();
        if let Method::Recovery(why) = choose(&*net, s) {
            st.give_back(set.unwrap_or_default());
            return Err(api("unsupported", format!("not over FW_*: {why}; this hub has no other way to update its NCP")));
        }
        let (staged, e) = s.fw_update().ok_or_else(|| api("not_found", "no in-band update file staged"))?;
        let total = staged.data.len() as u32;
        let running = zrhp_ready(&*net, target).ok().and_then(|r| r.version);
        let checked = version_check(running, e.version_word(), &opts);
        if let Err(e) = checked {
            st.give_back(set.unwrap_or_default());
            return Err(e);
        }
        if !st.job.start(e.version_text(), total) {
            st.give_back(set.unwrap_or_default());
            return Err(api("busy", "an NCP update runs"));
        }
    } else if !st.job.start(tag.clone().unwrap_or_else(|| "newest".into()), 0) {
        return Err(api("busy", "an NCP update runs"));
    }
    let state = st.clone();
    let spawned = hub_coord::thread::spawn("ncp-fw", st.stack, move || {
        let set = match set {
            Some(s) => s,
            None => {
                let Some(f) = state.fetch.clone() else { return };
                let mut s = Box::new(Staging::new(target));
                s.set_ncp_flash(ncp_flash(&*state.net()));
                state.job.phase("downloading");
                let running = zrhp_ready(&*state.net(), target).ok().map(|r| r.fw);
                let running = running.as_deref().and_then(|t| version_word(t).map(version_text));
                match download(&*f, &mut s, tag.as_deref(), running.as_deref(), state.app_max()) {
                    Ok(d) => {
                        let (version, total) = s.fw_update().map_or((d.version.clone(), 0), |(st, e)| (e.version_text(), st.data.len() as u32));
                        state.job.with(|j| {
                            j.version = version;
                            j.total = total;
                        });
                    }
                    Err(e) => {
                        state.job.end(&Err(format!("download: {e}")), FwTimings::default());
                        return;
                    }
                }
                s
            }
        };
        let r = run(&state.app, &set, &opts, &state.job);
        if r.is_err() {
            state.give_back(set);
        }
    });
    if let Err(e) = spawned {
        st.job.end(&Err(format!("thread: {e}")), FwTimings::default());
        return Err(api("failed", format!("thread: {e}")));
    }
    Ok(json!({"state": "started", "method": "zrhp"}))
}

impl crate::RequestHook for Hook {
    fn prefix(&self) -> &'static str {
        "ncp/"
    }

    fn feature(&self) -> Option<&'static str> {
        Some("ncp_update")
    }

    fn request(&mut self, ty: &str, req: &J) -> Result<J, ApiError> {
        let st = &self.state;
        match ty {
            "ncp/status" => {
                let mut v = st.status.as_ref().map_or_else(|| json!({}), |f| f());
                v["update"] = json!({"supported": true, "method": "zrhp"});
                Ok(v)
            }
            "ncp/update/status" => Ok(st.status()),
            "ncp/update/begin" => st.begin(req),
            "ncp/update/chunk" => st.chunk(req),
            "ncp/update/end" => st.end(),
            "ncp/update/abort" => {
                *st.staging.lock().unwrap_or_else(|e| e.into_inner()) = None;
                Ok(json!({}))
            }
            "ncp/update/start" => {
                if req["confirm"] != true {
                    return Err(api(
                        "confirm_required",
                        "The NCP takes the staged image into its other slot over FW_* and restarts on it; the network is backed up \
                         first and the image confirmed once the network is back. Send again with \"confirm\": true.",
                    ));
                }
                if st.job.running() {
                    return Err(api("busy", "an NCP update runs"));
                }
                let set = st.take_set().ok_or_else(|| api("not_found", "no in-band update file staged: upload one first (ncp/update/begin, chunk, end)"))?;
                spawn_job(st, Some(set), None, Opts::from_request(req))
            }
            "ncp/update/online" => {
                if req["confirm"] != true {
                    return Err(api(
                        "confirm_required",
                        "The hub downloads the release's signed in-band update file, checks it against its release keys and installs \
                         it over FW_*. Send again with \"confirm\": true.",
                    ));
                }
                if st.fetch.is_none() {
                    return Err(api("unsupported", "this hub downloads no releases itself: upload the file (ncp/update/begin)"));
                }
                if st.job.running() {
                    return Err(api("busy", "an NCP update runs"));
                }
                let tag = req["tag"].as_str().map(str::to_string);
                spawn_job(st, None, tag, Opts::from_request(req))
            }
            "ncp/backend/set" => Err(api("unsupported", "this hub's NCP backend is chosen at its start")),
            _ => Err(api("invalid_format", format!("unknown request {ty}"))),
        }
    }
}

#[cfg(all(test, feature = "zrhp"))]
#[path = "ncpfw_tests.rs"]
mod tests;
