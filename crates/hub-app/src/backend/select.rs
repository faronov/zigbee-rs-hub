//! Which coordinator backend a board whose NCP firmware can change runs
//! (the SONOFF Dongle-M's MG24: SONOFF's EmberZNet NCP, EZSP, or the
//! zigbee-rs ZRHP NCP after the hub replaced it through the Gecko
//! bootloader), decided at boot from a setting ([`Setting`]: `auto`,
//! `ezsp`, `zrhp`) and, in `auto`, by asking the NCP ([`detect`]).
//!
//! **Probe order** ([`order`]). The NCP that answered last time
//! (`hint`) is asked first, so a normal boot costs one probe; without a
//! hint EZSP goes first (the stock firmware). The other protocol follows,
//! then, on a host that asks for TI radios too ([`Prober::znp`]: the Linux
//! daemon, a remote radio), Z-Stack, then the Gecko bootloader's menu. When
//! the last NCP update did not finish (`suspect_bootloader`) the
//! bootloader goes first.
//!
//! **A probe of the wrong protocol changes nothing on the NCP**: the EZSP
//! probe is an ASH reset (`RST`, `1A C0 38 BC 7E` at 115 200 Bd) and the
//! version command; a ZRHP NCP drops the bytes (no COBS delimiter, a CRC
//! that does not match; at 460 800 Bd they are not even characters). The
//! ZRHP probe is a link handshake and `SYS_NEGOTIATE`/`SYS_GET_INFO`; an
//! EmberZNet NCP drops them as ASH frames with bad CRCs, and the EZSP
//! probe's reset starts its link afresh. Neither writes NVM. The
//! bootloader probe sends a newline: an application ignores it, the
//! bootloader prints its menu (never `1` or `2`, which would start an
//! upload or boot).
//!
//! The **ZNP probe** ([`probe_znp`]) is MT `SYS_PING` (`FE 00 21 01 20`)
//! for a second, then the CC253x bootloader's skip byte `0xEF` 256 times
//! and pings for another second, then `SYS_VERSION` and `SYS_GET_EXTADDR`:
//! reads only, and no reset (neither `SYS_RESET_REQ` nor the DTR/RTS lines,
//! which can hold a CC2652 in its ROM bootloader or reset an EFR32). To
//! the others these bytes are noise: ASH has no flag byte (`7E`) in them,
//! so they wait in (or overflow) the NCP's receive buffer until the EZSP
//! probe's `1A` (cancel) discards them; a ZRHP NCP drops the COBS frames
//! they make (a run without a delimiter is dropped at its length limit);
//! the Gecko menu reprints itself for any key but `1`, `2`, `3`.
//! The others' probes are noise to Z-Stack: no MT start of frame (`FE`)
//! in the ASH reset, and a ZRHP frame that happened to hold a valid MT
//! frame would be dropped by its check byte with near certainty. An `FE`
//! in a ZRHP frame does leave Z-Stack's MT receiver taking the next LEN +
//! 3 bytes (up to 258) as one frame: the 256 skip bytes end it, so the
//! pings after them are read. Z-Stack runs at 115 200 Bd; the probe asks
//! at the host's rate only.
//!
//! **A bootloader found** (an interrupted update): the hint's backend (or
//! the setting's) starts with its UART parked ([`Detection::park`]): the
//! hub runs, says so, and offers to flash again; nothing is sent to the
//! bootloader's menu.
//!
//! **Reset into the application** ([`Prober::reset_to_app`]) before the
//! probes, as SONOFF's firmware does (it also leaves a bootloader entered
//! before a host restart), except for a zigbee-rs NCP that runs and
//! answers: when the NCP expected (the setting's, else the hint's) is ZRHP
//! and no update was interrupted, it is asked first, without a reset; only
//! when it does not answer is it reset and the probes made. A running
//! zigbee-rs NCP keeps its log until a host grants LOG credit (its boot
//! records: crystal tuning, IEEE source, the NV erased at its first boot
//! after a flash); the probe grants none, the backend's session does and
//! the records reach the hub's log. A reset here lost them.
//!
//! [`after_switch`] decides what happens once the hub runs on another
//! backend than before an NCP update: restore the network kept before it,
//! or why not.

use std::time::Duration;

use hub_coord::BackendKind;
use hub_devices::json;
use serde_json::Value as J;

/// The persisted choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Setting {
    /// Ask the NCP at boot.
    #[default]
    Auto,
    /// EmberZNet (EZSP), no probe.
    Ezsp,
    /// zigbee-rs (ZRHP), no probe.
    Zrhp,
    /// A TI Z-Stack 3.x.0 coordinator (ZNP), no probe; parsed only in
    /// builds with the `znp` feature (a board with a TI radio).
    Znp,
}

impl Setting {
    /// From the stored or requested text.
    pub fn parse(s: &str) -> Option<Setting> {
        match s {
            "auto" => Some(Setting::Auto),
            "ezsp" => Some(Setting::Ezsp),
            "zrhp" => Some(Setting::Zrhp),
            "znp" if cfg!(feature = "znp") => Some(Setting::Znp),
            _ => None,
        }
    }

    /// Stored and API text.
    pub fn as_str(self) -> &'static str {
        match self {
            Setting::Auto => "auto",
            Setting::Ezsp => "ezsp",
            Setting::Zrhp => "zrhp",
            Setting::Znp => "znp",
        }
    }

    /// The backend a fixed setting names.
    pub fn fixed(self) -> Option<BackendKind> {
        match self {
            Setting::Auto => None,
            Setting::Ezsp => Some(BackendKind::Ezsp),
            Setting::Zrhp => Some(BackendKind::Zrhp),
            Setting::Znp => Some(BackendKind::Znp),
        }
    }
}

/// One question to the NCP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// ASH reset and EZSP version (115 200 Bd).
    Ezsp,
    /// ZRHP link handshake and negotiation (460 800 Bd, then 115 200).
    Zrhp,
    /// The Gecko bootloader's menu (115 200 Bd).
    Bootloader,
    /// MT `SYS_PING` and `SYS_VERSION` of a TI Z-Stack coordinator
    /// (115 200 Bd), on hosts that ask for one ([`Prober::znp`]).
    Znp,
}

impl Probe {
    /// API text.
    pub fn as_str(self) -> &'static str {
        match self {
            Probe::Ezsp => "ezsp",
            Probe::Zrhp => "zrhp",
            Probe::Bootloader => "bootloader",
            Probe::Znp => "znp",
        }
    }

    fn of(kind: BackendKind, znp: bool) -> Probe {
        match kind {
            BackendKind::Zrhp => Probe::Zrhp,
            BackendKind::Znp if znp => Probe::Znp,
            _ => Probe::Ezsp,
        }
    }
}

/// What answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// An EmberZNet NCP.
    Ezsp {
        /// EZSP protocol and stack versions.
        version: String,
        /// Its EUI-64 (as `getEui64`, little endian), when it answered.
        eui64: Option<[u8; 8]>,
    },
    /// A zigbee-rs ZRHP NCP.
    Zrhp {
        /// `SYS_NEGOTIATE.fw`.
        fw: String,
        /// `SYS_NEGOTIATE.build_id`.
        build_id: [u8; 8],
        /// `SYS_NEGOTIATE.chip`.
        chip: u8,
        /// `SYS_GET_INFO.ieee_active` (little endian), when it answered.
        ieee: Option<[u8; 8]>,
        /// The host line of the session.
        baud: u32,
    },
    /// The Gecko bootloader's menu.
    Bootloader {
        /// Its version, e.g. `2.04.02`.
        version: Option<String>,
    },
    /// A TI Z-Stack coordinator (`SYS_VERSION`).
    Znp {
        /// 0 Z-Stack Home 1.2, 1 Z-Stack 3.x.0, 2 Z-Stack 3.0.x.
        product: u8,
        /// The MT transport revision.
        transport: u8,
        /// The MT version.
        major: u8,
        minor: u8,
        maint: u8,
        /// The build (`CodeRevision`; Koenkk's builds: the date, e.g.
        /// 20250321), when the firmware reports one.
        revision: Option<u32>,
        /// `SYS_GET_EXTADDR` (little endian), when it answered.
        ieee: Option<[u8; 8]>,
    },
}

/// The name of a Z-Stack `SYS_VERSION` product.
fn znp_product(product: u8) -> String {
    match product {
        0 => "Z-Stack Home 1.2".into(),
        1 => "Z-Stack 3.x.0".into(),
        2 => "Z-Stack 3.0.x".into(),
        p => format!("Z-Stack (product {p})"),
    }
}

impl Found {
    /// The backend that talks to it (`None`: the bootloader).
    pub fn backend(&self) -> Option<BackendKind> {
        match self {
            Found::Ezsp { .. } => Some(BackendKind::Ezsp),
            Found::Zrhp { .. } => Some(BackendKind::Zrhp),
            Found::Znp { .. } => Some(BackendKind::Znp),
            Found::Bootloader { .. } => None,
        }
    }

    /// Its IEEE address (little endian), when it told it.
    pub fn ieee(&self) -> Option<[u8; 8]> {
        match self {
            Found::Ezsp { eui64, .. } => *eui64,
            Found::Zrhp { ieee, .. } | Found::Znp { ieee, .. } => *ieee,
            Found::Bootloader { .. } => None,
        }
    }

    /// What it told, field by field (`--probe`, `hubctl probe`, the
    /// detection's `identity`): `backend`, `firmware`, `ieee` (big-endian
    /// hex, as the API shows IEEE addresses) and the protocol's own
    /// details (Z-Stack: `SYS_VERSION`'s fields).
    pub fn to_json(&self) -> J {
        let mut o = hub_devices::json!({
            "backend": self.backend().map(BackendKind::as_str),
            "ieee": self.ieee().map(|e| be_hex(&e)),
        });
        match self {
            Found::Ezsp { version, .. } => o["firmware"] = version.clone().into(),
            Found::Zrhp { fw, build_id, chip, baud, .. } => {
                o["firmware"] = fw.clone().into();
                o["build_id"] = hex(build_id).into();
                o["chip"] = (*chip).into();
                o["baud"] = (*baud).into();
            }
            Found::Bootloader { version } => o["bootloader"] = version.clone().into(),
            Found::Znp { product, transport, major, minor, maint, revision, .. } => {
                o["firmware"] = self.firmware().into();
                o["version"] = hub_devices::json!({
                    "product": product,
                    "product_name": znp_product(*product),
                    "transport": transport,
                    "major": major,
                    "minor": minor,
                    "maint": maint,
                    "revision": revision,
                });
            }
        }
        o
    }

    /// Z-Stack: product, build, MT version and transport, as the ZNP
    /// backend names its firmware (`hub_znp::command::Version::describe`).
    fn firmware(&self) -> String {
        match self {
            Found::Znp { product, transport, major, minor, maint, revision, .. } => format!(
                "{}{} (MT {major}.{minor}.{maint}, transport {transport})",
                znp_product(*product),
                revision.map_or(String::new(), |r| format!(" {r}"))
            ),
            _ => String::new(),
        }
    }

