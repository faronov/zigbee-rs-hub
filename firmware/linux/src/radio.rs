//! The radio and its coordinator backend: a serial port or a remote radio
//! over TCP, on the ZRHP or the EZSP backend (`auto`: the radio is asked,
//! as the SONOFF Dongle Max firmware asks its MG24: `hub_app::backend::
//! select`), or the simulated NCPs (`--radio sim`).
//!
//! What only the ESP boards have stays off here: no GPIO reset of an H2 or
//! MG24 (a USB adapter's DTR/RTS reset when configured), no Wi-Fi
//! coexistence (PTA), no bridge mode or ROM loader, no NCP firmware update.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use hub_app::Backend;
use hub_app::backend::select::{self, Detection, Found, Probe, ProbeTimes, Prober, Setting};
use hub_coord::BackendKind;
use hub_ezsp::SystemClock;
use hub_ezsp::coord::{EzspOptions, LinkReport};
use hub_host::serial::{Flow, SerialLink};
use hub_host::tcp::TcpRadio;
use hub_ncp::lifecycle::{Hub, HubConfig, Rng};
use hub_ncp::transport::{Line, NcpControl};
use hub_store::Store;
use serde_json::{Value as J, json};

use crate::config::{self, Config, Radio, Reset};
use crate::data::DataDir;

/// The auto detection's hint file.
const HINT: &str = "ncp.json";

/// The backend, started.
pub struct Started {
    pub backend: Backend,
    pub info: Info,
    /// The ZRHP host core (the ZRHP backend).
    pub zrhp: Option<Hub>,
    /// The simulated ZRHP NCP (stopped at the end).
    #[cfg(feature = "sim")]
    pub sim: Option<hub_ncp::sim::SimNcp>,
}

/// What `hub/system` `radio` and `ncp/status` report.
#[derive(Clone)]
pub struct Info {
    pub kind: BackendKind,
    /// What the auto detection found.
    pub detection: Option<J>,
    /// The remote radio's link.
    pub tcp: Option<TcpRadio>,
    /// The serial port (opened again after it fails).
    pub serial: Option<SerialLink>,
    /// The EZSP worker's report.
    pub ezsp_link: Option<Arc<Mutex<LinkReport>>>,
    settings: J,
}

impl Info {
    fn new(cfg: &Config, kind: BackendKind) -> Info {
        let settings = json!({
            "radio": cfg.radio.as_ref().map(Radio::to_string),
            "setting": cfg.backend.as_str(),
            "baud": cfg.baud,
            "flow": cfg.flow.as_str(),
            "reset": cfg.reset.as_str(),
        });
        Info {
            kind,
            detection: None,
            tcp: None,
            serial: None,
            ezsp_link: None,
            settings,
        }
    }

    /// The radio, the backend and the link now.
    pub fn status(&self) -> J {
        let mut v = self.settings.clone();
        v["backend"] = self.kind.as_str().into();
        if let Some(d) = &self.detection {
            v["detection"] = d.clone();
        }
        if let Some(t) = &self.tcp {
            v["tcp"] =
                json!({"address": t.addr(), "connected": t.connected(), "connects": t.connects()});
        }
        if let Some(s) = &self.serial {
            let st = s.status();
            v["serial"] = json!({
                "path": s.path(),
                "connected": st.connected,
                "reopens": st.reopens,
                "lost_s": st.lost_for.map(|d| d.as_secs()),
                "last_error": st.last_error,
            });
        }
        if let Some(l) = &self.ezsp_link {
            let r = l.lock().unwrap_or_else(|p| p.into_inner());
            v["ezsp"] = json!({"sessions": r.sessions, "failed_starts": r.failed_starts});
        }
        v
    }
}

/// Random bytes from the kernel.
pub fn urandom() -> Rng {
    Arc::new(|buf: &mut [u8]| {
        use std::io::Read;
        let mut f = std::fs::File::open("/dev/urandom").expect("/dev/urandom");
        f.read_exact(buf).expect("/dev/urandom");
    })
}

fn cookie(rng: &Rng) -> u32 {
    let mut b = [0u8; 4];
    while u32::from_le_bytes(b) == 0 {
        rng(&mut b);
    }
    u32::from_le_bytes(b)
}

fn host_name() -> String {
    format!("zigbee-rs-hub {} (Linux)", env!("CARGO_PKG_VERSION"))
}

/// Where the probes and the backend get their port halves.
enum Source {
    Serial(SerialLink),
    Tcp(TcpRadio),
}

/// The ZRHP host line of `cfg` (a remote radio's paced only by a
/// configured rate).
fn zrhp_line(cfg: &Config, remote: bool) -> Line {
    if remote {
        Line {
            baud: if cfg.baud_set { cfg.baud } else { 0 },
            flow: false,
        }
    } else {
        Line {
            baud: cfg.baud,
            flow: cfg.flow == Flow::RtsCts,
        }
    }
}

struct LinuxProber<'a> {
    src: &'a Source,
    cfg: &'a Config,
    rng: Rng,
}

