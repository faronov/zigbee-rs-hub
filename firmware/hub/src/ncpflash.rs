//! The H2 NCP's firmware replaced through its ROM serial loader
//! (`ncp/update/*`, maintenance feature `ncp_update`; the same requests as
//! the Dongle Max's MG24 updater): the S3 resets the H2 into its ROM loader
//! (BOOT low across an EN pulse) and writes the release files over UART1
//! itself (`hub_core::esprom`), no desktop and no esptool needed.
//!
//! **Image** (`ncp/update/begin` with `part` `app` (default),
//! `bootloader`, `partition_table` or `otadata`; `chunk`, `end`): staged
//! in RAM (PSRAM), checked while it arrives (`hub_app::espncp`: an
//! ESP32-H2 image; a zigbee-rs ZRHP NCP built for this board, else
//! `foreign`). A reboot drops it. With `release` (the file's release
//! statement, docs/release-signing.md) each part is checked against the
//! release keys compiled in and staged `verified`; without it `unauthenticated`
//! (a local upload, still allowed).
//!
//! **Flash** (`ncp/update/start`, `"confirm": true`; `foreign`, `force`,
//! `restore` as on the Dongle Max), on a thread:
//!
//! 1. the staged files checked again (SHA-256);
//! 2. any network the NCP holds backed up with keys and kept hub-scoped
//!    (`network/backup` with `keep`), refused without one unless `force`
//!    (`hub_app::backend::select::before_flash`);
//! 3. the state `flashing` persisted (NVS `hub/ncp_update`), the restart
//!    announced to the NCP (`Hub::announce_reset`), the host core's ports
//!    parked (`esp::park`), the H2 reset into its ROM loader;
//!    `SYNC`, the chip checked (ESP32-H2), the rate raised to 460 800, then
//!    the bootloader and the partition table (only when uploaded and
//!    different from the H2's, by MD5), the app, `otadata` (blank: the H2
//!    boots `ota_0`), each verified by MD5; up to 3 attempts, each from a
//!    fresh reset into the loader. `zbnv` (network, keys, identity) is
//!    never written;
//! 4. the H2 reset into its application, the UART given back, the new
//!    firmware's ZRHP session awaited (its version must be the image's),
//!    and the hub restarts (the registry saved first).
//!
//! A failure before anything was written resets the H2 into its old
//! application and gives the UART back. A failure after it leaves the H2 in
//! its ROM loader (a half-written application must not run) with the ports
//! parked: `ncp/update/start` again (the files are still staged) or
//! `ncp/update/reset`. A power cut or a reboot meanwhile: the boot finds
//! `flashing`, calls it `interrupted`; the hub's boot reset of a silent H2
//! boots whatever is valid (the old application if `otadata` still selects
//! it); upload and flash again.
//!
//! **Over the H2's own link** (`hub_app::ncpfw`, the same job as the Linux
//! hub's): when the staged file is the release's in-band update file
//! (`part` `fw_update`, `…-fw-signed.bin`) and the H2 runs a zigbee-rs NCP
//! for this board with `NCP_FW_UPDATE`, `ncp/update/start` sends it over
//! ZRHP `FW_*` into the H2's other slot instead: the network backed up and
//! kept, the H2 rebooted onto it as a trial and confirmed once the network
//! is back (or rolled back by the H2 itself), no hub restart, the UART
//! never parked. `method` (`auto`, `zrhp`, `rom`) chooses; `auto` takes
//! `FW_*` when it can and the ROM loader otherwise (an H2 that does not
//! answer, an older or foreign firmware, another board's build), which
//! writes the envelope's ESP image as the app. `ncp/update/online`: the hub
//! downloads the release's in-band update file itself (the 8 MB images
//! with TLS: the manifest and its signature checked against the release
//! keys compiled in, the file against the manifest) and starts.
//!
//! **A radio that does not answer** (`ncp/update/status` `silent`, API 1.21:
//! no session for [`SILENT_NEVER`] since the start, or for [`SILENT_LOST`]
//! since the last one; or the H2 left in its ROM loader by a failed flash):
//! a chip without firmware, with another vendor's (an OpenThread RCP), or a
//! crashed one. `ncp/update/probe` reads its flash chip's size and the layout
//! of the partition table on it through the ROM loader; `ncp/update/start`
//! with `method` `recover` installs a release's whole signed set for them.
//! Whether it may is the hub's decision (`hub_app::recover`), made at the
//! request, again once this updater has the UART, and again with what the
//! ROM loader then says: nothing is written before.
//!
//! After the restart ([`after_start`]) the kept network goes onto the NCP
//! when it has none (the H2's `zbnv` normally keeps it: `restore` then
//! reports that the NCP runs it already).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine;
use hub_app::backend::select::{self, BeforeFlash};
use hub_app::espncp::{self, Kind, Part, Staging};
use hub_app::ncpfw::{self, JobCell, Method, Opts};
use hub_app::recover::{self, Asked, Facts};
use hub_app::selfupdate::{LOCK, NCP_UPDATE};
use hub_core::espimage::chip;
use hub_core::esprom::{self, Outcome, Plan, Region, Step};
use hub_devices::hub::ApiError;
use hub_ncp::driver::SessionState;
use log::{error, info, warn};
use hub_devices::json;
use serde_json::Value as J;
use sha2::{Digest, Sha256};
use tbr_bridge::{h2, uart};
use zrh_espapp::local::Local;

use crate::{esp, mode};

/// NVS `hub/<key>`: the update's state.
const STATE_KEY: &str = "ncp_update";
/// NVS: the H2's flash size seen last.
const FLASH_KEY: &str = "h2_flash";
/// NVS: the layout seen last on the H2's flash, as its flash size.
const LAYOUT_KEY: &str = "h2_layout";
/// Largest decoded upload chunk.
pub const CHUNK_MAX: usize = 4096;
/// Flash attempts.
const ATTEMPTS: u32 = 3;
/// Rate of the regions (the H2 ROM loader's `CHANGE_BAUDRATE`).
const FAST_BAUD: u32 = 460_800;
/// The new firmware's session after the flash.
const SESSION_WAIT: Duration = Duration::from_secs(90);
/// An H2 that has not answered since the hub's start is `silent` after this
/// (both lines tried, and the start's reset at 10 s).
const SILENT_NEVER: Duration = Duration::from_secs(60);
/// One that answered in this run: after the watchdog's reset (5 min).
const SILENT_LOST: Duration = Duration::from_secs(8 * 60);
/// The H2's SPI controller of its flash (SPIMEM1), esptool's `SPI_REG_BASE`.
const H2_SPI: u32 = 0x6000_3000;
/// ESP32-H2 chip-magic register value (ROMs without the chip id).
const H2_MAGIC: u32 = 0xD7B7_3E80;