    /// One line for logs and the console.
    pub fn describe(&self) -> String {
        match self {
            Found::Ezsp { version, eui64 } => {
                format!("EmberZNet NCP, {version}{}", eui64.map_or(String::new(), |e| format!(", EUI-64 {}", be_hex(&e))))
            }
            Found::Zrhp { fw, build_id, chip, ieee, baud } => format!(
                "zigbee-rs ZRHP NCP {fw} (build {}, chip {chip}) at {baud} Bd{}",
                hex(build_id),
                ieee.map_or(String::new(), |e| format!(", IEEE {}", be_hex(&e)))
            ),
            Found::Bootloader { version } => format!("Gecko bootloader{}", version.as_ref().map_or(String::new(), |v| format!(" v{v}"))),
            Found::Znp { ieee, .. } => format!(
                "TI Z-Stack NCP, {}{}",
                self.firmware(),
                ieee.map_or(String::new(), |e| format!(", IEEE {}", be_hex(&e)))
            ),
        }
    }
}

/// Lowercase hex.
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// An EUI-64 (wire order) as the API shows it: big-endian hex.
pub fn be_hex(b: &[u8; 8]) -> String {
    let mut r = *b;
    r.reverse();
    hex(&r)
}

/// Asks the NCP (the firmware's UART; simulated NCPs in tests).
pub trait Prober {
    /// One probe: what answered, or why nothing did.
    fn probe(&mut self, p: Probe) -> Result<Found, String>;
    /// Resets the NCP into its application (the reset line, the loader
    /// line released).
    fn reset_to_app(&mut self);
    /// Whether `auto` asks for a TI Z-Stack coordinator too
    /// ([`Probe::Znp`]): hosts whose radio may be one (the Linux daemon, a
    /// remote radio); never the Dongle-M's MG24.
    fn znp(&self) -> bool {
        false
    }
}

/// The decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    /// The setting it was made with.
    pub setting: Setting,
    /// The backend to start.
    pub backend: BackendKind,
    /// What answered (`None`: nothing, or no probe).
    pub found: Option<Found>,
    /// The probes in order, with their failure.
    pub tried: Vec<(Probe, Option<String>)>,
    /// The NCP sits in its bootloader: start the backend with its UART
    /// parked (nothing sent to the menu).
    pub park: bool,
    /// Why this backend.
    pub why: &'static str,
}

impl Detection {
    /// `ncp/status` `backend` object.
    pub fn to_json(&self) -> J {
        hub_devices::json!({
            "setting": self.setting.as_str(),
            "running": self.backend.as_str(),
            "found": self.found.as_ref().map(Found::describe),
            "identity": self.found.as_ref().map(Found::to_json),
            "why": self.why,
            "bootloader": self.park,
            "probes": self.tried.iter().map(|(p, e)| hub_devices::json!({"probe": p.as_str(), "error": e})).collect::<Vec<_>>(),
        })
    }
}

/// The probes to make, in order; `znp`: Z-Stack too ([`Prober::znp`]),
/// after the others unless it answered last time.
pub fn order(setting: Setting, hint: Option<BackendKind>, suspect_bootloader: bool, znp: bool) -> Vec<Probe> {
    let mut v = Vec::new();
    if suspect_bootloader {
        v.push(Probe::Bootloader);
    }
    if setting == Setting::Auto {
        let first = hint.map_or(Probe::Ezsp, |k| Probe::of(k, znp));
        v.push(first);
        for p in [Probe::Ezsp, Probe::Zrhp] {
            if p != first {
                v.push(p);
            }
        }
        if znp && first != Probe::Znp {
            v.push(Probe::Znp);
        }
        if !suspect_bootloader {
            v.push(Probe::Bootloader);
        }
    }
    v
}

/// Decides the backend: a fixed setting without probes (but for the
/// bootloader when an update did not finish), `auto` by [`order`]; the NCP
/// reset into its application first unless it is a ZRHP NCP that answers
/// as expected (see the module's "Reset into the application").
pub fn detect(setting: Setting, hint: Option<BackendKind>, suspect_bootloader: bool, prober: &mut dyn Prober) -> Detection {
    let fallback = setting.fixed().or(hint).unwrap_or(BackendKind::Ezsp);
    let mut d = Detection { setting, backend: fallback, found: None, tried: Vec::new(), park: false, why: "" };
    if !suspect_bootloader && fallback == BackendKind::Zrhp {
        match prober.probe(Probe::Zrhp) {
            Ok(found) if found.backend().is_some() => {
                d.tried.push((Probe::Zrhp, None));
                d.backend = BackendKind::Zrhp;
                d.why = "detected";
                d.found = Some(found);
                return d;
            }
            Ok(_) => d.tried.push((Probe::Zrhp, Some("not an application".into()))),
            Err(e) => d.tried.push((Probe::Zrhp, Some(e))),
        }
    }
    prober.reset_to_app();
    let znp = prober.znp();
    for p in order(setting, hint, suspect_bootloader, znp) {
        match prober.probe(p) {
            Ok(found) => {
                d.tried.push((p, None));
                match found.backend() {
                    Some(b) => {
                        d.backend = b;
                        d.why = "detected";
                    }
                    None => {
                        d.park = true;
                        d.why = "the NCP is in its bootloader: an NCP update did not finish";
                    }
                }
                d.found = Some(found);
                if setting == Setting::Auto || d.park {
                    return d;
                }
            }
            Err(e) => d.tried.push((p, Some(e))),
        }
    }
    d.why = match (setting.fixed(), hint) {
        (Some(_), _) => "setting",
        (None, Some(_)) => "nothing answered: the backend of the last NCP seen",
        (None, None) => "nothing answered: EZSP, the stock firmware",
    };
    d
}

/// [`detect`] at a boot that checks an NCP update (`check`: a `flashed`
/// record, or [`update_suspect`]): whatever the setting, `auto`'s probes
/// (the backend seen last first: the image's protocol, which the updater
/// stored; then the other; the bootloader, first when suspect), so the
/// new firmware or a bootloader it left is found also under a fixed
/// `ncp_backend` (whose own probes are its protocol at most). A fixed
/// setting then chooses the backend only; `park` stays when the bootloader
/// answered. Without `check`, [`detect`].
pub fn detect_update(setting: Setting, hint: Option<BackendKind>, suspect_bootloader: bool, check: bool, prober: &mut dyn Prober) -> Detection {
    let Some(fixed) = setting.fixed().filter(|_| check || suspect_bootloader) else {
        return detect(setting, hint, suspect_bootloader, prober);
    };
    let mut d = detect(Setting::Auto, hint, suspect_bootloader, prober);
    d.setting = setting;
    d.backend = fixed;
    if !d.park {
        d.why = if d.found.as_ref().and_then(Found::backend) == Some(fixed) { "detected" } else { "setting" };
    }
    d
}

/// Short answers of the probes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeTimes {
    /// ASH `RSTACK` wait per reset (EmberZNet answers within ~1 s).
    pub ezsp_rstack_ms: u32,
    /// ASH resets after the first.
    pub ezsp_reset_retries: u8,
    /// ZRHP: time on each line for a session.
    pub zrhp_per_line: std::time::Duration,
    /// ZRHP: stack of the probe's link driver thread (the backend's by
    /// default; a probe made while the hub runs takes less).
    pub zrhp_stack: usize,
    /// ZNP: how long `SYS_PING` is asked before the bootloader skip byte
    /// (longer right after a reset line: Z-Stack boots for about 4 s).
    pub znp_window: std::time::Duration,
}

impl Default for ProbeTimes {
    fn default() -> Self {
        ProbeTimes {
            ezsp_rstack_ms: 1500,
            ezsp_reset_retries: 1,
            zrhp_per_line: std::time::Duration::from_millis(1800),
            zrhp_stack: 32 * 1024,
            znp_window: std::time::Duration::from_secs(1),
        }
    }
}

/// The EZSP probe: ASH reset, version negotiation, `getEui64`; nothing
/// written. The host is dropped afterwards (the backend resets the NCP
/// again when it starts).
#[cfg(feature = "ezsp")]
pub fn probe_ezsp<T, C>(transport: T, clock: C, times: ProbeTimes) -> Result<Found, String>
where
    T: hub_ezsp::Transport,
    C: hub_ezsp::host::Clock,
{
    use hub_ezsp::{EzspHost, HostConfig, VersionPolicy};
    let mut cfg = HostConfig { policy: VersionPolicy { accept_unverified: true }, ..HostConfig::default() };
    cfg.ash.rstack_timeout_ms = times.ezsp_rstack_ms;
    cfg.ash.reset_retries = times.ezsp_reset_retries;
    cfg.command_timeout = std::time::Duration::from_secs(2);
    let (mut host, _events) = EzspHost::new(transport, clock, cfg).map_err(|e| format!("EZSP host: {e}"))?;
    let info = host.start().map_err(|e| format!("no EZSP answer: {e}"))?;
    let eui64 = host.get_eui64().ok().map(|e| e.0);
    Ok(Found::Ezsp { version: format!("{}, stack {}", info.ezsp_version, info.stack_version), eui64 })
}

/// The ZRHP probe: a host link session on each of `lines` in turn
/// (`SYS_NEGOTIATE`, `SYS_GET_INFO`), then the driver stops. `cookie`:
/// random and non-zero (spec 5.5); the backend's own session later uses
/// another one, as after a host restart.
#[cfg(feature = "zrhp")]
pub fn probe_zrhp<R, T>(rx: R, tx: T, lines: Vec<hub_ncp::transport::Line>, cookie: u32, times: ProbeTimes) -> Result<Found, String>
where
    R: hub_ncp::transport::PortRx + 'static,
    T: hub_ncp::transport::PortTx + 'static,
{
    use hub_ncp::{DriverConfig, SessionState};
    let n = lines.len().max(1) as u32;
    // The driver's own threads and stacks, as the backend runs them (a
    // smaller driver stack overflowed on the classic ESP32).
    let cfg = DriverConfig {
        host_name: "zigbee-rs-hub probe".into(),
        lines,
        hunt_after: times.zrhp_per_line,
        ready_timeout: std::time::Duration::from_millis(300),
        auto_ready: true,
        // The NCP's log, its boot records first, is the backend's.
        log_credits: 0,
        stack_size: times.zrhp_stack,
        ..DriverConfig::default()
    };
    let (client, _events) =
        hub_ncp::driver::try_start(cfg, rx, tx, cookie.max(1)).map_err(|e| format!("the ZRHP probe's threads: {e}"))?;
    let got = client.wait_state(times.zrhp_per_line * n, |s| matches!(s, SessionState::Ready | SessionState::Incompatible));
    let session = client.session();
    // The port is the next probe's or the backend's: both threads have
    // ended before the probe returns.
    if !client.shutdown_and_wait(std::time::Duration::from_secs(2)) {
        return Err("the ZRHP probe's threads did not stop".into());
    }
    match (got, session) {
        (Some(SessionState::Ready), Some(s)) => Ok(Found::Zrhp {
            fw: s.negotiated.fw.clone(),
            build_id: s.negotiated.build_id,
            chip: s.negotiated.chip,
            ieee: s.info.as_ref().map(|i| i.ieee_active),
            baud: s.line.baud,
        }),
        (Some(SessionState::Incompatible), _) => Err("a ZRHP NCP of an incompatible protocol version".into()),
        _ => Err("no ZRHP session".into()),
    }
}

