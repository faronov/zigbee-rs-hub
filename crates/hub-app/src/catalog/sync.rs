//! The hub's own catalog download (device-support 9.3, 9.4, 9.6), on images
//! with TLS (feature `catalog-fetch`; the 8 MB S3, the Dongle Max, the
//! Linux hub): the platform's HTTPS client ([`super::Fetcher`], pinned
//! roots) fetches from the mirror what clients upload elsewhere, and the
//! hub checks it exactly as an upload — the manifest by its signature and
//! version, every other file by the SHA-256 the installed manifest lists
//! (a bank also by its own signature and body hash).
//!
//! A run, on a thread of its own ([`work`]) that the app thread drives one
//! file at a time:
//!
//! 1. the mirror's `manifest.cose` (daily with `auto_update`, at once with
//!    `catalog/update`, or when none is installed), installed if newer;
//! 2. in `full` mode the bank the manifest names for this hub, streamed
//!    into the inactive slot (power-cut safe: the record flips only after
//!    the check), and the web tools when they differ;
//! 3. the shards of the devices present without a definition (`missing`,
//!    with `auto_fetch`) and the shards a newer manifest changed (`stale`:
//!    the update of their definitions), each into RAM, installed as an
//!    uploaded shard.
//!
//! A bank download continues where it stopped: within a run a dropped
//! connection asks for the rest (`Range`, [`hub_update::fetch::Fetch::get_from`]);
//! across a restart the bytes written so far (saved every [`SAVE_EVERY`]
//! bytes, `cat/state`) are read back for the hash and the download asks
//! for the rest. Failures leave what the hub has untouched (a hub without
//! Internet keeps every definition it has) and are retried later
//! ([`RETRY_MIN_MS`] doubling up to [`RETRY_MAX_MS`]; a shard that
//! failed at most hourly).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use hub_coord::mpsc::{self, Receiver, Sender};
use hub_devices::device::Millis;
use hub_devices::hub::Hub;
use hub_devices::transport::ZigbeeTransport;
use hub_update::fetch::Fetch;
use hub_vecmap::VecMap;
use log::{info, warn};
use serde_json::Value as J;
use sha2::{Digest, Sha256};

use super::data::{DataFlash, SECTOR, SharedFlash};
use super::service::{CatalogService, DEFAULT_BASE, manifest_version, to_fetch};
use super::state::{CatalogState, Resume};
use super::store::{Install, Installed};
use super::web::{self, WebInstall};
use super::{FetchSetup, Fetcher};

/// The catalog's release downloads, tried after the default mirror (the
/// same signed files; GitHub Pages may lag a release by minutes).
pub const RELEASE_BASE: &str = "https://github.com/faronov/zigbee-rs-definitions/releases/latest/download";
/// Nothing automatic in the first minute after the start (the network
/// comes up first; none in the tests).
pub const FIRST_CHECK_MS: Millis = if cfg!(test) { 0 } else { 60_000 };
/// Between checks of the mirror (`auto_update`).
pub const CHECK_EVERY_MS: Millis = 24 * 3_600_000;
/// The first retry after a failed check; it doubles up to [`RETRY_MAX_MS`].
pub const RETRY_MIN_MS: Millis = 15 * 60_000;
/// The longest wait between failed checks.
pub const RETRY_MAX_MS: Millis = 6 * 3_600_000;
/// A shard whose download failed is fetched again automatically at most
/// this often.
pub const SHARD_RETRY_MS: Millis = 3_600_000;
/// Attempts per file in a run (each continues where the last stopped).
pub const ATTEMPTS: u32 = 3;
/// A bank download's progress is saved every this many bytes (whole
/// sectors: [`Install::resume`]).
pub const SAVE_EVERY: u32 = if cfg!(test) { 4096 } else { 64 * 1024 };
/// Pieces written to flash at a time.
const PIECE: usize = 4096;
const ACCEPT: &str = "application/octet-stream";
/// Pause between attempts of a file.
const PAUSE: Duration = if cfg!(test) { Duration::from_millis(20) } else { Duration::from_secs(5) };
/// Errors a run keeps (the rest are counted).
pub const MAX_ERRORS: usize = 8;
/// In an error: the file is not the one the installed manifest lists.
pub const DIFFERS: &str = "SHA-256 differs from the installed manifest";
/// In an error: stopped (`catalog/abort`).
pub const CANCELLED: &str = "cancelled";