static STAGING: Mutex<Option<Box<Staging>>> = Mutex::new(None);
/// The update over the H2's own link (`FW_*`), or the last one.
static ZJOB: JobCell = JobCell::new();
/// The hub's own download (the images with TLS).
static FETCH: std::sync::OnceLock<hub_app::catalog::Fetcher> = std::sync::OnceLock::new();

/// The hub downloads NCP releases itself with `fetch` (the catalog's
/// HTTPS client with the pinned roots).
#[cfg(feature = "catalog-fetch")]
pub fn set_fetch(fetch: hub_app::catalog::Fetcher) {
    let _ = FETCH.set(fetch);
}
static RESTORING: Mutex<bool> = Mutex::new(false);
/// The UART borrowed from the host core (kept parked after a failed flash).
static PARKED: Mutex<Option<esp::Parked>> = Mutex::new(None);

fn staging<R>(f: impl FnOnce(&mut Staging) -> R) -> R {
    let flash = h2_flash_known();
    let mut g = STAGING.lock().unwrap();
    let s = g.get_or_insert_with(|| Box::new(Staging::new(crate::board::NCP_TARGET)));
    // Images and tables for more flash than the H2 has are refused.
    s.set_ncp_flash(flash);
    f(s)
}

/// The flash under way (or the last one in this boot).
#[derive(Debug, Clone, Default)]
struct Job {
    running: bool,
    phase: &'static str,
    attempt: u32,
    sent: u32,
    total: u32,
    message: String,
    /// The image being flashed (the staged set is the job's meanwhile).
    image: J,
}

static JOB: Mutex<Job> =
    Mutex::new(Job { running: false, phase: "", attempt: 0, sent: 0, total: 0, message: String::new(), image: J::Null });

fn phase(p: &'static str) {
    warn!("ncp: {p}");
    JOB.lock().unwrap().phase = p;
}

fn api(code: &str, msg: impl Into<String>) -> ApiError {
    ApiError::new(code, msg)
}

fn no((code, why): recover::No) -> ApiError {
    api(code, why)
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    let v: Option<Vec<u8>> = (0..32).map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()).collect();
    v?.try_into().ok()
}

fn state() -> J {
    let Some(s) = mode::get_long_str(STATE_KEY, 2048) else { return J::Null };
    let v = select::stored_json(&s);
    if !v.is_null() {
        return v;
    }
    // 0.6.0 stored the staged set's image whole (4 deep): read so once,
    // stored flat again.
    let v = select::stored_state_0_6(&s);
    if !v.is_null() {
        save_state(&v);
    }
    v
}

fn save_state(v: &J) {
    let text = v.to_string();
    if let Err(e) = mode::set_str(STATE_KEY, if v.is_null() { None } else { Some(&text) }) {
        warn!("ncp: {STATE_KEY} not stored: {e}");
    }
}

fn flashing() -> bool {
    JOB.lock().unwrap().running || ZJOB.running()
}

fn hub() -> Option<&'static hub_ncp::lifecycle::Hub> {
    crate::HUB.get()
}

/// The H2's flash size from its session or as seen last; 0: never seen (an
/// H2 that has not answered: no image is refused for its size).
fn h2_flash_known() -> u32 {
    let seen = hub().and_then(|h| h.status().ncp.and_then(|n| n.info.as_ref().map(|i| i.flash_size))).filter(|s| *s >= 1 << 20);
    seen.or_else(|| mode::get_str(FLASH_KEY).and_then(|v| v.parse().ok())).unwrap_or(0)
}

/// The outage under way, once it is long enough to count; `parked`: a failed
/// flash left the H2 in its ROM loader, so it cannot answer. The number is
/// this run's ([`hub_ncp::lifecycle::Hub::outage`] from a random start): a
/// page from before a restart names another. Never a remote radio's.
fn outage(parked: bool) -> Option<u32> {
    static START: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    let hub = hub().filter(|_| !crate::remote())?;
    let (n, since) = match hub.outage() {
        Some((n, since)) => (n, since),
        None if parked => (hub.client().generation(), Duration::MAX),
        None => return None,
    };
    let after = if n == 0 { SILENT_NEVER } else { SILENT_LOST };
    (parked || since >= after).then(|| START.get_or_init(|| unsafe { esp_idf_svc::sys::esp_random() }).wrapping_add(n))
}

/// What the recovery is decided on ([`recover::admit`]).
fn facts(parked: bool) -> Facts {
    let seen = |k: &str| mode::get_str(k).and_then(|v| v.parse().ok()).unwrap_or(0);
    let hub = hub();
    Facts {
        outage: outage(parked),
        busy: *RESTORING.lock().unwrap() || hub.is_some_and(|h| h.operation().is_some()),
        records: hub.is_some_and(|h| h.with_store(|s| s.state().network.is_some())),
        chip: h2_flash_known(),
        layout: seen(LAYOUT_KEY),
    }
}

/// The H2's flash size: from its session, else as seen last, else 2 MB
/// (the smaller layout: safe for both).
fn h2_flash_size() -> u32 {
    let seen = hub().and_then(|h| h.status().ncp.and_then(|n| n.info.as_ref().map(|i| i.flash_size))).filter(|s| *s >= 1 << 20);
    if let Some(s) = seen {
        if mode::get_str(FLASH_KEY).and_then(|v| v.parse::<u32>().ok()) != Some(s) {
            let _ = mode::set_str(FLASH_KEY, Some(&s.to_string()));
        }
        return s;
    }
    mode::get_str(FLASH_KEY).and_then(|v| v.parse().ok()).unwrap_or(2 * 1024 * 1024)
}

fn md5(data: &[u8]) -> [u8; 16] {
    use esp_idf_svc::sys;
    let mut ctx: sys::md5_context_t = unsafe { core::mem::zeroed() };
    let mut out = [0u8; 16];
    unsafe {
        sys::esp_rom_md5_init(&mut ctx);
        sys::esp_rom_md5_update(&mut ctx, data.as_ptr().cast(), data.len() as u32);
        sys::esp_rom_md5_final(out.as_mut_ptr(), &mut ctx);
    }
    out
}

// ---- the upload ----

