//! The daemon's configuration: defaults, a configuration file (TOML, or
//! JSON: the Home Assistant add-on's `/data/options.json`), environment
//! variables `ZRH_<KEY>` and command-line options `--<key>`, each later
//! source overriding the earlier ones. One flat set of keys for all four
//! (`docs/linux.md`); an empty value (or JSON `null`) leaves a key as it
//! was.

use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use hub_host::serial::{Flow, MAX_WRITE_CHUNK, WriteChunk};

/// The default configuration file, read when it exists.
pub const DEFAULT_FILE: &str = "/etc/zigbee-rs-hub/config.toml";
/// The default data directory.
pub const DEFAULT_DATA_DIR: &str = "/var/lib/zigbee-rs-hub";
/// The default HTTP port.
pub const DEFAULT_PORT: u16 = 8080;
/// How long a serial radio may stay lost before the daemon exits.
pub const DEFAULT_RADIO_LOSS_S: u64 = 60;
/// The Matter bridge's default UDP port.
pub const DEFAULT_MATTER_PORT: u16 = 5540;

pub const USAGE: &str = "\
usage: zigbee-rs-hub [OPTIONS]

The zigbee-rs hub (device engine, web UI, WebSocket API, MQTT bridge,
automations, catalog, backups) with its radio on a serial port or behind a
serial-over-TCP bridge. Every option is also a configuration file key
(--data-dir: data_dir) and an environment variable (ZRH_DATA_DIR).

  --config FILE        configuration file (TOML; .json: JSON), default
                       /etc/zigbee-rs-hub/config.toml when it exists
  --radio RADIO        the radio: a serial device (/dev/ttyUSB0,
                       /dev/serial/by-id/...), tcp://HOST[:PORT] (a
                       serial-over-TCP bridge, port 6638 by default), or sim
                       (a simulated radio)
  --backend B          auto (default: ask the radio), zrhp (zigbee-rs NCP),
                       ezsp (EmberZNet NCP: SONOFF ZBDongle-E, SLZB-06M/07),
                       znp (TI Z-Stack 3.x.0: SONOFF ZBDongle-P, SLZB-06/-06P7
                       or UZG-01 with Z-Stack; experimental), zigate (a
                       ZiGate, NXP JN5169, with the Hub NCP ABI firmware
                       image; experimental; never asked by auto)
  --baud N             serial rate (default 115200)
  --flow F             none (default), rtscts, xonxoff (EZSP only)
  --write-chunk N      bytes of a frame written at once to a serial radio:
                       auto (default: 64 on a SEGGER J-Link VCOM, as the
                       nRF52840 DK's, else whole frames), 0 (whole frames)
                       to 4096
  --reset R            none (default), dtr-rts: reset the radio through DTR
                       and RTS at start and when it is silent (the
                       auto-reset circuit of the SONOFF ZBDongle-E/-P and
                       ESP boards; znp: RTS to RESET, DTR released; not
                       with rtscts)
  --serial-reopen B    open a serial radio that failed (unplugged) again
                       (default true); false: exit at once instead
  --exit-on-radio-loss S
                       exit (status 1) when a serial radio stays lost for S
                       seconds (default 60; 0: never), so that systemd,
                       Docker or the Supervisor start the daemon again
  --data-dir DIR       data directory (default /var/lib/zigbee-rs-hub)
  --listen ADDR        HTTP bind address, HOST or HOST:PORT (default 0.0.0.0)
  --port N             HTTP port (default 8080): web UI on /, API on /api
  --token T            the API token (default: generated once, kept in the
                       data directory; then the web UI can rotate it)
  --name NAME          the hub's name (auth_ok, hub/info)
  --log-level L        error, warn, info (default), debug, trace; -v, -vv
  --ota-store-mb N     Zigbee device OTA image store in MiB (default 4; 0:
                       streamed images only)
  --wifi-channel N     a Wi-Fi channel nearby (1-14) the energy scan's
                       channel advice avoids
  --trusted-proxy IP   Home Assistant ingress proxy whose WebSocket
                       connections need no token (the add-on: 172.30.32.2)
  --ha-discovery B     announce the hub to Home Assistant (add-on only;
                       default true)
  --catalog-key HEX    an extra trusted catalog signing key (Ed25519, hex)
  --matter B           the Matter bridge (default true in builds with it):
                       the hub's devices in Matter controllers; false: no
                       Matter at all
  --matter-port N      the Matter bridge's UDP port (default 5540)
  --matter-interface IF
                       the interface Matter runs on (default: the host's
                       best LAN interface)
updates and downloads (docs/linux.md):
  --updates-preset P   default, or small-flash (every automatic download off:
                       catalog_updates false, ota_images stream, ncp_updates
                       manual); the keys below override it
  --catalog-updates B  automatic catalog updates (default true; by hand they
                       stay possible)
  --ota-images M       store (default: uploaded device images kept in
                       ota.bin), stream (none kept: Home Assistant serves
                       them) or off (no device OTA)
  --ncp-updates M      online (default), manual (uploads only) or off
  --self-update B      the hub replaces its own binary (default false; not
                       in a container or for a packaged binary)
  --self-update-unsigned B
                       also take an upload without its release statement
  --self-update-stage-dir DIR
                       where a new binary waits for the restart when the
                       binary's file system has no room for two (default /tmp)
  --space-reserve-kib N
                       free space kept on the data directory's (and the
                       binary's) file system: N KiB (default 1024) or
  --space-reserve-percent N
                       N % of it (default 5, at most 64 MiB), the larger
  --check-config       print the configuration and exit
  --probe              ask the radio what it runs (EZSP, ZRHP, then Z-Stack,
                       as auto; nothing written), print it as JSON (backend,
                       firmware, version, IEEE, the probes) and exit; status
                       1 when nothing answered; with --backend zigate
                       status 0 only for the Hub NCP ABI image
  --probe-rf-module M  with --probe --backend zigate: status 0 only when
                       the image reports RF module variant M as well
                       (e.g. JN5169_M00_ETSI, ZHWG11LM_SKY66112)
  --version, --help
simulated radio (--radio sim):
  --sim-devices        two plugs and a temperature sensor
  --sim-z2m-devices    a sensor, a light, a plug and a remote (ZRHP)
  --sim-ts011f         --sim-z2m-devices and a Tuya TS011F plug (ZRHP)
  --sim-demo           ten devices of a demo home, instead of the above (ZRHP)
  --sim-ota            a device with an OTA client (ZRHP)
";

/// Where the radio is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Radio {
    /// A local serial port.
    Serial(String),
    /// A serial-over-TCP bridge (`hub_link`, as the ESP hubs' remote radio).
    Tcp(hub_link::TcpAddr),
    /// The simulated NCP.
    Sim,
}