/// The ZNP probe (see the module's notes): `SYS_PING` for
/// [`ProbeTimes::znp_window`], else the CC253x bootloader skip bytes (256:
/// they also end a frame another protocol's bytes left Z-Stack's MT
/// receiver in) and pings for a second more; then `SYS_VERSION` and `SYS_GET_EXTADDR`.
/// Nothing written, no reset. Any Z-Stack is reported (also one the ZNP
/// backend does not run: it says so when it starts).
#[cfg(feature = "znp")]
pub fn probe_znp<T, C>(transport: T, clock: C, times: ProbeTimes) -> Result<Found, String>
where
    T: hub_znp::Transport,
    C: hub_znp::Clock,
{
    use hub_znp::{HostConfig, HostError, Request, Response, ZnpHost};
    use std::time::Duration;
    let cfg = HostConfig { ping_timeout: Duration::from_millis(500), sreq_timeout: Duration::from_secs(2), ..HostConfig::default() };
    let mut host = ZnpHost::new(transport, clock, cfg);
    let uart = |e: std::io::Error| format!("UART: {e}");
    host.transport_mut().discard_input().map_err(uart)?;
    let pings = |host: &mut ZnpHost<T, C>, window: Duration| -> Result<bool, String> {
        let until = host.now_ms() + window.as_millis() as u64;
        loop {
            match host.call_with(&Request::Ping, Duration::from_millis(500)) {
                Ok(Response::Ping { .. }) => return Ok(true),
                Err(HostError::Io(e)) => return Err(uart(e)),
                _ if host.now_ms() >= until => return Ok(false),
                _ => {}
            }
        }
    };
    let mut answered = pings(&mut host, times.znp_window)?;
    if !answered {
        host.transport_mut().write_all(&hub_znp::host::SKIP_BOOTLOADER_RUN).map_err(uart)?;
        answered = pings(&mut host, Duration::from_secs(1))?;
    }
    if !answered {
        return Err("no answer to SYS_PING".into());
    }
    let v = match host.call(&Request::Version) {
        Ok(Response::Version(v)) => v,
        Ok(other) => return Err(format!("SYS_VERSION: unexpected {other:?}")),
        Err(e) => return Err(format!("SYS_VERSION: {e}")),
    };
    let ieee = match host.call(&Request::GetExtAddr) {
        Ok(Response::ExtAddr { ieee }) => Some(ieee),
        _ => None,
    };
    Ok(Found::Znp {
        product: v.product,
        transport: v.transport,
        major: v.major,
        minor: v.minor,
        maint: v.maint,
        revision: v.code_revision,
        ieee,
    })
}

/// Boots in a row whose ZRHP code path crashed before the boot stops
/// running it ([`ZrhpGuard`]).
pub const ZRHP_CRASH_LIMIT: u32 = 2;

/// A boot that skipped ZRHP and ran this long without a crash: the next
/// boot tries ZRHP once more ([`ZrhpGuard::clean_uptime`]).
pub const ZRHP_RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(600);

/// The ZRHP backend's start is guarded until its session is up and
/// [`ZRHP_BACKEND_SETTLE`] later (the first exchanges), at most this long.
pub const ZRHP_BACKEND_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

/// See [`ZRHP_BACKEND_WINDOW`].
pub const ZRHP_BACKEND_SETTLE: std::time::Duration = std::time::Duration::from_secs(10);

/// The crash guard of the ZRHP code paths at boot (the probe, the ZRHP
/// backend's start; and the check of a freshly flashed firmware), so that
/// nothing ZRHP can boot-loop the hub. The firmware keeps it in NVS and
/// stores every change before the code it guards runs ([`GuardCell`]).
///
/// - A ZRHP code path runs [`armed`](Self::armed); a boot that finds the
///   marker after a panic or watchdog reset counts a crash
///   ([`boot`](Self::boot)), after a power cut nothing.
/// - Only the end of the boot's whole ZRHP path ends the streak
///   ([`end_streak`](Self::end_streak): the ZRHP backend's start window
///   passed, or the boot chose another backend without skipping ZRHP); a
///   probe that answered does not, since the backend after it may crash.
/// - At [`ZRHP_CRASH_LIMIT`] the boot skips every ZRHP path and starts
///   EZSP with the UART parked ([`apply_zrhp_guard`]); a skipping boot that
///   ran [`ZRHP_RETRY_AFTER`] without a crash lets the next boot try ZRHP
///   once more.
/// - Another hub firmware (`firmware`, the running image's ELF SHA-256)
///   starts afresh: a hub-side crash is fixed by a hub update. The
///   operator (`ncp/update/reset`, `ncp/backend/set`) and a new NCP image
///   end the streak too.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ZrhpGuard {
    /// A ZRHP code path runs: a crash now counts at the next boot.
    pub armed: bool,
    /// Boots in a row whose ZRHP path crashed.
    pub crashes: u32,
    /// The hub firmware the crashes are of.
    pub firmware: String,
    /// The next boot tries ZRHP once although the guard tripped.
    pub retry: bool,
}

impl ZrhpGuard {
    /// From its stored form (anything else: a fresh guard).
    pub fn from_json(v: &J) -> ZrhpGuard {
        ZrhpGuard {
            armed: v["armed"] == true,
            crashes: v["crashes"].as_u64().map_or(0, |n| n.min(u64::from(u32::MAX)) as u32),
            firmware: v["firmware"].as_str().unwrap_or_default().to_string(),
            retry: v["retry"] == true,
        }
    }

    /// Its stored form.
    pub fn to_json(&self) -> J {
        hub_devices::json!({"armed": self.armed, "crashes": self.crashes, "firmware": self.firmware, "retry": self.retry})
    }

    /// At [`ZRHP_CRASH_LIMIT`].
    pub fn tripped(&self) -> bool {
        self.crashes >= ZRHP_CRASH_LIMIT
    }

    /// At boot, before any ZRHP path: `crashed`, the last boot ended in a
    /// panic or a watchdog reset; `firmware`, the running hub firmware's
    /// identity. Whether this boot skips ZRHP.
    pub fn boot(&mut self, crashed: bool, firmware: &str) -> bool {
        if self.firmware != firmware {
            *self = ZrhpGuard { firmware: firmware.to_string(), ..ZrhpGuard::default() };
            return false;
        }
        if std::mem::take(&mut self.armed) && crashed {
            self.crashes = self.crashes.saturating_add(1);
        }
        self.tripped() && !std::mem::take(&mut self.retry)
    }

    /// A ZRHP code path starts.
    pub fn arm(&mut self) {
        self.armed = true;
    }

    /// It returned; the streak goes on until the boot's ZRHP path ended.
    pub fn disarm(&mut self) {
        self.armed = false;
    }

    /// The boot's detection is over: a boot that did not skip ZRHP and
    /// does not start the ZRHP backend ran all of its ZRHP path.
    pub fn detected(&mut self, skipped: bool, backend: BackendKind) {
        if !skipped && backend != BackendKind::Zrhp {
            self.end_streak();
        }
    }

    /// The boot's ZRHP path ended without a crash (or the operator, or a
    /// new NCP image).
    pub fn end_streak(&mut self) {
        *self = ZrhpGuard { firmware: std::mem::take(&mut self.firmware), ..ZrhpGuard::default() };
    }

    /// A boot that skipped ZRHP ran [`ZRHP_RETRY_AFTER`] without a crash.
    pub fn clean_uptime(&mut self) {
        if self.tripped() {
            self.retry = true;
        }
    }
}

/// Where the [`ZrhpGuard`] lives (the firmware's NVS): `update` stores the
/// change before it returns.
pub trait GuardCell {
    /// Changes the guard.
    fn update(&self, f: &mut dyn FnMut(&mut ZrhpGuard));
}

/// Why ZRHP is skipped ([`apply_zrhp_guard`]).
pub const ZRHP_GUARD_WHY: &str = "the ZRHP probe or backend crashed the hub at every boot: ZRHP is skipped and the UART parked; \
     flash another image (ncp/update/start), clear it (ncp/update/reset), or update the hub";

/// A guarded boot ([`ZrhpGuard`]) never starts the ZRHP backend: EZSP,
/// with the UART parked (nothing is sent to an NCP the hub cannot talk
/// to), and why.
pub fn apply_zrhp_guard(d: &mut Detection) {
    if d.backend == BackendKind::Zrhp || d.found.as_ref().and_then(Found::backend) != Some(BackendKind::Ezsp) {
        d.backend = BackendKind::Ezsp;
        d.park = true;
        d.why = ZRHP_GUARD_WHY;
    }
}

/// `inner` with its ZRHP probe guarded: armed around it, or not asked at
/// all (`skip`).
pub struct GuardedProber<'a> {
    /// The probes.
    pub inner: &'a mut dyn Prober,
    /// The guard.
    pub cell: &'a dyn GuardCell,
    /// The guard tripped in this boot.
    pub skip: bool,
}

impl Prober for GuardedProber<'_> {
    fn reset_to_app(&mut self) {
        self.inner.reset_to_app();
    }

    fn probe(&mut self, p: Probe) -> Result<Found, String> {
        if p != Probe::Zrhp {
            return self.inner.probe(p);
        }
        if self.skip {
            return Err("skipped: the crash guard (ZRHP crashed the hub at every boot)".into());
        }
        self.cell.update(&mut ZrhpGuard::arm);
        let r = self.inner.probe(p);
        self.cell.update(&mut ZrhpGuard::disarm);
        r
    }
}

/// The boot's [`detect_update`] under the crash guard ([`ZrhpGuard`]):
/// `crashed`, the last boot ended in a panic or a watchdog reset;
/// `firmware`, the running hub firmware's identity. The detection and
/// whether ZRHP is skipped in this boot. The caller arms the guard again
/// when it starts the ZRHP backend and ends the streak once its start
/// window passed.
#[allow(clippy::too_many_arguments)]
pub fn detect_guarded(
    setting: Setting,
    hint: Option<BackendKind>,
    suspect_bootloader: bool,
    check_update: bool,
    prober: &mut dyn Prober,
    cell: &dyn GuardCell,
    crashed: bool,
    firmware: &str,
) -> (Detection, bool) {
    let mut skip = false;
    cell.update(&mut |g| skip = g.boot(crashed, firmware));
    let mut d = detect_update(setting, hint, suspect_bootloader, check_update, &mut GuardedProber { inner: prober, cell, skip });
    if skip {
        apply_zrhp_guard(&mut d);
    }
    let backend = d.backend;
    cell.update(&mut |g| g.detected(skip, backend));
    (d, skip)
}

/// What to do once the hub runs on the NCP that replaced another
/// ([`after_switch`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AfterSwitch {
    /// Restore the kept backup (the NCP has no network).
    Restore,
    /// Nothing: the NCP runs the backup's network already.
    Done,
    /// Not automatically: why (the operator decides).
    Refuse(String),
}