/// What the worker fetches into RAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Get {
    Manifest,
    Shard(u8),
}

/// What the worker streams into flash.
enum Stream {
    Bank(Install),
    Web(WebInstall),
}

impl Stream {
    fn written(&self) -> u32 {
        match self {
            Stream::Bank(i) => i.written(),
            Stream::Web(w) => w.written(),
        }
    }

    fn write(&mut self, f: &mut dyn DataFlash, b: &[u8]) -> std::io::Result<()> {
        match self {
            Stream::Bank(i) => i.write(f, b),
            Stream::Web(w) => w.write(f, b),
        }
    }
}

enum Cmd {
    Get { what: Get, urls: Vec<String>, max: u32, sha: Option<[u8; 32]> },
    Stream { urls: Vec<String>, size: u32, sink: Stream, flash: SharedFlash },
}

enum Msg {
    Got(Get, Result<Vec<u8>, String>),
    /// The file streamed in full (to finish), or why not (and the sink).
    Streamed(Box<Stream>, Result<(), String>),
}

struct Worker {
    cmds: Sender<Cmd>,
    msgs: Receiver<Msg>,
    cancel: Arc<AtomicBool>,
    written: Arc<AtomicU32>,
}

/// What the worker is doing.
#[derive(Debug, Clone)]
enum Doing {
    Manifest,
    Bank { name: String, size: u32, sha: [u8; 32], slot: u8 },
    Web { name: String, size: u32 },
    Shard(u8),
}

impl Run {
    /// Keeps `e` among the first [`MAX_ERRORS`], else counts it.
    fn error(&mut self, e: String) {
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(e);
        } else {
            self.more_errors += 1;
        }
    }
}

#[derive(Default)]
struct Run {
    /// Check the mirror's manifest (first).
    manifest: bool,
    manifest_done: bool,
    /// The mirror's manifest was handled in this run, whatever came of it
    /// (installed, the same, older than the installed one, refused, not
    /// there): a shard that still differs from the installed manifest is
    /// an error that ends the run, not a reason to check again.
    rechecked: bool,
    /// The bank and the web tools are wanted in this run (a check).
    files: bool,
    /// The bank, the web tools were started (or found not wanted).
    bank_tried: bool,
    web_tried: bool,
    /// Shards planned (after the manifest).
    planned: bool,
    shards: Vec<u8>,
    /// Shards that differed from the installed manifest, fetched again
    /// after a newer one.
    retry: Vec<u8>,
    /// The first [`MAX_ERRORS`] errors.
    errors: Vec<String>,
    /// Errors past them.
    more_errors: usize,
    /// `catalog/update`: no retry limits.
    manual: bool,
    /// The manifest could not be fetched: nothing else will be.
    offline: bool,
    cancelled: bool,
}

/// The hub's own download, on the app thread.
pub struct Sync {
    fetch: Fetcher,
    stack: usize,
    worker: Option<Worker>,
    doing: Option<Doing>,
    run: Option<Run>,
    /// No automatic run before (the start's grace, [`FIRST_CHECK_MS`]).
    hold: Option<Millis>,
    /// When the mirror is checked next.
    next_check: Millis,
    /// A run is asked for (`catalog/update`, a mode change): manual.
    kicked: Option<bool>,
    failures: u32,
    last_error: Option<String>,
    /// When each shard's own download started that has not succeeded
    /// since (failed, cancelled, or not all its records could be stored:
    /// no room): fetched again automatically after [`SHARD_RETRY_MS`]. A
    /// shard that succeeded leaves it: a device paired later that lists
    /// it gets it at once (only what matched the devices then was kept).
    /// Only shards whose download was attempted: not when a run plans
    /// them, nor those a run that stopped or went offline had left.
    tried: VecMap<u8, Millis>,
    /// The shards a run that went offline on a shard (or was stopped) had
    /// left, a bit each: not fetched automatically until `held_until`
    /// ([`SHARD_RETRY_MS`] later), so that they do not cost a run (and a
    /// manifest check) each. Other shards start a run at once; a manifest
    /// the mirror serves (installed or the same) lifts the hold, and a
    /// device whose configure waits for its definition (one that joined or
    /// was interviewed since) takes its shards out of it, once.
    held: [u64; 4],
    held_until: Millis,
    /// The devices that took their shards out of the hold, or were
    /// waiting for a definition when it began.
    released: Vec<String>,
    /// The bank bytes saved for a resume.
    saved_at: u32,
    /// Engine time of the last successful check in this boot.
    checked_at: Option<Millis>,
    now: Millis,
}