impl Prober for LinuxProber<'_> {
    fn probe(&mut self, p: Probe) -> Result<Found, String> {
        let times = ProbeTimes::default();
        match (p, self.src) {
            (Probe::Bootloader, _) => Err("not asked on this host (no NCP update here)".into()),
            (Probe::Ezsp, Source::Serial(s)) => {
                select::probe_ezsp(s.port(), SystemClock::default(), times)
            }
            (Probe::Ezsp, Source::Tcp(t)) => {
                select::probe_ezsp(t.port(), SystemClock::default(), times)
            }
            (Probe::Zrhp, Source::Serial(s)) => select::probe_zrhp(
                s.port(),
                s.port(),
                vec![zrhp_line(self.cfg, false)],
                cookie(&self.rng),
                times,
            ),
            (Probe::Zrhp, Source::Tcp(t)) => select::probe_zrhp(
                t.port(),
                t.port(),
                vec![zrhp_line(self.cfg, true)],
                cookie(&self.rng),
                times,
            ),
        }
    }

    fn reset_to_app(&mut self) {
        if self.cfg.reset == Reset::DtrRts
            && let Source::Serial(s) = self.src
            && let Err(e) = s.port().reset()
        {
            log::warn!("radio reset (DTR/RTS): {e}");
        }
    }
}

fn hint(data: &DataDir) -> Option<BackendKind> {
    let v: J = serde_json::from_str(&data.read(HINT)?).ok()?;
    match v["backend"].as_str()? {
        "zrhp" => Some(BackendKind::Zrhp),
        "ezsp" => Some(BackendKind::Ezsp),
        _ => None,
    }
}

/// Asks the radio which backend talks to it (the one that answered last
/// time first) and remembers the answer.
fn detect(src: &Source, cfg: &Config, data: &DataDir, rng: Rng) -> Detection {
    let last = hint(data);
    let mut prober = LinuxProber { src, cfg, rng };
    let d = select::detect(Setting::Auto, last, false, &mut prober);
    for (p, e) in &d.tried {
        if let Some(e) = e {
            log::info!("radio probe {}: {e}", p.as_str());
        }
    }
    match &d.found {
        Some(f) => {
            log::info!("radio: {}", f.describe());
            if let Some(b) = f.backend()
                && last != Some(b)
            {
                let v = json!({"backend": b.as_str(), "found": f.describe()});
                if let Err(e) = data.write(HINT, v.to_string().as_bytes(), 0o644) {
                    log::warn!("{HINT}: {e}");
                }
            }
        }
        None => log::warn!(
            "radio: nothing answered; starting the {} backend ({}). A Z-Stack radio (SONOFF ZBDongle-P) is not supported yet; \
             check the device, --baud and --flow",
            d.backend.as_str(),
            d.why
        ),
    }
    d
}

