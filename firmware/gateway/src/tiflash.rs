//! The TI radio's firmware written by the hub through the radio's ROM
//! serial bootloader (feature `ti-bsl`: the lite edition's boards, the
//! HMG-01 Plus's CC2652P7 and the Zigbee Bridge Pro's CC2652P1F; the
//! SONOFF Dongle-MP10's CC2674P10, a CC13x4/CC26x4 whose CCFG is in a
//! sector of its own: `hub_core::tibsl::Family::Cc26x4`, its image the
//! main flash from 0 with that CCFG in the plan, written last;
//! `ncp/update/*`, maintenance feature `ncp_update`; docs/lite-edition.md,
//! "Radio firmware"). No staging: the image goes onto the radio while it
//! is uploaded (`hub_core::tibsl`), so a classic ESP32 without PSRAM never
//! holds more than a chunk and the last 8 KiB sector.
//!
//! 1. `ncp/update/begin` (`confirm`): the image's size, its SHA-256 or
//!    CRC-32 (the page's: no WebCrypto over plain HTTP), its first
//!    8 bytes (`head`: stack pointer and reset vector) and its CCFG (the
//!    last 88 bytes) are checked first (`Plan::check`): a CCFG that would
//!    disable the ROM bootloader or its backdoor, or name another pin or
//!    level than the board's (`profile::NcpLoader::TiRom`), is refused
//!    before anything happens. With `release` (the image's release
//!    statement, docs/release-signing.md: a zigbee-rs NCP release's
//!    `ti_images` `.bin`) the statement is checked against the release
//!    keys compiled in and its SHA-256 becomes the digest checked at the
//!    end; the job's state says `authenticity` (`verified`; without a
//!    statement `unauthenticated`, a local upload, still possible). The job (a thread) then backs up and keeps
//!    any network the radio holds (`network/backup` with `keep`, refused
//!    without one unless `force`), stores the state `flashing` (NVS
//!    `ti_update`), borrows the UART from the backend (parked), resets the
//!    radio into its ROM bootloader, syncs, identifies the chip (its flash
//!    must be the image's size) and erases every sector, the CCFG's first:
//!    the ROM puts TI's default CCFG back (the bootloader enabled, the
//!    image invalid), so from then on the radio starts its bootloader at
//!    every reset.
//! 2. `job.phase` `receiving`: `ncp/update/chunk` writes each chunk at
//!    once, in order (runs of erased bytes skipped); the last sector waits
//!    in RAM.
//! 3. `ncp/update/end`: the whole image's digest checked; the job compares
//!    the chip's CRC32 of the body with the image's, writes the last
//!    sector (the CCFG last), checks its CRC32, resets the radio into its
//!    new firmware, gives the UART back and restarts the hub; the network
//!    kept goes back onto the radio once its session is up (the new
//!    firmware's NV is empty: `select::after_switch`, `network/restore`).
//!
//! Anything that fails after the erase (a NACK, a CRC that differs, the
//! client gone for 60 s, `ncp/update/abort`, a power cut) leaves the radio
//! in its ROM bootloader with the UART parked: upload the image again (the
//! kept network stays the one to restore). A boot that finds `flashing`
//! calls it `interrupted`. The only exposure is a power cut inside the top
//! sector's erase command itself, before the ROM has put the defaults back.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine;
use hub_app::backend::select::{self, BeforeFlash};
use hub_app::provenance::{self, Authenticity};
use hub_app::selfupdate::{LOCK, NCP_UPDATE};
use hub_core::tibsl::{self, Bsl, Family, Plan, Writer};
use hub_devices::hub::ApiError;
use log::{error, info, warn};
use hub_devices::json;
use serde_json::Value as J;
use sha2::{Digest, Sha256};

use crate::bsl::{self, UartPort};
use crate::radio_update::{api, local, restart_hub_with, save_state, state};
use crate::{lines, uart};