impl Sync {
    /// Over the platform's HTTPS client.
    pub fn new(setup: FetchSetup) -> Self {
        Self {
            fetch: setup.fetch,
            stack: setup.stack,
            worker: None,
            doing: None,
            run: None,
            hold: None,
            next_check: 0,
            kicked: None,
            failures: 0,
            last_error: None,
            tried: VecMap::new(),
            held: [0; 4],
            held_until: 0,
            released: Vec::new(),
            saved_at: 0,
            checked_at: None,
            now: 0,
        }
    }

    /// Asks for a run at once (`manual`: `catalog/update`, past every
    /// retry limit); false while one runs.
    pub fn kick(&mut self, _now: Millis, manual: bool) -> bool {
        if self.run.is_some() {
            return false;
        }
        self.kicked = Some(manual || self.kicked == Some(true));
        true
    }

    /// Stops the run (`catalog/abort`).
    pub fn cancel(&mut self) {
        if let Some(r) = self.run.as_mut() {
            r.cancelled = true;
        }
        if let Some(w) = &self.worker {
            w.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// The worker streams a bank into the inactive slot.
    pub fn downloading_bank(&self) -> bool {
        matches!(self.doing, Some(Doing::Bank { .. }))
    }

    /// `catalog/status` `sync`.
    pub fn json(&self, st: &CatalogState) -> J {
        let written = self.worker.as_ref().map_or(0, |w| w.written.load(Ordering::Relaxed));
        let (state, file, size): (&str, Option<String>, Option<u32>) = match &self.doing {
            Some(Doing::Manifest) => ("checking", Some("manifest.cose".into()), None),
            Some(Doing::Bank { name, size, .. }) | Some(Doing::Web { name, size }) => {
                ("downloading", Some(name.clone()), Some(*size))
            }
            Some(Doing::Shard(n)) => ("fetching", Some(format!("shard-{n:02x}.cbor")), None),
            None if self.run.is_some() => ("working", None, None),
            None => ("idle", None, None),
        };
        let mut v = obj!({
            "self_fetch": true,
            "state": state,
            "last_check": (st.last_check > 0).then_some(st.last_check),
            "last_check_age_s": super::state::age(self.checked_at, st.last_check, self.now),
            "last_error": self.last_error.clone(),
            "failures": self.failures,
            "next_check_s": self.next_check.saturating_sub(self.now) / 1000,
        });
        if let Some(f) = file {
            v["file"] = f.into();
        }
        if let Some(n) = size {
            v["size"] = n.into();
            v["written"] = written.into();
        }
        if let Some(r) = &self.run {
            v["queued"] = r.shards.len().into();
        }
        v
    }

    fn backoff(&self) -> Millis {
        let n = self.failures.saturating_sub(1).min(8);
        (RETRY_MIN_MS << n).min(RETRY_MAX_MS)
    }

    fn send(&mut self, c: Cmd) -> Result<(), String> {
        if self.worker.is_none() {
            self.fetch.ready()?;
            let (cmds, rx) = mpsc::channel::<Cmd>();
            let (tx, msgs) = mpsc::channel::<Msg>();
            let cancel = Arc::new(AtomicBool::new(false));
            let written = Arc::new(AtomicU32::new(0));
            let (f, c2, w2) = (self.fetch.clone(), cancel.clone(), written.clone());
            if let Err(e) = hub_coord::thread::spawn("catalog-dl", self.stack, move || work(&*f, rx, tx, &c2, &w2)) {
                // What `ready` took is given back.
                self.fetch.finished();
                return Err(format!("download thread: {e}"));
            }
            self.worker = Some(Worker { cmds, msgs, cancel, written });
        }
        let w = self.worker.as_ref().unwrap();
        w.written.store(0, Ordering::Relaxed);
        w.cmds.send(c).map_err(|_| "the download thread ended".to_string())
    }
}

/// The URLs of release file `name`: the configured mirror, then (for the
/// default one) the release downloads.
fn urls(base: &str, name: &str) -> Vec<String> {
    let mut v = vec![format!("{base}/{name}")];
    if base == DEFAULT_BASE {
        v.push(format!("{RELEASE_BASE}/{name}"));
    }
    v
}

fn pause(cancel: &AtomicBool) {
    let mut left = PAUSE;
    while !left.is_zero() && !cancel.load(Ordering::Relaxed) {
        let step = left.min(Duration::from_millis(250));
        std::thread::sleep(step);
        left -= step;
    }
}

/// The download thread of a run: one command at a time, until the app
/// drops its end.
fn work(f: &dyn Fetch, cmds: Receiver<Cmd>, out: Sender<Msg>, cancel: &AtomicBool, written: &AtomicU32) {
    while let Ok(cmd) = cmds.recv() {
        let m = match cmd {
            Cmd::Get { what, urls, max, sha } => Msg::Got(what, get(f, &urls, max, sha, cancel)),
            Cmd::Stream { urls, size, mut sink, flash } => {
                let r = stream(f, &urls, size, &mut sink, &flash, cancel, written);
                Msg::Streamed(Box::new(sink), r)
            }
        };
        if out.send(m).is_err() {
            break;
        }
    }
    f.finished();
}

/// A small file into RAM (at most `max` bytes; `sha`: what it must hash to).
/// The error: each source's of the last attempt.
fn get(f: &dyn Fetch, urls: &[String], max: u32, sha: Option<[u8; 32]>, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    let mut last = Vec::new();
    for attempt in 0..ATTEMPTS {
        let mut differs = false;
        last.clear();
        for url in urls {
            if cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED.into());
            }
            match f.get_all(url, ACCEPT, max as u64) {
                Ok(b) if sha.is_none_or(|h| <[u8; 32]>::from(Sha256::digest(&b)) == h) => return Ok(b),
                Ok(_) => {
                    differs = true;
                    last.push(format!("{url}: {DIFFERS}"));
                }
                Err(e) => last.push(e),
            }
        }
        // Every source has another release's file: no use asking again.
        if differs || attempt + 1 == ATTEMPTS {
            break;
        }
        pause(cancel);
    }
    Err(last.join("; "))
}

