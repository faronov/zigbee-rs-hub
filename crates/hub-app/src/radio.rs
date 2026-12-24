//! The radio the hub runs on (`docs/remote-radio.md`): the board's own
//! NCP or a **remote radio** behind a serial-over-TCP bridge
//! ([`hub_link`]).
//!
//! - [`RadioConfig`]: the setting the firmware keeps for the next boot
//!   (`hub/radio`, `hub/radio/set`; switching needs a restart). A remote
//!   radio always boots with a definite backend: the one set, or for
//!   `auto` the one that answered when the setting was made ([`probe`]);
//!   nothing is probed at boot, where the network may not be up yet.
//! - [`status_json`], [`info_json`]: what the API reports of a running
//!   remote radio (`network/info`, `network/diagnostics`, `hub/system`;
//!   `hub/info` `radio`).
//!
//! The hub's records are the same whichever radio runs: a remote radio
//! with another network meets the ownership checks of a radio swap (ZRHP:
//! a store of another NCP is not touched; EZSP: records of another
//! network stay closed), and only the operator's confirmation
//! (`network/registry/*`, `network/restore`) changes them.

use std::time::Duration;

use hub_coord::BackendKind;
use hub_link::{LinkStatus, Radio, TcpAddr};
use hub_devices::json;
use serde_json::Value as J;

use crate::backend::select::{Found, Setting};

/// The remote UART rates a bridge may run (`baud`).
pub const BAUD_RANGE: std::ops::RangeInclusive<u32> = 1200..=4_000_000;

/// The radio setting.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RadioConfig {
    /// The board's NCP or a remote radio.
    pub radio: Radio,
    /// The remote radio's backend: `auto`, `ezsp`, `zrhp`, `znp` (images
    /// with the ZNP backend).
    pub backend: Setting,
    /// The bridge's UART rate, when known: the ZRHP link paces itself and
    /// floors its retransmission timeout by it.
    pub baud: Option<u32>,
    /// For `auto`: what answered when the setting was made.
    pub detected: Option<BackendKind>,
}

fn kind_of(s: &str) -> Option<BackendKind> {
    match s {
        "zrhp" => Some(BackendKind::Zrhp),
        "ezsp" => Some(BackendKind::Ezsp),
        "znp" => Some(BackendKind::Znp),
        #[cfg(feature = "zigate")]
        "zigate" => Some(BackendKind::Zigate),
        _ => None,
    }
}

impl RadioConfig {
    /// The stored setting (JSON text); an empty or damaged one is the
    /// local radio.
    pub fn load(text: Option<&str>) -> RadioConfig {
        text.and_then(|t| serde_json::from_slice::<J>(t.as_bytes()).ok()).and_then(|v| RadioConfig::from_json(&v).ok()).unwrap_or_default()
    }

    /// From `{"radio", "backend", "baud", "detected"}`.
    pub fn from_json(v: &J) -> Result<RadioConfig, String> {
        let radio = Radio::parse(v["radio"].as_str().ok_or("radio: `local` or `tcp://host:port`")?)?;
        let backend = match &v["backend"] {
            J::Null => Setting::Auto,
            b => b.as_str().and_then(Setting::parse).ok_or(if cfg!(feature = "znp") {
                "backend: auto, ezsp, zrhp or znp"
            } else {
                "backend: auto, ezsp or zrhp"
            })?,
        };
        let baud = match &v["baud"] {
            J::Null => None,
            b => match b.as_u64() {
                Some(0) => None,
                Some(n) if BAUD_RANGE.contains(&(n as u32)) && n <= u64::from(u32::MAX) => Some(n as u32),
                _ => return Err(format!("baud: the bridge's UART rate, {} to {}", BAUD_RANGE.start(), BAUD_RANGE.end())),
            },
        };
        let detected = v["detected"].as_str().and_then(kind_of);
        Ok(RadioConfig { radio, backend, baud, detected })
    }