fn begin(req: &J) -> Result<J, ApiError> {
    if flashing() {
        return Err(api("busy", "the H2 is being flashed"));
    }
    let part = match req["part"].as_str() {
        None => Part::App,
        Some(p) => Part::parse(p).ok_or_else(|| api("invalid_value", "part: app, bootloader, partition_table or otadata"))?,
    };
    if let Some(off) = req["offset"].as_u64()
        && off != u64::from(part.offset())
    {
        return Err(api("invalid_value", format!("{}: the H2 NCP layout has it at 0x{:X}, not 0x{off:X}", part.as_str(), part.offset())));
    }
    let size = req["size"].as_u64().ok_or_else(|| api("invalid_format", "size missing"))?;
    let expect = match req["sha256"].as_str() {
        Some(h) => Some(unhex32(h).ok_or_else(|| api("invalid_value", "sha256: 64 hex digits"))?),
        None => None,
    };
    let flash = h2_flash_size();
    let app_max = espncp::app_slot(flash);
    let size = u32::try_from(size).unwrap_or(u32::MAX);
    // A release statement (`release`): checked against the release keys before anything is staged.
    let provenance = hub_app::provenance::from_request(req, &espncp::expect_for(crate::board::NCP_TARGET), size, expect)?;
    let expected = provenance.expected();
    staging(|s| s.begin_with(part, size, expect, app_max, provenance)).map_err(|e| api(e.code, e.message))?;
    info!("ncp: H2 {} upload of {size} B begins ({})", part.as_str(), expected.text());
    let mut r = json!({"chunk": CHUNK_MAX, "store": app_max, "part": part.as_str()});
    hub_app::provenance::add(&mut r, &expected);
    Ok(r)
}

fn chunk(req: &J) -> Result<J, ApiError> {
    let offset = req["offset"].as_u64().ok_or_else(|| api("invalid_format", "offset missing"))?;
    let data = req["data"].as_str().ok_or_else(|| api("invalid_format", "data missing"))?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| api("invalid_value", format!("data: {e}")))?;
    if bytes.len() > CHUNK_MAX {
        return Err(api("invalid_value", format!("chunk of {} B: at most {CHUNK_MAX}", bytes.len())));
    }
    let written = staging(|s| s.chunk(offset, &bytes)).map_err(|e| api(e.code, e.message))?;
    Ok(json!({"written": written}))
}

fn end() -> Result<J, ApiError> {
    let (part, mut image) = staging(|s| s.end().map(|p| (p, s.image_json()))).map_err(|e| api(e.code, e.message))?;
    warn!("ncp: H2 {} staged: {image}", part.as_str());
    let note = match (part, image["kind"].as_str()) {
        (Part::FwUpdate, _) => {
            "the in-band update file: ncp/update/start sends it over FW_* when the H2 takes it, through the ROM loader otherwise"
        }
        (Part::App, Some("zrhp")) => {
            "a zigbee-rs ZRHP NCP for this board: ncp/update/start flashes it"
        }
        (Part::App, _) => "not a zigbee-rs ZRHP NCP: ncp/update/start needs foreign",
        _ => "staged with the app",
    };
    image["note"] = note.into();
    image["part"] = part.as_str().into();
    Ok(image)
}

// ---- the flash ----

/// The H2's UART for the ROM loader (the host core's ports parked).
struct RomPort {
    buf: [u8; 64],
    len: usize,
    at: usize,
}

impl esprom::Port for RomPort {
    fn write(&mut self, mut data: &[u8]) -> Result<(), esprom::PortError> {
        while !data.is_empty() {
            let n = uart::write(data);
            if n == 0 {
                return Err(esprom::PortError("uart_write_bytes failed"));
            }
            data = &data[n..];
        }
        Ok(())
    }
    fn read_byte(&mut self, timeout_ms: u32) -> Result<Option<u8>, esprom::PortError> {
        if self.at == self.len {
            self.len = uart::read(&mut self.buf, timeout_ms.max(1));
            self.at = 0;
            if self.len == 0 {
                return Ok(None);
            }
        }
        self.at += 1;
        Ok(Some(self.buf[self.at - 1]))
    }
    fn discard_input(&mut self) {
        self.len = 0;
        self.at = 0;
        unsafe { esp_idf_svc::sys::uart_flush_input(uart::PORT) };
    }
    fn set_baud(&mut self, baud: u32) -> Result<(), esprom::PortError> {
        uart::set_baud(baud);
        Ok(())
    }
    fn now_ms(&self) -> u32 {
        (unsafe { esp_idf_svc::sys::esp_timer_get_time() } / 1000) as u32
    }
    fn sleep_ms(&mut self, ms: u32) {
        std::thread::sleep(Duration::from_millis(ms.into()));
    }
}

/// EN/BOOT.
struct RomLines;

impl esprom::Lines for RomLines {
    fn enter_loader(&mut self) {
        h2::enter_download();
    }
    fn reset_to_app(&mut self) {
        h2::reset();
    }
}

/// `method`: a release's whole set onto an H2 that does not answer.
const RECOVER: &str = "recover";

/// `ncp/update/start` options.
#[derive(Debug, Clone, Copy)]
struct StartOpts {
    foreign: bool,
    force: bool,
    restore: bool,
    /// The radio does not answer: what its owner agreed to (`recover`).
    asked: Asked,
    /// `auto`, `zrhp`, `rom` or `recover`.
    method: &'static str,
    zrhp: Opts,
    /// `auto` waited for the NCP already ([`ncpfw::SESSION_WAIT`]): an NCP
    /// still not answering takes the ROM loader.
    waited: bool,
}

impl StartOpts {
    fn from_request(req: &J) -> Result<Self, ApiError> {
        let flag = |k: &str, d: bool| req[k].as_bool().unwrap_or(d);
        let method = match req["method"].as_str() {
            None | Some("auto") => "auto",
            Some("zrhp") => "zrhp",
            Some("rom") => "rom",
            Some(RECOVER) => RECOVER,
            Some(m) => return Err(api("invalid_value", format!("method {m:?}: auto, zrhp, rom or recover"))),
        };
        Ok(StartOpts {
            foreign: flag("foreign", false),
            force: flag("force", false),
            restore: flag("restore", true),
            asked: Asked { outage: req["outage"].as_u64().and_then(|n| n.try_into().ok()), lose_network: flag("lose_network", false) },
            method,
            zrhp: Opts::from_request(req),
            waited: false,
        })
    }
}