/// A file into flash through `sink`, continuing from what it holds (a
/// resumed bank, an earlier attempt).
fn stream(
    f: &dyn Fetch,
    urls: &[String],
    size: u32,
    sink: &mut Stream,
    flash: &SharedFlash,
    cancel: &AtomicBool,
    written: &AtomicU32,
) -> Result<(), String> {
    let mut last = Vec::new();
    for attempt in 0..ATTEMPTS {
        last.clear();
        for url in urls {
            let from = sink.written();
            written.store(from, Ordering::Relaxed);
            if from >= size {
                return Ok(());
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED.into());
            }
            let r = f.get_from(url, ACCEPT, from as u64, (size - from) as u64, &mut |b| {
                if cancel.load(Ordering::Relaxed) {
                    return Err(CANCELLED.into());
                }
                for piece in b.chunks(PIECE) {
                    let mut g = flash.lock().unwrap();
                    sink.write(&mut **g, piece).map_err(|e| e.to_string())?;
                }
                written.store(sink.written(), Ordering::Relaxed);
                Ok(())
            });
            match r {
                Ok(_) if sink.written() >= size => return Ok(()),
                Ok(_) => last.push(format!("{url}: {} of {size} B", sink.written())),
                Err(e) if e == CANCELLED => return Err(e),
                Err(e) => last.push(e),
            }
        }
        if attempt + 1 < ATTEMPTS {
            pause(cancel);
        }
    }
    Err(last.join("; "))
}