impl Radio {
    /// `/dev/…` (any path), `tcp://host[:port]` (`hub_link::Radio`'s form:
    /// port 6638 by default, an IPv6 address in brackets), or `sim`.
    pub fn parse(s: &str) -> Result<Radio, String> {
        let s = s.trim();
        if s.eq_ignore_ascii_case("sim") {
            return Ok(Radio::Sim);
        }
        if s.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("tcp://")) {
            return match hub_link::Radio::parse(s)? {
                hub_link::Radio::Tcp(a) => Ok(Radio::Tcp(a)),
                hub_link::Radio::Local => Err(format!("radio {s:?}: tcp://HOST[:PORT]")),
            };
        }
        if s.contains("://") {
            return Err(format!(
                "radio {s:?}: a serial device path, tcp://HOST[:PORT] or sim"
            ));
        }
        if s.is_empty() {
            return Err("radio: empty".into());
        }
        Ok(Radio::Serial(s.to_string()))
    }
}

impl fmt::Display for Radio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Radio::Serial(p) => f.write_str(p),
            Radio::Tcp(a) => write!(f, "tcp://{a}"),
            Radio::Sim => f.write_str("sim"),
        }
    }
}

/// The coordinator backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Backend {
    /// Ask the radio (EZSP, ZRHP, then Z-Stack; the one that answered last
    /// time first).
    #[default]
    Auto,
    /// The zigbee-rs NCP (ZRHP).
    Zrhp,
    /// An EmberZNet NCP (EZSP).
    Ezsp,
    /// A TI Z-Stack 3.x.0 coordinator (ZNP), on a serial port or behind a
    /// TCP bridge.
    Znp,
    /// A ZiGate (NXP JN5169) with the Hub NCP ABI image, on a serial port
    /// or behind a TCP bridge (builds with the `zigate` feature). Never
    /// probed by `auto`.
    Zigate,
}

impl Backend {
    pub fn parse(s: &str) -> Option<Backend> {
        match s.to_ascii_lowercase().as_str() {
            "auto" => Some(Backend::Auto),
            "zrhp" | "zigbee-rs" => Some(Backend::Zrhp),
            "ezsp" | "ember" => Some(Backend::Ezsp),
            "znp" | "zstack" | "z-stack" => Some(Backend::Znp),
            "zigate" => Some(Backend::Zigate),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Backend::Auto => "auto",
            Backend::Zrhp => "zrhp",
            Backend::Ezsp => "ezsp",
            Backend::Znp => "znp",
            Backend::Zigate => "zigate",
        }
    }
}

/// The radio's reset line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reset {
    /// None (a software reset only).
    #[default]
    None,
    /// DTR/RTS auto-reset circuit (`hub_host::serial::BridgeLines`).
    DtrRts,
}

impl Reset {
    pub fn parse(s: &str) -> Option<Reset> {
        match s.to_ascii_lowercase().as_str() {
            "none" | "off" => Some(Reset::None),
            "dtr-rts" | "dtr/rts" | "rts-dtr" | "sonoff" | "esp" => Some(Reset::DtrRts),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Reset::None => "none",
            Reset::DtrRts => "dtr-rts",
        }
    }
}

/// The simulated radio's devices (command line only).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SimOptions {
    pub devices: bool,
    pub z2m_devices: bool,
    pub ts011f: bool,
    pub demo: bool,
    pub ota: bool,
}

impl SimOptions {
    fn any(&self) -> bool {
        self.devices || self.z2m_devices || self.ts011f || self.demo || self.ota
    }
}

/// The configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// The configuration file read, if any.
    pub file: Option<PathBuf>,
    pub data_dir: PathBuf,
    /// Bind address (host).
    pub listen: String,
    pub port: u16,
    pub radio: Option<Radio>,
    pub backend: Backend,
    pub baud: u32,
    /// `baud` was set (a remote radio's link is paced by it only then).
    pub baud_set: bool,
    pub flow: Flow,
    /// Bytes of a frame per write to a serial radio.
    pub write_chunk: WriteChunk,
    pub reset: Reset,
    /// Open a lost serial port again.
    pub serial_reopen: bool,
    /// Exit when a serial port stays lost this long (`None`: never).
    pub exit_on_radio_loss: Option<std::time::Duration>,
    pub token: Option<String>,
    pub name: Option<String>,
    pub log_level: log::LevelFilter,
    pub ota_store_mb: u32,
    pub wifi_channel: Option<u8>,
    pub trusted_proxy: Option<IpAddr>,
    pub ha_discovery: bool,
    pub catalog_key: Option<[u8; 32]>,
    /// The Matter bridge (builds with `matter`).
    pub matter: bool,
    pub matter_port: u16,
    pub matter_interface: Option<String>,
    /// What the hub downloads and updates on its own, as configured.
    pub updates: crate::updates::Configured,
    /// The hub's own update.
    pub self_update: crate::selfupdate::Settings,
    /// Free space kept on the file systems the hub writes to.
    pub space_reserve: crate::space::Reserve,
    pub sim: SimOptions,
    /// `--check-config`.
    pub check: bool,
    /// `--probe`.
    pub probe: bool,
    /// `--probe-rf-module`: the RF module variant a ZiGate must report for
    /// `--probe` to succeed.
    pub probe_rf_module: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            file: None,
            data_dir: DEFAULT_DATA_DIR.into(),
            listen: "0.0.0.0".into(),
            port: DEFAULT_PORT,
            radio: None,
            backend: Backend::Auto,
            baud: 115_200,
            baud_set: false,
            flow: Flow::None,
            write_chunk: WriteChunk::Auto,
            reset: Reset::None,
            serial_reopen: true,
            exit_on_radio_loss: Some(std::time::Duration::from_secs(DEFAULT_RADIO_LOSS_S)),
            token: None,
            name: None,
            log_level: log::LevelFilter::Info,
            ota_store_mb: 4,
            wifi_channel: None,
            trusted_proxy: None,
            ha_discovery: true,
            catalog_key: None,
            matter: cfg!(feature = "matter"),
            matter_port: DEFAULT_MATTER_PORT,
            matter_interface: None,
            updates: Default::default(),
            self_update: Default::default(),
            space_reserve: Default::default(),
            sim: SimOptions::default(),
            check: false,
            probe: false,
            probe_rf_module: None,
        }
    }
}