/// How `ncp/update/start` installs the staged set.
enum Pick {
    /// Over `FW_*` (the job waits for a session resyncing).
    Zrhp,
    /// Through the ROM loader, for this reason.
    Rom(String),
    /// `auto` with the NCP not answering for now: wait, then choose again.
    Wait(String),
}

/// `auto` takes the ROM loader only for a lasting reason (no
/// `NCP_FW_UPDATE`, another product, board or chip, the app file staged,
/// no session for [`ncpfw::SESSION_WAIT`]); a link resync or an NCP
/// restarting is waited for.
fn method(o: &StartOpts) -> Result<Pick, ApiError> {
    let has_fw = staging(|s| s.fw_update().is_some());
    if o.method == "rom" || !has_fw {
        if o.method == "zrhp" {
            return Err(api("unsupported", "FW_* takes the in-band update file (…-fw-signed.bin, part fw_update): none is staged"));
        }
        return Ok(Pick::Rom(if has_fw { "the ROM loader was asked for".into() } else { "the staged file is the app".into() }));
    }
    let app = crate::APP.get().ok_or_else(|| api("invalid_state", "the hub is not running"))?;
    let net = app.network_admin();
    match staging(|s| ncpfw::choose(&*net, s)) {
        Method::Zrhp(_) => Ok(Pick::Zrhp),
        // The job waits for the session itself.
        Method::Wait(_) if o.method == "zrhp" => Ok(Pick::Zrhp),
        Method::Wait(why) if o.waited => Ok(Pick::Rom(format!("{why} for {} s", ncpfw::SESSION_WAIT.as_secs()))),
        Method::Wait(why) => Ok(Pick::Wait(why)),
        Method::Recovery(why) if o.method == "zrhp" => Err(api("unsupported", format!("not over FW_*: {why}"))),
        Method::Recovery(why) => Ok(Pick::Rom(why)),
    }
}

/// `auto` with the NCP not answering for now: waits for its session (on a
/// thread), then chooses again; an NCP still not answering takes the ROM
/// loader.
fn start_waiting(mut o: StartOpts, why: String) -> Result<J, ApiError> {
    if JOB.lock().unwrap().running || !ZJOB.start("staged".into(), 0) {
        return Err(api("busy", "the H2 is being updated"));
    }
    ZJOB.phase("waiting for the NCP");
    warn!("ncp: {why}: waiting up to {} s before choosing FW_* or the ROM loader", ncpfw::SESSION_WAIT.as_secs());
    let spawned = crate::update::spawn("ncp-wait", 8 * 1024, Box::new(move || {
        if let Some(app) = crate::APP.get() {
            let net = app.network_admin();
            let _ = ncpfw::wait_ready(&*net, crate::board::NCP_TARGET, ncpfw::SESSION_WAIT);
        }
        // The job slot is this request's: free it for the start.
        ZJOB.pause("waited", "waited for the NCP".into());
        o.waited = true;
        if let Err(e) = start_checked(o) {
            ZJOB.end(&Err(e.message.clone()), Default::default());
        }
    }));
    if let Err(e) = spawned {
        ZJOB.end(&Err(format!("thread: {e}")), Default::default());
        return Err(api("failed", format!("thread: {e}")));
    }
    Ok(json!({"state": "waiting", "method": "auto", "why": why}))
}

/// The update over the H2's own link, on a thread (the staged set is the
/// job's meanwhile; given back after a failure).
fn start_zrhp(o: StartOpts) -> Result<J, ApiError> {
    let app = crate::APP.get().cloned().ok_or_else(|| api("invalid_state", "the hub is not running"))?;
    let (version, total, running) = staging(|s| {
        let (st, e) = s.fw_update()?;
        Some((e.version_text(), st.data.len() as u32, e.version_word()))
    })
    .ok_or_else(|| api("not_found", "no in-band update file staged"))?;
    let net = app.network_admin();
    let now = staging(|s| ncpfw::zrhp_ready(&*net, s.target())).ok().and_then(|r| r.version);
    ncpfw::version_check(now, running, &o.zrhp)?;
    if JOB.lock().unwrap().running || !ZJOB.start(version, total) {
        return Err(api("busy", "the H2 is being updated"));
    }
    let spawned = crate::update::spawn("ncp-fw", 16 * 1024, Box::new(move || {
        let set = STAGING.lock().unwrap().take().unwrap_or_default();
        let r = ncpfw::run(&app, &set, &o.zrhp, &ZJOB);
        if r.is_err() {
            let mut g = STAGING.lock().unwrap();
            if g.as_ref().is_none_or(|s| s.app().is_none()) {
                *g = Some(set);
            }
        }
    }));
    if let Err(e) = spawned {
        ZJOB.end(&Err(format!("thread: {e}")), Default::default());
        return Err(api("failed", format!("thread: {e}")));
    }
    Ok(json!({"state": "started", "method": "zrhp"}))
}

/// `ncp/update/online`: the release's in-band update file downloaded by the
/// hub, then installed as `ncp/update/start` would (on a thread).
fn online(req: &J, o: StartOpts) -> Result<J, ApiError> {
    let fetch = FETCH.get().cloned().ok_or_else(|| {
        api("unsupported", "this image downloads no releases itself (no TLS): the web UI or Home Assistant downloads and uploads the file")
    })?;
    if flashing() {
        return Err(api("busy", "the H2 is being updated"));
    }
    let tag = req["tag"].as_str().map(str::to_string);
    let running = hub().and_then(|h| h.status().ncp.map(|n| n.negotiated.fw.clone()));
    let running = running.as_deref().and_then(ncpfw::version_word).map(ncpfw::version_text);
    if !ZJOB.start(tag.clone().unwrap_or_else(|| "newest".into()), 0) {
        return Err(api("busy", "the H2 is being updated"));
    }
    let spawned = crate::update::spawn("ncp-dl", 16 * 1024, Box::new(move || {
        ZJOB.phase("downloading");
        let mut set = Box::new(Staging::new(crate::board::NCP_TARGET));
        set.set_ncp_flash(h2_flash_known());
        let app_max = espncp::app_slot(h2_flash_size());
        match ncpfw::download(&*fetch, &mut set, tag.as_deref(), running.as_deref(), app_max) {
            Ok(d) => {
                warn!("ncp: {} of {} downloaded and checked", d.name, d.tag);
                *STAGING.lock().unwrap() = Some(set);
                // The job slot is this request's: free it for the start.
                ZJOB.pause("downloaded", format!("{} of {} downloaded and checked", d.name, d.tag));
                if let Err(e) = start_checked(o) {
                    ZJOB.end(&Err(e.message.clone()), Default::default());
                }
            }
            Err(e) => ZJOB.end(&Err(format!("download: {e}")), Default::default()),
        }
    }));
    if let Err(e) = spawned {
        ZJOB.end(&Err(format!("thread: {e}")), Default::default());
        return Err(api("failed", format!("thread: {e}")));
    }
    Ok(json!({"state": "downloading"}))
}

