//! The radio source (`radio`: `inproc`, the default, or `usb`) and, for
//! `usb`, the hub's backend on a Zigbee dongle at the USB host port
//! ([`crate::usb`]): docs/esp32-s31.md, "USB host radio".
//!
//! | NVS key (`zrh`) | Values |
//! |---|---|
//! | `radio` | `inproc` (default): the in-process NCP on the S31's 802.15.4 radio; `usb`: a dongle on the USB-A port (the S31's 802.15.4 radio stays off) |
//! | `usb_backend` | `auto` (default), `zrhp`, `ezsp` |
//! | `usb_seen` | the backend that answered last and its dongle's VID:PID (the next boot asks it first) |
//!
//! Both are read at boot: a change takes effect after a restart.
//!
//! **Backend.** `hub_app::backend::select::detect`, the Dongle-M's
//! detection (`firmware/gateway`), with a prober on the USB port: ZRHP
//! first (or the backend seen last on that dongle), then EZSP. A probe of
//! the wrong protocol changes nothing on the stick (`select`'s notes). No
//! reset into the application (a USB-UART bridge has no reset line), no
//! Gecko bootloader probe and no Z-Stack (this image has no ZNP backend).
//! The ZRHP backend runs the hub's normal ZRHP host on the port (no reset
//! line: its watchdog uses `SYS_RESET`); EZSP runs `hub_app::Backend::ezsp`,
//! as every EZSP image: a stick holding a network the hub does not own
//! (moved from another coordinator) is never brought up (`networkInit`),
//! adopted or formed over by itself; the operator's `network/adopt`,
//! `network/reset` or `network/restore` decides.
//!
//! **No dongle at boot.** With a backend known for the port (the setting,
//! or `usb_seen`), that backend starts and connects when the dongle is
//! plugged in. Without one, the hub runs on the absent-radio stub
//! ([`crate::radio`]) and **restarts** when a dongle is attached (hub-app
//! has no backend switch at run time): the next boot detects it. Under
//! `auto`, a dongle other than the one the backend was started for (another
//! VID:PID) restarts the hub as well. A dongle that was present but did not
//! answer does not restart it (no loop): `restart` after fixing it.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use hub_app::backend::select::{self, Detection, Found, Probe, ProbeTimes, Prober, Setting};
use hub_coord::BackendKind;
use hub_ncp::transport::{DynRx, DynTx, Line};
use log::{error, info, warn};
use hub_devices::json;
use serde_json::Value as J;
use zrh_espapp::cpu;

use crate::usb::{self, Device, UsbSerial};
use crate::{entropy, settings};

const RADIO_KEY: &str = "radio";
const BACKEND_KEY: &str = "usb_backend";
const SEEN_KEY: &str = "usb_seen";
/// How long the boot waits for a dongle to enumerate (VBUS is on from the
/// board's power-up; enumeration takes well under a second).
const ATTACH_WAIT: Duration = Duration::from_secs(5);
/// The detection's thread: the EZSP probe keeps its host on the stack (as
/// the Dongle-M's).
const DETECT_STACK: usize = 16 * 1024;
/// EmberZNet's UART rate (stock EZSP firmware of the ZBT-1, SONOFF
/// ZBDongle-E: 115 200 Bd).
const EZSP_BAUD: u32 = 115_200;

/// Where the hub's Zigbee radio is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The in-process NCP on the S31's own 802.15.4 radio.
    Inproc,
    /// A dongle on the USB host port.
    Usb,
}

impl Source {
    pub fn parse(s: &str) -> Option<Source> {
        match s {
            "inproc" => Some(Source::Inproc),
            "usb" => Some(Source::Usb),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Source::Inproc => "inproc",
            Source::Usb => "usb",
        }
    }
}

/// The stored source (default `inproc`).
pub fn setting() -> Source {
    settings::get(RADIO_KEY).and_then(|s| Source::parse(&s)).unwrap_or(Source::Inproc)
}