/// Whether the network kept before an NCP update (`backup`, OCB) goes onto
/// the new NCP now, given its `network/info`. Only onto an NCP without a
/// network, and only under the backup's coordinator IEEE: the devices know
/// the Trust Center by it (APS security, the TC address), so a new NCP
/// under another IEEE (one without an IEEE override from the host, as the
/// zigbee-rs MG24 NCP, which takes EmberZNet's: the custom EUI-64 token,
/// else DEVINFO) would leave them unable to talk to it; that is the
/// operator's decision.
pub fn after_switch(info: &J, backup: &J) -> AfterSwitch {
    let epid = backup["extended_pan_id"].as_str().unwrap_or_default().to_ascii_lowercase();
    if epid.is_empty() || backup["network_key"]["key"].as_str().is_none() {
        return AfterSwitch::Refuse("the kept backup has no network or no network key".into());
    }
    let running = info["ext_pan_id"].as_str().map(str::to_ascii_lowercase);
    if info["state"] != "none" {
        return if info["restore_pending"].is_object() {
            AfterSwitch::Refuse(
                "a restore onto the NCP did not end: its network may be incomplete. Restore the backup by hand (network/restore with force)".into(),
            )
        } else if running.as_deref() == Some(epid.as_str()) {
            AfterSwitch::Done
        } else {
            AfterSwitch::Refuse(format!(
                "the NCP runs another network ({}): restore the backup by hand (network/restore with force) if it is to replace it",
                running.unwrap_or_else(|| "unknown".into())
            ))
        };
    }
    let want = backup["coordinator_ieee"].as_str().map(str::to_ascii_lowercase);
    let have = info["ncp"]["ieee"].as_str().map(str::to_ascii_lowercase);
    if let (Some(want), Some(have)) = (want, have)
        && want != have
    {
        return AfterSwitch::Refuse(format!(
            "the backup's coordinator IEEE {want} differs from the NCP's {have}: the devices know the Trust Center by it; \
             restore by hand (network/restore) only onto an NCP that can take the backup's IEEE"
        ));
    }
    AfterSwitch::Restore
}

/// Puts the network kept before an update (`state` `backup_epid`) onto the
/// hub's `radio` (what messages call it) once its session is up
/// ([`after_switch`]). Without `fewer_keys` a radio that keeps only a part of
/// the link keys is not changed: the error says how many it keeps.
pub fn restore_kept(app: Option<crate::App>, state: &J, radio: &str, fewer_keys: bool) -> Result<String, String> {
    let epid = state["backup_epid"].as_str().ok_or("no network was kept before the update")?;
    let app = app.ok_or("the hub is not running")?;
    if !app.wait(Duration::from_secs(120), |s| s.session_up) {
        return Err(format!("the {radio}'s session did not come up within 2 minutes"));
    }
    // The records' decision (foreign, another backend's) comes with the
    // first session.
    std::thread::sleep(Duration::from_secs(3));
    let mut l = crate::local::Local::open(&app)?;
    let info = l.call("network/info", json!({}), Duration::from_secs(10))?;
    let mut kept = l.call("network/backup/replaced", json!({"ext_pan_id": epid}), Duration::from_secs(30))?;
    let backup = kept["backup"].take();
    match after_switch(&info, &backup) {
        AfterSwitch::Done => Ok(format!("the {radio} runs the kept network already")),
        AfterSwitch::Refuse(why) => Err(why),
        AfterSwitch::Restore => {
            log::warn!("ncp: restoring network {epid} onto the {radio}");
            let q = json!({"backup": backup, "confirm": true, "confirm_fewer_keys": fewer_keys});
            let r = l.call("network/restore", q, Duration::from_secs(240))?;
            Ok(format!(
                "network {epid} restored onto the {radio}: PAN 0x{:04X}, channel {}, {} devices, NWK frame counter from {}",
                r["pan_id"].as_u64().unwrap_or(0),
                r["channel"],
                r["devices"],
                r["nwk_fc_start"]
            ))
        }
    }
}

/// What an NCP flash does first about the network on the NCP
/// ([`before_flash`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeforeFlash {
    /// The NCP holds a network (up, or formed and not up, or not known to
    /// be none): back it up with its keys and keep it; a failed backup
    /// refuses the flash when `required` (no `force`).
    Backup {
        /// Refuse the flash if the backup fails.
        required: bool,
    },
    /// Nothing to back up: the NCP answers and holds no network; or, when
    /// it does not answer, the operator's `force` or a network kept by an
    /// earlier update and not restored yet.
    Skip,
    /// The flash is refused: why.
    Refuse(String),
}

/// Before an NCP flash, from the hub's `network/info` (`None`: the hub
/// does not run, a bring-up boot), whether an earlier update kept a
/// network not restored yet (`carried`) and the operator's `force`. Any
/// network the NCP holds is backed up first, also one that is formed but
/// not up (EZSP: `networkInit` succeeded and the network did not come up,
/// or failed otherwise than `NOT_JOINED`; ZRHP: formed, not started): a new
/// firmware starts without it (the zigbee-rs NCP wipes EmberZNet's NVM3 at
/// its first boot). A stored network an EZSP session held down (not the
/// hub's, `network/info` `held`) cannot be backed up: refused unless
/// `force` or `carried`.
pub fn before_flash(info: Option<&J>, carried: bool, force: bool) -> BeforeFlash {
    let Some(i) = info else {
        return if force || carried {
            BeforeFlash::Skip
        } else {
            BeforeFlash::Refuse("the hub is not running (bring-up boot): nothing backs the network up first; send force to flash anyway".into())
        };
    };
    // Without a session the state is not the NCP's now (and nothing can be
    // backed up): only a network kept earlier, or force.
    if i["session"] != "ready" {
        return if force || carried {
            BeforeFlash::Skip
        } else {
            BeforeFlash::Refuse(
                "the NCP does not answer: whether it holds a network is unknown, and it cannot be backed up first; send force to flash anyway"
                    .into(),
            )
        };
    }
    // A stored network the session held down (EZSP: not the records'):
    // not up, so not backed up; the flash would lose it unseen.
    if i["held"].is_object() && !force && !carried {
        return BeforeFlash::Refuse(
            "the NCP stores a network the hub does not own, held down (network/info held): network/adopt it first to back it up, or send force to flash anyway (it is lost)"
                .into(),
        );
    }
    if i["state"].as_str() == Some("none") { BeforeFlash::Skip } else { BeforeFlash::Backup { required: !force } }
}

/// The outcome of [`BeforeFlash::Backup`] (`r`: the `network/backup`
/// result, the OCB file): the kept network's extended PAN ID, or why the
/// flash is refused.
pub fn backed_up(required: bool, r: Result<J, String>) -> Result<Option<String>, String> {
    match r {
        Ok(b) => Ok(b["extended_pan_id"].as_str().map(str::to_string)),
        Err(e) if required => {
            Err(format!("the NCP holds a network and its backup failed ({e}); nothing was changed; send force to flash without a backup"))
        }
        Err(_) => Ok(None),
    }
}

/// How deep the JSON the firmware stores for itself nests at most (an
/// update's state, a stored image's description, the ZRHP crash guard):
/// [`stored_json`] reads deeper as none. The stack check counts the
/// threads that read it for this (`tools/stack-recursion.txt`).
pub const STORED_JSON_DEPTH: usize = 2;

/// JSON the firmware stored itself, read back: `null` when it is not JSON
/// or nests deeper than [`STORED_JSON_DEPTH`] (not parsed then).
pub fn stored_json(text: &str) -> J {
    if !hub_devices::api::json_nests_within(text.as_bytes(), STORED_JSON_DEPTH) {
        return J::Null;
    }
    serde_json::from_slice(text.as_bytes()).unwrap_or(J::Null)
}

/// An update's state as its flash starts (`phase` `flashing`): the image's
/// summary (its numbers, words and flags: a staged set's `parts` stay
/// out, so that the state reads back, [`STORED_JSON_DEPTH`]), the network
/// kept for it ([`carried`]) and what follows for it
/// ([`restore_at_start`]). The flasher adds its own words.
pub fn flashing_state(image: &J, backup_epid: Option<String>, restore: &str) -> J {
    hub_devices::json!({"phase": "flashing", "image": summary(image), "backup_epid": backup_epid, "restore": restore})
}

/// An object's numbers, words and flags (`null` for anything else); by
/// inserts, not collected (a map's `from_iter` sorts, and the sort recurses).
fn summary(v: &J) -> J {
    let Some(o) = v.as_object() else { return J::Null };
    let mut m = serde_json::Map::new();
    for (k, v) in o.iter().filter(|(_, v)| scalar(v)) {
        m.insert(k.clone(), v.clone());
    }
    J::Object(m)
}

fn scalar(v: &J) -> bool {
    !v.is_object() && !v.is_array()
}

/// How deep 0.6.0's S3 image stored its H2 update's state: the staged
/// set's image whole (`image.parts.<part>`).
pub const STORED_STATE_0_6_DEPTH: usize = 4;

/// An H2 update's state as 0.6.0's S3 image stored it, which
/// [`stored_json`] reads as none: with its image's summary only, as
/// [`flashing_state`] keeps it (to be stored so again); `null` when it is
/// no such state.
pub fn stored_state_0_6(text: &str) -> J {
    if !hub_devices::api::json_nests_within(text.as_bytes(), STORED_STATE_0_6_DEPTH) {
        return J::Null;
    }
    let J::Object(mut o) = serde_json::from_slice(text.as_bytes()).unwrap_or(J::Null) else {
        return J::Null;
    };
    o.retain(|k, v| k == "image" || scalar(v));
    match o.get_mut("image") {
        Some(J::Object(i)) => i.retain(|_, v| scalar(v)),
        Some(i) => *i = J::Null,
        None => {}
    }
    J::Object(o)
}

/// A network kept by an earlier update and not restored yet (the update
/// record's `backup_epid` unless its `restore` is `done`): the one the next
/// update restores when the NCP then holds no network to back up.
pub fn carried(state: &J) -> Option<String> {
    if state["restore"] == "done" {
        return None;
    }
    state["backup_epid"].as_str().map(str::to_string)
}

/// The update record's `restore` when a flash starts: `wanted` (restored
/// once the new firmware runs), `held` (a maintenance image, e.g. an NV
/// clear: never restored onto the firmware that stays, which is often the
/// one being replaced; kept for the next application image), or `none`
/// (nothing kept, or the operator's `restore: false`).
pub fn restore_at_start(requested: bool, kept: bool, maintenance: bool) -> &'static str {
    match (kept, maintenance, requested) {
        (false, _, _) => "none",
        (true, true, _) => "held",
        (true, false, true) => "wanted",
        (true, false, false) => "none",
    }
}

/// After the flash: `pending` (restored at the next start, once the NCP's
/// session is up) for `wanted`; `held` stays; else `none`.
pub fn restore_after_flash(at_start: &str) -> &'static str {
    match at_start {
        "wanted" => "pending",
        "held" => "held",
        _ => "none",
    }
}

/// Whether `ncp/update/restore` is offered: a network kept, its restore
/// not done, not pending, not held for an application image (`wanted`: a
/// flash that did not finish; the caller refuses while one runs).
pub fn restore_offered(state: &J) -> bool {
    state["backup_epid"].is_string() && matches!(state["restore"].as_str(), Some("none" | "failed" | "wanted"))
}

/// At boot after an update that did not finish (`interrupted`, `failed`):
/// when an application answers (`app`), a `wanted` restore becomes
/// `pending`, as after a completed flash. The flash may have been complete
/// (a crash or a power cut during the check of the new firmware), and
/// [`after_switch`] restores only onto an NCP without a network: onto the
/// old firmware with its network nothing happens.
pub fn restore_after_interruption(restore: &str, app: bool) -> Option<&'static str> {
    (app && restore == "wanted").then_some("pending")
}