fn start(o: StartOpts) -> Result<J, ApiError> {
    if ZJOB.running() {
        return Err(api("busy", "the H2 is being updated"));
    }
    start_checked(o)
}

fn start_checked(o: StartOpts) -> Result<J, ApiError> {
    if staging(|s| s.uploading().is_some()) {
        return Err(api("busy", "an upload is in progress"));
    }
    if staging(|s| s.app().is_none()) {
        return Err(api("not_found", "no H2 image staged: upload one first (ncp/update/begin, chunk, end)"));
    }
    let parked = PARKED.lock().unwrap().is_some();
    if o.method == RECOVER {
        let f = facts(parked);
        staging(|s| recover::admit(&f, &o.asked, s, crate::board::NCP_TARGET)).map_err(no)?;
        return start_rom(o);
    }
    // A forced flash of a radio that did not answer: not one that answered since.
    if o.asked.outage.is_some() && o.asked.outage != outage(parked) {
        return Err(api("invalid_state", "the radio answers, or has answered since: nothing was written"));
    }
    match method(&o)? {
        Pick::Zrhp => start_zrhp(o),
        Pick::Rom(why) => {
            warn!("ncp: not over FW_* ({why}): through the ROM loader");
            start_rom(o)
        }
        Pick::Wait(why) => start_waiting(o, why),
    }
}

fn start_rom(o: StartOpts) -> Result<J, ApiError> {
    let (image, kind) = staging(|s| (s.image_json(), s.app().map(|a| a.kind)));
    let kind = kind.ok_or_else(|| api("not_found", "no H2 image staged: upload one first (ncp/update/begin, chunk, end)"))?;
    if staging(|s| s.uploading().is_some()) {
        return Err(api("busy", "an upload is in progress"));
    }
    // The in-band update file through the ROM loader: the version policy of
    // FW_* all the same (the ROM loader checks no version, and the NCP's
    // own check of FW_BEGIN does not run). An NCP that does not answer has
    // no version to compare.
    if let Some(offered) = staging(|s| s.fw_update().map(|(_, e)| e.version_word())) {
        let running = hub().and_then(|h| h.status().ncp.map(|n| n.negotiated.fw.clone()));
        let running = running.as_deref().and_then(ncpfw::version_word);
        ncpfw::version_check(running, offered, &o.zrhp)?;
    }
    // A layout change needs the whole set: an app alone would run under
    // the old partition table.
    let (flash, fault) = match crate::APP.get() {
        Some(app) => ncpfw::layout_facts(&*app.network_admin()),
        None => (h2_flash_known(), false),
    };
    let flash = if flash == 0 { h2_flash_known() } else { flash };
    staging(|s| s.layout_check(flash, fault, true)).map_err(|e| api(e.code, e.message))?;
    if kind != Kind::Zrhp && !o.foreign {
        return Err(api(
            "confirm_required",
            "not a zigbee-rs ZRHP NCP for this board: the hub could not talk to it. Send again with \"foreign\": true.",
        ));
    }
    spawn_job(image, Box::new(move || {
        // The staged set is the job's (no copy of the image in RAM); it
        // comes back after a failure, for another attempt.
        let set = STAGING.lock().unwrap().take().unwrap_or_default();
        let r = job(&set, &set.image_json(), kind, o);
        if r.is_err() {
            let mut g = STAGING.lock().unwrap();
            if g.as_ref().is_none_or(|s| s.app().is_none()) {
                *g = Some(set);
            }
        }
        r
    }))
}

/// Runs `f` as the job that has the H2 (`image`: what it flashes), on a
/// thread.
fn spawn_job(image: J, f: Box<dyn FnOnce() -> Result<String, String> + Send>) -> Result<J, ApiError> {
    {
        let mut j = JOB.lock().unwrap();
        if j.running || ZJOB.running() {
            return Err(api("busy", "the H2 is being flashed"));
        }
        if *RESTORING.lock().unwrap() {
            return Err(api("busy", "the network's restore is running"));
        }
        LOCK.take(NCP_UPDATE).map_err(|h| api("busy", format!("{h} is running")))?;
        *j = Job { running: true, phase: "starting", image, ..Job::default() };
        // Until the hub restarts on the new firmware (or the job ends).
        esp::H2_HOLD.set_update(true);
    }
    let spawned = crate::update::spawn("ncp-flash", 16 * 1024, Box::new(move || {
        let r = f();
        LOCK.give(NCP_UPDATE);
        esp::H2_HOLD.set_update(false);
        let mut j = JOB.lock().unwrap();
        j.running = false;
        match r {
            Ok(m) => {
                warn!("ncp: {m}");
                j.phase = "done";
                j.message = m;
            }
            Err(m) => {
                error!("ncp: H2: {m}");
                j.phase = "failed";
                j.message = m;
            }
        }
    }));
    if let Err(e) = spawned {
        LOCK.give(NCP_UPDATE);
        esp::H2_HOLD.set_update(false);
        JOB.lock().unwrap().running = false;
        return Err(api("failed", format!("thread: {e}")));
    }
    Ok(json!({"state": "started"}))
}

/// `ncp/update/probe`: looks at the flash of an H2 that does not answer
/// ([`look`]), so that `release_board` names the image for it. The H2 is
/// reset into its application after it, or waits in its ROM loader as before.
fn probe() -> Result<J, ApiError> {
    let f = facts(PARKED.lock().unwrap().is_some());
    recover::quiet(&f, &Asked { outage: f.outage, ..Asked::default() }).map_err(no)?;
    spawn_job(J::Null, Box::new(|| {
        let (parked, touched) = take_uart(false);
        let r = look(touched);
        give_uart(parked, touched);
        r.map(|()| String::new())
    }))
}

