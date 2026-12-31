//! The radio and its coordinator backend: a serial port, or a remote radio
//! over TCP (`hub_link`, as the ESP hubs' remote radio:
//! `docs/remote-radio.md`), on the ZRHP, the EZSP, the ZNP or (feature
//! `zigate`, never asked by `auto`) the ZiGate backend
//! (`auto`: the radio is asked, as the SONOFF Dongle Max firmware asks its
//! MG24, and for a TI Z-Stack radio too: `hub_app::backend::select`); or
//! the simulated NCPs (`--radio sim`). `--probe` asks and only prints what
//! answered ([`probe`]).
//!
//! What only the ESP boards have stays off here: no GPIO reset of an H2 or
//! MG24 (a USB adapter's DTR/RTS reset when configured), no Wi-Fi
//! coexistence (PTA), no bridge mode or ROM loader, no NCP firmware update.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use hub_app::Backend;
use hub_app::backend::select::{self, Detection, Prober, Setting};
use hub_coord::BackendKind;
use hub_ezsp::SystemClock;
use hub_ezsp::coord::{EzspOptions, LinkReport};
use hub_host::probe::{Port, PortProber};
use hub_host::serial::{Flow, SerialLink, ZnpPort};
use hub_link::{TcpConfig, TcpLink};
use hub_ncp::lifecycle::{Hub, HubConfig, Rng};
use hub_ncp::transport::{Line, NcpControl};
use hub_store::Store;
use hub_znp::host::DynTransport;
use serde_json::{Value as J, json};

use crate::config::{self, Config, Radio, Reset};
use crate::data::DataDir;

/// The auto detection's hint file.
const HINT: &str = "ncp.json";
/// The remote radio link's thread stack: name lookups (the system's
/// resolver, a multicast DNS query) need more than the ESP's 6 KiB.
const LINK_STACK: usize = 64 * 1024;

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
    /// The remote radio's link (its status: `hub/system` `radio` and
    /// `network/info` `radio` by the app, `ncp/status` `link`).
    pub tcp: Option<TcpLink>,
    /// The serial port (opened again after it fails).
    pub serial: Option<SerialLink>,
    /// The EZSP worker's report.
    pub ezsp_link: Option<Arc<Mutex<LinkReport>>>,
    /// The ZNP worker's report.
    pub znp_link: Option<Arc<Mutex<hub_znp::coord::LinkReport>>>,
    /// The ZiGate worker's report.
    #[cfg(feature = "zigate")]
    pub zigate_link: Option<Arc<Mutex<hub_zigate::coord::LinkReport>>>,
    settings: J,
}

impl Info {
    fn new(cfg: &Config, kind: BackendKind) -> Info {
        let settings = json!({
            "radio": cfg.radio.as_ref().map(Radio::to_string),
            "setting": cfg.backend.as_str(),
            "baud": cfg.baud,
            "flow": cfg.flow.as_str(),
            "write_chunk": cfg.write_chunk.to_string(),
            "reset": cfg.reset.as_str(),
        });
        Info {
            kind,
            detection: None,
            tcp: None,
            serial: None,
            ezsp_link: None,
            znp_link: None,
            #[cfg(feature = "zigate")]
            zigate_link: None,
            settings,
        }
    }

    /// The radio, the backend and a serial port now (`hub/system`
    /// `radio`; the app adds a remote radio's link to it).
    pub fn status(&self) -> J {
        let mut v = self.settings.clone();
        v["backend"] = self.kind.as_str().into();
        if let Some(d) = &self.detection {
            v["detection"] = d.clone();
        }
        if let Some(s) = &self.serial {
            let st = s.status();
            v["serial"] = json!({
                "path": s.path(),
                "connected": st.connected,
                "reopens": st.reopens,
                "lost_s": st.lost_for.map(|d| d.as_secs()),
                "last_error": st.last_error,
                "write_chunk": s.write_chunk(),
            });
        }
        if let Some(l) = &self.ezsp_link {
            let r = l.lock().unwrap_or_else(|p| p.into_inner());
            v["ezsp"] = json!({"sessions": r.sessions, "failed_starts": r.failed_starts});
        }
        if let Some(l) = &self.znp_link {
            let r = l.lock().unwrap_or_else(|p| p.into_inner());
            v["znp"] =
                json!({"sessions": r.sessions, "failed_starts": r.failed_starts, "fw": r.fw});
        }
        #[cfg(feature = "zigate")]
        if let Some(l) = &self.zigate_link {
            let r = l.lock().unwrap_or_else(|p| p.into_inner());
            v["zigate"] = json!({
                "sessions": r.sessions,
                "failed_starts": r.failed_starts,
                "fw": r.fw,
                "incompatible": r.incompatible,
            });
        }
        v
    }