    /// The stored form.
    pub fn to_json(&self) -> J {
        json!({
            "radio": self.radio.url(),
            "backend": self.backend.as_str(),
            "baud": self.baud,
            "detected": self.detected.map(BackendKind::as_str),
        })
    }

    /// The remote radio's address (`None`: the local radio).
    pub fn remote(&self) -> Option<&TcpAddr> {
        self.radio.tcp()
    }

    /// The backend a remote radio boots with: the setting's, else the one
    /// detected; `None` when neither is known.
    pub fn remote_backend(&self) -> Option<BackendKind> {
        self.backend.fixed().or(self.detected)
    }
}

/// The backends this image runs on a remote radio (its features).
pub fn remote_backends() -> Vec<BackendKind> {
    let mut v = Vec::new();
    if cfg!(feature = "zrhp") {
        v.push(BackendKind::Zrhp);
    }
    if cfg!(feature = "ezsp") {
        v.push(BackendKind::Ezsp);
    }
    if cfg!(feature = "znp") {
        v.push(BackendKind::Znp);
    }
    v
}

/// Asks the remote radio at `addr` which backend talks to it, every
/// backend of this image in turn (ZRHP, then EZSP, then Z-Stack; a probe
/// of the wrong protocol changes nothing on the radio, `select`), over a
/// link of its own that is closed afterwards. Never on the radio the hub runs on: a
/// second client on a bridge mixes both streams. `cookie`: random, non-zero
/// (the ZRHP probe's).
pub fn probe(addr: &TcpAddr, baud: Option<u32>, cookie: u32, connect: Duration) -> Result<Found, String> {
    let link = hub_link::TcpLink::start(hub_link::TcpConfig::new(addr.clone())).map_err(|e| format!("thread: {e}"))?;
    let r = probe_on(&link, baud, cookie, connect);
    link.shutdown();
    r
}

/// Stack of the EZSP probe's thread (it keeps its host on the stack, as
/// the Dongle-M's detection thread) and of the ZRHP probe's link driver
/// (the backend's uses a fifth of its 32 KiB): internal RAM that the
/// running hub has to spare in pieces only.
#[cfg(any(feature = "zrhp", feature = "ezsp"))]
const PROBE_STACK: usize = 16 * 1024;

fn probe_on(link: &hub_link::TcpLink, baud: Option<u32>, cookie: u32, connect: Duration) -> Result<Found, String> {
    if !link.wait_connected(connect) {
        let why = link.status().last_error.unwrap_or_else(|| "no connection".into());
        return Err(format!("{}: {why}", link.url()));
    }
    #[allow(unused_mut)]
    let mut why: Vec<String> = Vec::new();
    #[cfg(feature = "zrhp")]
    {
        use crate::backend::select::ProbeTimes;
        let times = ProbeTimes { zrhp_per_line: Duration::from_secs(3), zrhp_stack: PROBE_STACK, ..ProbeTimes::default() };
        let lines = vec![hub_ncp::transport::Line { baud: baud.unwrap_or(0), flow: false }];
        // Boxed, as the firmware starts its backends: the driver's code once.
        let (rx, tx): (hub_ncp::transport::DynRx, hub_ncp::transport::DynTx) = (Box::new(link.port()), Box::new(link.port()));
        match crate::backend::select::probe_zrhp(rx, tx, lines, cookie, times) {
            Ok(f) => return Ok(f),
            Err(e) => why.push(format!("ZRHP: {e}")),
        }
    }
    #[cfg(feature = "ezsp")]
    {
        use crate::backend::select::ProbeTimes;
        let times = ProbeTimes { ezsp_rstack_ms: 2500, ..ProbeTimes::default() };
        let port: hub_ezsp::host::DynTransport = Box::new(link.port());
        // The result through a slot, not a channel (one of this type is
        // some 4 KB of code).
        let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
        let put = slot.clone();
        let r = hub_coord::thread::spawn("radio-probe", PROBE_STACK, move || {
            let found = crate::backend::select::probe_ezsp(port, hub_ezsp::SystemClock::default(), times);
            *put.lock().unwrap_or_else(|p| p.into_inner()) = Some(found);
        })
        .map_err(|e| format!("the probe's thread: {e}"))
        .and_then(|h| {
            let _ = h.join();
            slot.lock().unwrap_or_else(|p| p.into_inner()).take().ok_or_else(|| "the probe panicked".to_string())
        })
        .and_then(|r| r);
        match r {
            Ok(f) => return Ok(f),
            Err(e) => why.push(format!("EZSP: {e}")),
        }
    }
    #[cfg(feature = "znp")]
    {
        use crate::backend::select::ProbeTimes;
        // A ping's answer crosses the LAN twice: two seconds of pings.
        let times = ProbeTimes { znp_window: Duration::from_secs(2), ..ProbeTimes::default() };
        // Boxed, as the backend's: the host's code once.
        let port: hub_znp::host::DynTransport = Box::new(link.port());
        match crate::backend::select::probe_znp(port, hub_znp::SystemClock::default(), times) {
            Ok(f) => return Ok(f),
            Err(e) => why.push(format!("Z-Stack: {e}")),
        }
    }
    let _ = (baud, cookie);
    Err(format!(
        "nothing answered at {} ({}): check the address, that the radio and its bridge run, and that no other client \
         (Zigbee2MQTT, ZHA) is connected to the bridge; or choose the backend",
        link.url(),
        why.join("; ")
    ))
}

