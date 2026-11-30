//! Online updates (Settings › Firmware updates; `updates/*`, maintenance
//! feature `online_update`): the hub checks GitHub for a newer release of
//! its own firmware and of its H2 NCP (`hub_app::online`) once a day, two
//! minutes after the Wi-Fi came up and on demand, shows what it found and
//! installs it on request (never by itself): the hub's image streamed from
//! GitHub straight into the inactive app slot (`update`, the 8 MB layout),
//! the NCP's app file into RAM and flashed through the H2's ROM loader
//! (`ncpflash`). Every file is checked against the SHA-256 of the release
//! manifest (and the manifest against its signature when the firmware
//! has a release key).
//!
//! The check is opt-out (NVS `hub/upd_online` = `off`, `updates/settings/set`):
//! it sends GitHub the hub's IP address and a User-Agent naming the hub's
//! version, nothing else.

use std::sync::Mutex;

use hub_app::fetch::{self, Expect};
use hub_app::online::{self, Offer, Spec};
use hub_devices::hub::ApiError;
use log::{info, warn};
use serde_json::{Value as J, json};

use crate::mode;

/// NVS: `off` disables the check.
const SETTING: &str = "upd_online";
/// First check after the Wi-Fi came up.
const FIRST_AFTER_S: i64 = 120;
/// Between checks.
const EVERY_S: i64 = 24 * 3600;
/// After a failed check.
const RETRY_S: i64 = 3600;
/// The NCP's board in the zigbee-rs NCP release manifest.
const NCP_BOARD: &str = "thread-br-h2-ncp";

#[derive(Default)]
struct State {
    checking: bool,
    /// Uptime (s) of the next check.
    next: Option<i64>,
    /// Unix time of the last check (`None`: none, or no clock).
    last: Option<i64>,
    error: Option<String>,
    hub: Option<Offer>,
    ncp: Option<Offer>,
    install: Option<Install>,
    /// The result changed since the last event.
    news: bool,
}

#[derive(Clone)]
struct Install {
    target: &'static str,
    running: bool,
    phase: &'static str,
    done: u32,
    total: u32,
    error: Option<String>,
}

static STATE: Mutex<State> = Mutex::new(State {
    checking: false,
    next: None,
    last: None,
    error: None,
    hub: None,
    ncp: None,
    install: None,
    news: false,
});

fn st() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn enabled() -> bool {
    mode::get_str(SETTING).as_deref() != Some("off")
}

fn uptime_s() -> i64 {
    zrh_espapp::logs::uptime_s()
}

/// GitHub over HTTPS.
const HTTPS: zrh_espapp::https::Https = zrh_espapp::https::Https { user_agent: concat!("zigbee-rs-hub/", env!("CARGO_PKG_VERSION")) };

fn wifi_up() -> bool {
    !crate::net::info()["ip"].is_null()
}

/// The hub image's board in the hub's release manifest.
fn hub_board() -> Option<&'static str> {
    crate::LAYOUT.get().and_then(|l| crate::resources::board_id(*l))
}

/// The NCP's version (its session's).
fn ncp_version() -> Option<String> {
    crate::HUB.get().and_then(|h| h.status().ncp.map(|n| n.negotiated.fw.clone()))
}

/// The hub's image can be installed here (8 MB layout, the update service).
fn hub_installable() -> Result<(), &'static str> {
    #[cfg(feature = "ota-store")]
    if crate::update::status().is_some() {
        return Ok(());
    }
    Err("this hub cannot update itself (the 4 MB dev layout has one app slot): install it over USB (the web flasher)")
}

fn run_check() {
    let started = uptime_s();
    let hub_spec = hub_board().map(|board| Spec {
        repo: online::HUB_REPO,
        prefix: "hub-v",
        board,
        current: Some(env!("CARGO_PKG_VERSION")),
    });
    let ncp = ncp_version();
    let ncp_spec = Spec { repo: online::NCP_REPO, prefix: "ncp-v", board: NCP_BOARD, current: ncp.as_deref() };
    let keys = online::release_keys();
    let hub = hub_spec.map(|s| online::check(&HTTPS, &s, &keys));
    let ncp = online::check(&HTTPS, &ncp_spec, &keys);
    let mut errors = Vec::new();
    let mut s = st();
    match hub {
        Some(Ok(o)) => s.hub = Some(o),
        Some(Err(e)) => errors.push(format!("hub: {e}")),
        None => errors.push("hub: no release board for this image's layout".into()),
    }
    match ncp {
        Ok(o) => s.ncp = Some(o),
        Err(e) => errors.push(format!("NCP: {e}")),
    }
    s.checking = false;
    s.last = zrh_espapp::logs::unix_now();
    s.error = (!errors.is_empty()).then(|| errors.join("; "));
    s.next = Some(started + if errors.is_empty() { EVERY_S } else { RETRY_S });
    s.news = true;
    info!(
        "updates: checked ({} s): hub {}, NCP {}{}",
        uptime_s() - started,
        s.hub.as_ref().map_or("-".into(), |o| format!("{} (newer: {})", o.version, o.newer)),
        s.ncp.as_ref().map_or("-".into(), |o| format!("{} (newer: {})", o.version, o.newer)),
        s.error.as_deref().map_or(String::new(), |e| format!("; {e}"))
    );
}