/// The stored USB backend choice (default `auto`; `znp` is not built).
pub fn backend_setting() -> Setting {
    settings::get(BACKEND_KEY).and_then(|s| Setting::parse(&s)).filter(|s| *s != Setting::Znp).unwrap_or_default()
}

static BOOT_SOURCE: OnceLock<Source> = OnceLock::new();

/// The source this boot runs (read once, at the hub's start).
pub fn source() -> Source {
    *BOOT_SOURCE.get_or_init(setting)
}

/// The console's `radio use inproc|usb`.
pub fn set_source(s: &str) -> Result<String, String> {
    let src = Source::parse(s).ok_or("radio use inproc|usb")?;
    settings::set(RADIO_KEY, Some(src.as_str()))?;
    Ok(format!(
        "radio source {} stored; it takes effect after `restart` (running: {})",
        src.as_str(),
        source().as_str()
    ))
}

/// The console's `radio usb-backend auto|zrhp|ezsp`.
pub fn set_backend(s: &str) -> Result<String, String> {
    let b = Setting::parse(s).filter(|b| *b != Setting::Znp).ok_or("radio usb-backend auto|zrhp|ezsp")?;
    settings::set(BACKEND_KEY, Some(b.as_str()))?;
    Ok(format!("USB backend {} stored; it takes effect after `restart`", b.as_str()))
}

/// What the USB radio is doing.
#[derive(Debug, Clone)]
enum State {
    Starting,
    /// A backend runs; the dongle it was chosen for (`None`: none was
    /// attached, the backend from the setting or `usb_seen`) and the lines
    /// it was configured for ([`lines_for`]).
    Running {
        backend: BackendKind,
        for_device: Option<(u16, u16)>,
        lines: Vec<Line>,
    },
    /// The absent-radio stub; `restart_on_attach`: no dongle was attached.
    Absent {
        why: String,
        restart_on_attach: bool,
    },
}

static STATE: Mutex<State> = Mutex::new(State::Starting);
static DETECTION: OnceLock<Detection> = OnceLock::new();