/// What `--help` and `--version` ask for instead of running.
#[derive(Debug, PartialEq, Eq)]
pub enum Early {
    Help,
    Version,
}

/// Keys of the file, the environment and the command line.
const KEYS: &[&str] = &[
    "data_dir",
    "listen",
    "port",
    "radio",
    "serial_port",
    "backend",
    "baud",
    "flow",
    "write_chunk",
    "reset",
    "serial_reopen",
    "exit_on_radio_loss",
    "token",
    "name",
    "log_level",
    "ota_store_mb",
    "wifi_channel",
    "trusted_proxy",
    "ha_discovery",
    "catalog_key",
    "matter",
    "matter_port",
    "matter_interface",
    "updates_preset",
    "catalog_updates",
    "ota_images",
    "ncp_updates",
    "self_update",
    "self_update_unsigned",
    "self_update_stage_dir",
    "space_reserve_kib",
    "space_reserve_percent",
];

/// A value read from a source, with where it came from (for errors).
struct Setting {
    key: String,
    value: String,
    from: String,
}

fn boolean(s: &str) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    // By bytes: a digit pair of a string with other characters may not
    // fall on character boundaries.
    let s = s.trim().as_bytes();
    if s.len() != 64 {
        return None;
    }
    let digit = |b: u8| char::from(b).to_digit(16);
    let mut out = [0u8; 32];
    for (o, p) in out.iter_mut().zip(s.chunks(2)) {
        *o = (digit(p[0])? << 4 | digit(p[1])?) as u8;
    }
    Some(out)
}

/// Settings of a configuration file's text.
fn file_settings(path: &Path, text: &str) -> Result<Vec<Setting>, String> {
    let from = path.display().to_string();
    let json = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));
    let mut out = Vec::new();
    let mut push = |key: &str, value: Option<String>| {
        if let Some(value) = value {
            out.push(Setting {
                key: key.to_string(),
                value,
                from: from.clone(),
            });
        }
    };
    if json {
        let v: serde_json::Value =
            serde_json::from_str(text).map_err(|e| format!("{from}: {e}"))?;
        let obj = v
            .as_object()
            .ok_or_else(|| format!("{from}: not a JSON object"))?;
        for (k, v) in obj {
            let s = match v {
                serde_json::Value::Null => None,
                serde_json::Value::String(s) => Some(s.clone()),
                serde_json::Value::Bool(b) => Some(b.to_string()),
                serde_json::Value::Number(n) => Some(n.to_string()),
                _ => return Err(format!("{from}: {k}: a string, number or boolean")),
            };
            push(k, s);
        }
    } else {
        let t: toml::Table = text
            .parse()
            .map_err(|e: toml::de::Error| format!("{from}: {}", e.message()))?;
        for (k, v) in &t {
            let s = match v {
                toml::Value::String(s) => s.clone(),
                toml::Value::Integer(i) => i.to_string(),
                toml::Value::Boolean(b) => b.to_string(),
                toml::Value::Float(f) => f.to_string(),
                _ => return Err(format!("{from}: {k}: a string, number or boolean")),
            };
            push(k, Some(s));
        }
    }
    Ok(out)
}

/// Settings of the environment (`ZRH_<KEY>`).
fn env_settings(env: &[(String, String)]) -> Vec<Setting> {
    let mut out = Vec::new();
    for key in KEYS {
        let name = format!("ZRH_{}", key.to_ascii_uppercase());
        if let Some((_, v)) = env.iter().find(|(k, _)| *k == name) {
            out.push(Setting {
                key: key.to_string(),
                value: v.clone(),
                from: name,
            });
        }
    }
    out
}

/// What the command line gives: settings, flags, the configuration file.
#[derive(Default)]
struct Cli {
    settings: Vec<Setting>,
    file: Option<String>,
    sim: SimOptions,
    check: bool,
    probe: bool,
    probe_rf_module: Option<String>,
    early: Option<Early>,
}

fn cli(args: &[String]) -> Result<Cli, String> {
    let mut c = Cli::default();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        let (name, inline) = match a.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        let flag = |c: &mut Cli| -> Result<(), String> {
            match name {
                "-h" | "--help" => c.early = Some(Early::Help),
                "-V" | "--version" => c.early = Some(Early::Version),
                "--check-config" => c.check = true,
                "--probe" => c.probe = true,
                "--sim-devices" => c.sim.devices = true,
                "--sim-z2m-devices" => c.sim.z2m_devices = true,
                "--sim-ts011f" => c.sim.ts011f = true,
                "--sim-demo" => c.sim.demo = true,
                "--sim-ota" => c.sim.ota = true,
                "-v" => c.settings.push(Setting {
                    key: "log_level".into(),
                    value: "debug".into(),
                    from: "-v".into(),
                }),
                "-vv" => c.settings.push(Setting {
                    key: "log_level".into(),
                    value: "trace".into(),
                    from: "-vv".into(),
                }),
                _ => return Err(format!("unknown option {a}\n\n{USAGE}")),
            }
            Ok(())
        };
        if name == "--probe-rf-module" {
            let v = match inline {
                Some(v) => v,
                None => {
                    i += 1;
                    args.get(i - 1).ok_or("--probe-rf-module: a value")?.clone()
                }
            };
            c.probe_rf_module = Some(v);
            continue;
        }
        let key = name.strip_prefix("--").map(|k| k.replace('-', "_"));
        match key {
            Some(k) if k == "config" || KEYS.contains(&k.as_str()) => {
                let value = match inline {
                    Some(v) => v,
                    None => {
                        let v = args
                            .get(i)
                            .ok_or_else(|| format!("{name}: a value"))?
                            .clone();
                        i += 1;
                        v
                    }
                };
                if k == "config" {
                    c.file = Some(value);
                } else {
                    c.settings.push(Setting {
                        key: k,
                        value,
                        from: name.to_string(),
                    });
                }
            }
            _ if inline.is_none() => flag(&mut c)?,
            _ => return Err(format!("unknown option {a}\n\n{USAGE}")),
        }
    }
    Ok(c)
}

