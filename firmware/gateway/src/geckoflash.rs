//! The EFR32 radio's firmware written by the hub through its Gecko
//! bootloader with nothing stored on the hub (feature `gecko-stream`: the
//! lite edition's EZSP image for the eWeLink ZB-GW03, whose CoolKit SM-011
//! takes only CoolKit's signed and encrypted images, or, reflashed over SWD
//! with an open Gecko bootloader, plain EFR32MG21 images too; the Egony
//! S3-MG21's `zrh-s3-mg21`, whose E104 is no keyed board; `ncp/update/*`,
//! maintenance feature `ncp_update`; docs/zb-gw03.md, "The radio's
//! firmware from the hub"). **Untested on hardware**: the transfer and the
//! two passes run against `hub_core::gecko`'s simulated bootloader only.
//!
//! The file goes up twice (`hub_core::gecko::stream`):
//!
//! 1. **Check**: `ncp/update/begin` with `verify: true`, the chunks, `end`.
//!    The whole file goes through the GBL validator with the board's policy
//!    (`profile::NcpLoader::GeckoUart` `sealed`: `gbl::Policy::sm011`, a
//!    sealed image (header encrypted and signed, encryption init, encrypted
//!    data adding up to it, signature, end with its CRC-32; nothing else) or
//!    a plain one for the MG21 (its application area, its vector table, no
//!    bootloader upgrade); not `sealed`, another EFR32MG21 board such as the
//!    Egony S3-MG21: `gbl::Policy::mg21`, the same for any MG21 variant's
//!    RAM), and the CRC-32 of every 4 KiB
//!    block is kept, and its SHA-256: with `online` (an image of the
//!    board's pinned allow-list, `hub_core::gecko::pinned`, which the web
//!    UI downloads) it must be the pinned one. Nothing reaches the radio. A
//!    file refused here is never written.
//! 2. **Write**: `ncp/update/begin` with `confirm: true` and the checked
//!    file's size and CRC-32. The job (a thread) backs up and keeps the
//!    network the radio holds (as the TI flasher; refused without one
//!    unless `force`), stores `flashing` (NVS `gecko_update`), borrows the
//!    UART from the EZSP backend (parked), resets the radio into its Gecko
//!    bootloader (its entry line held across a reset pulse) and takes its
//!    menu. A failure up to here resets the radio into its old firmware:
//!    nothing written. The menu's version decides what the bootloader takes
//!    (`gecko::Takes`): a plain image goes only to an open one (2.0 or
//!    newer), a pinned image only to a bootloader its entry fits; otherwise
//!    `2` starts the old firmware, nothing written. Then `1`, and once
//!    `job.phase` is `receiving` the
//!    client sends the file again: each 4 KiB block goes out over
//!    XMODEM-CRC only once it is complete and its CRC-32 is the first
//!    pass's. `end` checks the whole file. The bootloader's verdict
//!    (`Serial upload complete`, after its own signature check), `2` (run),
//!    the UART back to the backend, the hub restarted. The network kept
//!    goes back onto the radio only if the new firmware has none
//!    (`select::after_switch`: an EmberZNet update keeps its NVM3).
//!
//! An image refused for its key (GBL error 0x50, `BL_ERR_INV_KEY`) is
//! signed for another bootloader, i.e. another board revision, and the
//! bootloader refuses it at the encryption init tag, before any program
//! data: the old application is whole. Then `2` (run) starts it, and only
//! once it answers an ASH reset (RSTACK) does the hub record it running and
//! restart on it. The message names the bootloader's version and the
//! board's image (`hub_core::gecko::key_hint`; also for 0x45, a signature
//! refused at the end).
//!
//! Anything else that fails once the transfer began (a block that differs,
//! the client gone for 60 s, `ncp/update/abort`, a signature or CRC the
//! bootloader refuses, a power cut) may have overwritten part of the
//! application: `2` is not sent (GSDK 4.x's bootloader may jump into a
//! half-written application it assumes valid) and the radio waits in its
//! Gecko bootloader: upload an image again. The next attempt enters the
//! bootloader the same way and cancels one still receiving.