/// The step after a message, a run when one is due ([`CatalogService::poll`]).
pub(crate) fn poll<T: ZigbeeTransport>(svc: &mut CatalogService, hub: &mut Hub<T>, now: Millis) {
    let Some(mut sync) = svc.sync.take() else { return };
    sync.now = now;
    let hold = *sync.hold.get_or_insert(now + FIRST_CHECK_MS);
    if sync.next_check == 0 {
        sync.next_check = hold;
    }
    loop {
        let msg = match sync.worker.as_ref().map(|w| w.msgs.try_recv()) {
            Some(Ok(m)) => m,
            // The thread ended without an answer (it panicked): the run
            // ends, and what it began with it.
            Some(Err(mpsc::TryRecvError::Disconnected)) if sync.doing.is_some() => {
                if matches!(sync.doing, Some(Doing::Bank { .. })) {
                    svc.store.end_install();
                }
                sync.doing = None;
                if let Some(r) = sync.run.as_mut() {
                    r.error("the download thread ended".into());
                    r.offline = true;
                }
                break;
            }
            _ => break,
        };
        sync.doing = None;
        on_msg(&mut sync, svc, hub, msg, now);
    }
    save_progress(&mut sync, svc);
    if sync.doing.is_none() {
        if sync.run.is_none()
            && let Some(run) = due(&mut sync, svc, hub, now, hold)
        {
            sync.run = Some(run);
            svc.event("catalog_sync", sync.json(&svc.state));
        }
        if sync.run.is_some() {
            step(&mut sync, svc, hub, now);
        }
    }
    svc.sync = Some(sync);
}

/// Shards to fetch: those of devices without a definition (`missing`) and
/// those a newer manifest changed (`stale`), past their retry limit unless
/// `manual`.
fn plan<T: ZigbeeTransport>(
    sync: &mut Sync,
    svc: &CatalogService,
    hub: &Hub<T>,
    now: Millis,
    missing: bool,
    stale: bool,
    manual: bool,
) -> Vec<u8> {
    if svc.store.manifest.is_none() {
        return Vec::new();
    }
    if now >= sync.held_until {
        unhold(sync);
    }
    let mut v: Vec<u8> = if stale { svc.stale_shards() } else { Vec::new() };
    if missing {
        for (d, shards, _) in to_fetch(hub, &svc.store, manifest_version(&svc.store)) {
            if sync.held != [0; 4] && d.configure.held && !sync.released.contains(&d.id) {
                sync.released.push(d.id.clone());
                for n in &shards {
                    hold_bit(&mut sync.held, *n, false);
                }
            }
            for n in shards {
                if let Err(i) = v.binary_search(&n) {
                    v.insert(i, n);
                }
            }
        }
    }
    v.retain(|n| {
        manual
            || (!held(&sync.held, *n) && sync.tried.get(n).is_none_or(|t| now.saturating_sub(*t) >= SHARD_RETRY_MS))
    });
    v
}

/// Whether shard `n` is held ([`Sync::held`]).
fn held(bits: &[u64; 4], n: u8) -> bool {
    bits[usize::from(n / 64)] >> (n % 64) & 1 == 1
}

/// Holds shard `n`, or lets it go.
fn hold_bit(bits: &mut [u64; 4], n: u8, on: bool) {
    let (w, b) = (usize::from(n / 64), 1u64 << (n % 64));
    if on { bits[w] |= b } else { bits[w] &= !b }
}

/// Lifts the hold of every shard.
fn unhold(sync: &mut Sync) {
    sync.held = [0; 4];
    sync.released = Vec::new();
}

/// A run, if one is due.
fn due<T: ZigbeeTransport>(sync: &mut Sync, svc: &CatalogService, hub: &Hub<T>, now: Millis, hold: Millis) -> Option<Run> {
    let manual = sync.kicked.take();
    if manual.is_none() && now < hold {
        return None;
    }
    let cfg = &svc.cfg;
    let forced = manual == Some(true);
    let check_due = now >= sync.next_check;
    let manifest = manual.is_some()
        || (check_due && cfg.auto_update)
        || (check_due && svc.store.manifest.is_none() && cfg.auto_fetch);
    let files = manual.is_some() || (check_due && cfg.auto_update);
    let wants_files = files && (svc.wanted_bank().is_some() || svc.wanted_web().is_some());
    let files = files && (manifest || wants_files);
    // Shards are planned after the manifest when it is checked.
    let shards = if manifest {
        Vec::new()
    } else {
        plan(sync, svc, hub, now, cfg.auto_fetch || forced, cfg.auto_update || forced, forced)
    };
    if !manifest && !wants_files && shards.is_empty() {
        return None;
    }
    Some(Run { manifest, planned: !manifest, files, shards, manual: forced, ..Default::default() })
}