impl Config {
    /// The configuration of `args` (without the program name) and `env`;
    /// `read` reads a configuration file (`None`: it does not exist).
    pub fn load(
        args: &[String],
        env: &[(String, String)],
        read: impl Fn(&Path) -> Result<Option<String>, String>,
    ) -> Result<Result<Config, Early>, String> {
        let cli = cli(args)?;
        if let Some(e) = cli.early {
            return Ok(Err(e));
        }
        let env_file = env
            .iter()
            .find(|(k, _)| k == "ZRH_CONFIG")
            .map(|(_, v)| v.clone())
            .filter(|v| !v.is_empty());
        let (path, required) = match cli.file.or(env_file) {
            Some(p) => (PathBuf::from(p), true),
            None => (PathBuf::from(DEFAULT_FILE), false),
        };
        let mut cfg = Config::default();
        let mut settings = Vec::new();
        match read(&path)? {
            Some(text) => {
                settings.extend(file_settings(&path, &text)?);
                cfg.file = Some(path);
            }
            None if required => return Err(format!("{}: no such file", path.display())),
            None => {}
        }
        settings.extend(env_settings(env));
        settings.extend(cli.settings);
        let mut serial_port = None;
        let mut preset = None;
        for s in &settings {
            if s.key == "updates_preset" && !s.value.trim().is_empty() {
                preset = Some(
                    crate::updates::Policy::preset(s.value.trim()).ok_or_else(|| {
                        format!("{}: updates_preset: default or small-flash", s.from)
                    })?,
                );
                continue;
            }
            cfg.set(s, &mut serial_port)
                .map_err(|e| format!("{}: {e}", s.from))?;
        }
        if cfg.radio.is_none() {
            cfg.radio = serial_port;
        }
        // The preset fills what no key set.
        if let Some(p) = preset {
            let u = &mut cfg.updates;
            u.catalog = u.catalog.or(Some(p.catalog));
            u.ota = u.ota.or(Some(p.ota));
            u.ncp = u.ncp.or(Some(p.ncp));
        }
        cfg.sim = cli.sim;
        cfg.check = cli.check;
        cfg.probe = cli.probe;
        cfg.probe_rf_module = cli.probe_rf_module;
        cfg.validate()?;
        Ok(Ok(cfg))
    }