use std::sync::Mutex;
use hub_coord::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::time::{Duration, Instant};

use base64::Engine;
use hub_app::backend::select::{self, BeforeFlash};
use hub_app::selfupdate::{LOCK, NCP_UPDATE};
use hub_core::gecko::gbl::Policy;
use hub_core::gecko::pinned::{self, Pinned};
use hub_core::gecko::stream::{self, Ledger, Replay, Verified};
use hub_core::gecko::{self as core_gecko, xmodem};
use hub_core::profile::{NcpChip, NcpLoader};
use hub_devices::hub::ApiError;
use log::{error, info, warn};
use hub_devices::json;
use serde_json::Value as J;
use sha2::{Digest, Sha256};

use crate::gecko::GeckoPort;
use crate::radio_update::{api, local, restart_hub_with, save_state, state};
use crate::{lines, uart};

/// Image bytes per `ncp/update/chunk`.
pub const CHUNK: usize = 4096;
/// A block that waits this long for room in the queue (the transfer
/// stopped taking them) ends the client's request.
const STALL: Duration = Duration::from_secs(60);
/// A transfer without a block from the client this long is given up. Below
/// the Gecko receiver's ten idle NAKs (one per 3 s while it waits for a
/// packet), as a margin: `xmodem::send` drops those NAKs before each packet.
const SOURCE_STALL: Duration = Duration::from_secs(25);
/// Checked blocks queued between the client and the transfer.
const QUEUE: usize = 2;
/// The job thread's stack (only while a flash runs; its deepest path,
/// about 7 KB, checked in CI by `tools/check-gateway-stacks.sh` with 4 KiB
/// kept for the calls through trait objects: the transfer's source, the
/// API session).
pub const JOB_STACK: usize = 14 * 1024;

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

fn flashing() -> bool {
    JOB.lock().unwrap().running
}

/// The first pass under way: the validator, the file's SHA-256 and the
/// pinned image it must be (`online`).
struct Check {
    ledger: Ledger,
    sha: Sha256,
    pin: Option<&'static Pinned>,
}

static CHECK: Mutex<Option<Box<Check>>> = Mutex::new(None);
/// A file the first pass checked, and the pinned image it is.
#[derive(Clone)]
struct Checked {
    v: Verified,
    pin: Option<&'static Pinned>,
}

/// The file the first pass checked (until the second pass takes it).
static CHECKED: Mutex<Option<Box<Checked>>> = Mutex::new(None);

/// The second pass under way (`receiving`): its blocks go to the job's
/// transfer through `tx`.
struct Writing {
    replay: Box<Replay>,
    tx: SyncSender<Vec<u8>>,
}

static WRITE: Mutex<Option<Writing>> = Mutex::new(None);
/// Why the second pass was given up (the job ends its transfer).
static ABORT: Mutex<Option<String>> = Mutex::new(None);

/// The second pass was given up (`ncp/update/abort`, a block that differs).
fn aborted() -> Option<String> {
    ABORT.lock().unwrap().clone()
}

fn give_up(why: String) {
    ABORT.lock().unwrap().get_or_insert(why);
    // The sender gone: the transfer's source sees it and cancels.
    *WRITE.lock().unwrap() = None;
}

/// The radio's Gecko bootloader version, as the last update's menu showed
/// it (update record `bootloader`; `None`: never seen).
fn bootloader() -> Option<(u8, u8, u8)> {
    state()["bootloader"].as_str().and_then(pinned::parse_version)
}