/// The link's status as the API reports it.
pub fn status_json(s: &LinkStatus) -> J {
    json!({
        "url": s.url,
        "state": s.state.as_str(),
        "since_s": s.since.as_secs(),
        "peer": s.peer.map(|p| p.to_string()),
        "connects": s.connects,
        "drops": s.drops,
        "failed_connects": s.failed_connects,
        "rx_bytes": s.rx_bytes,
        "tx_bytes": s.tx_bytes,
        "tx_discarded": s.tx_discarded,
        "last_error": s.last_error,
        "protocol_errors": s.protocol_errors,
        "short_connections": s.short_connections,
        "warning": s.warning,
    })
}

/// `hub/info` `radio`: the fields that change rarely (each change is
/// announced, `hub_updated`).
pub fn info_json(s: &LinkStatus, backend: BackendKind) -> J {
    json!({"url": s.url, "backend": backend.as_str(), "state": s.state.as_str(), "warning": s.warning})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_round_trips_and_refuses_nonsense() {
        let v = json!({"radio": "tcp://192.168.1.20:6638", "backend": "zrhp", "baud": 115200});
        let c = RadioConfig::from_json(&v).unwrap();
        assert_eq!(c.remote().map(ToString::to_string).as_deref(), Some("192.168.1.20:6638"));
        assert_eq!((c.backend, c.baud, c.remote_backend()), (Setting::Zrhp, Some(115_200), Some(BackendKind::Zrhp)));
        assert_eq!(RadioConfig::load(Some(&c.to_json().to_string())), c);
        let auto = RadioConfig { detected: Some(BackendKind::Ezsp), ..RadioConfig::from_json(&json!({"radio": "tcp://gw"})).unwrap() };
        assert_eq!((auto.backend, auto.remote_backend()), (Setting::Auto, Some(BackendKind::Ezsp)));
        assert_eq!(RadioConfig::load(Some(&auto.to_json().to_string())), auto);
        assert_eq!(RadioConfig::load(None), RadioConfig::default());
        assert_eq!(RadioConfig::load(Some("{broken")).radio, Radio::Local);
        for bad in [
            json!({}),
            json!({"radio": "serial:///dev/ttyUSB0"}),
            json!({"radio": "tcp://gw", "backend": "zboss"}),
            json!({"radio": "tcp://gw", "baud": 50}),
            json!({"radio": "tcp://gw", "baud": "fast"}),
        ] {
            assert!(RadioConfig::from_json(&bad).is_err(), "{bad} accepted");
        }
    }
}