    fn set(&mut self, s: &Setting, serial_port: &mut Option<Radio>) -> Result<(), String> {
        let v = s.value.trim();
        if v.is_empty() {
            return Ok(());
        }
        let bad = |what: &str| format!("{}: {what}, not {v:?}", s.key);
        match s.key.as_str() {
            "data_dir" => self.data_dir = v.into(),
            "listen" => {
                // HOST, HOST:PORT, [IPv6] or [IPv6]:PORT.
                let (host, port) = match v.rsplit_once(':') {
                    Some((h, p)) if !h.is_empty() && (h.ends_with(']') || !h.contains(':')) => {
                        (h, Some(p))
                    }
                    _ => (v, None),
                };
                if let Some(p) = port {
                    self.port = p
                        .parse()
                        .ok()
                        .filter(|p| *p != 0)
                        .ok_or_else(|| bad("a port 1-65535"))?;
                }
                self.listen = host
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .to_string();
            }
            "port" => {
                self.port = v
                    .parse()
                    .ok()
                    .filter(|p| *p != 0)
                    .ok_or_else(|| bad("a port 1-65535"))?
            }
            "radio" => self.radio = Some(Radio::parse(v)?),
            "serial_port" => *serial_port = Some(Radio::parse(v)?),
            "backend" => {
                self.backend =
                    Backend::parse(v).ok_or_else(|| bad("auto, zrhp, ezsp, znp or zigate"))?
            }
            "baud" => {
                self.baud = v
                    .parse()
                    .ok()
                    .filter(|b| *b >= 1200)
                    .ok_or_else(|| bad("a serial rate such as 115200"))?;
                self.baud_set = true;
            }
            "flow" => self.flow = Flow::parse(v).ok_or_else(|| bad("none, rtscts or xonxoff"))?,
            "write_chunk" => {
                self.write_chunk = WriteChunk::parse(v)
                    .ok_or_else(|| bad(&format!("auto, or 0 to {MAX_WRITE_CHUNK} bytes")))?
            }
            "reset" => self.reset = Reset::parse(v).ok_or_else(|| bad("none or dtr-rts"))?,
            "serial_reopen" => {
                self.serial_reopen = boolean(v).ok_or_else(|| bad("true or false"))?
            }
            "exit_on_radio_loss" => {
                // Seconds; true: the default, false: never.
                let secs = match v.to_ascii_lowercase().as_str() {
                    "true" | "yes" | "on" => DEFAULT_RADIO_LOSS_S,
                    "false" | "no" | "off" | "never" => 0,
                    s => s
                        .parse::<u64>()
                        .ok()
                        .filter(|s| *s <= 86_400)
                        .ok_or_else(|| bad("seconds (0: never), true or false"))?,
                };
                self.exit_on_radio_loss = (secs > 0).then(|| std::time::Duration::from_secs(secs));
            }
            "token" => {
                if v.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    return Err("token: no spaces".into());
                }
                self.token = Some(v.to_string());
            }
            "name" => self.name = Some(v.to_string()),
            "log_level" => {
                self.log_level = v
                    .parse()
                    .map_err(|_| bad("error, warn, info, debug or trace"))?
            }
            "ota_store_mb" => {
                self.ota_store_mb = v
                    .parse()
                    .ok()
                    .filter(|m| *m <= 64)
                    .ok_or_else(|| bad("0 to 64"))?
            }
            "wifi_channel" => {
                self.wifi_channel = Some(
                    v.parse()
                        .ok()
                        .filter(|c| (1..=14).contains(c))
                        .ok_or_else(|| bad("1 to 14"))?,
                )
            }
            "trusted_proxy" => {
                self.trusted_proxy = Some(v.parse().map_err(|_| bad("an IP address"))?)
            }
            "ha_discovery" => self.ha_discovery = boolean(v).ok_or_else(|| bad("true or false"))?,
            "catalog_key" => {
                self.catalog_key = Some(unhex32(v).ok_or_else(|| bad("64 hex digits"))?)
            }
            "matter" => {
                // A build without the bridge (MIPS) has it off either way.
                self.matter =
                    boolean(v).ok_or_else(|| bad("true or false"))? && cfg!(feature = "matter");
            }
            "matter_port" => {
                self.matter_port = v
                    .parse()
                    .ok()
                    .filter(|p| *p != 0)
                    .ok_or_else(|| bad("a port 1-65535"))?
            }
            "matter_interface" => {
                if v.len() > 15 || v.contains(['/', ' ']) {
                    return Err(bad("an interface name (eth0)"));
                }
                self.matter_interface = Some(v.to_string());
            }
            "catalog_updates" => {
                self.updates.catalog = Some(boolean(v).ok_or_else(|| bad("true or false"))?)
            }
            "ota_images" => {
                self.updates.ota =
                    Some(crate::updates::Ota::parse(v).ok_or_else(|| bad("store, stream or off"))?)
            }
            "ncp_updates" => {
                self.updates.ncp = Some(
                    crate::updates::Ncp::parse(v).ok_or_else(|| bad("online, manual or off"))?,
                )
            }
            "self_update" => {
                self.self_update.enabled = boolean(v).ok_or_else(|| bad("true or false"))?
            }
            "self_update_unsigned" => {
                self.self_update.unsigned = boolean(v).ok_or_else(|| bad("true or false"))?
            }
            "self_update_stage_dir" => self.self_update.stage_dir = v.into(),
            "space_reserve_kib" => {
                self.space_reserve.kib = v
                    .parse()
                    .ok()
                    .filter(|k| *k <= 1 << 30)
                    .ok_or_else(|| bad("KiB"))?
            }
            "space_reserve_percent" => {
                self.space_reserve.percent = v
                    .parse()
                    .ok()
                    .filter(|p| *p <= 50)
                    .ok_or_else(|| bad("0 to 50"))?
            }
            other => return Err(format!("unknown key {other:?} (keys: {})", KEYS.join(", "))),
        }
        Ok(())
    }

    fn validate(&mut self) -> Result<(), String> {
        let Some(radio) = &self.radio else {
            return Err("no radio: --radio /dev/ttyUSB0 (a serial device), --radio tcp://HOST:PORT or --radio sim \
                        (or radio = \"…\" in the configuration file, ZRH_RADIO)"
                .into());
        };
        if self.flow == Flow::XonXoff
            && matches!(self.backend, Backend::Zrhp | Backend::Znp | Backend::Zigate)
        {
            return Err("flow xonxoff: EZSP only (ZRHP, ZNP and ZiGate frames are binary)".into());
        }
        if self.backend == Backend::Zigate {
            if !cfg!(feature = "zigate") {
                return Err("backend zigate: this build has no ZiGate backend".into());
            }
            if self.reset != Reset::None {
                return Err(
                    "reset dtr-rts: not with zigate (the backend resets the radio with 0x0011)"
                        .into(),
                );
            }
        }
        if self.reset == Reset::DtrRts && self.flow == Flow::RtsCts {
            return Err("reset dtr-rts needs RTS: not with flow rtscts".into());
        }
        if self.probe_rf_module.is_some() && (!self.probe || self.backend != Backend::Zigate) {
            return Err("--probe-rf-module: with --probe --backend zigate".into());
        }
        match radio {
            Radio::Sim if self.probe => {
                return Err("--probe: a serial or a TCP radio".into());
            }
            Radio::Sim if !cfg!(feature = "sim") => {
                return Err("radio sim: this build has no simulated radio".into());
            }
            Radio::Sim if self.backend == Backend::Auto => self.backend = Backend::Zrhp,
            Radio::Sim => {}
            Radio::Tcp(_) if self.reset != Reset::None => {
                return Err("reset: no reset lines to a remote radio".into());
            }
            _ if self.sim.any() => return Err("--sim-…: with --radio sim only".into()),
            _ => {}
        }
        if matches!(self.backend, Backend::Ezsp | Backend::Znp | Backend::Zigate)
            && (self.sim.z2m_devices || self.sim.ts011f || self.sim.demo || self.sim.ota)
        {
            return Err(
                "--sim-z2m-devices, --sim-ts011f, --sim-demo and --sim-ota: the ZRHP simulator only"
                    .into(),
            );
        }
        Ok(())
    }

    /// The HTTP bind address.
    pub fn bind_addr(&self) -> String {
        self.bind_addr_on(self.port)
    }

    /// The bind address `listen` with `port`.
    pub fn bind_addr_on(&self, port: u16) -> String {
        if self.listen.contains(':') {
            format!("[{}]:{port}", self.listen)
        } else {
            format!("{}:{port}", self.listen)
        }
    }

    /// The configuration as `--check-config` prints it (no token); `auto`
    /// with what it picks for a serial radio.
    pub fn describe(&self) -> String {
        let radio = self.radio.as_ref().map_or("-".into(), Radio::to_string);
        let write_chunk = match (&self.radio, self.write_chunk) {
            (Some(Radio::Serial(path)), WriteChunk::Auto) => match WriteChunk::Auto.resolve(path) {
                c if c.bytes == 0 => "auto (whole frames)".to_string(),
                c => format!("auto ({} B: SEGGER J-Link VCOM)", c.bytes),
            },
            (_, w) => w.to_string(),
        };
        format!(
            "config file: {}\ndata_dir: {}\nlisten: {}\nradio: {radio}\nbackend: {}\nbaud: {}\nflow: {}\nwrite_chunk: {write_chunk}\nreset: {}\nserial_reopen: {}\nexit_on_radio_loss: {}\ntoken: {}\nlog_level: {}\nota_store_mb: {}\ntrusted_proxy: {}\nha_discovery: {}\nmatter: {}\ncatalog_updates: {}\nota_images: {}\nncp_updates: {}\nself_update: {}\nspace_reserve: {} KiB or {} %\n",
            self.file
                .as_ref()
                .map_or("none".into(), |p| p.display().to_string()),
            self.data_dir.display(),
            self.bind_addr(),
            self.backend.as_str(),
            self.baud,
            self.flow.as_str(),
            self.reset.as_str(),
            self.serial_reopen,
            self.exit_on_radio_loss
                .map_or("never".into(), |d| format!("{} s", d.as_secs())),
            if self.token.is_some() {
                "configured"
            } else {
                "data directory"
            },
            self.log_level,
            self.ota_store_mb,
            self.trusted_proxy.map_or("none".into(), |p| p.to_string()),
            self.ha_discovery,
            match (self.matter, &self.matter_interface) {
                _ if !cfg!(feature = "matter") => "off (not in this build)".to_string(),
                (false, _) => "off".to_string(),
                (true, i) => format!(
                    "UDP {}, interface {}",
                    self.matter_port,
                    i.as_deref().unwrap_or("auto")
                ),
            },
            fixed(self.updates.catalog.map(|c| c.to_string())),
            fixed(self.updates.ota.map(|o| o.as_str().to_string())),
            fixed(self.updates.ncp.map(|n| n.as_str().to_string())),
            self.self_update.enabled,
            self.space_reserve.kib,
            self.space_reserve.percent,
        )
    }
}