/// What the board's bootloader may take: the SM-011's (the only `sealed`
/// board) sealed images, or plain MG21 ones for an open bootloader, which
/// the write checks against the menu's version; on another EFR32MG21 board
/// (not `sealed`: the Egony S3-MG21's E104) plain images for any MG21
/// variant (`Policy::mg21`), the same version gate.
fn policy() -> Result<Policy, ApiError> {
    let b = crate::board();
    match b.control.loader {
        NcpLoader::GeckoUart { sealed: true, .. } => Ok(Policy::sm011(stream::MAX_FILE)),
        NcpLoader::GeckoUart { .. } if b.ncp == NcpChip::Efr32Mg21 => Ok(Policy::mg21(stream::MAX_FILE)),
        NcpLoader::GeckoUart { .. } => Err(api("unsupported", "this board's radio is no EFR32MG21: not this image's flasher")),
        _ => Err(api("unsupported", "this board's radio has no Gecko bootloader")),
    }
}

#[derive(Debug, Clone, Copy)]
struct Opts {
    force: bool,
    restore: bool,
}

fn size_and_crc(req: &J) -> Result<(u32, u32), ApiError> {
    let size = req["size"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| api("invalid_format", "size missing"))?;
    let crc = req["crc32"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| api("invalid_format", "crc32 (of the whole file) missing"))?;
    Ok((size, crc))
}

fn begin(req: &J) -> Result<J, ApiError> {
    let policy = policy()?;
    if flashing() {
        return Err(api("busy", "the radio is being flashed"));
    }
    let (size, crc) = size_and_crc(req)?;
    if req["verify"] == true {
        let pin = crate::gecko::pinned(req, size, bootloader())?;
        let ledger = Ledger::new(policy, size).map_err(|e| api(e.code(), e.to_string()))?;
        *CHECKED.lock().unwrap() = None;
        *CHECK.lock().unwrap() = Some(Box::new(Check { ledger, sha: Sha256::new(), pin }));
        info!("radio: checking an image of {size} B");
        return Ok(json!({"state": "checking", "chunk": CHUNK}));
    }
    if req["confirm"] != true {
        return Err(api(
            "confirm_required",
            "The checked image goes onto the radio while it is uploaded again: the network is backed up and kept first, the \
             radio's firmware is replaced, the hub restarts on the new firmware. Send again with \"confirm\": true.",
        ));
    }
    let checked = {
        let checked = CHECKED.lock().unwrap();
        match checked.as_deref() {
            Some(c) if c.v.size == size && c.v.crc32 == crc => Box::new(c.clone()),
            Some(_) => return Err(api("invalid_value", "another file than the one checked: check it first (\"verify\": true)")),
            None => return Err(api("invalid_state", "check the file first: ncp/update/begin with \"verify\": true, the chunks, end")),
        }
    };
    let o = Opts { force: req["force"] == true, restore: req["restore"].as_bool().unwrap_or(true) };
    {
        let mut j = JOB.lock().unwrap();
        if j.running {
            return Err(api("busy", "the radio is being flashed"));
        }
        LOCK.take(NCP_UPDATE).map_err(|h| api("busy", format!("{h} is running")))?;
        *j = Job { running: true, phase: "starting", total: size, ..Job::default() };
    }
    *ABORT.lock().unwrap() = None;
    *WRITE.lock().unwrap() = None;
    // A first pass left open does not take this pass's chunks.
    *CHECK.lock().unwrap() = None;
    info!("radio: writing the checked image of {size} B (CRC-32 0x{crc:08X})");
    let spawned = hub_coord::thread::spawn("radio-flash", JOB_STACK, move || job_thread(checked, o));
    if let Err(e) = spawned {
        LOCK.give(NCP_UPDATE);
        JOB.lock().unwrap().running = false;
        return Err(api("failed", format!("thread: {e}")));
    }
    Ok(json!({"state": "preparing", "chunk": CHUNK, "authenticity": "unauthenticated"}))
}

/// The job's thread (out of line: `tools/check-gateway-stacks.sh` takes it
/// as the thread's root).
#[inline(never)]
fn job_thread(checked: Box<Checked>, o: Opts) {
    let r = job(checked, o);
    *WRITE.lock().unwrap() = None;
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
}