fn state() -> State {
    STATE.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

fn set_state(s: State) {
    *STATE.lock().unwrap_or_else(|p| p.into_inner()) = s;
}

/// A random non-zero ZRHP session cookie.
fn cookie() -> u32 {
    let mut b = [0u8; 4];
    while u32::from_le_bytes(b) == 0 {
        entropy::fill(&mut b);
    }
    u32::from_le_bytes(b)
}

/// The EZSP line of `d`: 115 200 Bd, RTS/CTS where the stick wires it.
fn ezsp_line(d: &Device) -> Line {
    Line { baud: EZSP_BAUD, flow: d.flow() }
}

/// The EZSP line set on the port: RTS/CTS wanted, so that every device
/// opened gets it where it wires it (`usb::apply_line` decides per device
/// at each open: a ZBT-1 plugged in after the boot too).
const EZSP_PORT_LINE: Line = Line { baud: EZSP_BAUD, flow: true };

/// The no-dongle default of the ZRHP lines (a native CDC-ACM NCP's).
const ZRHP_NO_DEVICE: Line = Line { baud: 115_200, flow: false };

/// The lines `kind` is configured for with `d` (`None`: no dongle at its
/// start): EZSP's one (its RTS/CTS is what the backend reports), ZRHP's
/// list. A dongle attached later that needs other lines restarts the hub
/// ([`attached`]): the backends take their lines at their start.
fn lines_for(kind: BackendKind, d: Option<&Device>) -> Vec<Line> {
    match (kind, d) {
        (BackendKind::Ezsp, Some(d)) => vec![ezsp_line(d)],
        (BackendKind::Ezsp, None) => vec![Line { baud: EZSP_BAUD, flow: false }],
        (_, Some(d)) => zrhp_lines(d),
        (_, None) => vec![ZRHP_NO_DEVICE],
    }
}

/// The ZRHP host lines for `d`: one for a native CDC-ACM NCP (no UART:
/// its rate is ignored); behind a USB-UART bridge, the ZRHP defaults
/// (921 600 with RTS/CTS where wired, 460 800 without) and 115 200.
fn zrhp_lines(d: &Device) -> Vec<Line> {
    if !d.bridge() {
        return vec![ZRHP_NO_DEVICE];
    }
    let mut v = Vec::new();
    if d.flow() {
        v.push(Line::BR_DEFAULT);
    }
    v.extend([Line::BR_FALLBACK, Line { baud: 115_200, flow: false }]);
    v
}

/// The probes on the USB port. `reset_to_app` has nothing to do (no
/// reset line), so a repeated ZRHP probe would only repeat the answer:
/// `detect` asks ZRHP once without a reset and again in `order`; the
/// second time gets the first answer.
struct UsbProber {
    dev: Device,
    zrhp: Option<Result<Found, String>>,
}

impl Prober for UsbProber {
    fn probe(&mut self, p: Probe) -> Result<Found, String> {
        let t0 = Instant::now();
        let r = match p {
            Probe::Zrhp => {
                if let Some(r) = &self.zrhp {
                    return r.clone();
                }
                // Boxed, as the backend's: the driver's code once.
                let (rx, tx): (DynRx, DynTx) = (Box::<UsbSerial>::default(), Box::<UsbSerial>::default());
                let r = select::probe_zrhp(rx, tx, zrhp_lines(&self.dev), cookie(), ProbeTimes::default());
                self.zrhp = Some(r.clone());
                r
            }
            Probe::Ezsp => {
                if let Err(e) = usb::set_line(EZSP_PORT_LINE) {
                    warn!("radio: USB line for EZSP: {e}");
                }
                let port: hub_ezsp::host::DynTransport = Box::<UsbSerial>::default();
                select::probe_ezsp(port, hub_ezsp::SystemClock::default(), ProbeTimes::default())
            }
            Probe::Bootloader | Probe::Znp => Err("not asked over USB".into()),
        };
        info!(
            "radio: USB probe {}: {} ({} ms)",
            p.as_str(),
            r.as_ref().map_or_else(|e| e.clone(), Found::describe),
            t0.elapsed().as_millis()
        );
        r
    }

    fn reset_to_app(&mut self) {}
}

/// `usb_seen`: `<backend> <vid:pid>`.
fn seen() -> Option<(BackendKind, String)> {
    let s = settings::get(SEEN_KEY)?;
    let (b, id) = s.split_once(' ')?;
    let b = match b {
        "ezsp" => BackendKind::Ezsp,
        "zrhp" => BackendKind::Zrhp,
        _ => return None,
    };
    Some((b, id.to_string()))
}

fn detect(dev: Device) -> Detection {
    let setting = backend_setting();
    // The backend that answered last on this dongle, else ZRHP first.
    let hint = seen().filter(|(_, id)| *id == dev.id()).map(|(b, _)| b).or(Some(BackendKind::Zrhp));
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let run = hub_coord::thread::spawn("usb-detect", DETECT_STACK, move || {
        let mut prober = UsbProber { dev, zrhp: None };
        let _ = tx.send(select::detect(setting, hint, false, &mut prober));
    });
    match run.ok().and_then(|h| h.join().ok()).and_then(|()| rx.try_recv().ok()) {
        Some(d) => d,
        None => Detection {
            setting,
            backend: BackendKind::Ezsp,
            found: None,
            tried: Vec::new(),
            park: false,
            why: "the detection failed",
        },
    }
}

/// Restarts the hub in a second (its records are journaled).
fn restart_soon(why: String) {
    warn!("radio: {why}: restarting in 1 s");
    let spawned = hub_coord::thread::spawn("usb-restart", 3072, move || {
        std::thread::sleep(Duration::from_secs(1));
        unsafe { esp_idf_svc::sys::esp_restart() }
    });
    if let Err(e) = spawned {
        error!("radio: the restart could not start: {e}");
    }
}

/// After every open of a dongle: restart when the running backend cannot
/// take it (see the module's notes).
fn attached(d: &Device) {
    let why = match state() {
        State::Absent { restart_on_attach: true, .. } => {
            Some(format!("USB dongle {} attached while the hub runs without a radio", d.id()))
        }
        State::Running { for_device: Some(id), .. } if id != (d.vid, d.pid) && backend_setting() == Setting::Auto => {
            Some(format!("another USB dongle ({}) attached than the backend was started for", d.id()))
        }
        State::Running { for_device: None, backend, .. }
            if backend_setting() == Setting::Auto && seen().is_none_or(|(_, id)| id != d.id()) =>
        {
            Some(format!("USB dongle {} is not the one the {backend} backend was started for", d.id()))
        }
        // Its lines (a ZBT-1's RTS/CTS, a bridge's UART rates) are not the
        // ones the backend was started with.
        State::Running { backend, lines, .. } if lines_for(backend, Some(d)) != lines => Some(format!(
            "USB dongle {} needs other lines ({:?}) than the {backend} backend was started with ({lines:?})",
            d.id(),
            lines_for(backend, Some(d))
        )),
        _ => None,
    };
    if let Some(why) = why {
        restart_soon(why);
    }
}

/// The hub's backend on the USB dongle (`radio` = `usb`), or the
/// absent-radio stub with the reason.
pub fn backend(store: hub_store::Store) -> hub_app::Backend {
    if let Err(why) = usb::start() {
        let why = format!("radio usb: the USB host did not start: {why}");
        error!("hub: {why}");
        set_state(State::Absent { why: why.clone(), restart_on_attach: false });
        return crate::radio::backend(store, why);
    }
    usb::on_attach(attached);
    let setting = backend_setting();
    let dev = usb::wait_device(ATTACH_WAIT);
    let (kind, for_device) = match dev {
        Some(dev) => {
            let id = (dev.vid, dev.pid);
            let dev_id = dev.id();
            let d = detect(dev);
            info!(
                "radio: USB dongle {dev_id}: backend {} ({}, setting {}){}",
                d.backend,
                d.why,
                d.setting.as_str(),
                d.found.as_ref().map_or(String::new(), |f| format!(": {}", f.describe()))
            );
            if let Some(b) = d.found.as_ref().and_then(Found::backend)
                && let Err(e) = settings::set(SEEN_KEY, Some(&format!("{} {dev_id}", b.as_str())))
            {
                warn!("radio: {SEEN_KEY} not stored: {e}");
            }
            let answered = d.found.is_some() || setting != Setting::Auto;
            let known = seen().is_some_and(|(_, s)| s == dev_id);
            let _ = DETECTION.set(d.clone());
            if !answered && !known {
                let tried: Vec<String> =
                    d.tried.iter().filter_map(|(p, e)| e.as_ref().map(|e| format!("{}: {e}", p.as_str()))).collect();
                let why = format!("radio usb: nothing answered on the USB dongle {dev_id} ({})", tried.join("; "));
                error!("hub: {why}");
                set_state(State::Absent { why: why.clone(), restart_on_attach: false });
                return crate::radio::backend(store, why);
            }
            (d.backend, Some(id))
        }
        None => match setting.fixed().or_else(|| seen().map(|(b, _)| b)) {
            Some(b) => {
                warn!("radio: no USB dongle attached: the {b} backend starts and connects when one is plugged in");
                (b, None)
            }
            None => {
                let why = "radio usb: no USB dongle attached (the hub restarts when one is plugged in)".to_string();
                error!("hub: {why}");
                set_state(State::Absent { why: why.clone(), restart_on_attach: true });
                // A dongle opened since the wait: the restart decision.
                if let Some(d) = usb::device() {
                    attached(&d);
                }
                return crate::radio::backend(store, why);
            }
        },
    };
    let dev = usb::device();
    let backend = match kind {
        BackendKind::Ezsp => {
            let line = lines_for(kind, dev.as_ref())[0];
            if let Err(e) = usb::set_line(EZSP_PORT_LINE) {
                warn!("radio: USB line for EZSP: {e}");
            }
            let opts = hub_ezsp::coord::EzspOptions { baud: line.baud, flow_control: line.flow, ..Default::default() };
            let port: hub_ezsp::host::DynTransport = Box::<UsbSerial>::default();
            hub_app::Backend::ezsp(port, hub_ezsp::SystemClock::default(), opts, store)
        }
        _ => zrhp(store, dev.as_ref()),
    };
    set_state(State::Running { backend: kind, for_device, lines: lines_for(kind, dev.as_ref()) });
    // A dongle opened between the wait and now: the restart decision.
    if let Some(d) = usb::device().filter(|_| dev.is_none()) {
        attached(&d);
    }
    backend
}

/// The hub's ZRHP host on the USB port.
fn zrhp(store: hub_store::Store, dev: Option<&Device>) -> hub_app::Backend {
    let r = zrh_espapp::resources::get();
    let mut cfg = hub_ncp::lifecycle::HubConfig::default();
    cfg.driver.host_name = format!("zigbee-rs-hub {}", env!("CARGO_PKG_VERSION"));
    let mut lines = lines_for(BackendKind::Zrhp, dev);
    // The line that answered first.
    if let Some(Found::Zrhp { baud, .. }) = DETECTION.get().and_then(|d| d.found.as_ref())
        && let Some(i) = lines.iter().position(|l| l.baud == *baud)
    {
        lines.swap(0, i);
    }
    cfg.driver.lines = lines;
    if let Some(stack) = r.zrhp_driver_stack {
        cfg.driver.stack_size = stack;
    }
    if let Some(stack) = r.zrhp_lifecycle_stack {
        cfg.lifecycle_stack = stack;
    }
    let rng: hub_ncp::Rng = Arc::new(entropy::fill);
    let (rx, tx): (DynRx, DynTx) = (Box::<UsbSerial>::default(), Box::<UsbSerial>::default());
    // No reset line over USB: the watchdog uses SYS_RESET; a hard reset
    // answers unsupported.
    let hub = cpu::named(c"zrhp", || hub_ncp::Hub::start(cfg, rx, tx, None, store, rng));
    let mut backend = hub_app::Backend::zrhp(hub);
    backend.radio = None;
    backend
}

/// One line for the console's `hub`.
pub fn summary() -> String {
    match state() {
        State::Starting => "USB dongle: starting".into(),
        State::Running { backend, .. } => format!(
            "USB dongle, {backend} backend; {}",
            usb::device().map_or("no dongle attached".to_string(), |d| format!("{} attached", d.id()))
        ),
        State::Absent { why, .. } => format!("error: {why}"),
    }
}

/// `hub/system` `radio` with `radio` = `usb`.
pub fn status_json() -> J {
    let (state, backend, reason) = match state() {
        State::Starting => ("starting", None, None),
        State::Running { backend, .. } => ("running", Some(backend.as_str()), None),
        State::Absent { why, .. } => ("error", None, Some(why)),
    };
    json!({
        "source": "usb",
        "setting": setting().as_str(),
        "state": state,
        "reason": reason,
        "backend": backend,
        "backend_setting": backend_setting().as_str(),
        "detection": DETECTION.get().map(Detection::to_json),
        "usb": usb::status_json(),
    })
}

/// The console's `radio` with `radio` = `usb`.
pub fn text() -> String {
    let mut s = format!(
        "radio: source usb (setting {}, USB backend {}): {}\r\n",
        setting().as_str(),
        backend_setting().as_str(),
        summary()
    );
    if let Some(d) = DETECTION.get() {
        s += &format!(
            "  detection: {} ({}){}\r\n",
            d.backend,
            d.why,
            d.found.as_ref().map_or(String::new(), |f| format!(": {}", f.describe()))
        );
    }
    s + &usb::text()
}