/// Image bytes per `ncp/update/chunk`.
pub const CHUNK: usize = 4096;
/// A stream without a chunk this long is given up.
const STALL: Duration = Duration::from_secs(60);

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Hex digits of up to `max` bytes.
fn unhex_vec(v: &J, what: &str, max: usize) -> Result<Vec<u8>, ApiError> {
    let s = v.as_str().ok_or_else(|| api("invalid_format", format!("{what} missing")))?;
    if s.len() % 2 != 0 || s.len() > 2 * max {
        return Err(api("invalid_value", format!("{what}: up to {} hex digits, an even number", 2 * max)));
    }
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| api("invalid_value", format!("{what}: hex digits")))).collect()
}

/// The board's radio family (its NCP chip; a CC2652 without a profile chip
/// that says otherwise).
pub(crate) fn family() -> Family {
    crate::board().ncp.ti_family().unwrap_or(Family::Cc26x2)
}

fn unhex<const N: usize>(v: &J, what: &str) -> Result<[u8; N], ApiError> {
    let s = v.as_str().ok_or_else(|| api("invalid_format", format!("{what} missing")))?;
    let mut out = [0u8; N];
    if s.len() != 2 * N {
        return Err(api("invalid_value", format!("{what}: {} hex digits", 2 * N)));
    }
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| api("invalid_value", format!("{what}: hex digits")))?;
    }
    Ok(out)
}

// ---- the job ----

#[derive(Debug, Clone, Default)]
struct Job {
    running: bool,
    phase: &'static str,
    sent: u32,
    total: u32,
    message: String,
}

static JOB: Mutex<Job> = Mutex::new(Job { running: false, phase: "", sent: 0, total: 0, message: String::new() });

fn phase(p: &'static str) {
    warn!("radio: {p}");
    JOB.lock().unwrap().phase = p;
}

/// The whole image's digest announced in `ncp/update/begin`, and the
/// running one of the bytes received.
#[derive(Clone)]
enum Check {
    Sha256(Sha256, [u8; 32]),
    Crc32(tibsl::Crc32, u32),
}

impl Check {
    fn of(req: &J) -> Result<Check, ApiError> {
        if !req["sha256"].is_null() {
            return Ok(Check::Sha256(Sha256::new(), unhex::<32>(&req["sha256"], "sha256")?));
        }
        match req["crc32"].as_u64().and_then(|n| u32::try_from(n).ok()) {
            Some(c) => Ok(Check::Crc32(tibsl::Crc32::default(), c)),
            None => Err(api("invalid_format", "sha256 or crc32 (of the whole image) missing")),
        }
    }

    fn update(&mut self, b: &[u8]) {
        match self {
            Check::Sha256(h, _) => h.update(b),
            Check::Crc32(c, _) => c.update(b),
        }
    }

    fn good(&self) -> bool {
        match self {
            Check::Sha256(h, e) => <[u8; 32]>::from(h.clone().finalize()) == *e,
            Check::Crc32(c, e) => c.value() == *e,
        }
    }

    fn text(&self) -> String {
        match self {
            Check::Sha256(_, e) => format!("SHA-256 {}", hex(e)),
            Check::Crc32(_, e) => format!("CRC-32 {e:08x}"),
        }
    }
}