/// Starts the radio's backend on `store` (the journal).
pub fn start(cfg: &Config, data: &DataDir, store: Store, rng: Rng) -> Result<Started, String> {
    let radio = cfg.radio.as_ref().ok_or("no radio")?;
    let src = match radio {
        #[cfg(feature = "sim")]
        Radio::Sim => return start_sim(cfg, store, rng),
        #[cfg(not(feature = "sim"))]
        Radio::Sim => return Err("radio sim: this build has no simulated radio".into()),
        Radio::Serial(path) => {
            let link =
                SerialLink::open(path, cfg.baud, cfg.flow, cfg.serial_reopen).map_err(|e| {
                    let hint = if e.to_string().contains("ermission") {
                        " (is the user in the dialout group?)"
                    } else {
                        ""
                    };
                    format!("{e}{hint}")
                })?;
            log::info!(
                "radio: {path} at {} Bd, flow {}, reset {}",
                cfg.baud,
                cfg.flow.as_str(),
                cfg.reset.as_str()
            );
            Source::Serial(link)
        }
        Radio::Tcp(addr) => {
            let link = TcpRadio::start(addr).map_err(|e| format!("tcp://{addr}: {e}"))?;
            log::info!("radio: tcp://{addr} (remote radio)");
            if cfg.backend == config::Backend::Auto && !link.wait_connected(Duration::from_secs(10))
            {
                log::warn!("radio: tcp://{addr} does not answer yet");
            }
            Source::Tcp(link)
        }
    };
    let detection = match cfg.backend {
        config::Backend::Auto => Some(detect(&src, cfg, data, rng.clone())),
        // An EmberZNet NCP starts from a hardware reset, as on its own
        // boards (the auto detection resets it before its probes; the ZRHP
        // host core resets a silent NCP itself and keeps a running one's
        // boot log).
        config::Backend::Ezsp => {
            LinuxProber {
                src: &src,
                cfg,
                rng: rng.clone(),
            }
            .reset_to_app();
            None
        }
        _ => None,
    };
    let kind = match (cfg.backend, &detection) {
        (config::Backend::Zrhp, _) => BackendKind::Zrhp,
        (config::Backend::Ezsp, _) => BackendKind::Ezsp,
        (_, Some(d)) => d.backend,
        (_, None) => BackendKind::Ezsp,
    };
    let mut info = Info::new(cfg, kind);
    info.detection = detection.as_ref().map(Detection::to_json);
    let mut zrhp = None;
    let backend = match kind {
        BackendKind::Zrhp => {
            let mut hc = HubConfig::default();
            hc.driver.host_name = host_name();
            let hub = match src {
                Source::Serial(link) => {
                    hc.driver.lines = vec![zrhp_line(cfg, false)];
                    let ctl: Option<Box<dyn NcpControl>> = match cfg.reset {
                        Reset::DtrRts => Some(Box::new(link.port())),
                        Reset::None => None,
                    };
                    let hub = Hub::start(hc, link.port(), link.port(), ctl, store, rng);
                    info.serial = Some(link);
                    hub
                }
                Source::Tcp(link) => {
                    hc.driver.lines = vec![zrhp_line(cfg, true)];
                    // A LAN path rather than a wire (Wi-Fi adds tens of
                    // milliseconds, sometimes hundreds).
                    hc.driver.link.rto_initial_us = hc.driver.link.rto_initial_us.max(300_000);
                    hc.driver.link.rto_min_us = hc.driver.link.rto_min_us.max(100_000);
                    let hub = Hub::start(hc, link.port(), link.port(), None, store, rng);
                    info.tcp = Some(link);
                    hub
                }
            };
            zrhp = Some(hub.clone());
            Backend::zrhp(hub)
        }
        BackendKind::Ezsp => {
            let report = Arc::new(Mutex::new(LinkReport::default()));
            let mut opts = EzspOptions {
                link: Some(report.clone()),
                ..Default::default()
            };
            info.ezsp_link = Some(report);
            match src {
                Source::Serial(link) => {
                    opts.baud = cfg.baud;
                    opts.flow_control = cfg.flow == Flow::RtsCts;
                    let b = Backend::ezsp(link.port(), SystemClock::default(), opts, store);
                    info.serial = Some(link);
                    b
                }
                Source::Tcp(link) => {
                    opts.baud = if cfg.baud_set { cfg.baud } else { 0 };
                    let b = Backend::ezsp(link.port(), SystemClock::default(), opts, store);
                    info.tcp = Some(link);
                    b
                }
            }
        }
        BackendKind::Znp => return Err("the ZNP backend (Z-Stack) is not supported yet".into()),
    };
    Ok(Started {
        backend,
        info,
        zrhp,
        #[cfg(feature = "sim")]
        sim: None,
    })
}

/// `--radio sim`: the simulated ZRHP NCP (a network formed on channel 15
/// with simulated devices) or EZSP NCP (EmberZNet 7.4.5 with a network).
#[cfg(feature = "sim")]
fn start_sim(cfg: &Config, store: Store, rng: Rng) -> Result<Started, String> {
    use hub_host::{simdev, simdev_z2m, simota};
    if cfg.backend == config::Backend::Ezsp {
        use hub_ezsp::sim::{Faults, Sim, SimConfig};
        let sc = SimConfig {
            ezsp_version: 13,
            stack_version: hub_ezsp::ezsp::StackVersion(0x7450),
            version_info: [0, 0, 7, 4, 5, 0, 0xAA],
            ..SimConfig::default()
        };
        let (sim, transport, clock) = Sim::new(sc, Faults::none());
        // Virtual time follows real time (the app's ticks and timeouts are real).
        sim.set_pace(Some(1));
        if cfg.sim.devices {
            simdev::start_ezsp(&sim);
        }
        log::info!("radio: simulated EmberZNet NCP (EZSP 13)");
        return Ok(Started {
            backend: Backend::ezsp(transport, clock, EzspOptions::default(), store),
            info: Info::new(cfg, BackendKind::Ezsp),
            zrhp: None,
            sim: None,
        });
    }
    let (host, ncp) = hub_ncp::transport::pipe::pair();
    let sim = hub_ncp::sim::SimNcp::start(ncp);
    if cfg.sim.ota {
        simota::start(&sim);
    }
    let mut hc = HubConfig::default();
    hc.driver.host_name = host_name();
    hc.driver.lines = vec![Line::BR_DEFAULT];
    let (rx, tx) = host.split();
    let hub = Hub::start(hc, rx, tx, None, store, rng);
    if cfg.sim.z2m_devices || cfg.sim.ts011f {
        simdev_z2m::start(&hub, &sim, cfg.sim.ts011f)?;
    } else if cfg.sim.devices {
        simdev::start(&hub, &sim)?;
    }
    log::info!("radio: simulated zigbee-rs NCP (ZRHP)");
    Ok(Started {
        backend: Backend::zrhp(hub.clone()),
        info: Info::new(cfg, BackendKind::Zrhp),
        zrhp: Some(hub),
        sim: Some(sim),
    })
}