/// The H2's UART: from a failed flash that left the H2 in its ROM loader
/// (`true`: its flash is not the old firmware any more), or from the host
/// core; `announce`: the NCP is told before that it will be reset.
fn take_uart(announce: bool) -> (esp::Parked, bool) {
    phase("taking the H2's UART");
    if let Some(p) = PARKED.lock().unwrap().take() {
        return (p, true);
    }
    // The ROM loader takes a hard reset: the NCP is told before.
    if announce && !hub().is_some_and(|h| h.announce_reset(hub_ncp::lifecycle::ANNOUNCE_WAIT)) {
        warn!("ncp: the NCP did not take the announced restart: a hard reset");
    }
    (esp::park(), false)
}

/// The UART back as [`take_uart`] found it.
fn give_uart(parked: esp::Parked, touched: bool) {
    if touched {
        *PARKED.lock().unwrap() = Some(parked);
    } else {
        parked.give_back();
    }
}

/// Reads the H2's flash size and layout through its ROM loader and keeps
/// them ([`FLASH_KEY`], [`LAYOUT_KEY`]: the last known one stays when the H2
/// has no table of ours). The UART is the caller's; `stay`: the H2 stays in
/// its loader.
fn look(stay: bool) -> Result<(), String> {
    phase("looking at the H2's flash");
    let look = esprom::Look { spi: H2_SPI, texts: &recover::LAYOUT_ROWS };
    let plan = Plan { attempts: 1, look: Some(&look), ..plan(&[], 2 << 20, stay) };
    let (size, layout) = rom(&plan).map_err(|f| f.error.to_string())?.found;
    let keep = |k, v: u32| mode::set_str(k, Some(&v.to_string())).map_err(|e| e.to_string());
    if let Some(i) = layout {
        keep(LAYOUT_KEY, recover::LAYOUTS[i])?;
    }
    keep(FLASH_KEY, size.ok_or("the size of the radio's flash cannot be read")?)
}