/// A setting the API may change when the configuration does not set it.
fn fixed(v: Option<String>) -> String {
    v.unwrap_or_else(|| "not set (the web UI's setting, else the default)".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn tcp(host: &str, port: u16) -> Radio {
        Radio::Tcp(hub_link::TcpAddr {
            host: host.into(),
            port,
        })
    }

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    fn load(a: &str, env: &[(&str, &str)], file: Option<(&str, &str)>) -> Result<Config, String> {
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let read = |p: &Path| -> Result<Option<String>, String> {
            Ok(file
                .filter(|(name, _)| p == Path::new(name))
                .map(|(_, t)| t.to_string()))
        };
        Config::load(&args(a), &env, read).map(|r| r.expect("not --help"))
    }

    #[test]
    fn command_line_over_environment_over_file() {
        let toml = "radio = \"/dev/ttyUSB0\"\nbaud = 230400\nport = 9000\nflow = \"rtscts\"\n";
        let c = load(
            "--port 9100",
            &[("ZRH_CONFIG", "/etc/z.toml"), ("ZRH_BAUD", "460800")],
            Some(("/etc/z.toml", toml)),
        )
        .unwrap();
        assert_eq!(c.radio, Some(Radio::Serial("/dev/ttyUSB0".into())));
        assert_eq!((c.baud, c.port, c.flow), (460_800, 9100, Flow::RtsCts));
        assert_eq!(c.file.as_deref(), Some(Path::new("/etc/z.toml")));
        // The default file is optional, a named one is not.
        assert!(load("--radio sim", &[], None).unwrap().file.is_none());
        assert!(
            load("--config /nope.toml --radio sim", &[], None)
                .unwrap_err()
                .contains("no such file")
        );
    }

    #[test]
    fn add_on_options_json() {
        // Empty and null options leave the defaults; serial_port fills an
        // empty radio.
        let json = r#"{"radio": "", "serial_port": "/dev/serial/by-id/usb-ITead_Sonoff-if00", "backend": "ezsp",
                       "flow": "xonxoff", "baud": 115200, "token": null, "log_level": "debug", "trusted_proxy": "172.30.32.2"}"#;
        let c = load(
            "--config /data/options.json --data-dir /data",
            &[],
            Some(("/data/options.json", json)),
        )
        .unwrap();
        assert_eq!(
            c.radio,
            Some(Radio::Serial(
                "/dev/serial/by-id/usb-ITead_Sonoff-if00".into()
            ))
        );
        assert_eq!(
            (c.backend, c.flow, c.token.as_deref()),
            (Backend::Ezsp, Flow::XonXoff, None)
        );
        assert_eq!(c.trusted_proxy, Some("172.30.32.2".parse().unwrap()));
        assert_eq!(c.data_dir, Path::new("/data"));
        let both = r#"{"radio": "tcp://192.168.1.30", "serial_port": "/dev/ttyUSB0"}"#;
        let c = load("--config /o.json", &[], Some(("/o.json", both))).unwrap();
        assert_eq!(c.radio, Some(tcp("192.168.1.30", 6638)));
        assert!(
            load(
                "--config /o.json",
                &[],
                Some(("/o.json", r#"{"radio": "sim", "colour": "red"}"#))
            )
            .unwrap_err()
            .contains("unknown key")
        );
    }

    #[test]
    fn matter_keys() {
        let c = load("--radio sim", &[], None).unwrap();
        assert_eq!(
            (c.matter, c.matter_port, c.matter_interface.as_deref()),
            (cfg!(feature = "matter"), 5540, None)
        );
        let json =
            r#"{"radio": "sim", "matter": false, "matter_port": 5541, "matter_interface": "eth0"}"#;
        let c = load("--config /o.json", &[], Some(("/o.json", json))).unwrap();
        assert_eq!(
            (c.matter, c.matter_port, c.matter_interface.as_deref()),
            (false, 5541, Some("eth0"))
        );
        assert!(c.describe().contains("matter: off"));
        let c = load(
            "--radio sim --matter true",
            &[("ZRH_MATTER_PORT", "5550")],
            None,
        )
        .unwrap();
        assert_eq!((c.matter, c.matter_port), (cfg!(feature = "matter"), 5550));
        assert!(load("--radio sim --matter-port 0", &[], None).is_err());
        assert!(load("--radio sim --matter-interface ../eth0", &[], None).is_err());
        assert!(load("--radio sim --matter maybe", &[], None).is_err());
    }

    #[test]
    fn radios_and_listen_addresses() {
        assert_eq!(
            Radio::parse("tcp://slzb-06.local:6638"),
            Ok(tcp("slzb-06.local", 6638))
        );
        assert_eq!(Radio::parse("TCP://[fd00::5]"), Ok(tcp("fd00::5", 6638)));
        assert!(Radio::parse("tcp://fd00::5").is_err());
        assert!(Radio::parse("tcp://host:0").is_err());
        assert!(Radio::parse("socket://host:6638").is_err());
        let c = load("--radio sim --listen 127.0.0.1:8099", &[], None).unwrap();
        assert_eq!(c.bind_addr(), "127.0.0.1:8099");
        let c = load("--radio sim --listen [::1]:8099", &[], None).unwrap();
        assert_eq!(c.bind_addr(), "[::1]:8099");
        let c = load("--radio=sim --listen=:: --port=81", &[], None).unwrap();
        assert_eq!(c.bind_addr(), "[::]:81");
    }

    #[test]
    fn a_lost_serial_radio() {
        let c = load("--radio /dev/ttyUSB0", &[], None).unwrap();
        assert!(c.serial_reopen);
        assert_eq!(c.exit_on_radio_loss, Some(Duration::from_secs(60)));
        let c = load(
            "--radio /dev/ttyUSB0 --serial-reopen false --exit-on-radio-loss=15",
            &[],
            None,
        )
        .unwrap();
        assert!(!c.serial_reopen);
        assert_eq!(c.exit_on_radio_loss, Some(Duration::from_secs(15)));
        for never in ["0", "false", "never"] {
            let c = load(
                "--radio /dev/ttyUSB0",
                &[("ZRH_EXIT_ON_RADIO_LOSS", never)],
                None,
            )
            .unwrap();
            assert_eq!(c.exit_on_radio_loss, None, "{never}");
        }
        let json = r#"{"radio": "/dev/ttyACM0", "exit_on_radio_loss": 120, "serial_reopen": true}"#;
        let c = load("--config /o.json", &[], Some(("/o.json", json))).unwrap();
        assert_eq!(c.exit_on_radio_loss, Some(Duration::from_secs(120)));
        assert!(
            load("--radio /dev/ttyUSB0 --exit-on-radio-loss soon", &[], None)
                .unwrap_err()
                .contains("seconds")
        );
    }

    /// 64 bytes of text that are not 64 ASCII digits: a pair split a
    /// character and the slice panicked at start.
    #[test]
    fn a_catalog_key_with_other_characters_is_refused() {
        let key = format!("a{}a", "é".repeat(31));
        assert_eq!(key.len(), 64);
        assert_eq!(unhex32(&key), None);
        assert_eq!(unhex32(&"0f".repeat(32)), Some([0x0f; 32]));
        let file = format!("catalog_key = \"{key}\"\n");
        let e = load(
            "--config /c.toml --radio sim",
            &[],
            Some(("/c.toml", &file)),
        )
        .unwrap_err();
        assert!(e.contains("64 hex digits"), "{e}");
    }

    #[test]
    fn write_chunks() {
        let c = load("--radio /dev/ttyACM0", &[], None).unwrap();
        assert_eq!(c.write_chunk, WriteChunk::Auto);
        let c = load("--radio /dev/ttyACM0 --write-chunk 64", &[], None).unwrap();
        assert_eq!(c.write_chunk, WriteChunk::Bytes(64));
        assert!(c.describe().contains("\nwrite_chunk: 64\n"));
        // The command line over the environment over the file; 0 is a
        // setting of its own (not auto).
        let toml = "radio = \"/dev/ttyACM0\"\nwrite_chunk = 32\n";
        let file = Some(("/etc/z.toml", toml));
        let env = [("ZRH_CONFIG", "/etc/z.toml")];
        assert_eq!(
            load("", &env, file).unwrap().write_chunk,
            WriteChunk::Bytes(32)
        );
        let env = [("ZRH_CONFIG", "/etc/z.toml"), ("ZRH_WRITE_CHUNK", "0")];
        assert_eq!(
            load("", &env, file).unwrap().write_chunk,
            WriteChunk::Bytes(0)
        );
        let c = load("--write-chunk=auto", &env, file).unwrap();
        assert_eq!(c.write_chunk, WriteChunk::Auto);
        let json = r#"{"radio": "/dev/ttyACM0", "write_chunk": "auto"}"#;
        let c = load("--config /o.json", &[], Some(("/o.json", json))).unwrap();
        assert_eq!(c.write_chunk, WriteChunk::Auto);
        let json = r#"{"radio": "/dev/ttyACM0", "write_chunk": 64}"#;
        let c = load("--config /o.json", &[], Some(("/o.json", json))).unwrap();
        assert_eq!(c.write_chunk, WriteChunk::Bytes(64));
        for bad in ["-1", "4097", "64B", "yes"] {
            let e = load(
                &format!("--radio /dev/ttyACM0 --write-chunk {bad}"),
                &[],
                None,
            )
            .unwrap_err();
            assert!(e.contains("auto, or 0 to 4096 bytes"), "{bad}: {e}");
        }
        // auto for a serial radio: what it picks (a J-Link by its by-id
        // name on Linux); for other radios as set.
        let jlink = "--radio /dev/serial/by-id/usb-SEGGER_J-Link_000123456789-if00";
        let d = load(jlink, &[], None).unwrap().describe();
        if cfg!(target_os = "linux") {
            assert!(
                d.contains("\nwrite_chunk: auto (64 B: SEGGER J-Link VCOM)\n"),
                "{d}"
            );
        } else {
            assert!(d.contains("\nwrite_chunk: auto (whole frames)\n"), "{d}");
        }
        let d = load("--radio sim", &[], None).unwrap().describe();
        assert!(d.contains("\nwrite_chunk: auto\n"), "{d}");
    }

    #[test]
    fn refusals() {
        for (a, why) in [
            ("", "no radio"),
            ("--radio sim --probe", "a serial or a TCP radio"),
            (
                "--radio /dev/ttyUSB0 --backend zrhp --flow xonxoff",
                "EZSP only",
            ),
            (
                "--radio /dev/ttyUSB0 --backend znp --flow xonxoff",
                "EZSP only",
            ),
            ("--radio tcp://user@h", "host name"),
            (
                "--radio sim --backend znp --sim-z2m-devices",
                "ZRHP simulator only",
            ),
            (
                "--radio /dev/ttyUSB0 --reset dtr-rts --flow rtscts",
                "not with flow rtscts",
            ),
            ("--radio tcp://h --reset dtr-rts", "no reset lines"),
            ("--radio /dev/ttyUSB0 --sim-devices", "--radio sim only"),
            (
                "--radio sim --backend ezsp --sim-z2m-devices",
                "ZRHP simulator only",
            ),
            (
                "--radio sim --backend znp --sim-demo",
                "ZRHP simulator only",
            ),
            ("--radio /dev/ttyUSB0 --sim-demo", "--radio sim only"),
            ("--radio sim --bogus", "unknown option"),
            ("--radio sim --port 0", "1-65535"),
        ] {
            let e = load(a, &[], None).unwrap_err();
            assert!(e.contains(why), "{a}: {e}");
        }
        assert_eq!(
            load("--radio sim", &[], None).unwrap().backend,
            Backend::Zrhp
        );
        // A Z-Stack stick on a serial port, with its RTS reset.
        let c = load(
            "--radio /dev/ttyUSB0 --backend znp --reset dtr-rts",
            &[],
            None,
        )
        .unwrap();
        assert_eq!((c.backend, c.reset), (Backend::Znp, Reset::DtrRts));
        // A Z-Stack radio behind a TCP bridge (an SLZB-06 with Z-Stack).
        let c = load("--radio tcp://slzb-06.local --backend znp", &[], None).unwrap();
        assert_eq!(c.backend, Backend::Znp);
        assert!(
            load("--radio /dev/ttyUSB0 --probe", &[], None)
                .unwrap()
                .probe
        );
        assert_eq!(
            load("--radio sim --backend z-stack --sim-devices", &[], None)
                .unwrap()
                .backend,
            Backend::Znp
        );
        let help = Config::load(&args("--radio sim --help"), &[], |_| Ok(None)).unwrap();
        assert_eq!(help, Err(Early::Help));
    }

    #[test]
    fn update_settings_and_the_small_flash_preset() {
        use crate::updates::{Configured, Ncp, Ota};
        let c = load("--radio sim", &[], None).unwrap();
        assert_eq!(c.updates, Configured::default());
        assert!(!c.self_update.enabled);
        assert_eq!(c.space_reserve, crate::space::Reserve::default());
        // The preset fills what the keys leave, whatever their order.
        let toml = "radio = \"sim\"\nncp_updates = \"off\"\nupdates_preset = \"small-flash\"\nself_update = true\n\
                    self_update_stage_dir = \"/run/zrh\"\nspace_reserve_kib = 2048\nspace_reserve_percent = 0\n";
        let c = load("--config /c.toml", &[], Some(("/c.toml", toml))).unwrap();
        assert_eq!(
            c.updates,
            Configured {
                catalog: Some(false),
                ota: Some(Ota::Stream),
                ncp: Some(Ncp::Off)
            }
        );
        assert!(c.self_update.enabled && !c.self_update.unsigned);
        assert_eq!(c.self_update.stage_dir, Path::new("/run/zrh"));
        assert_eq!((c.space_reserve.kib, c.space_reserve.percent), (2048, 0));
        assert!(
            c.describe().contains("\nota_images: stream\n"),
            "{}",
            c.describe()
        );
        let c = load(
            "--radio sim --ota-images off --catalog-updates false",
            &[("ZRH_NCP_UPDATES", "manual")],
            None,
        )
        .unwrap();
        assert_eq!(
            c.updates,
            Configured {
                catalog: Some(false),
                ota: Some(Ota::Off),
                ncp: Some(Ncp::Manual)
            }
        );
        for (bad, why) in [
            ("--ota-images maybe", "store, stream or off"),
            ("--updates-preset tiny", "default or small-flash"),
            ("--space-reserve-percent 90", "0 to 50"),
        ] {
            let e = load(&format!("--radio sim {bad}"), &[], None).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
    }

    #[test]
    fn a_zigate_on_a_serial_port_or_a_bridge() {
        let c = load(
            "--radio /dev/ttyUSB0 --backend zigate --baud 115200",
            &[],
            None,
        );
        let tcp = load("--radio tcp://192.0.2.1:9999 --backend zigate", &[], None);
        if !cfg!(feature = "zigate") {
            assert!(c.unwrap_err().contains("no ZiGate backend"));
            return;
        }
        assert_eq!(c.unwrap().backend, Backend::Zigate);
        assert_eq!(tcp.unwrap().backend, Backend::Zigate);
        let file = r#"radio = "/dev/ttyACM0"
backend = "zigate"
"#;
        let c = load("--config /c.toml", &[], Some(("/c.toml", file))).unwrap();
        assert_eq!((c.backend, c.baud), (Backend::Zigate, 115_200));
        for (a, why) in [
            (
                "--radio /dev/ttyUSB0 --backend zigate --reset dtr-rts",
                "0x0011",
            ),
            (
                "--radio /dev/ttyUSB0 --backend zigate --flow xonxoff",
                "EZSP only",
            ),
            (
                "--radio sim --backend zigate --sim-z2m-devices",
                "ZRHP simulator only",
            ),
        ] {
            let e = load(a, &[], None).unwrap_err();
            assert!(e.contains(why), "{a}: {e}");
        }
    }
}