    /// [`status`](Self::status) and a remote radio's link (`ncp/status`).
    pub fn ncp_status(&self) -> J {
        let mut v = self.status();
        if let Some(t) = &self.tcp {
            v["link"] = hub_app::radio::status_json(&t.status());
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
    Tcp(TcpLink),
}

/// The ZRHP host line of `cfg` on a serial port.
fn zrhp_line(cfg: &Config) -> Line {
    Line {
        baud: cfg.baud,
        flow: cfg.flow == Flow::RtsCts,
    }
}

/// The ZiGate's serial port as a link: a USB adapter unplugged and plugged
/// in again power-cycles the radio, its restart frames sent while the port
/// was closed. The backend checks the radio after each reopen, and its
/// watchdog holds while the port is lost.
#[cfg(feature = "zigate")]
struct ReopenedPort(SerialLink);

#[cfg(feature = "zigate")]
impl std::fmt::Debug for ReopenedPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ReopenedPort({})", self.0.path())
    }
}

#[cfg(feature = "zigate")]
impl hub_coord::watchdog::RemoteLink for ReopenedPort {
    fn down(&self) -> Option<&'static str> {
        (!self.0.status().connected).then_some("the radio's serial port is lost")
    }

    fn connections(&self) -> u32 {
        self.0.status().reopens.saturating_add(1)
    }
}

/// A remote radio's UART rate: the configured `baud` only (the bridge's).
fn remote_baud(cfg: &Config) -> Option<u32> {
    cfg.baud_set.then_some(cfg.baud)
}

/// `auto`'s probes on `src` (`hub_host::probe`): the configured serial
/// line (DTR/RTS reset with `reset = "dtr-rts"`), or the remote radio's
/// UART rate when configured.
fn prober<'a>(src: &'a Source, cfg: &Config, rng: Rng) -> PortProber<'a> {
    let (port, zrhp_line) = match src {
        Source::Serial(s) => (Port::Serial(s), zrhp_line(cfg)),
        Source::Tcp(t) => (
            Port::Tcp(t),
            Line {
                baud: remote_baud(cfg).unwrap_or(0),
                flow: false,
            },
        ),
    };
    PortProber {
        port,
        zrhp_line,
        reset: cfg.reset == Reset::DtrRts,
        cookie: Box::new(move || cookie(&rng)),
        reset_at: None,
    }
}

fn hint(data: &DataDir) -> Option<BackendKind> {
    let v: J = serde_json::from_str(&data.read(HINT)?).ok()?;
    match v["backend"].as_str()? {
        "zrhp" => Some(BackendKind::Zrhp),
        "ezsp" => Some(BackendKind::Ezsp),
        "znp" => Some(BackendKind::Znp),
        _ => None,
    }
}