/// After a transfer refused before any program data (`intact`; the
/// bootloader at its menu): `2` starts the application the bootloader
/// still has; once it answers an ASH reset the hub restarts on it. Else, and
/// for every other failure, [`stuck`].
fn previous_firmware(
    st: &mut J,
    lease: uart::Lease,
    port: &mut GeckoPort,
    before: u32,
    why: String,
    intact: bool,
    session: Option<zrh_espapp::local::Local>,
) -> Result<String, String> {
    if !intact {
        return stuck(st, lease, why);
    }
    if core_gecko::run(port).is_err() {
        return stuck(st, lease, format!("{why}; the bootloader started no application"));
    }
    uart::set_baud(before);
    if !core_gecko::ash_answers(port, 6000).unwrap_or(false) {
        return stuck(st, lease, format!("{why}; the previous firmware did not answer after `run`"));
    }
    lease.give_back();
    st["phase"] = "failed".into();
    st["in_bootloader"] = false.into();
    st["message"] = format!("{why}; the radio's previous firmware was started again: the hub restarts on it").into();
    save_state(st);
    let m = st["message"].as_str().unwrap_or_default().to_string();
    error!("radio: the update failed: {m}");
    phase("restarting the hub on the previous firmware");
    restart_hub_with(session);
    Err(m)
}

/// Ends the job with the radio in its bootloader (the UART stays parked:
/// nothing of the backend's reaches it).
fn stuck(st: &mut J, lease: uart::Lease, why: String) -> Result<String, String> {
    drop(lease);
    st["phase"] = "failed".into();
    st["in_bootloader"] = true.into();
    st["message"] = format!("{why}: the radio waits in its Gecko bootloader; upload the image again (or another one)").into();
    save_state(st);
    Err(st["message"].as_str().unwrap_or_default().to_string())
}

/// The transfer's source: the client's checked blocks, in order.
struct Source {
    rx: Receiver<Vec<u8>>,
    block: Vec<u8>,
    at: usize,
}

impl Source {
    fn fill(&mut self, buf: &mut [u8]) -> bool {
        let mut done = 0;
        while done < buf.len() {
            if self.at == self.block.len() {
                match self.rx.recv_timeout(SOURCE_STALL) {
                    Ok(b) => {
                        self.block = b;
                        self.at = 0;
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        give_up(format!("no image bytes for {} s", SOURCE_STALL.as_secs()));
                        return false;
                    }
                    Err(RecvTimeoutError::Disconnected) => return false,
                }
                continue;
            }
            let take = (self.block.len() - self.at).min(buf.len() - done);
            buf[done..done + take].copy_from_slice(&self.block[self.at..self.at + take]);
            self.at += take;
            done += take;
        }
        true
    }
}