fn run_mut(sync: &mut Sync) -> &mut Run {
    sync.run.as_mut().expect("a run")
}

/// Sends the run's next command, or ends the run.
fn step<T: ZigbeeTransport>(sync: &mut Sync, svc: &mut CatalogService, hub: &mut Hub<T>, now: Millis) {
    loop {
        let base = svc.cfg.base_url.clone();
        let r = run_mut(sync);
        if r.cancelled || r.offline {
            break;
        }
        if r.manifest && !r.manifest_done {
            let max = svc.store.map.manifest.size;
            #[cfg(feature = "host-storage")]
            if let Err(e) = svc.room("manifest.cose", max.into()) {
                run_mut(sync).error(e.message);
                break;
            }
            match sync.send(Cmd::Get { what: Get::Manifest, urls: urls(&base, "manifest.cose"), max, sha: None }) {
                Ok(()) => {
                    sync.doing = Some(Doing::Manifest);
                    return;
                }
                Err(e) => {
                    run_mut(sync).error(e);
                    break;
                }
            }
        }
        if !r.planned {
            let manual = r.manual;
            let retry = std::mem::take(&mut r.retry);
            let (fetch, update) = (svc.cfg.auto_fetch || manual, svc.cfg.auto_update || manual);
            let mut shards = plan(sync, svc, hub, now, fetch, update, manual);
            for n in retry {
                if let Err(i) = shards.binary_search(&n) {
                    shards.insert(i, n);
                }
            }
            let r = run_mut(sync);
            r.shards = shards;
            r.planned = true;
            continue;
        }
        if r.files {
            match start_file(sync, svc) {
                Some(Ok((cmd, doing))) => match sync.send(cmd) {
                    Ok(()) => {
                        sync.doing = Some(doing);
                        svc.event("catalog_sync", sync.json(&svc.state));
                        return;
                    }
                    Err(e) => {
                        // The sink went with the command: end what it began.
                        svc.store.end_install();
                        run_mut(sync).error(e);
                    }
                },
                Some(Err(e)) => run_mut(sync).error(e),
                None => run_mut(sync).files = false,
            }
            continue;
        }
        let Some(n) = r.shards.pop() else { break };
        let Some(sha) = svc.store.manifest_shard(n) else { continue };
        sync.tried.insert(n, now);
        let max = svc.store.map.scratch.size;
        let name = format!("shard-{n:02x}.cbor");
        #[cfg(feature = "host-storage")]
        if let Err(e) = svc.room(&name, max.into()) {
            run_mut(sync).error(e.message);
            break;
        }
        match sync.send(Cmd::Get { what: Get::Shard(n), urls: urls(&base, &name), max, sha: Some(sha) }) {
            Ok(()) => {
                sync.doing = Some(Doing::Shard(n));
                return;
            }
            Err(e) => {
                run_mut(sync).error(e);
                break;
            }
        }
    }
    finish(sync, svc, now);
}

/// The next file of the run to stream: the bank (`full` mode), then the
/// web tools, each once and only when wanted; the command and what it
/// does, or why it cannot start; `None` when none is left.
fn start_file(sync: &mut Sync, svc: &mut CatalogService) -> Option<Result<(Cmd, Doing), String>> {
    let base = svc.cfg.base_url.clone();
    let r = run_mut(sync);
    if !r.bank_tried {
        r.bank_tried = true;
        if let Some(a) = svc.wanted_bank() {
            return Some(start_bank(sync, svc, &base, a));
        }
    }
    if !r.web_tried {
        r.web_tried = true;
        if let Some(t) = svc.wanted_web() {
            #[cfg(feature = "host-storage")]
            if let Err(e) = svc.room(&t.name, t.size) {
                return Some(Err(e.message));
            }
            let size = t.size as u32;
            let map = svc.store.map;
            let w = {
                let f = &mut **svc.flash.lock().unwrap();
                WebInstall::begin(&svc.web, f, map.web.offset, map.web.size, Some(size), Some(t.sha256))
            };
            return Some(match w {
                Ok(w) => Ok((
                    Cmd::Stream { urls: urls(&base, &t.name), size, sink: Stream::Web(w), flash: svc.flash.clone() },
                    Doing::Web { name: t.name.clone(), size },
                )),
                Err(e) => Err(format!("{}: {e}", web::ASSET)),
            });
        }
    }
    None
}