/// `--probe --backend zigate`: `HUB_INFO` and the firmware version (no
/// mode, nothing written; the other probes are never sent to a ZiGate).
#[cfg(feature = "zigate")]
fn probe_zigate(src: &Source, radio: &str, rf_module: Option<&str>) -> J {
    use hub_zigate::host::{Expect, HostConfig, HostError, Key, ZigateHost};
    use hub_zigate::msg::{self, HUB_ABI, HubInfo, hub_cap, status, ty};
    let port: hub_zigate::DynTransport = match src {
        Source::Serial(s) => Box::new(s.port()),
        Source::Tcp(t) => Box::new(t.port()),
    };
    let mut host = ZigateHost::new(
        port,
        hub_zigate::SystemClock::default(),
        HostConfig::default(),
    );
    let _ = host.discard();
    let version = host
        .call(
            ty::GET_VERSION,
            &[],
            Some(Expect {
                ty: ty::VERSION,
                key: Key::None,
            }),
        )
        .ok()
        .and_then(|a| a.rsp)
        .and_then(|f| Some(u32::from_be_bytes(f.data.get(..4)?.try_into().ok()?)));
    let info = host.hub_call(ty::HUB_INFO, msg::hub_info_request);
    let mut v = json!({
        "radio": radio,
        "backend": version.map(|_| "zigate"),
        "firmware": version.map(msg::version_string),
        "probes": [{"probe": "zigate", "error": version.is_none().then_some("no answer to 0x0010")}],
    });
    v["usable"] = false.into();
    match info.as_ref().map(|d| HubInfo::decode(d)) {
        Ok(Ok(i)) => {
            v["found"] = format!(
                "ZiGate {} with the Hub NCP ABI {}.{} (feature set {:08X}, RF module {})",
                v["firmware"].as_str().unwrap_or("?"),
                i.abi.0,
                i.abi.1,
                i.build_id,
                i.rf_module_name()
            )
            .into();
            v["ieee"] = format!("{:016x}", i.ieee).into();
            v["hub_abi"] = format!("{}.{}", i.abi.0, i.abi.1).into();
            v["rf_module"] = i.rf_module_name().into();
            v["max_asdu"] = i.max_asdu().into();
            let abi = i.abi.0 == HUB_ABI.0 && i.hub_caps & hub_cap::REQUIRED == hub_cap::REQUIRED;
            let rf_ok = rf_module.is_none_or(|m| m == i.rf_module_name());
            v["usable"] = (abi && rf_ok).into();
            if !abi {
                v["error"] = format!(
                    "Hub NCP ABI {}.{} (capabilities 0x{:X}) is not supported",
                    i.abi.0, i.abi.1, i.hub_caps
                )
                .into();
            } else if !rf_ok {
                v["error"] = format!(
                    "RF module {}, not {}",
                    i.rf_module_name(),
                    rf_module.unwrap_or_default()
                )
                .into();
            }
        }
        Ok(Err(e)) => v["error"] = format!("HUB_INFO: {e}").into(),
        // The command refused: a firmware without the Hub NCP ABI.
        Err(
            e @ HostError::Status {
                status: status::UNHANDLED_COMMAND | status::INCORRECT_PARAMETERS,
                ..
            },
        ) if version.is_some() => {
            v["found"] = "a stock ZiGate firmware without the Hub NCP ABI (not usable: flash the HUB_NCP=1 image)".into();
            v["error"] = format!("HUB_INFO: {e}").into();
        }
        // No answer is not a refusal: a busy or booting radio, a bad link.
        Err(e) if version.is_some() => {
            v["error"] = format!("HUB_INFO not answered ({e}) although 0x0010 was: not known what runs; run --probe again").into();
        }
        Err(e) => v["error"] = format!("HUB_INFO: {e}").into(),
    }
    v
}

/// Asks the radio which backend talks to it (the one that answered last
/// time first) and remembers the answer.
fn detect(src: &Source, cfg: &Config, data: &DataDir, rng: Rng) -> Detection {
    let last = hint(data);
    let d = select::detect(Setting::Auto, last, false, &mut prober(src, cfg, rng));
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
            "radio: nothing answered; starting the {} backend ({}). Check the device, --baud (a Z-Stack radio: \
             115200) and --flow, and that no other program uses the radio",
            d.backend.as_str(),
            d.why
        ),
    }
    d
}

/// The remote radio's link to the bridge at `addr`: `hub_link`'s, as on the
/// ESP hubs (reconnects with a growing delay after short connections,
/// keepalive, the busy-bridge warning), its host's addresses from the
/// system's resolver and, for a `.local` name it does not know, multicast
/// DNS (`hub_host::mdns`).
fn tcp_link(addr: &hub_link::TcpAddr) -> Result<TcpLink, String> {
    let cfg = TcpConfig {
        stack_size: LINK_STACK,
        ..TcpConfig::new(addr.clone())
    };
    TcpLink::start_with(cfg, Some(hub_host::mdns::resolver()))
        .map_err(|e| format!("tcp://{addr}: {e}"))
}