/// The update record's message for a flash that ended in an interruption.
pub const INTERRUPTED_MESSAGE: &str =
    "the hub restarted during the MG24 update (a power cut or a reset): the MG24 may wait in its bootloader; flash the stored image again";

/// At boot, before the detection, the update record (`ncp_update`) of an
/// update that did not end: `flashing` (the hub restarted while the MG24
/// was in its bootloader) becomes `interrupted`. `true` when it changed:
/// stored before the probes, so a crash in them does not repeat it.
///
/// The phases: `flashing` while the image goes into the MG24's bootloader;
/// `flashed` once it is written and started, when the updater restarts the
/// hub at once and this boot's detection checks the new firmware
/// ([`update_after_detection`]: the updater asks nothing itself, see
/// there); `done`; `failed` (the upload failed, or the MG24 stays in its
/// bootloader); `interrupted`.
pub fn update_interrupted(state: &mut J) -> bool {
    if state["phase"] != "flashing" {
        return false;
    }
    state["phase"] = "interrupted".into();
    state["message"] = INTERRUPTED_MESSAGE.into();
    true
}

/// Whether the boot asks the Gecko bootloader first: an update that did
/// not end (`interrupted`, `failed`) and did not leave the application
/// running (`in_bootloader` not `false`).
pub fn update_suspect(state: &J) -> bool {
    matches!(state["phase"].as_str(), Some("interrupted" | "failed")) && state["in_bootloader"] != false
}

/// Whether the boot checks an NCP update ([`detect_update`]): a `flashed`
/// record (the new firmware), or [`update_suspect`] (a flash that did not
/// end: the bootloader, or the image that answers after all).
pub fn update_check(state: &J) -> bool {
    state["phase"] == "flashed" || update_suspect(state)
}

/// The NCP runs the stored image's firmware: a ZRHP image's `fw` and
/// `build_id`, as its `SYS_NEGOTIATE` tells them.
fn runs_image(image: &J, found: Option<&Found>) -> bool {
    match found {
        Some(Found::Zrhp { fw, build_id, .. }) => {
            image["kind"] == "zrhp" && image["fw"].as_str() == Some(fw.as_str()) && image["build_id"].as_str() == Some(hex(build_id).as_str())
        }
        _ => false,
    }
}

/// At boot, after the detection (`d`), the outcome of the update the
/// record describes; `true` when it changed.
///
/// - `flashed`: the check of the new firmware. ZRHP image: its `fw` and
///   `build_id` must answer; another application: an EmberZNet NCP; a
///   maintenance image (no application): the application that was there.
///   `done` with `verified`, `found` and the message, or `failed` with
///   `in_bootloader` when the bootloader answered. The check runs here and
///   not in the updater: a second ZRHP driver (its two threads' stacks,
///   36 KiB of internal RAM) beside the backend's and the updater's left
///   the classic ESP32's internal RAM empty (0.5.0 HIL: the hub panicked
///   in the probe's `zrhp-link`, or the probe could not start and the new
///   firmware was reported as answering nothing).
/// - [`update_suspect`] (`interrupted`; `failed` with the bootloader left)
///   and the NCP runs exactly the stored ZRHP image (its `fw` and
///   `build_id`): the flash completed (the hub restarted while the new
///   firmware was started or asked, a crash or a power cut; or the
///   application started at a later reset): `done` as after `flashed`, a
///   `wanted` restore `pending`.
/// - `interrupted`, `failed` otherwise: `in_bootloader` from the
///   detection; a `wanted` restore becomes `pending` when an application
///   answers ([`restore_after_interruption`]).
pub fn update_after_detection(state: &mut J, d: &Detection) -> bool {
    let found = d.found.as_ref();
    let app = found.and_then(Found::backend).is_some();
    let phase = state["phase"].as_str().map(str::to_string);
    match phase.as_deref() {
        Some("flashed") => {
            checked(state, found, d, None);
            true
        }
        Some(p @ ("interrupted" | "failed")) if update_suspect(state) && runs_image(&state["image"], found) => {
            let note = if p == "interrupted" { "found at the boot after the hub restarted during the update" } else { "found at a later boot" };
            checked(state, found, d, Some(note));
            if let Some(r) = restore_after_interruption(state["restore"].as_str().unwrap_or_default(), app) {
                state["restore"] = r.into();
            }
            true
        }
        Some("interrupted" | "failed") => {
            state["in_bootloader"] = d.park.into();
            if let Some(r) = restore_after_interruption(state["restore"].as_str().unwrap_or_default(), app) {
                state["restore"] = r.into();
            }
            true
        }
        _ => false,
    }
}