/// The stream under way (`receiving`).
struct Active {
    writer: Box<Writer>,
    check: Check,
    last: Instant,
    /// Every byte in and its SHA-256 good: the job finishes.
    end: bool,
    /// Given up: why.
    abort: Option<String>,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

#[derive(Debug, Clone, Copy)]
struct Opts {
    force: bool,
    restore: bool,
}

/// The zigbee-rs NCP release's TI image ids this updater installs (`ti_images[].id`).
const RELEASE_IMAGES: [&str; 1] = ["cc2652p7-rf-bm-2652p4i-ncp"];

fn begin(req: &J) -> Result<J, ApiError> {
    let board = crate::board();
    let backdoor = board.control.ti_backdoor().ok_or_else(|| api("unsupported", "this board's radio has no TI ROM bootloader"))?;
    if req["confirm"] != true {
        return Err(api(
            "confirm_required",
            "The image goes onto the radio as it is uploaded: the radio's flash is erased first (the network is backed up and kept \
             before), the hub restarts on the new firmware and puts the network back. Send again with \"confirm\": true.",
        ));
    }
    let size = req["size"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| api("invalid_format", "size missing"))?;
    let announced = if req["sha256"].is_null() { None } else { Some(unhex::<32>(&req["sha256"], "sha256")?) };
    let provenance = provenance::from_request(req, &provenance::ncp(&RELEASE_IMAGES, &["bin"]), size, announced)?;
    // A statement's SHA-256 is the digest the end checks (the page itself sends a CRC-32).
    let expect = match provenance.sha256() {
        Some(h) => Check::Sha256(Sha256::new(), h),
        None => Check::of(req)?,
    };
    let authenticity = provenance.expected();
    // The CCFG: a CC26x2 image's last 88 bytes, a CC26x4 image's 124 at
    // 0x50000000 (its own sector): its length says the image's family.
    let ccfg = unhex_vec(&req["ccfg"], "ccfg", tibsl::CCFG_MAX)?;
    let head = unhex::<8>(&req["head"], "head")?;
    let chip = family();
    let plan = [Family::Cc26x2, Family::Cc26x4]
        .into_iter()
        .find_map(|f| Plan::new(f, size, head, &ccfg))
        .ok_or_else(|| api("invalid_value", format!("ccfg: {} B, not a CCFG ({} B on a {})", ccfg.len(), chip.ccfg_len(), chip.name())))?;
    plan.check_for(chip, backdoor).map_err(|e| api("unsupported", e.to_string()))?;
    let o = Opts { force: req["force"] == true, restore: req["restore"].as_bool().unwrap_or(true) };
    {
        let mut j = JOB.lock().unwrap();
        if j.running {
            return Err(api("busy", "the radio is being flashed"));
        }
        LOCK.take(NCP_UPDATE).map_err(|h| api("busy", format!("{h} is running")))?;
        *j = Job { running: true, phase: "starting", total: size, ..Job::default() };
    }
    info!("radio: image of {size} B ({})", authenticity.text());
    let answer_auth = provenance::json(&authenticity);
    let spawned = hub_coord::thread::spawn("radio-flash", 12 * 1024, move || {
        let r = job(plan, expect, o, authenticity);
        *ACTIVE.lock().unwrap() = None;
        LOCK.give(NCP_UPDATE);
        let mut j = JOB.lock().unwrap();
        j.running = false;
        match r {
            Ok(m) => {
                warn!("radio: {m}");
                j.phase = "done";
                j.message = m;
            }
            Err(m) => {
                error!("radio: the update failed: {m}");
                j.phase = "failed";
                j.message = m;
            }
        }
    });
    if let Err(e) = spawned {
        LOCK.give(NCP_UPDATE);
        JOB.lock().unwrap().running = false;
        return Err(api("failed", format!("thread: {e}")));
    }
    let mut r = json!({"state": "preparing", "chunk": CHUNK});
    if let (J::Object(o), J::Object(a)) = (&mut r, answer_auth) {
        o.extend(a);
    }
    Ok(r)
}

/// Ends the job with the radio in its bootloader (the UART stays parked:
/// nothing of the backend's reaches it).
fn stuck(st: &mut J, lease: uart::Lease, why: String) -> Result<String, String> {
    drop(lease);
    bsl::give();
    st["phase"] = "failed".into();
    st["in_bootloader"] = true.into();
    st["message"] = format!("{why}: the radio waits in its ROM bootloader; upload the image again (or another one)").into();
    save_state(st);
    Err(st["message"].as_str().unwrap_or_default().to_string())
}

fn job(plan: Plan, expect: Check, o: Opts, authenticity: Authenticity) -> Result<String, String> {
    // The network carried over: a backup kept hub-scoped of any network the
    // radio holds; one kept by an earlier update and not restored yet stays
    // the one to restore (a retry after a stream cut short).
    let mut backup_epid = select::carried(&state());
    let mut session = match crate::hub::APP.get() {
        Some(_) => Some(local()?),
        None => None,
    };
    let net = match session.as_mut() {
        Some(l) => Some(l.call("network/info", json!({}), Duration::from_secs(10))?),
        None => None,
    };
    match select::before_flash(net.as_ref(), backup_epid.is_some(), o.force) {
        BeforeFlash::Refuse(why) => return Err(why),
        BeforeFlash::Skip => {}
        BeforeFlash::Backup { required } => {
            phase("backing up the network");
            let r = match session.as_mut() {
                Some(l) => l.call("network/backup", json!({"keys": true, "keep": true}), Duration::from_secs(120)),
                None => Err("the hub is not running".into()),
            };
            if let Some(epid) = select::backed_up(required, r)? {
                warn!("radio: network {epid} backed up and kept");
                backup_epid = Some(epid);
            }
        }
    }
    if !bsl::take() {
        return Err("the radio's bootloader is in use (ncp bsl)".into());
    }
    let lease = match uart::lease() {
        Ok(l) => l,
        Err(u) => {
            bsl::give();
            return Err(format!("the radio's UART is in use ({u:?})"));
        }
    };
    let restore = select::restore_at_start(o.restore, backup_epid.is_some(), false);
    let image = json!({"size": plan.size, "digest": expect.text(), "bootloader": format!("DIO_{}", plan.bl_config().pin),
                       "authenticity": authenticity.as_str(), "release": authenticity.tag()});
    let mut st = select::flashing_state(&image, backup_epid, restore);
    save_state(&st);

    phase("entering the bootloader");
    let before = uart::baud();
    uart::set_baud(bsl::BAUD);
    let entered = lines::enter_bootloader().map_err(str::to_string).and_then(|()| {
        std::thread::sleep(Duration::from_millis(50));
        let mut port = UartPort;
        tibsl::prepare(&mut Bsl::new(&mut port), &plan).map_err(|e| e.to_string())
    });
    let chip = match entered {
        Ok(c) => c,
        Err(e) => {
            // Nothing erased: back into the old firmware.
            lines::reset_to_app();
            uart::set_baud(before);
            lease.give_back();
            bsl::give();
            bsl::remember(Err(e.clone()));
            st["phase"] = "failed".into();
            st["in_bootloader"] = false.into();
            st["message"] = format!("{e}; nothing was written, the radio was reset into its firmware").into();
            save_state(&st);
            return Err(st["message"].as_str().unwrap_or_default().to_string());
        }
    };
    info!("radio: {}", bsl::text(&chip));
    bsl::remember(Ok(chip));
    st["in_bootloader"] = true.into();
    save_state(&st);
    phase("erasing");
    let mut port = UartPort;
    let erased = tibsl::erase(&mut Bsl::new(&mut port), &plan, &mut |done, total| {
        let mut j = JOB.lock().unwrap();
        j.sent = done * plan.family.sector();
        j.total = total * plan.family.sector();
    });
    if let Err(e) = erased {
        return stuck(&mut st, lease, format!("erase: {e}"));
    }
    {
        let mut j = JOB.lock().unwrap();
        j.sent = 0;
        j.total = plan.size;
    }
    *ACTIVE.lock().unwrap() =
        Some(Active { writer: Box::new(Writer::new(plan)), check: expect, last: Instant::now(), end: false, abort: None });
    phase("receiving");
    let mut writer = loop {
        std::thread::sleep(Duration::from_millis(200));
        let mut g = ACTIVE.lock().unwrap();
        let Some(a) = g.as_mut() else { return stuck(&mut st, lease, "the stream ended".into()) };
        if let Some(why) = a.abort.take() {
            *g = None;
            return stuck(&mut st, lease, why);
        }
        if a.end {
            break g.take().map(|a| a.writer).unwrap_or_else(|| Box::new(Writer::new(plan)));
        }
        if a.last.elapsed() > STALL {
            *g = None;
            return stuck(&mut st, lease, format!("no image bytes for {} s", STALL.as_secs()));
        }
    };
    phase("verifying");
    let mut port = UartPort;
    let mut b = Bsl::new(&mut port);
    if let Err(e) = writer.finish(&mut b) {
        return stuck(&mut st, lease, e.to_string());
    }
    phase("starting the new firmware");
    if b.reset().is_err() {
        lines::reset_to_app();
    }
    uart::set_baud(before);
    lease.give_back();
    bsl::give();
    st["phase"] = "flashed".into();
    st["in_bootloader"] = false.into();
    // Whether the kept network goes onto the radio is decided once its
    // session is up (`select::after_switch`: only onto a radio without a
    // network).
    st["restore"] = select::restore_after_flash(restore).into();
    st["message"] = "written, checked and started: the hub restarts on the new firmware".into();
    save_state(&st);
    phase("restarting the hub on the new firmware");
    restart_hub_with(session);
    Ok(st["message"].as_str().unwrap_or_default().to_string())
}

fn chunk(req: &J) -> Result<J, ApiError> {
    let offset = req["offset"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| api("invalid_format", "offset missing"))?;
    let data = req["data"].as_str().ok_or_else(|| api("invalid_format", "data missing"))?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| api("invalid_value", format!("data: {e}")))?;
    if bytes.is_empty() || bytes.len() > CHUNK {
        return Err(api("invalid_value", format!("chunk of {} B: 1 to {CHUNK}", bytes.len())));
    }
    let mut g = ACTIVE.lock().unwrap();
    let a = g.as_mut().filter(|a| !a.end && a.abort.is_none()).ok_or_else(|| {
        api("invalid_state", "the radio is not receiving an image (ncp/update/begin, then wait for job.phase \"receiving\")")
    })?;
    let mut port = UartPort;
    match a.writer.write(&mut Bsl::new(&mut port), offset, &bytes) {
        Ok(()) => {
            a.check.update(&bytes);
            a.last = Instant::now();
            let n = a.writer.received();
            JOB.lock().unwrap().sent = n;
            Ok(json!({"written": n}))
        }
        Err(e) => {
            a.abort = Some(e.to_string());
            Err(api("failed", format!("{e}: the radio stays in its ROM bootloader; upload the image again")))
        }
    }
}

