//! `auto`'s probes on a desktop or server: the radio on a serial port or
//! behind a serial-over-TCP bridge, asked for every backend
//! (`hub_app::backend::select`: EZSP, ZRHP, then Z-Stack). The Linux
//! daemon's `backend = auto` and `--probe`, and `hubctl probe`.

use std::time::{Duration, Instant};

use hub_app::backend::select::{self, Detection, Found, Probe, ProbeTimes, Prober, Setting};
use hub_link::TcpLink;
use hub_ncp::transport::{Line, NcpControl};
use hub_znp::host::DynTransport;
use serde_json::{Value as J, json};

use crate::serial::SerialLink;

/// How long Z-Stack takes to answer after its reset line (a CC2652P
/// stick: 3.6 to 4.4 s).
const ZSTACK_BOOT: Duration = Duration::from_secs(6);
/// How long a remote Z-Stack is pinged: each ping crosses the LAN twice.
const ZNP_REMOTE_WINDOW: Duration = Duration::from_secs(2);

/// Where the probes ask.
#[derive(Clone, Copy)]
pub enum Port<'a> {
    Serial(&'a SerialLink),
    Tcp(&'a TcpLink),
}

/// The probes on a [`Port`].
pub struct PortProber<'a> {
    pub port: Port<'a>,
    /// The ZRHP host line (a serial port's rate and flow control; a
    /// remote radio's UART rate when known, else 0).
    pub zrhp_line: Line,
    /// Reset the radio through DTR and RTS before the probes (the
    /// auto-reset circuit of the SONOFF ZBDongle-E/-P; a serial port only).
    pub reset: bool,
    /// A random non-zero ZRHP session cookie.
    pub cookie: Box<dyn FnMut() -> u32 + 'a>,
    /// When the reset line released the radio.
    pub reset_at: Option<Instant>,
}

impl Prober for PortProber<'_> {
    fn probe(&mut self, p: Probe) -> Result<Found, String> {
        let mut times = ProbeTimes::default();
        // Right after the reset line, Z-Stack is still booting.
        if let Some(t) = self.reset_at {
            times.znp_window = times
                .znp_window
                .max(ZSTACK_BOOT.saturating_sub(t.elapsed()));
        }
        let lines = vec![self.zrhp_line];
        match (p, self.port) {
            (Probe::Bootloader, _) => Err("not asked on this host (no NCP update here)".into()),
            (Probe::Ezsp, Port::Serial(s)) => {
                select::probe_ezsp(s.port(), hub_ezsp::SystemClock::default(), times)
            }
            (Probe::Ezsp, Port::Tcp(t)) => {
                select::probe_ezsp(t.port(), hub_ezsp::SystemClock::default(), times)
            }
            (Probe::Zrhp, Port::Serial(s)) => {
                select::probe_zrhp(s.port(), s.port(), lines, (self.cookie)(), times)
            }
            (Probe::Zrhp, Port::Tcp(t)) => {
                select::probe_zrhp(t.port(), t.port(), lines, (self.cookie)(), times)
            }
            // The port as it is: no line touched (an asserted DTR at a
            // reset would hold a CC2652 in its ROM bootloader).
            // Boxed, as the backend's: the host's code once.
            (Probe::Znp, Port::Serial(s)) => {
                let port: DynTransport = Box::new(s.port());
                select::probe_znp(port, hub_znp::SystemClock::default(), times)
            }
            (Probe::Znp, Port::Tcp(t)) => {
                times.znp_window = times.znp_window.max(ZNP_REMOTE_WINDOW);
                let port: DynTransport = Box::new(t.port());
                select::probe_znp(port, hub_znp::SystemClock::default(), times)
            }
        }
    }

    fn reset_to_app(&mut self) {
        if let (true, Port::Serial(s)) = (self.reset, self.port) {
            match s.port().reset() {
                Ok(()) => self.reset_at = Some(Instant::now()),
                Err(e) => log::warn!("radio reset (DTR/RTS): {e}"),
            }
        }
    }

    fn znp(&self) -> bool {
        true
    }
}

/// Asks the radio as `auto` does, without a hint (EZSP, ZRHP, then
/// Z-Stack) and writing nothing; what answered as JSON: `radio`,
/// `backend` (null: nothing answered), `found` (one line), `firmware`,
/// `ieee` and the protocol's details (Z-Stack: `version` with
/// `SYS_VERSION`'s fields), `probes` (each with its failure).
pub fn report(radio: &str, prober: &mut PortProber<'_>) -> (Detection, J) {
    let d = select::detect(Setting::Auto, None, false, prober);
    let mut v = d
        .found
        .as_ref()
        .map_or_else(|| json!({"backend": null}), Found::to_json);
    v["radio"] = radio.into();
    v["found"] = d.found.as_ref().map(Found::describe).into();
    v["probes"] = d.to_json()["probes"].clone();
    (d, v)
}