fn job(checked: Box<Checked>, o: Opts) -> Result<String, String> {
    let (verified, pin) = (&checked.v, checked.pin);
    let NcpLoader::GeckoUart { baud: loader_baud, .. } = crate::board().control.loader else {
        return Err("this board's radio has no Gecko bootloader".into());
    };
    // The network carried over, as the TI flasher does.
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
    if let Some(why) = aborted() {
        return Err(format!("{why} before the radio was touched"));
    }
    let lease = uart::lease().map_err(|u| format!("the radio's UART is in use ({u:?})"))?;
    let restore = select::restore_at_start(o.restore, backup_epid.is_some(), false);
    let info = &verified.info;
    let image = json!({"size": verified.size, "digest": format!("CRC-32 {:08x}", verified.crc32), "sealed": info.encrypted,
                       "signed": info.signed, "authenticity": "unauthenticated"});
    let mut st = select::flashing_state(&image, backup_epid, restore);
    // The bootloader's version stays known across updates (the online images' keys).
    st["bootloader"] = state()["bootloader"].take();
    save_state(&st);

    phase("entering the bootloader");
    let before = uart::baud();
    uart::set_flow(false);
    uart::set_baud(loader_baud);
    uart::flush_input();
    let mut port = GeckoPort::default();
    let menu = lines::enter_bootloader()
        .map_err(str::to_string)
        .and_then(|()| core_gecko::await_menu(&mut port).map_err(|e| e.to_string()))
        // Given up meanwhile: out of the bootloader as if it had not come.
        .and_then(|m| match aborted() {
            Some(why) => Err(why),
            None => Ok(m),
        });
    let menu = match menu {
        Ok(m) => m,
        Err(e) => {
            // Nothing sent: back into the old firmware.
            lines::reset_to_app();
            uart::set_baud(before);
            lease.give_back();
            st["phase"] = "failed".into();
            st["in_bootloader"] = false.into();
            st["message"] = format!("{e}; nothing was written, the radio was reset into its firmware").into();
            save_state(&st);
            return Err(st["message"].as_str().unwrap_or_default().to_string());
        }
    };
    info!("radio: Gecko bootloader {:?}{}", menu.version, if menu.was_receiving { " (an upload left waiting, cancelled)" } else { "" });
    let bootloader = menu.version.map(|(a, b, c)| format!("{a}.{b}.{c}"));
    st["bootloader"] = bootloader.clone().into();
    st["in_bootloader"] = true.into();
    save_state(&st);
    // What this bootloader takes, before anything is sent: a plain image
    // only an open one, a pinned image only the bootloaders it fits.
    let refused = core_gecko::Takes::of(menu.version)
        .admits(info)
        .map_err(str::to_string)
        .and_then(|()| pin.map_or(Ok(()), |p| p.check_bootloader(menu.version).map_err(|e| e.to_string())));
    if let Err(why) = refused {
        let why = format!(
            "{why} (Gecko bootloader {}); nothing was written",
            bootloader.as_deref().map_or("version unknown".to_string(), |v| format!("v{v}"))
        );
        return previous_firmware(&mut st, lease, &mut port, before, why, true, session);
    }
    let (tx, rx) = sync_channel::<Vec<u8>>(QUEUE);
    {
        // An abort between the menu and here: no pass is opened (the
        // transfer's source then finds no sender and cancels).
        let mut write = WRITE.lock().unwrap();
        if ABORT.lock().unwrap().is_none() {
            *write = Some(Writing { replay: Box::new(Replay::new(verified.clone())), tx });
        }
    }
    // Up to the end tag: the bootloader refuses a packet after its packet
    // (a plain image's padding is not sent).
    let len = info.gbl_len;
    {
        let mut j = JOB.lock().unwrap();
        j.sent = 0;
        j.total = len;
    }
    phase("receiving");
    let mut source = Source { rx, block: Vec::new(), at: 0 };
    let mut src = |_: u32, buf: &mut [u8]| source.fill(buf);
    let mut progress = |sent: u32, _: u32| JOB.lock().unwrap().sent = sent;
    let up = core_gecko::upload(&mut port, len, &mut src, &mut progress, &xmodem::Config::default());
    let mut intact = false;
    let failed = match (ABORT.lock().unwrap().take(), up) {
        (Some(why), _) => Some(why),
        (None, Ok(u)) => {
            info!("radio: {} blocks sent, {} again", u.xmodem.blocks, u.xmodem.resent);
            None
        }
        (None, Err(e)) if e.wrong_key() => Some({
            intact = e.nothing_written();
            format!(
                "{e}: the image is signed for another bootloader or board revision (this radio's Gecko bootloader: {}); {}",
                bootloader.as_deref().map_or("version unknown".to_string(), |v| format!("v{v}")),
                core_gecko::key_hint(crate::board().id, menu.version)
            )
        }),
        (None, Err(e)) => Some(e.to_string()),
    };
    if let Some(why) = failed {
        return previous_firmware(&mut st, lease, &mut port, before, why, intact, session);
    }
    phase("starting the new firmware");
    if let Err(e) = core_gecko::run(&mut port) {
        return stuck(&mut st, lease, e.to_string());
    }
    uart::set_baud(before);
    lease.give_back();
    st["phase"] = "flashed".into();
    st["in_bootloader"] = false.into();
    st["restore"] = select::restore_after_flash(restore).into();
    st["message"] = "written and verified by the radio's bootloader, started: the hub restarts on the new firmware".into();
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
    {
        let mut check = CHECK.lock().unwrap();
        if let Some(c) = check.as_mut() {
            return match c.ledger.feed(offset, &bytes) {
                Ok(()) => {
                    c.sha.update(&bytes);
                    Ok(json!({"received": c.ledger.received()}))
                }
                Err(e) => {
                    *check = None;
                    Err(api(e.code(), format!("{e} (nothing was written)")))
                }
            };
        }
    }
    let mut write = WRITE.lock().unwrap();
    let w = write.as_mut().ok_or_else(|| {
        api("invalid_state", "the radio is not receiving an image (ncp/update/begin, then wait for job.phase \"receiving\")")
    })?;
    let tx = w.tx.clone();
    // A full queue waits for the transfer (a block every half second at
    // 115 200 Bd); a transfer that is gone ends the pass.
    let mut release = |block: &[u8]| {
        let mut b = block.to_vec();
        let t0 = Instant::now();
        loop {
            match tx.try_send(b) {
                Ok(()) => return true,
                Err(TrySendError::Disconnected(_)) => return false,
                Err(TrySendError::Full(back)) if t0.elapsed() < STALL => {
                    b = back;
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(TrySendError::Full(_)) => return false,
            }
        }
    };
    match w.replay.feed(offset, &bytes, &mut release) {
        Ok(true) => {
            let n = w.replay.received();
            Ok(json!({"received": n}))
        }
        Ok(false) => {
            *write = None;
            Err(api("failed", "the transfer to the radio ended: see ncp/update/status"))
        }
        Err(e) => {
            *write = None;
            drop(write);
            give_up(e.to_string());
            Err(api(e.code(), format!("{e}: the radio stays in its Gecko bootloader; upload the image again")))
        }
    }
}

fn end() -> Result<J, ApiError> {
    {
        let mut check = CHECK.lock().unwrap();
        if let Some(c) = check.take() {
            let v = c.ledger.finish().map_err(|e| api(e.code(), format!("{e} (nothing was written)")))?;
            let digest: [u8; 32] = c.sha.finalize().into();
            if let Some(p) = c.pin {
                p.check(v.size, &digest).map_err(|e| api(e.code(), format!("{e} (nothing was written)")))?;
            }
            let pin = c.pin.or_else(|| pinned::by_digest(crate::board().id, &digest));
            // A plain image the radio's recorded bootloader does not take is
            // still checked (the record may predate an SWD reflash): the
            // write refuses it at the bootloader's menu; `refused` says so.
            let refused = core_gecko::Takes::of(bootloader()).admits(&v.info).err();
            let r = json!({"checked": true, "size": v.size, "crc32": v.crc32, "sealed": v.info.encrypted, "signed": v.info.signed,
                           "encrypted_bytes": v.info.enc_bytes, "known": pin.map(|p| p.label), "refused": refused});
            info!("radio: image checked ({} B, CRC-32 0x{:08X}, sealed {})", v.size, v.crc32, v.info.encrypted);
            *CHECKED.lock().unwrap() = Some(Box::new(Checked { v, pin }));
            return Ok(r);
        }
    }
    let mut write = WRITE.lock().unwrap();
    let w = write.as_mut().ok_or_else(|| api("invalid_state", "the radio is not receiving an image"))?;
    if let Err(e) = w.replay.finish() {
        *write = None;
        drop(write);
        give_up(e.to_string());
        return Err(api(e.code(), format!("{e}: the radio stays in its Gecko bootloader; upload the image again")));
    }
    // Every block is queued; the transfer ends with them.
    *write = None;
    Ok(json!({"state": "verifying"}))
}

fn abort() -> J {
    *CHECK.lock().unwrap() = None;
    if flashing() {
        give_up("the upload was aborted".into());
    }
    json!({})
}

// ---- status, requests ----

/// Why the NCP watchdog leaves the radio alone now: the flasher has it, or
/// the kept network goes onto the new firmware.
pub fn hold() -> Option<&'static str> {
    if flashing() { Some("ncp_update") } else { crate::radio_update::hold() }
}