fn end() -> Result<J, ApiError> {
    let mut g = ACTIVE.lock().unwrap();
    let a = g.as_mut().filter(|a| !a.end && a.abort.is_none()).ok_or_else(|| api("invalid_state", "the radio is not receiving an image"))?;
    let (got, size) = (a.writer.received(), a.writer.plan().size);
    if got != size {
        return Err(api("invalid_value", format!("{got} of {size} B received")));
    }
    if !a.check.good() {
        a.abort = Some("the image's digest differs from the one announced".into());
        return Err(api("verification_failed", "the image's digest differs: the radio stays in its ROM bootloader; upload it again"));
    }
    a.end = true;
    Ok(json!({"state": "verifying"}))
}

fn abort() -> J {
    if let Some(a) = ACTIVE.lock().unwrap().as_mut() {
        a.abort = Some("the upload was aborted".into());
    }
    json!({})
}

/// Why the NCP watchdog leaves the radio alone now (besides
/// [`bsl::hold`]): the kept network goes onto the new firmware.
pub fn hold() -> Option<&'static str> {
    crate::radio_update::hold()
}

/// At boot: an update cut short is reported; a kept network the update
/// asked to restore goes onto the radio once its session is up.
pub fn after_start() {
    crate::radio_update::after_start("ROM bootloader")
}