/// Starts a check on its own thread (TLS needs some 10 KiB of stack).
fn spawn_check() -> Result<(), String> {
    {
        let mut s = st();
        if s.checking {
            return Err("a check is running".into());
        }
        s.checking = true;
    }
    crate::update::spawn("upd-check", 16 * 1024, Box::new(run_check)).map_err(|e| {
        st().checking = false;
        format!("thread: {e}")
    })
}

/// Once a second (the app thread): a check when one is due.
fn tick() {
    if !enabled() || !wifi_up() {
        return;
    }
    let now = uptime_s();
    let due = {
        let mut s = st();
        let next = *s.next.get_or_insert(now + FIRST_AFTER_S);
        now >= next && !s.checking && s.install.as_ref().is_none_or(|i| !i.running)
    };
    if due && let Err(e) = spawn_check() {
        warn!("updates: {e}");
    }
}

fn set_install(f: impl FnOnce(&mut Install)) {
    if let Some(i) = st().install.as_mut() {
        f(i);
    }
}

/// Streams `offer`'s file into `sink` in pieces of `piece` bytes, its size
/// and SHA-256 those of the release manifest (the writers check them too).
fn download(offer: &Offer, piece: usize, sink: &mut fetch::PieceSink<'_>) -> Result<(), String> {
    let expect = Expect::exact(u64::from(offer.file.size), offer.file.sha256);
    fetch::download(&HTTPS, &offer.file.url, "application/octet-stream", &expect, piece, &mut |at, b| {
        sink(at, b)?;
        set_install(|i| i.done = (at + b.len() as u64) as u32);
        Ok(())
    })
    .map(drop)
}

/// The hub's image into the inactive slot, then the reboot.
#[cfg(feature = "ota-store")]
fn install_hub(offer: &Offer) -> Result<String, String> {
    let fw = crate::update::start();
    let msg = |e: ApiError| e.message;
    fw.begin_local(offer.file.size, &offer.file.sha256).map_err(msg)?;
    // Whole chunks of the size `firmware/chunk` takes (the first holds the header).
    let r = download(offer, hub_app::selfupdate::CHUNK_MAX, &mut |at, b| fw.write(at, b).map(drop).map_err(msg));
    if let Err(e) = r {
        fw.abort_local();
        return Err(e);
    }
    set_install(|i| i.phase = "checking the image");
    let end = fw.end_local().map_err(msg)?;
    set_install(|i| i.phase = "rebooting");
    let version = end["version"].as_str().unwrap_or_default().to_string();
    info!("updates: {version} written; rebooting into it");
    crate::ncpflash::restart_hub();
    Ok(version)
}

#[cfg(not(feature = "ota-store"))]
fn install_hub(_: &Offer) -> Result<String, String> {
    hub_installable().map(|()| String::new()).map_err(str::to_string)
}

/// The NCP's app file into RAM, then the flash job (`ncpflash`).
fn install_ncp(offer: &Offer) -> Result<String, String> {
    let image = crate::ncpflash::stage_app(offer.file.size, offer.file.sha256, &mut |sink| download(offer, 4096, sink))?;
    if image["kind"] != "zrhp" {
        return Err(format!("{} is not a zigbee-rs NCP for this board", offer.file.name));
    }
    set_install(|i| i.phase = "flashing the H2 (ncp/update/status)");
    crate::ncpflash::start_staged()?;
    Ok(format!("flashing zigbee-rs NCP {}", offer.version))
}

