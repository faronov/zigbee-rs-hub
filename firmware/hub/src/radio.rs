//! A remote radio over TCP instead of the H2 (`docs/remote-radio.md`):
//! the setting in NVS `hub/radio` (`hub/radio/set`, applied at the next
//! boot), the link to the bridge, and the backend on it (ZRHP; EZSP with
//! the feature `ezsp`). While it runs, the H2 is held in reset (idle: no
//! UART, no radio); bridge mode and `hub rom` are unaffected (they reboot
//! with the H2 released). There is no reset line to a remote radio: the
//! backends reset it in software (`SYS_RESET`, ASH `RST`), and its
//! firmware is not updated by the hub.

use std::sync::OnceLock;

use hub_app::radio::RadioConfig;
use hub_coord::BackendKind;
use hub_link::{TcpConfig, TcpLink};
use hub_ncp::lifecycle::{Hub, HubConfig};
use hub_ncp::store::Store;
use hub_ncp::transport::{DynRx, DynTx};
use log::{error, info};
use tbr_bridge::h2;
use zrh_espapp::cpu;

use crate::{esp, mode};

/// NVS `hub/radio`: the setting's JSON.
const KEY: &str = "radio";
/// Longest setting read back.
const MAX: usize = 512;

static CONFIG: OnceLock<RadioConfig> = OnceLock::new();
static LINK: OnceLock<TcpLink> = OnceLock::new();
/// What the EZSP worker reports of the link (`hub` on the console).
#[cfg(feature = "ezsp")]
pub static EZSP: OnceLock<std::sync::Arc<std::sync::Mutex<hub_ezsp::coord::LinkReport>>> = OnceLock::new();

/// The stored setting.
pub fn stored() -> Option<String> {
    mode::get_long_str(KEY, MAX)
}

/// Stores the setting for the next boot.
pub fn store(json: &str) -> Result<(), String> {
    if json.len() >= MAX {
        return Err(format!("the radio setting is too long ({} B)", json.len()));
    }
    mode::set_str(KEY, Some(json))
}

/// At a hub boot, before the H2's UART: whether this boot runs on a
/// remote radio; if so the H2 is held in reset from now on.
pub fn remote_at_boot() -> bool {
    let cfg = CONFIG.get_or_init(|| RadioConfig::load(stored().as_deref()));
    let remote = cfg.remote().is_some();
    if remote {
        h2::hold();
        info!("radio: remote radio {} (backend {}): the H2 is held in reset", cfg.radio.url(), cfg.backend.as_str());
    }
    remote
}

/// The remote radio of this boot.
pub fn boot_config() -> Option<&'static RadioConfig> {
    CONFIG.get().filter(|c| c.remote().is_some())
}

/// The remote radio's link, when this boot runs on one.
pub fn link() -> Option<&'static TcpLink> {
    LINK.get()
}

/// The backend on the remote radio `cfg` (its link started; the bridge is
/// reached once the Wi-Fi is up). ZRHP: the host core is
/// [`crate::HUB`], as on the H2, without NCP control lines.
pub fn start(cfg: &RadioConfig, store: Store, host_name: String) -> Option<hub_app::Backend> {
    let addr = cfg.remote()?.clone();
    // Not before the Wi-Fi is up: lwIP does not exist yet (the network's
    // callback kicks it).
    let link = match TcpLink::start(TcpConfig { wait_for_kick: true, ..TcpConfig::new(addr) }) {
        Ok(l) => l,
        Err(e) => {
            error!("radio: the remote radio's link: {e}");
            return None;
        }
    };
    let _ = LINK.set(link.clone());
    let kind = cfg.remote_backend().unwrap_or(BackendKind::Zrhp);
    let backend = match kind {
        #[cfg(feature = "ezsp")]
        BackendKind::Ezsp => {
            let report = EZSP.get_or_init(Default::default).clone();
            hub_link::ezsp::attach(&link, &report);
            let opts = hub_ezsp::coord::EzspOptions {
                baud: cfg.baud.unwrap_or(0),
                flow_control: false,
                link: Some(report),
                remote: Some(std::sync::Arc::new(link.clone())),
                ..Default::default()
            };
            let port: hub_ezsp::host::DynTransport = Box::new(link.port());
            hub_app::Backend::ezsp(port, hub_ezsp::SystemClock::default(), opts, store)
        }
        _ => {
            let mut hc = HubConfig::default();
            crate::resources::zrhp_stacks(&mut hc);
            hc.driver.host_name = host_name;
            hub_link::zrhp::driver(&mut hc.driver, cfg.baud);
            hc.remote = Some(std::sync::Arc::new(link.clone()));
            // Boxed ports, as the H2's: the driver's code once.
            let (rx, tx): (DynRx, DynTx) = (Box::new(link.port()), Box::new(link.port()));
            let hub = cpu::named(c"zrhp", || Hub::start(hc, rx, tx, None, store, esp::rng()));
            hub_link::zrhp::attach(&link, &hub);
            let _ = crate::HUB.set(hub.clone());
            hub_app::Backend::zrhp(hub)
        }
    };
    info!("radio: the {} backend on {}", backend.kind, link.url());
    Some(backend.remote(link))
}

/// `hub` on the console: the link, and the EZSP worker's report.
pub fn status_text() -> String {
    let Some(l) = link() else { return String::new() };
    #[allow(unused_mut)]
    let mut s = format!("radio: {}\r\n", l.status().summary());
    #[cfg(feature = "ezsp")]
    if let Some(r) = EZSP.get() {
        let r = r.lock().unwrap_or_else(|p| p.into_inner()).clone();
        s += &format!("ezsp: {} session(s), {} failed start(s); link {}\r\n", r.sessions, r.failed_starts, r.counters);
    }
    s
}