// ---- status, requests ----

/// `ncp/update/status` (also in `hub/system` `ncp_update`).
pub fn status_json() -> J {
    let j = JOB.lock().unwrap().clone();
    let st = state();
    let b = crate::board().control.ti_backdoor();
    json!({
        "chip": crate::bsl::chip_name(),
        // The image the radio takes: `cc26x2` a whole-flash image (its CCFG
        // the last 88 bytes), `cc26x4` the main flash from 0 and the CCFG
        // of its own sector at 0x50000000 (an Intel HEX file has both).
        "family": match family() { Family::Cc26x2 => "cc26x2", Family::Cc26x4 => "cc26x4" },
        // The image goes onto the radio as it is uploaded (no staging):
        // begin with its plan and `confirm`, wait for `receiving`, then
        // chunk and end.
        "mode": "stream",
        "backdoor": b.map(|b| json!({"dio": b.dio, "level": if b.active_high { "high" } else { "low" }})),
        "backend": {"running": crate::hub::running_backend(), "why": "built in"},
        "image": J::Null,
        "store": {"available": false},
        "job": {"running": j.running, "phase": j.phase, "attempt": u32::from(j.running), "sent": j.sent, "total": j.total, "message": j.message},
        "update": st,
        "restoring": crate::radio_update::hold().is_some(),
        "restore_offered": !j.running && select::restore_offered(&st),
        "chunk": CHUNK,
    })
}