fn install(target: &'static str) -> Result<J, ApiError> {
    let api = |code: &str, m: &str| ApiError::new(code, m);
    let offer = {
        let s = st();
        if s.install.as_ref().is_some_and(|i| i.running) {
            return Err(api("busy", "an install is running"));
        }
        let offer = match target {
            "hub" => s.hub.clone(),
            _ => s.ncp.clone(),
        };
        offer.ok_or_else(|| api("not_found", "nothing found to install: check first (updates/check)"))?
    };
    if target == "hub" {
        hub_installable().map_err(|e| api("unsupported", e))?;
    }
    if let Some(h) = hub_app::selfupdate::LOCK.holder() {
        return Err(api("busy", &format!("{h} is running")));
    }
    st().install = Some(Install { target, running: true, phase: "downloading", done: 0, total: offer.file.size, error: None });
    info!("updates: installing {} {} ({})", target, offer.version, offer.file.name);
    let spawned = crate::update::spawn(
        "upd-install",
        16 * 1024,
        Box::new(move || {
            let r = if target == "hub" { install_hub(&offer) } else { install_ncp(&offer) };
            let mut s = st();
            if let Some(i) = s.install.as_mut() {
                i.running = false;
                match r {
                    // The NCP's flash job runs on (ncp/update/status).
                    Ok(_) => i.phase = if target == "hub" { "done" } else { "flashing: see ncp/update/status" },
                    Err(e) => {
                        warn!("updates: install of the {target}: {e}");
                        i.phase = "failed";
                        i.error = Some(e);
                    }
                }
            }
        }),
    );
    spawned.map_err(|e| {
        st().install = None;
        ApiError::new("failed", format!("thread: {e}"))
    })?;
    Ok(json!({"state": "installing", "target": target, "version": offer_version(target)}))
}

fn offer_version(target: &str) -> Option<String> {
    let s = st();
    if target == "hub" { s.hub.as_ref() } else { s.ncp.as_ref() }.map(|o| o.version.clone())
}

fn offer_json(o: Option<&Offer>, installable: Result<(), &'static str>) -> J {
    let Some(o) = o else { return J::Null };
    let mut v = o.to_json();
    v["installable"] = installable.is_ok().into();
    if let Err(why) = installable {
        v["why"] = why.into();
    }
    v
}

/// `updates/status`.
pub fn status() -> J {
    let s = st();
    let now = uptime_s();
    json!({
        "enabled": enabled(),
        "checking": s.checking,
        "last_check": s.last,
        "next_check_in_s": s.next.filter(|_| enabled()).map(|n| (n - now).max(0)),
        "error": s.error,
        "hub": offer_json(s.hub.as_ref(), hub_installable()),
        "ncp": offer_json(s.ncp.as_ref(), Ok(())),
        "install": s.install.as_ref().map(|i| json!({
            "target": i.target, "running": i.running, "phase": i.phase, "done": i.done, "total": i.total, "error": i.error,
        })),
        "signing": if online::release_keys().is_empty() { "no release key in this firmware: signatures not checked" } else { "release manifests must be signed by the release key or unsigned" },
    })
}

/// The `update_available` event's summary of a firmware.
fn summary(o: Option<&Offer>, title: &str) -> J {
    match o {
        Some(o) => json!({
            "title": title, "installed_version": o.current, "latest_version": if o.newer { &o.version } else { o.current.as_ref().unwrap_or(&o.version) },
            "newer": o.newer, "release_url": o.notes_url, "signature": o.signature.as_str(),
        }),
        None => J::Null,
    }
}

/// `updates/*` requests and the `update_available` event.
pub struct UpdatesHook;

impl hub_app::RequestHook for UpdatesHook {
    fn prefix(&self) -> &'static str {
        "updates/"
    }
    fn feature(&self) -> Option<&'static str> {
        Some("online_update")
    }
    fn request(&mut self, ty: &str, req: &J) -> Result<J, ApiError> {
        match ty {
            "updates/status" => Ok(status()),
            "updates/check" => {
                if !wifi_up() {
                    return Err(ApiError::new("unavailable", "no Wi-Fi connection"));
                }
                spawn_check().map_err(|e| ApiError::new("busy", e))?;
                Ok(json!({"state": "checking"}))
            }
            "updates/install" => {
                if req["confirm"] != true {
                    return Err(ApiError::new(
                        "confirm_required",
                        "The release's file is downloaded and installed (the hub, or its radio: the network is backed up first); the hub \
                         restarts. Send again with \"confirm\": true.",
                    ));
                }
                match req["target"].as_str() {
                    Some(t @ ("hub" | "ncp")) => install(if t == "hub" { "hub" } else { "ncp" }),
                    _ => Err(ApiError::new("invalid_value", "target: hub or ncp")),
                }
            }
            "updates/settings/set" => {
                let on = req["enabled"].as_bool().ok_or_else(|| ApiError::new("invalid_value", "enabled: true or false"))?;
                mode::set_str(SETTING, if on { None } else { Some("off") }).map_err(|e| ApiError::new("failed", e))?;
                Ok(json!({"enabled": on}))
            }
            _ => Err(ApiError::new("invalid_format", format!("unknown request {ty}"))),
        }
    }
    fn event(&mut self) -> Option<J> {
        tick();
        let mut s = st();
        if !std::mem::take(&mut s.news) {
            return None;
        }
        Some(json!({
            "topic": "update_available",
            "hub": summary(s.hub.as_ref(), "zigbee-rs hub"),
            "ncp": summary(s.ncp.as_ref(), "zigbee-rs NCP"),
            "error": s.error,
        }))
    }
}