/// The bank download, continuing a saved one of the same file and slot.
fn start_bank(
    sync: &mut Sync,
    svc: &mut CatalogService,
    base: &str,
    a: zdef::sign::ManifestAsset,
) -> Result<(Cmd, Doing), String> {
    if svc.store.busy || svc.uploading_bank() {
        return Err(format!("{}: a client is installing a bank", a.name));
    }
    let size = a.size as u32;
    #[cfg(feature = "host-storage")]
    svc.room(&a.name, a.size).map_err(|e| e.message)?;
    let mut ins = svc.store.begin_install(Some(size), Some(a.sha256))?;
    if let Some(r) = svc.state.resume
        && r.sha256 == a.sha256
        && r.slot == ins.slot
    {
        let f = svc.flash.lock().unwrap();
        if ins.resume(&**f, r.at) {
            info!("catalog: {} continues at {} of {size} B", a.name, r.at);
        }
    }
    let at = ins.written();
    svc.state.resume = Some(Resume { sha256: a.sha256, slot: ins.slot, at });
    svc.state_dirty = true;
    sync.saved_at = at;
    let doing = Doing::Bank { name: a.name.clone(), size, sha: a.sha256, slot: ins.slot };
    Ok((Cmd::Stream { urls: urls(base, &a.name), size, sink: Stream::Bank(ins), flash: svc.flash.clone() }, doing))
}

/// A finished command.
fn on_msg<T: ZigbeeTransport>(sync: &mut Sync, svc: &mut CatalogService, hub: &mut Hub<T>, m: Msg, now: Millis) {
    let Some(run) = sync.run.as_mut() else { return };
    match m {
        Msg::Got(Get::Manifest, r) => {
            run.manifest_done = true;
            run.rechecked = true;
            match r {
                Ok(bytes) => {
                    let before = manifest_version(&svc.store);
                    let installed = {
                        let f = &mut **svc.flash.lock().unwrap();
                        svc.store.install_manifest_bytes(f, &bytes)
                    };
                    match installed {
                        Ok(m) => {
                            if m.version() != before {
                                info!("catalog: manifest {}.{} installed", m.catalog_date, m.catalog_serial);
                                svc.manifest_installed(&m, before, now);
                            }
                            // The mirror serves the release: the shards' turn again.
                            sync.held = [0; 4];
                            sync.released = Vec::new();
                        }
                        // The mirror lags behind a release a client installed.
                        Err(e) if e.contains("older than") => log::debug!("catalog: {e}"),
                        Err(e) => run.error(e),
                    }
                }
                Err(e) => {
                    run.offline = e != CANCELLED;
                    run.error(format!("manifest.cose: {e}"));
                }
            }
        }
        Msg::Got(Get::Shard(n), r) => {
            // Checked again: a client may have installed another manifest since.
            let r = r.and_then(|b| {
                (svc.store.manifest_shard(n) == Some(Sha256::digest(&b).into())).then_some(b).ok_or(DIFFERS.into())
            });
            match r {
                Ok(bytes) => match svc.install_shard(hub, n, &bytes, None, now) {
                    Ok((v, complete)) => {
                        info!("catalog: shard {n:02x}: {}", v["definitions"].as_array().map_or(0, |a| a.len()));
                        // Everything stored: no retry limit.
                        if complete {
                            sync.tried.remove(&n);
                        }
                    }
                    Err(e) => run.error(format!("shard {n:02x}: {}", e.message)),
                },
                Err(e) if e.contains(DIFFERS) && !run.rechecked => {
                    // The mirror moved on: its manifest first, then again.
                    run.retry.push(n);
                    run.manifest = true;
                    run.manifest_done = false;
                    run.planned = false;
                }
                Err(e) => {
                    // Not there (no route, the mirror down), or still not
                    // the installed manifest's after a check of the
                    // mirror's: the other shards wait for their next turn.
                    run.offline = true;
                    for n in &run.shards {
                        hold_bit(&mut sync.held, *n, true);
                    }
                    sync.held_until = now + SHARD_RETRY_MS;
                    // The devices waiting for a definition now were this
                    // run's: they do not take their shards out of the hold.
                    for (d, _, _) in to_fetch(hub, &svc.store, manifest_version(&svc.store)) {
                        if d.configure.held && !sync.released.contains(&d.id) {
                            sync.released.push(d.id.clone());
                        }
                    }
                    run.error(format!("shard-{n:02x}.cbor: {e}"));
                }
            }
        }
        Msg::Streamed(sink, r) => match (*sink, r) {
            (Stream::Bank(ins), Ok(())) => {
                let checked = {
                    let f = &**svc.flash.lock().unwrap();
                    ins.finish(f)
                };
                let r = checked.and_then(|i: Installed| svc.activate_bank(hub, i, false, now));
                if let Err(e) = r {
                    svc.store.end_install();
                    // Not the file the manifest lists: from the start next time.
                    svc.state.resume = None;
                    svc.state_dirty = true;
                    run.error(format!("bank: {e}"));
                }
            }
            (Stream::Bank(ins), Err(e)) => {
                svc.store.end_install();
                // Kept for the next run, also across a restart.
                if let Some(sha256) = ins.expect_sha {
                    let at = ins.written() / SECTOR * SECTOR;
                    svc.state.resume = Some(Resume { sha256, slot: ins.slot, at });
                    svc.state_dirty = true;
                }
                run.error(format!("bank: {e}"));
            }
            (Stream::Web(w), Ok(())) => {
                let r = {
                    let f = &mut **svc.flash.lock().unwrap();
                    w.finish(&svc.web, f)
                };
                match r {
                    Ok(()) => {
                        let i = svc.web_installed();
                        svc.event("web_tools_updated", i);
                    }
                    Err(e) => run.error(format!("{}: {e}", web::ASSET)),
                }
            }
            (Stream::Web(_), Err(e)) => run.error(format!("{}: {e}", web::ASSET)),
        },
    }
}