/// `ncp/*` requests (maintenance feature `ncp_update`).
pub struct TiHook;

impl hub_app::RequestHook for TiHook {
    fn prefix(&self) -> &'static str {
        "ncp/"
    }
    fn feature(&self) -> Option<&'static str> {
        Some("ncp_update")
    }
    fn request(&mut self, ty: &str, req: &J) -> Result<J, ApiError> {
        if let Some(why) = crate::radio::busy().filter(|_| !matches!(ty, "ncp/update/status" | "ncp/update/abort")) {
            return Err(api("unsupported", why));
        }
        let confirmed = |what: &str| {
            if req["confirm"] == true { Ok(()) } else { Err(api("confirm_required", format!("{what} Send again with \"confirm\": true."))) }
        };
        match ty {
            "ncp/update/status" => Ok(status_json()),
            "ncp/update/begin" => begin(req),
            "ncp/update/chunk" => chunk(req),
            "ncp/update/end" => end(),
            "ncp/update/abort" => Ok(abort()),
            "ncp/update/start" => Err(api(
                "unsupported",
                "this radio's image goes onto it as it is uploaded: ncp/update/begin with its plan and confirm, then chunk and end",
            )),
            "ncp/update/restore" => {
                confirmed("The network kept before the radio update goes onto the radio (only onto one without a network).")?;
                crate::radio_update::restore_request(JOB.lock().unwrap().running, req["confirm_fewer_keys"] == true).map(|()| json!({"state": "restoring"}))
            }
            "ncp/update/reset" => {
                confirmed("The radio is reset into its firmware and the hub restarts.")?;
                crate::radio_update::reset_request(JOB.lock().unwrap().running).map(|()| json!({"state": "restarting"}))
            }
            _ => Err(api("invalid_format", format!("unknown request {ty}"))),
        }
    }
}

/// `ncp update` on the console: the last update.
pub fn status_text() -> String {
    let v = status_json();
    let j = &v["job"];
    let u = &v["update"];
    let mut s = format!(
        "radio update: {}{}\r\n",
        j["phase"].as_str().filter(|p| !p.is_empty()).unwrap_or("none in this boot"),
        if j["running"] == true { format!(" ({} of {} B)", j["sent"], j["total"]) } else { String::new() }
    );
    if let Some(m) = u["message"].as_str() {
        s += &format!("last: {} ({})\r\n", m, u["phase"].as_str().unwrap_or("?"));
    }
    if let Some(r) = u["restore"].as_str().filter(|r| *r != "none") {
        s += &format!("kept network {}: restore {r}{}\r\n", u["backup_epid"].as_str().unwrap_or("?"), u["restore_message"].as_str().map(|m| format!(", {m}")).unwrap_or_default());
    }
    s
}
