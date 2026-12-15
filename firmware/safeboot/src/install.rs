//! The online install: the hub's release from GitHub through its download
//! URLs (`hub_update::release::check_direct`: the manifest, its signature,
//! the board's file), streamed into the app slot in 4 KiB pieces with its
//! size and SHA-256 checked (`hub_update::fetch::download`). The newest
//! release is never older than the version that asked, the last good one
//! or the installed one (anti-rollback, [`floors`]); a tag asked for may
//! be older (an explicit downgrade). Three attempts
//! a minute apart (`retrying` between them: an upload may take over); the
//! request stays in NVS, so a reset starts it again.

use std::time::Duration;

use hub_update::fetch::{self, Expect};
use hub_update::handoff::{self, AppState, Good, Request};
use hub_update::release::{self, Spec};
use log::{info, warn};
use zrh_espupdate::https::Https;

use crate::slot::Writer;
use crate::state::{Phase, ST};

/// The roots GitHub's hosts chain to (`hub_update::roots`,
/// `crates/hub-update/certs/README.md`).
pub const ROOTS: &[&[u8]] = hub_update::roots::GITHUB;

/// A test build's server root (`ZRH_TEST_ROOT`, build.rs): empty in releases.
pub const TEST_ROOT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/test-root.der"));

/// Where the hub's releases are: GitHub's, or a test build's server.
pub fn releases() -> String {
    option_env!("ZRH_RELEASES_URL").map_or_else(|| release::releases_url(release::HUB_REPO), str::to_string)
}

/// The roots trusted.
pub fn roots() -> Vec<&'static [u8]> {
    let mut r = ROOTS.to_vec();
    if !TEST_ROOT.is_empty() {
        r.push(TEST_ROOT);
    }
    r
}

const HTTPS: Https = Https { user_agent: concat!("zigbee-rs-hub-safeboot/", env!("CARGO_PKG_VERSION")) };

/// Free internal heap and its largest block (bytes).
pub fn heap() -> (usize, usize) {
    use esp_idf_svc::sys;
    let caps = sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT;
    unsafe { (sys::heap_caps_get_free_size(caps), sys::heap_caps_get_largest_free_block(caps)) }
}

/// [`HTTPS`] with the heap logged around each request: the free heap and
/// its largest block before it and the smallest largest block seen while
/// its body arrived (what a field log needs to tell a memory shortage).
struct Metered;

impl fetch::Fetch for Metered {
    fn get(&self, url: &str, accept: &str, max: u64, sink: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<u64, String> {
        let (free, largest) = heap();
        let mut low = largest;
        let mut seen = 0usize;
        let name = url.rsplit('/').next().unwrap_or(url);
        info!("GET {name}: heap {free} B free, largest block {largest} B");
        let r = HTTPS.get(url, accept, max, &mut |b| {
            let now = heap().1;
            low = low.min(now);
            // At each power of two (where a growing buffer would double).
            if seen.max(1).next_power_of_two() < (seen + b.len()).next_power_of_two() {
                info!("GET {name}: {} B in, largest block {now} B", seen + b.len());
            }
            seen += b.len();
            sink(b)
        });
        info!("GET {name}: {seen} B, largest block down to {low} B ({})", if r.is_ok() { "ok" } else { "failed" });
        r
    }
}

/// What to install.
#[derive(Debug, Clone)]
pub struct Job {
    /// The tag (`None`: the newest release).
    pub tag: Option<String>,
    /// The board id.
    pub board: String,
    /// The app file the hub expected (size, SHA-256), if it knew them.
    pub expect: Option<(u32, Option<[u8; 32]>)>,
    /// The version that asked (the request's `from`): with the last good
    /// and the installed one, the newest release must not be older
    /// ([`floors`]; a tag asked for is not held to them).
    pub from: Option<String>,
}

impl Job {
    /// The hub's request.
    pub fn request(r: &Request) -> Job {
        Job {
            tag: Some(r.tag.clone()).filter(|t| !t.is_empty()),
            board: r.board.clone(),
            expect: r.size.map(|n| (n, r.sha256)),
            from: Some(r.from.clone()).filter(|v| !v.is_empty()),
        }
    }