/// The radio of `cfg`, opened (a serial port) or its link started (TCP).
fn open(radio: &Radio, cfg: &Config) -> Result<Source, String> {
    match radio {
        Radio::Sim => Err("radio sim: not a radio to open".into()),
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
            let chunking = cfg.write_chunk.resolve(path);
            link.set_write_chunk(chunking.bytes);
            log::info!(
                "radio: {path} at {} Bd, flow {}, reset {}, {chunking}",
                cfg.baud,
                cfg.flow.as_str(),
                cfg.reset.as_str()
            );
            Ok(Source::Serial(link))
        }
        Radio::Tcp(addr) => {
            let link = tcp_link(addr)?;
            log::info!("radio: {} (remote radio)", link.url());
            if (cfg.backend == config::Backend::Auto || cfg.probe)
                && !link.wait_connected(Duration::from_secs(10))
            {
                log::warn!("radio: {} does not answer yet", link.url());
            }
            Ok(Source::Tcp(link))
        }
    }
}

/// `--probe`: asks the radio as `auto` does (EZSP, ZRHP, then Z-Stack;
/// nothing written, the hint file neither read nor written) and returns
/// what answered as JSON: `radio`, `backend` (null: nothing answered),
/// `found` (one line), `firmware`, `ieee` and the protocol's details
/// (Z-Stack: `version` with `SYS_VERSION`'s fields), `probes` (each with
/// its failure).
pub fn probe(cfg: &Config, rng: Rng) -> Result<J, String> {
    let radio = cfg.radio.as_ref().ok_or("no radio")?;
    let src = open(radio, cfg)?;
    #[cfg(feature = "zigate")]
    if cfg.backend == config::Backend::Zigate {
        let v = probe_zigate(&src, &radio.to_string(), cfg.probe_rf_module.as_deref());
        match &src {
            Source::Serial(s) => s.stop(),
            Source::Tcp(t) => t.shutdown(),
        }
        return Ok(v);
    }
    let (_, v) = hub_host::probe::report(&radio.to_string(), &mut prober(&src, cfg, rng));
    match &src {
        Source::Serial(s) => s.stop(),
        Source::Tcp(t) => t.shutdown(),
    }
    Ok(v)
}