/// At boot: an update cut short is reported; a kept network the update
/// asked to restore goes onto the radio once its session is up.
pub fn after_start() {
    crate::radio_update::after_start("Gecko bootloader")
}

/// `ncp/update/status` (also in `hub/system` `ncp_update`).
pub fn status_json() -> J {
    let j = JOB.lock().unwrap().clone();
    let st = state();
    let checked = CHECKED.lock().unwrap().as_deref().map(|c| json!({"size": c.v.size, "crc32": c.v.crc32, "sealed": c.v.info.encrypted}));
    let sealed = matches!(crate::board().control.loader, NcpLoader::GeckoUart { sealed: true, .. });
    let takes = core_gecko::Takes::of(bootloader());
    json!({
        "chip": format!("{:?}", crate::board().ncp).replace("Efr32Mg", "EFR32MG"),
        // Checked first, then written while it is uploaded again (no
        // staging): begin with verify, chunk, end; begin with confirm,
        // wait for `receiving`, chunk, end.
        "mode": "stream",
        "kind": "gecko",
        "sealed": sealed,
        // Which images this radio takes, by the bootloader version the
        // last update's menu showed: sealed (keyed 1.x), sealed_or_plain
        // (open, 2.0 or newer), unknown (checked as either; a plain image
        // is written only once the menu shows an open bootloader).
        "takes": takes.as_str(),
        "takes_rule": takes.rule(),
        "backend": {"running": crate::hub::running_backend(), "why": "built in"},
        "image": J::Null,
        "checked": checked,
        "store": {"available": false},
        "job": {"running": j.running, "phase": j.phase, "attempt": u32::from(j.running), "sent": j.sent, "total": j.total, "message": j.message},
        "update": st,
        "restoring": crate::radio_update::hold().is_some(),
        "restore_offered": !j.running && select::restore_offered(&st),
        "chunk": CHUNK,
        "online": crate::gecko::online(bootloader()),
    })
}