    /// The last good release.
    pub fn good(g: &Good) -> Job {
        Job { tag: Some(g.tag()), board: g.board.clone(), expect: None, from: None }
    }
}

/// Anti-rollback of the newest-release path (docs/release-signing.md): the
/// version that asked, the last good release and the installed app (a
/// valid image: confirmed, or written over USB); `release::check_direct`
/// refuses a newest release older than any of them.
fn floors(job: &Job) -> Vec<String> {
    let s = ST.lock().unwrap();
    let installed = (s.app.state == AppState::Valid).then(|| s.app.version.clone()).flatten();
    [job.from.clone(), s.good.as_ref().map(|g| g.version.clone()), installed]
        .into_iter()
        .flatten()
        .map(|v| handoff::plain(&v).to_string())
        .collect()
}

fn once(job: &Job) -> Result<String, String> {
    let board = if job.board.is_empty() { ST.lock().unwrap().board.clone() } else { job.board.clone() };
    ST.lock().unwrap().set(Phase::Checking, "looking up the release on GitHub");
    let floors = floors(job);
    let floor: Vec<&str> = floors.iter().map(String::as_str).collect();
    let spec = Spec { repo: release::HUB_REPO, prefix: "hub-v", board: &board, current: None, tag: job.tag.as_deref(), floor: &floor };
    let offer = release::check_direct(&Metered, &releases(), &spec, &release::release_keys())?;
    // Offers may show an unsigned release; the updater installs none once it trusts a key.
    if offer.signature == release::Signature::Unsigned {
        return Err(format!("{}: the release has no signature and this updater trusts a release key", offer.tag));
    }
    if let Some((size, sha)) = job.expect
        && (size != offer.file.size || sha.is_some_and(|s| s != offer.file.sha256))
    {
        return Err(format!("{}: the hub expected another file than the signed manifest names", offer.tag));
    }
    {
        let mut s = ST.lock().unwrap();
        s.release = Some(offer.tag.clone());
        s.signature = Some(offer.signature.as_str());
        s.total = offer.file.size;
        s.done = 0;
        s.set(Phase::Writing, &format!("downloading {} ({})", offer.file.name, offer.signature.as_str()));
    }
    info!("installing {} {} ({} B, signature {})", offer.tag, offer.file.name, offer.file.size, offer.signature.as_str());
    let mut w = Writer::new(Some(offer.file.size), Some(offer.file.sha256));
    let expect = Expect::exact(u64::from(offer.file.size), offer.file.sha256);
    fetch::download(&Metered, &offer.file.url, "application/octet-stream", &expect, 4096, &mut |at, b| {
        w.write(b).map_err(|r| r.message)?;
        ST.lock().unwrap().done = (at + b.len() as u64) as u32;
        Ok(())
    })?;
    w.finish().map_err(|r| r.message)
}

/// Why online installs are off (no TLS root loaded).
pub const NO_TRUST: &str = "online install unavailable: no trusted roots (upload an image)";

/// Runs `job` on its own thread (TLS wants some 10 KiB of stack), unless
/// an install or upload runs. Between attempts the updater is not busy: an
/// upload, a boot or another install takes over, and the retries stop.
pub fn start(job: Job, what: &'static str) {
    let id = {
        let mut s = ST.lock().unwrap();
        if s.busy() {
            return;
        }
        if !s.trust {
            s.set(Phase::Failed, NO_TRUST);
            return;
        }
        s.job = s.job.wrapping_add(1);
        s.set(Phase::Checking, what);
        s.job
    };
    let spawned = std::thread::Builder::new().stack_size(16 * 1024).spawn(move || {
        let mut last = String::new();
        for attempt in 1..=3 {
            if attempt > 1 {
                let mut s = ST.lock().unwrap();
                if s.job != id || s.phase != Phase::Retrying {
                    info!("install: attempt {attempt} not started ({})", s.phase.as_str());
                    return;
                }
                s.set(Phase::Checking, "trying again");
            }
            match once(&job) {
                Ok(version) => {
                    let _ = crate::boot_app(&format!("{version} installed"));
                    return;
                }
                Err(e) => {
                    warn!("install, attempt {attempt}: {e}");
                    last = e;
                }
            }
            if attempt < 3 {
                ST.lock().unwrap().set(Phase::Retrying, &format!("attempt {attempt} failed: {last}; again in a minute (an upload may take over)"));
                std::thread::sleep(Duration::from_secs(60));
            }
        }
        ST.lock().unwrap().set(Phase::Failed, &last);
    });
    if let Err(e) = spawned {
        ST.lock().unwrap().set(Phase::Failed, &format!("thread: {e}"));
    }
}