/// Starts the radio's backend on `store` (the journal).
pub fn start(cfg: &Config, data: &DataDir, store: Store, rng: Rng) -> Result<Started, String> {
    let radio = cfg.radio.as_ref().ok_or("no radio")?;
    let src = match radio {
        #[cfg(feature = "sim")]
        Radio::Sim => return start_sim(cfg, store, rng),
        #[cfg(not(feature = "sim"))]
        Radio::Sim => return Err("radio sim: this build has no simulated radio".into()),
        r => open(r, cfg)?,
    };
    let detection = match cfg.backend {
        config::Backend::Auto => Some(detect(&src, cfg, data, rng.clone())),
        // An EmberZNet NCP starts from a hardware reset, as on its own
        // boards (the auto detection resets it before its probes; the ZRHP
        // host core resets a silent NCP itself and keeps a running one's
        // boot log; the ZNP host resets a stick through its transport).
        config::Backend::Ezsp => {
            prober(&src, cfg, rng.clone()).reset_to_app();
            None
        }
        _ => None,
    };
    let kind = match (cfg.backend, &detection) {
        (config::Backend::Zrhp, _) => BackendKind::Zrhp,
        (config::Backend::Ezsp, _) => BackendKind::Ezsp,
        (config::Backend::Znp, _) => BackendKind::Znp,
        #[cfg(feature = "zigate")]
        (config::Backend::Zigate, _) => BackendKind::Zigate,
        (_, Some(d)) => d.backend,
        (_, None) => BackendKind::Ezsp,
    };
    let mut info = Info::new(cfg, kind);
    info.detection = detection.as_ref().map(Detection::to_json);
    let mut zrhp = None;
    let backend = match (kind, src) {
        (BackendKind::Zrhp, Source::Serial(link)) => {
            let mut hc = HubConfig::default();
            hc.driver.host_name = host_name();
            hc.driver.lines = vec![zrhp_line(cfg)];
            let ctl: Option<Box<dyn NcpControl>> = match cfg.reset {
                Reset::DtrRts => Some(Box::new(link.port())),
                Reset::None => None,
            };
            let hub = Hub::start(hc, link.port(), link.port(), ctl, store, rng);
            info.serial = Some(link);
            zrhp = Some(hub.clone());
            Backend::zrhp(hub)
        }
        (BackendKind::Zrhp, Source::Tcp(link)) => {
            // As the ESP hubs' remote radio: a LAN path's retransmission
            // timeout, the watchdog held while the link is down, the
            // link's warnings fed by the ZRHP link's counters.
            let mut hc = HubConfig::default();
            hc.driver.host_name = host_name();
            hub_link::zrhp::driver(&mut hc.driver, remote_baud(cfg));
            hc.remote = Some(Arc::new(link.clone()));
            let hub = Hub::start(hc, link.port(), link.port(), None, store, rng);
            hub_link::zrhp::attach(&link, &hub);
            info.tcp = Some(link.clone());
            zrhp = Some(hub.clone());
            Backend::zrhp(hub).remote(link)
        }
        (BackendKind::Ezsp, src) => {
            let report = Arc::new(Mutex::new(LinkReport::default()));
            let mut opts = EzspOptions {
                link: Some(report.clone()),
                ..Default::default()
            };
            info.ezsp_link = Some(report.clone());
            match src {
                Source::Serial(link) => {
                    opts.baud = cfg.baud;
                    opts.flow_control = cfg.flow == Flow::RtsCts;
                    let b = Backend::ezsp(link.port(), SystemClock::default(), opts, store);
                    info.serial = Some(link);
                    b
                }
                Source::Tcp(link) => {
                    hub_link::ezsp::attach(&link, &report);
                    opts.baud = remote_baud(cfg).unwrap_or(0);
                    opts.remote = Some(Arc::new(link.clone()));
                    let b = Backend::ezsp(link.port(), SystemClock::default(), opts, store);
                    info.tcp = Some(link.clone());
                    b.remote(link)
                }
            }
        }
        (BackendKind::Znp, src) => {
            let report = Arc::new(Mutex::new(hub_znp::coord::LinkReport::default()));
            let mut opts = hub_znp::coord::ZnpOptions {
                link: Some(report.clone()),
                ..Default::default()
            };
            info.znp_link = Some(report.clone());
            match src {
                // Boxed ports: the backend's code once for both.
                Source::Serial(link) => {
                    opts.baud = cfg.baud;
                    opts.flow_control = cfg.flow == Flow::RtsCts;
                    let port: DynTransport =
                        Box::new(ZnpPort::new(link.port(), cfg.reset == Reset::DtrRts));
                    info.serial = Some(link);
                    Backend::znp(port, hub_znp::SystemClock::default(), opts, store)
                }
                // As the ESP hubs' remote radio: no reset line (the
                // watchdog's reset is SYS_RESET_REQ), the watchdog held
                // while the link is down, the NCP checked after each new
                // connection, the link's warnings fed by the MT counters.
                Source::Tcp(link) => {
                    hub_link::znp::attach(&link, &report);
                    opts.baud = remote_baud(cfg).unwrap_or(0);
                    opts.remote = Some(Arc::new(link.clone()));
                    let port: DynTransport = Box::new(link.port());
                    let b = Backend::znp(port, hub_znp::SystemClock::default(), opts, store);
                    info.tcp = Some(link.clone());
                    b.remote(link)
                }
            }
        }
        // A ZiGate with the Hub NCP ABI image: 115200 Bd, no reset line
        // (the backend's reset is 0x0011), over TCP as the ZNP radio.
        #[cfg(feature = "zigate")]
        (BackendKind::Zigate, src) => {
            let report = Arc::new(Mutex::new(hub_zigate::coord::LinkReport::default()));
            let mut opts = hub_zigate::coord::ZigateOptions {
                link: Some(report.clone()),
                ..Default::default()
            };
            info.zigate_link = Some(report.clone());
            match src {
                Source::Serial(link) => {
                    opts.baud = cfg.baud;
                    opts.flow_control = cfg.flow == Flow::RtsCts;
                    opts.remote = Some(Arc::new(ReopenedPort(link.clone())));
                    let port: hub_zigate::DynTransport = Box::new(link.port());
                    info.serial = Some(link);
                    Backend::zigate(port, hub_zigate::SystemClock::default(), opts, store)
                }
                Source::Tcp(link) => {
                    hub_link::zigate::attach(&link, &report);
                    opts.baud = remote_baud(cfg).unwrap_or(0);
                    opts.remote = Some(Arc::new(link.clone()));
                    let port: hub_zigate::DynTransport = Box::new(link.port());
                    let b = Backend::zigate(port, hub_zigate::SystemClock::default(), opts, store);
                    info.tcp = Some(link.clone());
                    b.remote(link)
                }
            }
        }
        // hub-coord's ZiGate kind from another crate of the build: the
        // configuration refuses it without this crate's feature.
        #[allow(unreachable_patterns)]
        (_, _) => return Err("backend zigate: this build has no ZiGate backend".into()),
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
/// with simulated devices), EZSP NCP (EmberZNet 7.4.5 with a network) or
/// Z-Stack NCP (a network running).
#[cfg(feature = "sim")]
fn start_sim(cfg: &Config, store: Store, rng: Rng) -> Result<Started, String> {
    use hub_host::{simdev, simdev_demo, simdev_z2m, simota};
    #[cfg(feature = "zigate")]
    if cfg.backend == config::Backend::Zigate {
        use hub_zigate::sim::{Sim, SimConfig};
        // The simulated radio runs the hub's network.
        let sc = SimConfig::default();
        let n = sc.network.unwrap_or_default();
        let mut store = store;
        let own = hub_coord::NetworkIdentity {
            ext_pan_id: n.ext_pan_id.to_le_bytes(),
            key_id: Some(hub_coord::NetworkIdentity::key_id_for(&n.key)),
            pan_id: n.pan_id,
            channel: n.channel,
            key_seq: n.key_seq,
            coordinator_ieee: sc.ieee.to_le_bytes(),
        };
        hub_app::NcpNvRecords::own_simulated(&mut store, BackendKind::Zigate, own)
            .map_err(|e| format!("store: {e}"))?;
        let (_sim, transport, clock) = Sim::new(sc);
        log::info!("radio: simulated ZiGate (Hub NCP ABI)");
        return Ok(Started {
            backend: Backend::zigate(
                transport,
                clock,
                hub_zigate::coord::ZigateOptions::default(),
                store,
            ),
            info: Info::new(cfg, BackendKind::Zigate),
            zrhp: None,
            sim: None,
        });
    }
    if cfg.backend == config::Backend::Znp {
        use hub_znp::sim::{Sim, SimConfig};
        let (sim, transport, clock) = Sim::new(SimConfig::default());
        // Virtual time follows real time (the app's ticks and timeouts are real).
        sim.set_pace(Some(1));
        if cfg.sim.devices {
            simdev::start_znp(&sim);
        }
        log::info!("radio: simulated Z-Stack NCP (ZNP)");
        return Ok(Started {
            backend: Backend::znp(
                transport,
                clock,
                hub_znp::coord::ZnpOptions::default(),
                store,
            ),
            info: Info::new(cfg, BackendKind::Znp),
            zrhp: None,
            sim: None,
        });
    }
    if cfg.backend == config::Backend::Ezsp {
        use hub_ezsp::sim::{Faults, Sim, SimConfig};
        let sc = SimConfig {
            ezsp_version: 13,
            stack_version: hub_ezsp::ezsp::StackVersion(0x7450),
            version_info: [0, 0, 7, 4, 5, 0, 0xAA],
            ..SimConfig::default()
        };
        // The simulated NCP runs the hub's network (a real radio's network
        // the records do not own stays down: docs/ezsp-backend.md "Stored
        // networks").
        let mut store = store;
        let n = &sc.network;
        let own = hub_coord::NetworkIdentity {
            ext_pan_id: n.extended_pan_id,
            key_id: None,
            pan_id: n.pan_id,
            channel: n.radio_channel,
            key_seq: 0,
            coordinator_ieee: sc.effective_eui64().0,
        };
        hub_app::NcpNvRecords::own_simulated(&mut store, BackendKind::Ezsp, own)
            .map_err(|e| format!("store: {e}"))?;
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
    if cfg.sim.demo {
        simdev_demo::start(&hub, &sim)?;
    } else if cfg.sim.z2m_devices || cfg.sim.ts011f {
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