/// Saves how far a bank download got, every [`SAVE_EVERY`] bytes.
fn save_progress(sync: &mut Sync, svc: &mut CatalogService) {
    let (Some(Doing::Bank { sha, slot, .. }), Some(w)) = (&sync.doing, &sync.worker) else { return };
    let at = w.written.load(Ordering::Relaxed) / SAVE_EVERY * SAVE_EVERY;
    if at > sync.saved_at {
        sync.saved_at = at;
        svc.state.resume = Some(Resume { sha256: *sha, slot: *slot, at });
        svc.state_dirty = true;
        svc.event("catalog_sync", sync.json(&svc.state));
    }
}

/// Ends the run: the outcome, when to check next.
fn finish(sync: &mut Sync, svc: &mut CatalogService, now: Millis) {
    let Some(run) = sync.run.take() else { return };
    // Stopped (`catalog/abort`): the shards it had left wait too.
    if run.cancelled {
        for n in &run.shards {
            hold_bit(&mut sync.held, *n, true);
        }
        sync.held_until = now + SHARD_RETRY_MS;
    }
    // Dropping its end lets the thread return.
    sync.worker = None;
    sync.doing = None;
    let checked = run.manifest && run.manifest_done;
    if run.errors.is_empty() && !run.cancelled {
        sync.failures = 0;
        sync.last_error = None;
        if checked {
            sync.checked_at = Some(now);
            if let Some(t) = super::state::unix(now) {
                svc.state.last_check = t;
                svc.state_dirty = true;
            }
            sync.next_check = now + CHECK_EVERY_MS;
        }
    } else {
        let mut e = if run.cancelled { CANCELLED.to_string() } else { run.errors.join("; ") };
        if run.more_errors > 0 {
            e.push_str(&format!(" (and {} more)", run.more_errors));
        }
        warn!("catalog: download: {e}");
        sync.last_error = Some(e);
        if run.manifest || run.bank_tried || run.web_tried || run.cancelled {
            sync.failures += 1;
            sync.next_check = now + sync.backoff();
        }
    }
    svc.event("catalog_sync", sync.json(&svc.state));
}