/// The H2's part of a [`Plan`].
fn plan<'a>(regions: &'a [Region<'a>], flash_size: u32, touched: bool) -> Plan<'a> {
    Plan { regions, chip: chip::ESP32H2, chip_magic: Some(H2_MAGIC), flash_size, baud: FAST_BAUD, attempts: ATTEMPTS, syncs: 10, touched, look: None }
}

/// Runs `plan` on the H2 (its UART taken), its steps in the job's state.
fn rom(plan: &Plan<'_>) -> Result<esprom::Report, esprom::Failed> {
    esprom::flash(&mut RomPort { buf: [0; 64], len: 0, at: 0 }, &mut RomLines, plan, &mut |s: Step| {
        let mut j = JOB.lock().unwrap();
        match s {
            Step::Connecting(n) => {
                j.attempt = n;
                j.phase = "entering the ROM loader";
            }
            Step::Checking(_) => j.phase = "comparing with the H2's flash",
            Step::Writing { done, .. } => {
                j.phase = "writing";
                j.sent = done;
            }
            Step::Verifying(_) => j.phase = "verifying",
        }
    })
}

/// The regions of the staged set with their MD5s.
fn staged_regions<'a>(s: &'a Staging, blank: &'a [u8]) -> Result<Vec<Region<'a>>, String> {
    let mut out = Vec::new();
    for (part, offset, data, if_changed) in s.regions(blank) {
        if let Some(st) = s.get(part)
            && <[u8; 32]>::from(Sha256::digest(&st.data)) != st.sha256
        {
            return Err(format!("the staged {} is damaged in RAM: upload it again", part.as_str()));
        }
        out.push(Region { name: part.as_str(), offset, data, md5: md5(data), if_changed });
    }
    if out.is_empty() { Err("no H2 image staged".into()) } else { Ok(out) }
}

fn job(set: &Staging, image: &J, kind: Kind, o: StartOpts) -> Result<String, String> {
    phase("checking the staged image");
    let blank = vec![0xFFu8; espncp::OTADATA_SIZE as usize];
    let rs = staged_regions(set, &blank)?;
    let total: u32 = rs.iter().map(|r| r.data.len() as u32).sum();
    JOB.lock().unwrap().total = total;

    // A radio that does not answer: decided again with its UART taken (it
    // cannot begin to answer now) and with what its ROM loader says.
    let mut uart = None;
    if o.method == RECOVER {
        let (parked, touched) = take_uart(false);
        let ok = || recover::admit(&facts(touched), &o.asked, set, crate::board::NCP_TARGET).map_err(|(_, why)| why.to_string());
        if let Err(e) = ok().and_then(|()| look(touched)).and_then(|()| ok()) {
            give_uart(parked, touched);
            return Err(e);
        }
        uart = Some((parked, touched));
    }

    // The network carried over: a backup kept hub-scoped of any network
    // the NCP holds; one kept by an earlier update and not restored yet
    // stays the one to restore.
    let mut backup_epid = select::carried(&state());
    let app = crate::APP.get().cloned();
    let net = match &app {
        // Nothing can be backed up, as its owner knows.
        _ if uart.is_some() => None,
        Some(a) => Some(Local::open(a)?.call("network/info", json!({}), Duration::from_secs(10))?),
        None => None,
    };
    match select::before_flash(net.as_ref(), backup_epid.is_some(), o.force || uart.is_some()) {
        BeforeFlash::Refuse(why) => return Err(why),
        BeforeFlash::Skip => {}
        BeforeFlash::Backup { required } => {
            phase("backing up the network");
            let a = app.as_ref().ok_or("the hub is not running")?;
            let r = Local::open(a)?.call("network/backup", json!({"keys": true, "keep": true}), Duration::from_secs(120));
            if let Some(epid) = select::backed_up(required, r)? {
                warn!("ncp: network {epid} backed up and kept");
                backup_epid = Some(epid);
            }
        }
    }
    let flash_size = h2_flash_size();
    let restore = select::restore_at_start(o.restore, backup_epid.is_some(), false);
    // The image's summary: the staged set's parts would nest the state
    // deeper than it is read back (`select::stored_json`).
    let mut st = select::flashing_state(&image, backup_epid, restore);
    st["flasher"] = "esp-rom".into();
    st["attempts"] = 0.into();
    save_state(&st);

    if let Some(layout) = set.table_flash() {
        let _ = mode::set_str(LAYOUT_KEY, Some(&layout.to_string()));
    }
    let (parked, touched) = uart.unwrap_or_else(|| take_uart(true));
    let t0 = Instant::now();
    let report = rom(&plan(&rs, flash_size, touched));
    let report = match report {
        Ok(r) => r,
        Err(f) => {
            st["phase"] = "failed".into();
            st["attempts"] = f.attempts.into();
            if !f.touched {
                // Nothing written: the H2 was reset into its application.
                parked.give_back();
                st["in_loader"] = false.into();
                st["message"] = format!("{}; nothing was written, the H2 was reset into its application", f.error).into();
            } else {
                *PARKED.lock().unwrap() = Some(parked);
                st["in_loader"] = true.into();
                st["message"] =
                    format!("{}: the H2 waits in its ROM loader; flash again (ncp/update/start) or ncp/update/reset", f.error).into();
            }
            save_state(&st);
            return Err(st["message"].as_str().unwrap_or_default().to_string());
        }
    };
    let written: Vec<&str> =
        rs.iter().zip(report.outcomes).filter(|(_, o)| *o == Some(Outcome::Written)).map(|(r, _)| r.name).collect();
    let unchanged: Vec<&str> =
        rs.iter().zip(report.outcomes).filter(|(_, o)| *o == Some(Outcome::Unchanged)).map(|(r, _)| r.name).collect();
    info!(
        "ncp: written {written:?} (unchanged {unchanged:?}) at {} Bd in {} s, attempt {}",
        report.baud,
        t0.elapsed().as_secs(),
        report.attempt
    );

    phase("starting the new firmware");
    parked.give_back();
    let want = image["app_version"].as_str().unwrap_or_default().to_string();
    let found = wait_session(&want);
    let verified = kind == Kind::Zrhp && found.as_deref() == Ok(want.as_str());
    st["phase"] = "done".into();
    st["in_loader"] = false.into();
    st["written"] = json!(written);
    st["unchanged"] = json!(unchanged);
    st["found"] = found.clone().unwrap_or_else(|e| e).into();
    st["verified"] = verified.into();
    st["restore"] = select::restore_after_flash(restore).into();
    st["message"] = match (&found, verified) {
        (Ok(fw), true) => format!("flashed and running: zigbee-rs NCP {fw}"),
        (Ok(fw), false) => format!("flashed; the NCP answers with {fw}, not {want}"),
        (Err(e), _) => format!("flashed; {e}"),
    }
    .into();
    save_state(&st);
    phase("restarting the hub on the new firmware");
    restart_hub();
    Ok(st["message"].as_str().unwrap_or_default().to_string())
}

/// The new firmware's ZRHP session: its version, or why none came.
fn wait_session(want: &str) -> Result<String, String> {
    let hub = hub().ok_or("the hub core does not run")?;
    let restarts = hub.status().ncp_restarts;
    let t0 = Instant::now();
    let mut last = None;
    while t0.elapsed() < SESSION_WAIT {
        std::thread::sleep(Duration::from_millis(500));
        let s = hub.status();
        if s.session == SessionState::Ready
            && let Some(n) = &s.ncp
        {
            last = Some(n.negotiated.fw.clone());
            if n.negotiated.fw == want || s.ncp_restarts > restarts {
                return Ok(n.negotiated.fw.clone());
            }
        }
    }
    match last {
        Some(fw) => Ok(fw),
        None => Err(format!("no ZRHP session with the H2 within {} s", SESSION_WAIT.as_secs())),
    }
}

/// Restarts the hub (the app saves its registry first).
pub(crate) fn restart_hub() {
    if let Some(app) = crate::APP.get()
        && let Ok(mut l) = Local::open(app)
    {
        match l.call("hub/reboot", json!({}), Duration::from_secs(5)) {
            Ok(_) => {
                std::thread::sleep(Duration::from_secs(8));
                warn!("ncp: hub/reboot did not restart the hub");
            }
            Err(e) => warn!("ncp: hub/reboot: {e}"),
        }
    }
    mode::restart()
}

// ---- after the restart: the kept network onto the NCP ----

/// At boot: an update cut short is reported; a kept network the update
/// asked to restore goes onto the NCP once its session is up.
pub fn after_start() {
    let mut st = state();
    if st["phase"] == "flashing" {
        st["phase"] = "interrupted".into();
        st["message"] = "the hub restarted during the H2 update: upload the image again and flash it".into();
        save_state(&st);
        warn!("ncp: the last H2 update was interrupted");
    } else if st["in_loader"] == true {
        // The boot resets an H2 that does not answer (main): out of its loader.
        st["in_loader"] = false.into();
        st["message"] = format!("{} (the hub restarted since: upload the image again)", st["message"].as_str().unwrap_or_default()).into();
        save_state(&st);
    }
    if st["restore"] == "pending" {
        spawn_restore(false);
    }
}

fn spawn_restore(fewer_keys: bool) -> bool {
    {
        // Never with a job (`spawn_job` looks the other way round, in this order).
        let j = JOB.lock().unwrap();
        if j.running {
            return false;
        }
        let mut r = RESTORING.lock().unwrap();
        if *r {
            return false;
        }
        *r = true;
        esp::H2_HOLD.set_restore(true);
    }
    let spawned = crate::update::spawn("ncp-restore", 12 * 1024, Box::new(move || {
        let r = select::restore_kept(crate::APP.get().cloned(), &state(), "H2", fewer_keys);
        let mut st = state();
        match &r {
            Ok(m) => {
                warn!("ncp: {m}");
                st["restore"] = "done".into();
                st["restore_message"] = m.clone().into();
            }
            Err(m) => {
                warn!("ncp: the kept network was not restored: {m}");
                st["restore"] = "failed".into();
                st["restore_message"] = m.clone().into();
            }
        }
        save_state(&st);
        esp::H2_HOLD.set_restore(false);
        *RESTORING.lock().unwrap() = false;
    }));
    if spawned.is_err() {
        esp::H2_HOLD.set_restore(false);
        *RESTORING.lock().unwrap() = false;
    }
    spawned.is_ok()
}

// ---- status, requests ----

/// `ncp/update/status`.
pub fn status_json() -> J {
    let j = JOB.lock().unwrap().clone();
    let (staged, upload) = staging(|s| (s.image_json(), s.uploading().map(|(p, w, n)| json!({"part": p.as_str(), "written": w, "size": n}))));
    let image = if j.running { j.image.clone() } else { staged };
    let st = state();
    let ncp = hub().and_then(|h| {
        let s = h.status();
        s.ncp.as_ref().map(|n| format!("zigbee-rs NCP {} ({:?})", n.negotiated.fw, s.session))
    });
    let flash = h2_flash_size();
    let mut o = json!({
        "flasher": "esp-rom",
        "chip": "ESP32-H2",
        "backend": {"running": "zrhp", "why": crate::board::H2_NCP, "found": ncp, "uart_parked": esp::parked()},
        "image": image,
        "store": {"size": espncp::app_slot(flash), "available": true, "memory": "RAM (lost at a reboot)", "h2_flash": flash},
        "upload": upload,
        "job": {"running": j.running, "phase": j.phase, "attempt": j.attempt, "sent": j.sent, "total": j.total, "message": j.message},
        "update": st,
        "restoring": *RESTORING.lock().unwrap(),
        "restore_offered": !flashing() && select::restore_offered(&state()),
        "chunk": CHUNK_MAX,
        "zrhp": zrhp_json(),
        "online": FETCH.get().is_some(),
    });
    // The radio does not answer: what the page needs for its one button.
    let f = if flashing() { Facts::default() } else { facts(PARKED.lock().unwrap().is_some()) };
    o["silent"] = J::Null;
    if f.outage.is_some() {
        let asked = Asked { outage: f.outage, lose_network: true };
        let ready = staging(|s| recover::admit(&f, &asked, s, crate::board::NCP_TARGET)).is_ok();
        let network = f.records.then_some(if f.layout != 0 { "kept" } else { "unknown" });
        o["silent"] = json!({"outage": f.outage, "busy": f.busy, "network": network, "ready": ready});
    }
    // The zigbee-rs NCP release's board of the image for this H2's flash
    // (the web UI's "Install from GitHub"): a 4 MB build does not start its
    // stack on a 2 MB H2 (the ZBBridge-PR2's, some Thread BR boards').
    ncpfw::release_json(crate::board::NCP_TARGET, if f.outage.is_some() { f.flash() } else { h2_flash_known() }, &mut o);
    o
}

/// `ncp/update/status` `zrhp`: whether the H2 takes `FW_*` now and the
/// update over its link.
fn zrhp_json() -> J {
    match crate::APP.get() {
        Some(app) => ncpfw::zrhp_json(&*app.network_admin(), crate::board::NCP_TARGET, &ZJOB),
        None => json!({"supported": false, "why_not": "the hub is not running", "job": ZJOB.json(None)}),
    }
}

/// The kept network back onto the NCP (on a thread).
fn restore_request(fewer_keys: bool) -> Result<(), ApiError> {
    let st = state();
    if st["backup_epid"].as_str().is_none() {
        return Err(api("not_found", "no network was kept before an NCP update"));
    }
    if flashing() {
        return Err(api("busy", "the H2 is being flashed"));
    }
    if !select::restore_offered(&st) {
        return Err(api(
            "invalid_state",
            match st["restore"].as_str() {
                Some("done") => "the kept network was restored already",
                _ => "the kept network's restore is pending (it runs once the NCP's session is up)",
            },
        ));
    }
    if !spawn_restore(fewer_keys) {
        return Err(api("busy", "a restore is running"));
    }
    Ok(())
}

/// The H2 reset into its application (out of its ROM loader) and the hub
/// restarted.
fn reset_request() -> Result<(), ApiError> {
    if flashing() {
        return Err(api("busy", "the H2 is being flashed"));
    }
    if let Some(p) = PARKED.lock().unwrap().take() {
        p.give_back();
    }
    h2::reset();
    crate::update::spawn("ncp-reset", 8192, Box::new(restart_hub)).map_err(|e| api("failed", format!("thread: {e}")))
}

/// `ncp/*` requests (maintenance feature `ncp_update`).
pub struct NcpHook;

fn confirmed(req: &J, what: &str) -> Result<(), ApiError> {
    if req["confirm"] == true { Ok(()) } else { Err(api("confirm_required", format!("{what} Send again with \"confirm\": true."))) }
}

impl hub_app::RequestHook for NcpHook {
    fn prefix(&self) -> &'static str {
        "ncp/"
    }
    fn feature(&self) -> Option<&'static str> {
        Some("ncp_update")
    }
    fn request(&mut self, ty: &str, req: &J) -> Result<J, ApiError> {
        match ty {
            "ncp/update/status" => Ok(status_json()),
            "ncp/update/begin" => begin(req),
            "ncp/update/chunk" => chunk(req),
            "ncp/update/end" => end(),
            "ncp/update/abort" => {
                staging(Staging::abort);
                Ok(json!({}))
            }
            "ncp/update/start" => {
                confirmed(
                    req,
                    "The H2's firmware is replaced, over its own link (FW_*) or through its ROM loader (then the hub restarts). \
                     Its network is backed up and kept first.",
                )?;
                start(StartOpts::from_request(req)?)
            }
            "ncp/update/probe" => probe(),
            "ncp/update/online" => {
                confirmed(
                    req,
                    "The hub downloads the release's signed update file for this board, checks it and installs it.",
                )?;
                online(req, StartOpts::from_request(req)?)
            }
            "ncp/update/restore" => {
                confirmed(req, "The network kept before the NCP update goes onto the NCP (only onto one without a network).")?;
                restore_request(req["confirm_fewer_keys"] == true).map(|()| json!({"state": "restoring"}))
            }
            "ncp/update/reset" => {
                confirmed(req, "The H2 is reset into its application and the hub restarts.")?;
                reset_request().map(|()| json!({"state": "restarting"}))
            }
            "ncp/backend/set" => Err(api("unsupported", "the Thread BR board's H2 runs the ZRHP backend only")),
            _ => Err(api("invalid_format", format!("unknown request {ty}"))),
        }
    }
}

/// `hub ncp update` on the console.
pub fn status_text() -> String {
    let v = status_json();
    let mut s = format!("H2: {}\r\n", v["backend"]["found"].as_str().unwrap_or("no session"));
    match v["image"].as_object() {
        Some(i) => s += &format!("staged image: {}\r\n", J::Object(i.clone())),
        None => s += "staged image: none (upload one: ncp/update/begin, chunk, end)\r\n",
    }
    let j = &v["job"];
    if j["running"] == true {
        s += &format!("flashing: {} (attempt {}), {} of {} B\r\n", j["phase"].as_str().unwrap_or(""), j["attempt"], j["sent"], j["total"]);
    }
    if v["update"].is_object() {
        s += &format!("last update: {}\r\n", v["update"]);
    }
    let z = &v["zrhp"];
    s += &format!("FW_*: {}\r\n", if z["supported"] == true { "offered".to_string() } else { format!("not offered ({})", z["why_not"].as_str().unwrap_or("")) });
    if z["job"].is_object() {
        s += &format!("FW_* update: {}\r\n", z["job"]);
    }
    s
}