/// `ncp/*` requests (maintenance feature `ncp_update`).
pub struct GeckoHook;

impl hub_app::RequestHook for GeckoHook {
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
                "this radio's image is checked, then written while it is uploaded again: ncp/update/begin with verify, then with confirm",
            )),
            "ncp/update/restore" => {
                confirmed("The network kept before the radio update goes onto the radio (only onto one without a network).")?;
                crate::radio_update::restore_request(flashing(), req["confirm_fewer_keys"] == true).map(|()| json!({"state": "restoring"}))
            }
            "ncp/update/reset" => {
                confirmed("The radio is reset into its firmware and the hub restarts.")?;
                crate::radio_update::reset_request(flashing()).map(|()| json!({"state": "restarting"}))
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
    if let Some(c) = v["checked"].as_object() {
        s += &format!("checked image: {} B, CRC-32 {}\r\n", c["size"], c["crc32"]);
    }
    if let Some(m) = u["message"].as_str() {
        s += &format!("last: {} ({})\r\n", m, u["phase"].as_str().unwrap_or("?"));
    }
    if let Some(b) = u["bootloader"].as_str() {
        s += &format!("Gecko bootloader: v{b}\r\n");
    }
    if let Some(r) = u["restore"].as_str().filter(|r| *r != "none") {
        s += &format!(
            "kept network {}: restore {r}{}\r\n",
            u["backup_epid"].as_str().unwrap_or("?"),
            u["restore_message"].as_str().map(|m| format!(", {m}")).unwrap_or_default()
        );
    }
    s
}