/// The record of a written image after the boot's detection.
/// `note`: how the outcome was found, after the message.
fn checked(state: &mut J, found: Option<&Found>, d: &Detection, note: Option<&str>) {
    let kind = state["image"]["kind"].as_str().unwrap_or_default().to_string();
    let said = found.map_or_else(
        || {
            let why: Vec<String> = d.tried.iter().filter_map(|(p, e)| e.as_ref().map(|e| format!("{}: {e}", p.as_str()))).collect();
            if why.is_empty() { "nothing was asked".to_string() } else { why.join("; ") }
        },
        Found::describe,
    );
    let verified = match (found, kind.as_str()) {
        (Some(Found::Zrhp { .. }), "zrhp") => runs_image(&state["image"], found),
        (Some(Found::Ezsp { .. }), "other") => true,
        // No new application: the one that was there answers.
        (Some(f), "maintenance") => f.backend().is_some(),
        _ => false,
    };
    let bootloader = matches!(found, Some(Found::Bootloader { .. }));
    let message = match (found.and_then(Found::backend).is_some(), verified, kind.as_str()) {
        _ if bootloader => {
            format!("written, but the MG24 stays in its bootloader ({said}): flash the image again (ncp/update/start) or another one")
        }
        (true, true, "maintenance") => format!("written (no application in the image); the MG24's application runs: {said}"),
        (false, _, "maintenance") => format!("written (no application in the image); the MG24's application did not answer ({said})"),
        (true, true, _) => format!("flashed and running: {said}"),
        (true, false, _) => format!("flashed; the NCP answers but not as the image says: {said}"),
        (false, _, _) => format!("flashed; the new firmware did not answer ({said})"),
    };
    state["phase"] = if bootloader { "failed" } else { "done" }.into();
    state["in_bootloader"] = bootloader.into();
    state["found"] = said.into();
    state["verified"] = verified.into();
    state["message"] = match note {
        Some(n) => format!("{message} ({n})"),
        None => message,
    }
    .into();
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_devices::json;

    /// Answers from a script; records the order asked and the resets
    /// (the probes asked before each).
    struct Script {
        ezsp: bool,
        zrhp: bool,
        bootloader: bool,
        /// Asks for Z-Stack (`Some`), and whether one answers.
        znp: Option<bool>,
        asked: Vec<Probe>,
        resets: Vec<usize>,
    }

    impl Prober for Script {
        fn reset_to_app(&mut self) {
            self.resets.push(self.asked.len());
        }

        fn probe(&mut self, p: Probe) -> Result<Found, String> {
            self.asked.push(p);
            let ok = match p {
                Probe::Ezsp => self.ezsp,
                Probe::Zrhp => self.zrhp,
                Probe::Bootloader => self.bootloader,
                Probe::Znp => self.znp == Some(true),
            };
            if !ok {
                return Err("no answer".into());
            }
            Ok(match p {
                Probe::Ezsp => Found::Ezsp { version: "EZSP 13".into(), eui64: None },
                Probe::Zrhp => Found::Zrhp { fw: "0.1.0".into(), build_id: [1; 8], chip: 12, ieee: None, baud: 460_800 },
                Probe::Bootloader => Found::Bootloader { version: Some("2.04.02".into()) },
                Probe::Znp => Found::Znp {
                    product: 1,
                    transport: 2,
                    major: 2,
                    minor: 7,
                    maint: 1,
                    revision: Some(20250321),
                    ieee: Some([0xD4, 0xC3, 0xB2, 0xA1, 0x00, 0x4B, 0x12, 0x00]),
                },
            })
        }

        fn znp(&self) -> bool {
            self.znp.is_some()
        }
    }

    fn ncp(ezsp: bool, zrhp: bool, bootloader: bool) -> Script {
        Script { ezsp, zrhp, bootloader, znp: None, asked: Vec::new(), resets: Vec::new() }
    }

    /// A zigbee-rs NCP that runs and answers is not reset (its log, boot
    /// records included, waits for the backend's LOG credit); one that
    /// does not answer is reset, then asked again with the others; any
    /// other case is reset first, as SONOFF's firmware does.
    #[test]
    fn a_running_zrhp_ncp_is_not_reset() {
        use BackendKind::{Ezsp, Zrhp};
        for setting in [Setting::Auto, Setting::Zrhp] {
            let mut s = ncp(false, true, false);
            let d = detect(setting, Some(Zrhp), false, &mut s);
            assert_eq!((d.backend, d.why, d.found.is_some()), (Zrhp, "detected", true), "{setting:?}");
            assert_eq!((s.asked.as_slice(), s.resets.as_slice()), (&[Probe::Zrhp][..], &[][..]), "{setting:?}");
        }
        let mut s = ncp(true, false, false);
        let d = detect(Setting::Auto, Some(Zrhp), false, &mut s);
        assert_eq!(d.backend, Ezsp);
        assert_eq!((s.asked.as_slice(), s.resets.as_slice()), (&[Probe::Zrhp, Probe::Zrhp, Probe::Ezsp][..], &[1][..]));
        let mut s = ncp(false, false, false);
        assert_eq!(detect(Setting::Zrhp, None, false, &mut s).why, "setting");
        assert_eq!((s.asked.as_slice(), s.resets.as_slice()), (&[Probe::Zrhp][..], &[1][..]));
        for (setting, hint, suspect) in [
            (Setting::Auto, Some(Ezsp), false),
            (Setting::Auto, None, false),
            (Setting::Auto, Some(Zrhp), true),
            (Setting::Ezsp, Some(Zrhp), false),
        ] {
            let mut s = ncp(true, true, true);
            detect(setting, hint, suspect, &mut s);
            assert_eq!(s.resets, [0], "{setting:?} {hint:?} suspect {suspect}");
        }
    }

    #[test]
    fn the_last_ncp_seen_is_asked_first() {
        use Probe::*;
        assert_eq!(order(Setting::Auto, None, false, false), [Ezsp, Zrhp, Bootloader]);
        assert_eq!(order(Setting::Auto, Some(BackendKind::Ezsp), false, false), [Ezsp, Zrhp, Bootloader]);
        assert_eq!(order(Setting::Auto, Some(BackendKind::Zrhp), false, false), [Zrhp, Ezsp, Bootloader]);
        assert_eq!(order(Setting::Auto, Some(BackendKind::Zrhp), true, false), [Bootloader, Zrhp, Ezsp]);
        assert!(order(Setting::Ezsp, Some(BackendKind::Zrhp), false, false).is_empty(), "a fixed setting asks nothing");
        assert_eq!(order(Setting::Zrhp, None, true, false), [Bootloader]);
        // Z-Stack after the others, first when it answered last time; not
        // asked where the radio cannot be one.
        assert_eq!(order(Setting::Auto, None, false, true), [Ezsp, Zrhp, Znp, Bootloader]);
        assert_eq!(order(Setting::Auto, Some(BackendKind::Zrhp), false, true), [Zrhp, Ezsp, Znp, Bootloader]);
        assert_eq!(order(Setting::Auto, Some(BackendKind::Znp), false, true), [Znp, Ezsp, Zrhp, Bootloader]);
        assert_eq!(order(Setting::Auto, Some(BackendKind::Znp), false, false), [Ezsp, Zrhp, Bootloader]);
        assert!(order(Setting::Znp, None, false, true).is_empty());
    }

    #[test]
    fn auto_takes_what_answers() {
        let mut s = ncp(false, true, false);
        let d = detect(Setting::Auto, Some(BackendKind::Ezsp), false, &mut s);
        assert_eq!((d.backend, d.park, d.why), (BackendKind::Zrhp, false, "detected"));
        assert_eq!(s.asked, [Probe::Ezsp, Probe::Zrhp], "stops at the first answer");
        assert_eq!(d.tried[0].1.as_deref(), Some("no answer"));

        let mut s = ncp(true, false, false);
        let d = detect(Setting::Auto, Some(BackendKind::Zrhp), false, &mut s);
        assert_eq!(d.backend, BackendKind::Ezsp);
        // The ZRHP NCP asked before and after its reset.
        assert_eq!(d.to_json()["probes"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn a_bootloader_parks_the_last_backend() {
        let mut s = ncp(false, false, true);
        let d = detect(Setting::Auto, Some(BackendKind::Zrhp), false, &mut s);
        assert_eq!((d.backend, d.park), (BackendKind::Zrhp, true));
        assert_eq!(s.asked, [Probe::Zrhp, Probe::Zrhp, Probe::Ezsp, Probe::Bootloader]);
        // An update that did not finish: the bootloader first, nothing
        // else is sent.
        let mut s = ncp(true, true, true);
        let d = detect(Setting::Auto, Some(BackendKind::Ezsp), true, &mut s);
        assert_eq!((d.backend, d.park, s.asked.len()), (BackendKind::Ezsp, true, 1));
        // A fixed setting with an update that did not finish.
        let mut s = ncp(false, false, true);
        let d = detect(Setting::Zrhp, Some(BackendKind::Ezsp), true, &mut s);
        assert_eq!((d.backend, d.park), (BackendKind::Zrhp, true));
    }

    /// A host that asks for Z-Stack too finds a TI stick after the
    /// others found nothing, says what it runs, and asks it first the next
    /// time (it answered: nothing else is sent).
    #[test]
    fn auto_finds_a_z_stack_radio_last_then_first() {
        let mut s = Script { znp: Some(true), ..ncp(false, false, false) };
        let d = detect(Setting::Auto, None, false, &mut s);
        assert_eq!((d.backend, d.why), (BackendKind::Znp, "detected"));
        assert_eq!(s.asked, [Probe::Ezsp, Probe::Zrhp, Probe::Znp]);
        let f = d.found.as_ref().unwrap();
        assert_eq!(f.describe(), "TI Z-Stack NCP, Z-Stack 3.x.0 20250321 (MT 2.7.1, transport 2), IEEE 00124b00a1b2c3d4");
        let id = &d.to_json()["identity"];
        assert_eq!((&id["backend"], &id["ieee"]), (&json!("znp"), &json!("00124b00a1b2c3d4")));
        assert_eq!(id["version"], json!({"product": 1, "product_name": "Z-Stack 3.x.0", "transport": 2, "major": 2, "minor": 7, "maint": 1, "revision": 20250321}));

        let mut s = Script { znp: Some(true), ..ncp(true, true, false) };
        let d = detect(Setting::Auto, Some(BackendKind::Znp), false, &mut s);
        assert_eq!((d.backend, s.asked.as_slice()), (BackendKind::Znp, &[Probe::Znp][..]));
        // An EmberZNet stick in its place: Z-Stack asked first, then EZSP.
        let mut s = Script { znp: Some(false), ..ncp(true, false, false) };
        let d = detect(Setting::Auto, Some(BackendKind::Znp), false, &mut s);
        assert_eq!((d.backend, s.asked.as_slice()), (BackendKind::Ezsp, &[Probe::Znp, Probe::Ezsp][..]));
        // Nothing answers: the backend of the last radio seen.
        let mut s = Script { znp: Some(false), ..ncp(false, false, false) };
        assert_eq!(detect(Setting::Auto, Some(BackendKind::Znp), false, &mut s).backend, BackendKind::Znp);
    }

    #[test]
    fn nothing_answers_the_last_backend_runs_unparked() {
        let mut s = ncp(false, false, false);
        let d = detect(Setting::Auto, Some(BackendKind::Zrhp), false, &mut s);
        assert_eq!((d.backend, d.park, d.found.is_none()), (BackendKind::Zrhp, false, true));
        let d = detect(Setting::Auto, None, false, &mut ncp(false, false, false));
        assert_eq!(d.backend, BackendKind::Ezsp);
        let d = detect(Setting::Zrhp, None, false, &mut ncp(true, false, false));
        assert_eq!((d.backend, d.why), (BackendKind::Zrhp, "setting"));
    }

    fn backup(ieee: &str) -> J {
        json!({"extended_pan_id": "dddddddddddddddd", "coordinator_ieee": ieee, "network_key": {"key": "00".repeat(16)}})
    }

    #[test]
    fn a_kept_network_goes_only_onto_an_empty_ncp_under_its_ieee() {
        let empty = json!({"state": "none", "ncp": {"ieee": "020100000000515a"}});
        assert_eq!(after_switch(&empty, &backup("020100000000515A")), AfterSwitch::Restore);
        assert!(matches!(after_switch(&empty, &backup("b0e8e8fffe0a0b0c")), AfterSwitch::Refuse(w) if w.contains("coordinator IEEE")));
        // The IEEE unknown (no SYS_GET_INFO): the NCP decides.
        assert_eq!(after_switch(&json!({"state": "none"}), &backup("b0e8e8fffe0a0b0c")), AfterSwitch::Restore);
        let same = json!({"state": "up", "ext_pan_id": "dddddddddddddddd"});
        assert_eq!(after_switch(&same, &backup("x")), AfterSwitch::Done);
        // The same network, but its restore did not end.
        let mut half = same.clone();
        half["restore_pending"] = json!({"kind": "restore", "ext_pan_id": "dddddddddddddddd", "attempts": 1, "since": 0});
        assert!(matches!(after_switch(&half, &backup("x")), AfterSwitch::Refuse(w) if w.contains("incomplete")));
        let other = json!({"state": "up", "ext_pan_id": "eeeeeeeeeeeeeeee"});
        assert!(matches!(after_switch(&other, &backup("x")), AfterSwitch::Refuse(w) if w.contains("another network")));
        assert!(matches!(after_switch(&empty, &json!({"extended_pan_id": "dd"})), AfterSwitch::Refuse(_)));
    }

    #[test]
    fn any_network_the_ncp_holds_is_backed_up_first() {
        let held = |state: &str, session: &str| json!({"state": state, "session": session});
        // Up, or formed and not up (networkInit without NETWORK_UP, or
        // failed otherwise than NOT_JOINED): backed up, required unless force.
        for st in ["up", "formed_down"] {
            assert_eq!(before_flash(Some(&held(st, "ready")), false, false), BeforeFlash::Backup { required: true }, "{st}");
            assert_eq!(before_flash(Some(&held(st, "ready")), true, true), BeforeFlash::Backup { required: false }, "{st}");
            // No session: the state is stale, nothing can be backed up.
            assert_eq!(before_flash(Some(&held(st, "down")), true, false), BeforeFlash::Skip, "{st}");
            assert!(matches!(before_flash(Some(&held(st, "resuming")), false, false), BeforeFlash::Refuse(_)), "{st}");
        }
        assert_eq!(before_flash(Some(&json!({"session": "ready"})), false, false), BeforeFlash::Backup { required: true }, "state unknown");
        // No network on an NCP that answers: nothing to lose.
        assert_eq!(before_flash(Some(&held("none", "ready")), false, false), BeforeFlash::Skip);
        // A stored network held down (not the hub's): refused unless force
        // or a network kept earlier.
        let stored = json!({"state": "none", "session": "ready", "held": {"stored": "network", "channel": 15}});
        assert!(matches!(before_flash(Some(&stored), false, false), BeforeFlash::Refuse(w) if w.contains("network/adopt")));
        assert_eq!(before_flash(Some(&stored), false, true), BeforeFlash::Skip);
        assert_eq!(before_flash(Some(&stored), true, false), BeforeFlash::Skip);
        // An NCP that does not answer, the bring-up boot: only with a kept
        // network or force.
        assert!(matches!(before_flash(Some(&held("none", "down")), false, false), BeforeFlash::Refuse(w) if w.contains("force")));
        assert_eq!(before_flash(Some(&held("none", "down")), true, false), BeforeFlash::Skip);
        assert!(matches!(before_flash(None, false, false), BeforeFlash::Refuse(w) if w.contains("bring-up")));
        assert_eq!(before_flash(None, false, true), BeforeFlash::Skip);
        // A failed backup refuses unless force.
        assert!(backed_up(true, Err("x".into())).unwrap_err().contains("nothing was changed"));
        assert_eq!(backed_up(false, Err("x".into())), Ok(None));
        assert_eq!(backed_up(true, Ok(json!({"extended_pan_id": "dd"}))), Ok(Some("dd".into())));
    }

    /// The way back to EmberZNet: the NV clear (a maintenance image) keeps
    /// the network but restores nothing (not onto the zigbee-rs NCP that
    /// stays, whose NV overlaps EmberZNet's NVM3), whatever was asked; the
    /// stock image after it restores the kept network.
    #[test]
    fn the_nv_clear_holds_the_kept_network_for_the_next_application() {
        // Step 1: the NV clear, the ZRHP network up and backed up.
        let info = json!({"state": "up", "session": "ready"});
        assert_eq!(before_flash(Some(&info), false, false), BeforeFlash::Backup { required: true });
        let epid = backed_up(true, Ok(json!({"extended_pan_id": "dddddddddddddddd"}))).unwrap();
        for requested in [true, false] {
            assert_eq!(restore_at_start(requested, epid.is_some(), true), "held");
        }
        let st = json!({"backup_epid": epid, "restore": restore_after_flash("held")});
        assert_eq!(st["restore"], "held", "not restored at the next start");
        assert!(!restore_offered(&st), "no restore by hand onto the cleared NCP");
        // Step 2: SONOFF's image; the zigbee-rs NCP runs no network now.
        let carried = carried(&st);
        assert_eq!(carried.as_deref(), Some("dddddddddddddddd"));
        assert_eq!(before_flash(Some(&json!({"state": "none", "session": "ready"})), carried.is_some(), false), BeforeFlash::Skip);
        let at_start = restore_at_start(true, carried.is_some(), false);
        assert_eq!((at_start, restore_after_flash(at_start)), ("wanted", "pending"));
        // ... restored onto EmberZNet at the next start (after_switch).
        let done = json!({"backup_epid": carried, "restore": "done"});
        assert_eq!(super::carried(&done), None);
        assert!(!restore_offered(&done));
        assert!(restore_offered(&json!({"backup_epid": "dd", "restore": "failed"})));
        assert!(restore_offered(&json!({"backup_epid": "dd", "restore": "none"})));
        assert!(!restore_offered(&json!({"backup_epid": "dd", "restore": "pending"})));
    }

    /// HIL of 974b3241: the flash completed, the hub crashed while it
    /// asked the new firmware; the kept network is restored once the
    /// firmware answers at a later boot (and by hand meanwhile).
    #[test]
    fn a_flash_cut_short_after_the_upload_still_restores_the_kept_network() {
        let st = json!({"phase": "interrupted", "backup_epid": "4e5f6a7b8c9d0e1f", "restore": "wanted"});
        assert!(restore_offered(&st));
        assert_eq!(restore_after_interruption("wanted", true), Some("pending"));
        assert_eq!(restore_after_interruption("wanted", false), None, "no application answers: nothing yet");
        assert_eq!(restore_after_interruption("held", true), None);
        assert_eq!(restore_after_interruption("done", true), None);
    }

    /// The image `Script`'s ZRHP NCP runs.
    fn zrhp_image() -> J {
        json!({"kind": "zrhp", "fw": "0.1.0", "build_id": "0101010101010101"})
    }

    /// One boot after an update as `ncp::detect_now` runs it: the record
    /// before the probes, the detection, the record after it.
    fn boot_after_update(st: &mut J, s: &mut Script) -> Detection {
        boot_after_update_with(Setting::Auto, Some(BackendKind::Zrhp), st, s)
    }

    fn boot_after_update_with(setting: Setting, hint: Option<BackendKind>, st: &mut J, s: &mut Script) -> Detection {
        update_interrupted(st);
        let d = detect_update(setting, hint, update_suspect(st), update_check(st), s);
        update_after_detection(st, &d);
        d
    }

    /// The updater writes the image, starts it and restarts the hub at
    /// once (`flashed`); the boot after it checks the new firmware, not the
    /// updater (0.5.0 HIL on the Dongle Max: a second ZRHP driver beside
    /// the backend's ran the internal RAM dry).
    #[test]
    fn a_flash_is_checked_by_the_boot_after_it() {
        let flashed = json!({"phase": "flashed", "image": zrhp_image(), "in_bootloader": false, "restore": "pending", "backup_epid": "dd"});
        assert!(!update_suspect(&flashed), "the application was started: asked first, without a reset");

        let mut st = flashed.clone();
        let mut s = ncp(false, true, true);
        boot_after_update(&mut st, &mut s);
        assert_eq!(s.asked, [Probe::Zrhp]);
        assert_eq!((&st["phase"], &st["verified"], &st["in_bootloader"]), (&json!("done"), &json!(true), &json!(false)));
        assert_eq!(st["message"], "flashed and running: zigbee-rs ZRHP NCP 0.1.0 (build 0101010101010101, chip 12) at 460800 Bd");
        assert_eq!(st["restore"], "pending", "the kept network follows once the session is up");
        assert!(!update_after_detection(&mut st, &detect(Setting::Auto, None, false, &mut ncp(false, true, false))), "done stays");

        // Another build answers.
        let mut st = json!({"phase": "flashed", "image": {"kind": "zrhp", "fw": "0.1.0", "build_id": "0202020202020202"}});
        boot_after_update(&mut st, &mut ncp(false, true, false));
        assert_eq!((&st["phase"], &st["verified"]), (&json!("done"), &json!(false)));
        assert!(st["message"].as_str().unwrap().starts_with("flashed; the NCP answers but not as the image says"));

        // Nothing answers: why, probe by probe.
        let mut st = flashed.clone();
        boot_after_update(&mut st, &mut ncp(false, false, false));
        assert_eq!((&st["phase"], &st["verified"]), (&json!("done"), &json!(false)));
        assert_eq!(st["found"], "zrhp: no answer; zrhp: no answer; ezsp: no answer; bootloader: no answer");
        assert!(st["message"].as_str().unwrap().starts_with("flashed; the new firmware did not answer (zrhp: no answer;"));

        // The application did not start: the bootloader answers.
        let mut st = flashed.clone();
        boot_after_update(&mut st, &mut ncp(false, false, true));
        assert_eq!((&st["phase"], &st["in_bootloader"], &st["verified"]), (&json!("failed"), &json!(true), &json!(false)));
        assert!(update_suspect(&st), "the next boot asks the bootloader first");

        // SONOFF's EmberZNet (another application) and an NV clear (no application).
        let mut st = json!({"phase": "flashed", "image": {"kind": "other"}});
        boot_after_update(&mut st, &mut ncp(true, false, false));
        assert_eq!((&st["phase"], &st["verified"]), (&json!("done"), &json!(true)));
        let mut st = json!({"phase": "flashed", "image": {"kind": "maintenance"}});
        boot_after_update(&mut st, &mut ncp(false, true, false));
        assert_eq!((&st["phase"], &st["verified"]), (&json!("done"), &json!(true)));
        assert!(st["message"].as_str().unwrap().starts_with("written (no application in the image); the MG24's application runs"));

        // A fixed `ncp_backend`: the check asks as `auto` does (a fixed
        // setting alone asks its protocol at most, `ezsp` nothing); the
        // setting then chooses the backend. The updater stored the image's
        // protocol as the one seen last.
        use BackendKind::{Ezsp, Zrhp};
        for (setting, fixed) in [(Setting::Ezsp, Ezsp), (Setting::Zrhp, Zrhp)] {
            // The zigbee-rs image runs.
            let mut st = flashed.clone();
            let mut s = ncp(false, true, false);
            let d = boot_after_update_with(setting, Some(Zrhp), &mut st, &mut s);
            assert_eq!((&st["phase"], &st["verified"]), (&json!("done"), &json!(true)), "{setting:?}");
            assert_eq!(s.asked, [Probe::Zrhp], "{setting:?}");
            assert_eq!((d.setting, d.backend, d.park), (setting, fixed, false), "{setting:?}");
            assert_eq!(d.why, if fixed == Zrhp { "detected" } else { "setting" }, "{setting:?}");
            // SONOFF's EmberZNet image runs.
            let mut st = json!({"phase": "flashed", "image": {"kind": "other"}});
            let d = boot_after_update_with(setting, Some(Ezsp), &mut st, &mut ncp(true, false, false));
            assert_eq!((&st["phase"], &st["verified"]), (&json!("done"), &json!(true)), "{setting:?}");
            assert_eq!((d.backend, d.park), (fixed, false), "{setting:?}");
            // The MG24 stays in its bootloader: found, the UART parked.
            let mut st = flashed.clone();
            let mut s = ncp(false, false, true);
            let d = boot_after_update_with(setting, Some(Zrhp), &mut st, &mut s);
            assert_eq!(s.asked.last(), Some(&Probe::Bootloader), "{setting:?}");
            assert_eq!((&st["phase"], &st["in_bootloader"]), (&json!("failed"), &json!(true)), "{setting:?}");
            assert_eq!((d.backend, d.park), (fixed, true), "{setting:?}");
            // The next boot asks the bootloader first; the image answers after all.
            let mut s = ncp(false, true, false);
            let d = boot_after_update_with(setting, Some(Zrhp), &mut st, &mut s);
            assert_eq!(s.asked, [Probe::Bootloader, Probe::Zrhp], "{setting:?}");
            assert_eq!((&st["phase"], &st["verified"], d.backend, d.park), (&json!("done"), &json!(true), fixed, false), "{setting:?}");
            assert!(st["message"].as_str().unwrap().ends_with("(found at a later boot)"), "{setting:?}");
            // Without an update to check, a fixed setting asks as before.
            let mut s = ncp(true, true, true);
            let d = detect_update(setting, Some(Zrhp), false, false, &mut s);
            assert_eq!(s.asked, if fixed == Zrhp { vec![Probe::Zrhp] } else { vec![] }, "{setting:?}");
            assert_eq!(d.backend, fixed);
        }
    }

    /// 0.5.0 HIL: the flash completed and the hub crashed before the
    /// update ended (`flashing` left in NVS). The boot finds the stored
    /// image running: `done`, not `interrupted` with "flash the stored
    /// image again"; another firmware or the bootloader keep `interrupted`.
    #[test]
    fn a_flash_cut_short_after_the_upload_is_done_when_the_image_answers() {
        let flashing = json!({"phase": "flashing", "image": zrhp_image(), "restore": "wanted", "backup_epid": "dd"});
        let mut st = flashing.clone();
        assert!(update_interrupted(&mut st));
        assert_eq!((&st["phase"], &st["message"]), (&json!("interrupted"), &json!(INTERRUPTED_MESSAGE)));
        assert!(update_suspect(&st), "the bootloader first");

        let mut st = flashing.clone();
        let mut s = ncp(false, true, false);
        let d = boot_after_update(&mut st, &mut s);
        assert_eq!(s.asked, [Probe::Bootloader, Probe::Zrhp], "the menu did not answer, the application did");
        assert_eq!(d.backend, BackendKind::Zrhp);
        assert_eq!((&st["phase"], &st["verified"], &st["in_bootloader"]), (&json!("done"), &json!(true), &json!(false)));
        assert!(st["message"].as_str().unwrap().starts_with("flashed and running: zigbee-rs ZRHP NCP 0.1.0"));
        assert!(st["message"].as_str().unwrap().ends_with("(found at the boot after the hub restarted during the update)"));
        assert_eq!(st["restore"], "pending");

        // An `interrupted` record of an earlier boot is corrected too.
        let mut st = json!({"phase": "interrupted", "message": INTERRUPTED_MESSAGE, "image": zrhp_image(), "restore": "done"});
        boot_after_update(&mut st, &mut ncp(false, true, false));
        assert_eq!((&st["phase"], &st["restore"]), (&json!("done"), &json!("done")));

        // The old firmware (another build) answers: still interrupted.
        let mut st = json!({"phase": "flashing", "image": {"kind": "zrhp", "fw": "0.1.0", "build_id": "0202020202020202"}, "restore": "wanted"});
        boot_after_update(&mut st, &mut ncp(false, true, false));
        assert_eq!((&st["phase"], &st["in_bootloader"], &st["restore"]), (&json!("interrupted"), &json!(false), &json!("pending")));
        assert_eq!(st["message"], INTERRUPTED_MESSAGE);
        // The bootloader: parked, flash again.
        let mut st = flashing.clone();
        boot_after_update(&mut st, &mut ncp(false, false, true));
        assert_eq!((&st["phase"], &st["in_bootloader"], &st["restore"]), (&json!("interrupted"), &json!(true), &json!("wanted")));
    }

    /// The guard in NVS: every change stored at once.
    #[derive(Default)]
    struct Nvs(std::cell::RefCell<ZrhpGuard>);

    impl GuardCell for Nvs {
        fn update(&self, f: &mut dyn FnMut(&mut ZrhpGuard)) {
            f(&mut self.0.borrow_mut());
        }
    }

    impl Nvs {
        fn get(&self) -> ZrhpGuard {
            self.0.borrow().clone()
        }
    }

    /// Where a boot crashes.
    #[derive(Clone, Copy, PartialEq)]
    enum Crash {
        Nowhere,
        /// In the ZRHP probe (HIL of 974b3241).
        Probe,
        /// In the ZRHP backend's start window.
        Backend,
    }

    /// The NCP of a boot; a crash in the ZRHP probe ends the boot with
    /// what NVS held then.
    struct Mg24<'a> {
        nvs: &'a Nvs,
        ezsp: bool,
        zrhp: bool,
        crash: Crash,
        crashed_with: Option<ZrhpGuard>,
        asked: Vec<Probe>,
    }

    impl Prober for Mg24<'_> {
        fn reset_to_app(&mut self) {}

        fn probe(&mut self, p: Probe) -> Result<Found, String> {
            self.asked.push(p);
            match p {
                Probe::Zrhp if self.crash == Crash::Probe => {
                    self.crashed_with = Some(self.nvs.get());
                    Err("crashed".into())
                }
                Probe::Zrhp if self.zrhp => Ok(Found::Zrhp { fw: "0.1.0".into(), build_id: [1; 8], chip: 12, ieee: None, baud: 460_800 }),
                Probe::Ezsp if self.ezsp => Ok(Found::Ezsp { version: "EZSP 13".into(), eui64: None }),
                _ => Err("no answer".into()),
            }
        }
    }

    struct Boot {
        d: Option<Detection>,
        skipped: bool,
        crashed: bool,
        asked: Vec<Probe>,
    }

    /// One boot as the firmware runs it (`ncp::detect_now`, then the ZRHP
    /// backend's start window: armed, the streak ended once it passed).
    fn boot(nvs: &Nvs, last_crashed: bool, fw: &str, hint: Option<BackendKind>, ezsp: bool, zrhp: bool, crash: Crash) -> Boot {
        let mut mg24 = Mg24 { nvs, ezsp, zrhp, crash, crashed_with: None, asked: Vec::new() };
        let (d, skipped) = detect_guarded(Setting::Auto, hint, false, false, &mut mg24, nvs, last_crashed, fw);
        let asked = std::mem::take(&mut mg24.asked);
        if let Some(at) = mg24.crashed_with {
            *nvs.0.borrow_mut() = at;
            return Boot { d: None, skipped, crashed: true, asked };
        }
        if d.backend == BackendKind::Zrhp {
            nvs.update(&mut ZrhpGuard::arm);
            if crash == Crash::Backend {
                return Boot { d: Some(d), skipped, crashed: true, asked };
            }
            nvs.update(&mut ZrhpGuard::end_streak);
        }
        Boot { d: Some(d), skipped, crashed: false, asked }
    }

    /// Review of #106: under `auto` with the ZRHP NCP seen last, the probe
    /// answers at every boot and the backend after it crashes; the probe
    /// must not end the streak, the guard trips at the third boot.
    #[test]
    fn a_crashing_zrhp_backend_trips_the_guard_under_auto() {
        let nvs = Nvs::default();
        let zrhp = Some(BackendKind::Zrhp);
        let mut last = false;
        for n in 1..=2 {
            let b = boot(&nvs, last, "fw1", zrhp, false, true, Crash::Backend);
            assert!(!b.skipped && b.crashed, "boot {n}");
            assert_eq!(b.d.unwrap().backend, BackendKind::Zrhp);
            assert_eq!(nvs.get().crashes, n - 1, "the probe's answer keeps the count");
            last = b.crashed;
        }
        let b = boot(&nvs, last, "fw1", zrhp, false, true, Crash::Backend);
        let d = b.d.unwrap();
        assert!(b.skipped && !b.crashed);
        assert_eq!((d.backend, d.park, d.why), (BackendKind::Ezsp, true, ZRHP_GUARD_WHY));
        assert!(!b.asked.contains(&Probe::Zrhp), "nothing ZRHP runs: {:?}", b.asked);
        // Skipped again at the next boots, crash-free (a power cut).
        assert!(boot(&nvs, false, "fw1", zrhp, false, true, Crash::Backend).skipped);
        // A skipping boot ran 10 minutes: the next boot tries ZRHP once;
        // it crashes again, the one after skips.
        nvs.update(&mut ZrhpGuard::clean_uptime);
        let b = boot(&nvs, false, "fw1", zrhp, false, true, Crash::Backend);
        assert!(!b.skipped && b.crashed, "the retry");
        assert!(boot(&nvs, true, "fw1", zrhp, false, true, Crash::Backend).skipped);
        assert_eq!(nvs.get().crashes, 3);
        // A hub update starts afresh; its backend gets through its start.
        let b = boot(&nvs, false, "fw2", zrhp, false, true, Crash::Nowhere);
        assert!(!b.skipped && !b.crashed);
        assert_eq!(nvs.get(), ZrhpGuard { firmware: "fw2".into(), ..ZrhpGuard::default() });
    }

    /// HIL of 974b3241: the ZRHP probe itself crashed at every boot.
    #[test]
    fn a_crashing_zrhp_probe_trips_the_guard() {
        let nvs = Nvs::default();
        let ezsp = Some(BackendKind::Ezsp);
        let b = boot(&nvs, false, "fw", ezsp, false, true, Crash::Probe);
        assert!(b.crashed && b.d.is_none());
        assert!(nvs.get().armed, "a crash in the probe leaves the marker");
        assert!(boot(&nvs, true, "fw", ezsp, false, true, Crash::Probe).crashed);
        let b = boot(&nvs, true, "fw", ezsp, false, true, Crash::Probe);
        assert!(b.skipped && !b.crashed);
        assert_eq!(b.asked, [Probe::Ezsp, Probe::Bootloader], "the ZRHP probe is not asked");
        // An EmberZNet NCP found in a skipping boot runs normally.
        let b = boot(&nvs, false, "fw", ezsp, true, false, Crash::Nowhere);
        assert_eq!((b.d.unwrap().backend, b.skipped), (BackendKind::Ezsp, true));
        assert!(nvs.get().tripped(), "a skipping boot ends nothing");
    }

    #[test]
    fn a_zrhp_path_that_ran_through_ends_the_streak() {
        let nvs = Nvs::default();
        let zrhp = Some(BackendKind::Zrhp);
        assert!(boot(&nvs, false, "fw", zrhp, false, true, Crash::Backend).crashed);
        // A power cut while armed counts nothing.
        assert!(boot(&nvs, false, "fw", zrhp, false, true, Crash::Backend).crashed);
        assert_eq!(nvs.get().crashes, 0);
        // The backend got through its start window after a crash.
        let b = boot(&nvs, true, "fw", zrhp, false, true, Crash::Nowhere);
        assert!(!b.crashed && !b.skipped);
        assert_eq!(nvs.get().crashes, 0);
        // Another backend chosen without skipping: ended too.
        boot(&nvs, false, "fw", zrhp, false, true, Crash::Backend);
        boot(&nvs, true, "fw", zrhp, true, false, Crash::Nowhere);
        assert_eq!((nvs.get().crashes, nvs.get().armed), (0, false));
        // Stored form.
        let g = ZrhpGuard { armed: true, crashes: 2, firmware: "ab".into(), retry: true };
        assert_eq!(ZrhpGuard::from_json(&g.to_json()), g);
        assert_eq!(ZrhpGuard::from_json(&J::Null), ZrhpGuard::default());
    }

    #[test]
    fn settings_round_trip() {
        for s in [Setting::Auto, Setting::Ezsp, Setting::Zrhp] {
            assert_eq!(Setting::parse(s.as_str()), Some(s));
        }
        // Only an image built for a TI radio takes it.
        let znp = Setting::parse("znp");
        assert_eq!(znp, cfg!(feature = "znp").then_some(Setting::Znp));
        if let Some(s) = znp {
            assert_eq!(s.as_str(), "znp");
            // No EmberZNet or zigbee-rs probe of a TI radio: reset only.
            let mut p = ncp(true, true, false);
            let d = detect(s, Some(BackendKind::Ezsp), false, &mut p);
            assert_eq!((d.backend, d.why, d.found), (BackendKind::Znp, "setting", None));
            assert_eq!((p.asked.as_slice(), p.resets.as_slice()), (&[][..], &[0][..]));
        }
    }
    /// What the firmware stores for itself reads back whole: the gateways'
    /// update states (the MG24's image summary, the CC2652's), an update
    /// state as its restore ends, the ZRHP crash guard.
    #[test]
    fn stored_states_read_back_whole() {
        let mg24 = json!({"size": 200_000, "sha256": "ab", "crc32": "0102", "kind": "zrhp", "fw": "0.1.8",
            "build_id": "cd", "app_type": 1, "app_version": "1.2.3", "program": "0x0..0x1", "signed": false, "known": null});
        let mut st = flashing_state(&mg24, Some("ee".into()), restore_at_start(true, true, false));
        st["from"] = "ezsp".into();
        st["attempts"] = 0.into();
        assert_eq!(stored_json(&st.to_string()), st);
        assert_eq!(stored_json(&mg24.to_string()), mg24, "the stored image (ncp_image)");
        let cc = json!({"size": 360_448, "digest": "00", "bootloader": "DIO_15"});
        let mut st = flashing_state(&cc, None, restore_at_start(false, false, false));
        st["phase"] = "flashed".into();
        st["restore"] = "done".into();
        st["restore_message"] = "restored".into();
        assert_eq!(stored_json(&st.to_string()), st);
        let g = ZrhpGuard { armed: true, crashes: 2, firmware: "zrh-gw90 0.6.0".into(), retry: false };
        assert_eq!(ZrhpGuard::from_json(&stored_json(&g.to_json().to_string())), g);
        // An image's nested values stay out of the state; deeper JSON, or
        // not JSON, reads as none.
        assert_eq!(flashing_state(&json!({"size": 1, "parts": {"app": {}}}), None, "none")["image"], json!({"size": 1}));
        assert_eq!(stored_json(r#"{"a": {"b": {"c": 1}}}"#), J::Null);
        assert_eq!(stored_json("{"), J::Null);
    }

    /// 0.6.0's S3 image stored its H2 update's state with the staged set's
    /// image whole (4 deep): read so, the kept network and its restore
    /// stay, and it reads back once stored flat.
    #[test]
    fn a_state_0_6_0_stored_reads_with_its_kept_network() {
        let old = json!({"phase": "flashed", "flasher": "esp-rom", "backup_epid": "dddddddddddddddd", "restore": "pending",
            "attempts": 0, "in_loader": false, "message": "written",
            "image": {"kind": "zrhp", "fw": "0.1.8", "chip": "ESP32-H2", "size": 774000, "sha256": "ab",
                "parts": {"app": {"size": 774000, "sha256": "ab", "offset": 65536}, "bootloader": {"size": 3000, "sha256": "cd", "offset": 0}}}});
        let text = old.to_string();
        assert_eq!(stored_json(&text), J::Null);
        let st = stored_state_0_6(&text);
        assert_eq!((st["restore"].as_str(), carried(&st)), (Some("pending"), Some("dddddddddddddddd".into())));
        assert_eq!((st["image"]["fw"].as_str(), st["image"].get("parts")), (Some("0.1.8"), None));
        assert_eq!(stored_json(&st.to_string()), st);
        assert_eq!(stored_state_0_6(r#"{"a": {"b": {"c": {"d": {"e": 1}}}}}"#), J::Null);
    }

}
