//! The coordinator's manufacturer code while LUMI (Xiaomi/Aqara) devices
//! join (`docs/coordinator-boundary.md` §2.8).
//!
//! Some LUMI devices read their coordinator's node descriptor
//! (`Node_Desc_req`) while they join and expect LUMI's code `0x115F`;
//! answered another, they leave again or never report. With the mode
//! [`Mode::LumiJoin`] (the default) the hub sets the coordinator's code to
//! `0x115F` when a device whose IEEE address has a LUMI OUI joins or
//! announces itself while joining is open, keeps it while any such device
//! is interviewed (each device a hold, so joins that overlap count), and
//! sets the backend's normal code again [`MARGIN_MS`] after the last
//! interview completed (or, for a known device that rejoined and is not
//! interviewed again, was found complete [`SETTLE_MS`] after its join), at
//! most [`MAX_HOLD_MS`] after its join.
//! [`Mode::Always`] keeps `0x115F`; [`Mode::Off`] keeps the normal code.
//!
//! The NCP keeps the code in RAM: every new NCP session (an NCP reset, a
//! hub restart) gets the code the hub wants then, so a hub that restarts
//! while it held `0x115F` gives the normal one back.

use hub_coord::{BackendKind, Capabilities, CoordError, RequestId, Terminal};
use hub_devices::device::Millis;
use serde_json::{Value as J, json};

/// LUMI United Technology's manufacturer code.
pub const LUMI: u16 = 0x115F;

/// OUIs (the IEEE address's top 24 bits) of LUMI devices: `54:EF:44` and
/// `18:C2:3C` are LUMI United Technology's (IEEE MA-L), `04:CF:8C` is
/// Xiaomi's, which Aqara devices use as well. zigbee-herdsman and bellows
/// switch for the first two. Not `00:15:8D` (the older Xiaomi devices',
/// Jennic's OUI): they do not check the coordinator's code.
pub const LUMI_OUIS: [u32; 3] = [0x54EF44, 0x04CF8C, 0x18C23C];

/// Host store key of the mode (`network/manufacturer_code/set`), hub-scoped:
/// `{"mode": "off" | "lumi_join" | "always"}`.
pub const KEY: &str = "cfg/mfr_code";

/// The code stays this long after a held device's interview completed.
pub const MARGIN_MS: Millis = 30_000;
/// The longest a device holds the code (an interview that never
/// completes, a known device that rejoins and is not interviewed again).
pub const MAX_HOLD_MS: Millis = 300_000;
/// A request that failed (no session, a link error) is sent again after.
pub const RETRY_MS: Millis = 5_000;
/// A held device whose interview is complete this long after its join or
/// announcement (a known device that rejoined: not interviewed again) is
/// taken as interviewed ([`MfrCode::settling`]).
pub const SETTLE_MS: Millis = 10_000;

/// Whether `ieee` has a LUMI OUI.
pub fn is_lumi(ieee: u64) -> bool {
    LUMI_OUIS.contains(&((ieee >> 40) as u32))
}

/// The hub's normal code on `backend`: what the NCP answered before this
/// policy (the zigbee-rs NCP's `0x0000`), or what other hosts of the radio
/// set at their start (Silicon Labs' `0x1049` on EmberZNet, as
/// zigbee-herdsman and bellows).
pub fn normal_code(backend: BackendKind) -> u16 {
    match backend {
        BackendKind::Ezsp => 0x1049,
        _ => 0x0000,
    }
}

/// When the hub sets `0x115F`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Never: the normal code.
    Off,
    /// While LUMI devices join (the default).
    #[default]
    LumiJoin,
    /// Always.
    Always,
}

impl Mode {
    /// The API's name.
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::LumiJoin => "lumi_join",
            Mode::Always => "always",
        }
    }

    /// From the API's name.
    pub fn parse(s: &str) -> Option<Mode> {
        Some(match s {
            "off" => Mode::Off,
            "lumi_join" => Mode::LumiJoin,
            "always" => Mode::Always,
            _ => return None,
        })
    }

    /// The stored record's mode (the default when unreadable).
    pub fn from_record(v: &[u8]) -> Mode {
        serde_json::from_slice::<J>(v)
            .ok()
            .and_then(|v| v["mode"].as_str().and_then(Mode::parse))
            .unwrap_or_default()
    }

    /// The stored record.
    pub fn record(self) -> String {
        json!({"mode": self.as_str()}).to_string()
    }
}

/// A LUMI device that holds the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hold {
    ieee: u64,
    /// Its join or announcement.
    since: Millis,
    /// The hold ends then.
    until: Millis,
    /// Its interview completed.
    interviewed: bool,
}

/// What [`MfrCode::outcome`] made of a request's terminal, for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// The NCP answers with the code now.
    Set(u16),
    /// The NCP cannot set it.
    Unsupported(String),
    /// Sent again after [`RETRY_MS`].
    Failed(String),
}

/// The policy's state (the app thread's).
#[derive(Debug, Clone, Default)]
pub struct MfrCode {
    /// The operator's mode.
    pub mode: Mode,
    backend: Option<BackendKind>,
    /// The session's NCP can set it (`None`: not known yet).
    supported: Option<bool>,
    /// The session the state below is of.
    epoch: Option<u32>,
    /// The code the NCP answers with, once the hub set it in this session.
    applied: Option<u16>,
    /// The request in flight and its code.
    inflight: Option<(RequestId, u16)>,
    retry_at: Millis,
    holds: Vec<Hold>,
    last_error: Option<String>,
    /// Codes set since the start.
    switches: u32,
}

impl MfrCode {
    /// The code the hub wants now; `None` before a session told the
    /// backend.
    pub fn desired(&self) -> Option<u16> {
        let normal = normal_code(self.backend?);
        Some(match self.mode {
            Mode::Always => LUMI,
            Mode::LumiJoin if !self.holds.is_empty() => LUMI,
            _ => normal,
        })
    }

    /// The backend's session now (`epoch`, `caps` of [`CoordStatus`]):
    /// a new one has the image's code again, set again.
    ///
    /// [`CoordStatus`]: hub_coord::CoordStatus
    pub fn session(&mut self, epoch: Option<u32>, caps: Option<&Capabilities>) {
        let Some(caps) = caps else { return };
        if epoch.is_none() || epoch == self.epoch {
            return;
        }
        self.epoch = epoch;
        self.backend = Some(caps.backend);
        self.supported = (!caps.manufacturer_code).then_some(false);
        self.applied = None;
        self.inflight = None;
        self.retry_at = 0;
    }

    /// Changes the mode; the holds go unless it is [`Mode::LumiJoin`].
    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        if mode != Mode::LumiJoin {
            self.holds.clear();
        }
        self.retry_at = 0;
    }

    /// A device joined or announced itself while joining was open: `true`
    /// when it is a LUMI device the code is now held for (again).
    pub fn joined(&mut self, ieee: u64, now: Millis) -> bool {
        if self.mode != Mode::LumiJoin || !is_lumi(ieee) {
            return false;
        }
        let h = Hold {
            ieee,
            since: now,
            until: now + MAX_HOLD_MS,
            interviewed: false,
        };
        match self.holds.iter_mut().find(|h| h.ieee == ieee) {
            Some(x) => *x = h,
            None => self.holds.push(h),
        }
        true
    }

    /// A device's interview completed: its hold ends [`MARGIN_MS`] later.
    pub fn interviewed(&mut self, ieee: u64, now: Millis) {
        if let Some(h) = self.holds.iter_mut().find(|h| h.ieee == ieee) {
            h.until = h.until.min(now + MARGIN_MS);
            h.interviewed = true;
        }
    }

    /// Held devices not interviewed [`SETTLE_MS`] after their join: the
    /// caller marks those whose interview is complete (none started).
    pub fn settling(&self, now: Millis) -> Vec<u64> {
        self.holds
            .iter()
            .filter(|h| !h.interviewed && now >= h.since + SETTLE_MS)
            .map(|h| h.ieee)
            .collect()
    }

    /// A device was removed: its hold goes.
    pub fn forget(&mut self, ieee: u64) {
        self.holds.retain(|h| h.ieee != ieee);
    }

    /// Ends the holds that are over; the devices whose hold ended.
    pub fn expire(&mut self, now: Millis) -> Vec<u64> {
        let gone = self.holds.iter().filter(|h| h.until <= now).map(|h| h.ieee).collect();
        self.holds.retain(|h| h.until > now);
        gone
    }

    /// The code to send now, if the NCP's differs from the wanted one and
    /// nothing is in flight; `ready`: the session takes requests.
    pub fn next(&self, ready: bool, now: Millis) -> Option<u16> {
        if !ready || self.supported == Some(false) || self.inflight.is_some() || now < self.retry_at {
            return None;
        }
        self.desired().filter(|d| self.applied != Some(*d))
    }

    /// The request for `code` went to the backend as `id`.
    pub fn submitted(&mut self, id: RequestId, code: u16) {
        self.inflight = Some((id, code));
    }

    /// The backend refused the request at once.
    pub fn refused(&mut self, e: &CoordError, now: Millis) -> Applied {
        self.failed(e, now)
    }

    /// Whether `id` is this policy's request.
    pub fn owns(&self, id: RequestId) -> bool {
        self.inflight.is_some_and(|(i, _)| i == id)
    }

    /// The terminal of the request in flight.
    pub fn outcome(&mut self, id: RequestId, t: &Terminal, now: Millis) -> Option<Applied> {
        let (_, code) = self.inflight.filter(|(i, _)| *i == id)?;
        self.inflight = None;
        Some(match t {
            Terminal::Done(_) | Terminal::Sent | Terminal::Delivered => {
                self.applied = Some(code);
                self.supported = Some(true);
                self.last_error = None;
                self.switches += 1;
                Applied::Set(code)
            }
            Terminal::Refused(e) | Terminal::NotDelivered(e) | Terminal::Unknown(e) => self.failed(e, now),
            Terminal::Cancelled => self.failed(&CoordError::Other("cancelled".into()), now),
        })
    }

    fn failed(&mut self, e: &CoordError, now: Millis) -> Applied {
        let text = e.to_string();
        if *e.meaning() == CoordError::Unsupported {
            self.last_error = Some(format!("unsupported by the NCP ({text})"));
            self.supported = Some(false);
            Applied::Unsupported(text)
        } else {
            self.last_error = Some(text.clone());
            self.retry_at = now + RETRY_MS;
            Applied::Failed(text)
        }
    }

    /// `network/manufacturer_code` and `hub/system` `app.manufacturer_code`.
    pub fn json(&self, now: Millis) -> J {
        let hex = |c: u16| format!("0x{c:04X}");
        json!({
            "mode": self.mode.as_str(),
            "supported": self.supported,
            "code": self.applied.map(hex),
            "desired": self.desired().map(hex),
            "normal": self.backend.map(|b| hex(normal_code(b))),
            "lumi": hex(LUMI),
            "held_by": self.holds.iter().map(|h| json!({
                "device": hub_devices::hub::zigbee_id(h.ieee),
                "interviewed": h.interviewed,
                "remaining_s": h.until.saturating_sub(now).div_ceil(1000),
            })).collect::<Vec<_>>(),
            "switches": self.switches,
            "last_error": self.last_error,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_coord::{OwnershipModel, Reply};

    const AQARA: u64 = 0x54EF_4410_0001_0203;
    const XIAOMI: u64 = 0x04CF_8C00_0000_0001;
    const OTHER: u64 = 0xA4C1_3800_0000_0001;

    fn caps(backend: BackendKind, manufacturer_code: bool) -> Capabilities {
        Capabilities {
            backend,
            ownership: OwnershipModel::NcpNv,
            max_in_flight: 1,
            max_asdu: 82,
            fragmentation: false,
            group_membership: true,
            tables: Default::default(),
            gp: Default::default(),
            coex: false,
            radio: Default::default(),
            backup: Default::default(),
            fw_update: None,
            diagnostics: false,
            install_codes: Default::default(),
            route_records: false,
            manufacturer_code,
        }
    }

    /// A policy in session 1 of `backend` with its normal code applied.
    fn applied(backend: BackendKind) -> MfrCode {
        let mut m = MfrCode::default();
        m.session(Some(1), Some(&caps(backend, true)));
        let normal = m.next(true, 0).unwrap();
        m.submitted(RequestId(1), normal);
        m.outcome(RequestId(1), &Terminal::Done(Reply::None), 0);
        m
    }

    fn set(m: &mut MfrCode, id: u32, now: Millis) -> Option<u16> {
        let code = m.next(true, now)?;
        m.submitted(RequestId(id), code);
        assert_eq!(m.outcome(RequestId(id), &Terminal::Done(Reply::None), now), Some(Applied::Set(code)));
        Some(code)
    }

    #[test]
    fn lumi_ouis() {
        assert!(is_lumi(AQARA) && is_lumi(XIAOMI) && is_lumi(0x18C2_3C00_0000_0001));
        assert!(!is_lumi(OTHER) && !is_lumi(0x0015_8D00_0000_0001));
    }

    /// The normal code at the session's start, `0x115F` while LUMI devices
    /// are interviewed (two at once: the code stays until both are done),
    /// then the normal code again after the margin.
    #[test]
    fn overlapping_lumi_joins_hold_the_code_until_their_interviews_end() {
        let mut m = applied(BackendKind::Zrhp);
        assert_eq!(m.next(true, 0), None, "0x0000 applied");
        assert!(!m.joined(OTHER, 0));
        assert_eq!(m.next(true, 0), None);
        assert!(m.joined(AQARA, 1_000));
        assert!(m.joined(XIAOMI, 2_000));
        assert_eq!(set(&mut m, 2, 1_000), Some(LUMI));
        m.interviewed(AQARA, 10_000);
        assert!(m.expire(10_000 + MARGIN_MS).contains(&AQARA));
        assert_eq!(m.next(true, 10_000 + MARGIN_MS), None, "the other one still holds it");
        m.interviewed(XIAOMI, 50_000);
        m.expire(50_000 + MARGIN_MS);
        assert_eq!(set(&mut m, 3, 50_000 + MARGIN_MS), Some(0x0000));
    }

    /// A device whose interview never ends holds the code at most
    /// [`MAX_HOLD_MS`]; a removed one at once no longer.
    #[test]
    fn holds_end_without_an_interview_or_with_the_device() {
        let mut m = applied(BackendKind::Ezsp);
        m.joined(AQARA, 0);
        assert_eq!(set(&mut m, 2, 0), Some(LUMI));
        assert!(m.expire(MAX_HOLD_MS - 1).is_empty());
        assert_eq!(m.expire(MAX_HOLD_MS), [AQARA]);
        assert_eq!(set(&mut m, 3, MAX_HOLD_MS), Some(0x1049));
        m.joined(XIAOMI, 0);
        m.forget(XIAOMI);
        assert_eq!(m.next(true, 0), None);
        // A known device that rejoined: settled, then the margin.
        m.joined(AQARA, 0);
        assert!(m.settling(SETTLE_MS - 1).is_empty());
        assert_eq!(m.settling(SETTLE_MS), [AQARA]);
        m.interviewed(AQARA, SETTLE_MS);
        assert!(m.settling(SETTLE_MS).is_empty());
        assert_eq!(m.expire(SETTLE_MS + MARGIN_MS), [AQARA]);
    }

    /// A new session (an NCP reset, a hub restart) sets the code again;
    /// requests wait for a ready session, a failure for [`RETRY_MS`].
    #[test]
    fn a_new_session_sets_the_code_again_and_failures_are_retried() {
        let mut m = applied(BackendKind::Zrhp);
        m.joined(AQARA, 0);
        assert_eq!(set(&mut m, 2, 0), Some(LUMI));
        m.session(Some(2), Some(&caps(BackendKind::Zrhp, true)));
        assert_eq!(m.next(false, 0), None, "not ready");
        assert_eq!(m.next(true, 0), Some(LUMI));
        m.submitted(RequestId(3), LUMI);
        let t = Terminal::Unknown(CoordError::DeliveryUnknown);
        assert!(matches!(m.outcome(RequestId(3), &t, 100), Some(Applied::Failed(_))));
        assert_eq!(m.next(true, 100 + RETRY_MS - 1), None);
        assert_eq!(set(&mut m, 4, 100 + RETRY_MS), Some(LUMI));
        assert_eq!(m.outcome(RequestId(9), &Terminal::Done(Reply::None), 0), None, "not ours");
    }

    /// An NCP that cannot set the code (ZNP, an older zigbee-rs NCP) is
    /// asked no more in that session.
    #[test]
    fn an_ncp_without_the_request_is_not_asked_again() {
        let mut m = MfrCode::default();
        m.session(Some(1), Some(&caps(BackendKind::Znp, false)));
        assert_eq!(m.next(true, 0), None);
        assert_eq!(m.json(0)["supported"], false);
        let mut m = MfrCode::default();
        m.session(Some(1), Some(&caps(BackendKind::Zrhp, true)));
        m.submitted(RequestId(1), 0);
        let t = Terminal::Refused(CoordError::described(CoordError::Unsupported, "UNSUPPORTED_COMMAND"));
        assert!(matches!(m.outcome(RequestId(1), &t, 0), Some(Applied::Unsupported(_))));
        assert_eq!(m.next(true, RETRY_MS * 10), None);
        m.session(Some(2), Some(&caps(BackendKind::Zrhp, true)));
        assert_eq!(m.next(true, 0), Some(0x0000), "a new NCP image may have it");
    }

    /// `always` keeps `0x115F`; `off` ignores LUMI joins.
    #[test]
    fn modes() {
        let mut m = applied(BackendKind::Zrhp);
        m.set_mode(Mode::Always);
        assert_eq!(set(&mut m, 2, 0), Some(LUMI));
        m.set_mode(Mode::Off);
        assert_eq!(set(&mut m, 3, 0), Some(0x0000));
        assert!(!m.joined(AQARA, 0));
        assert_eq!(m.next(true, 0), None);
        assert_eq!(Mode::from_record(Mode::Always.record().as_bytes()), Mode::Always);
        assert_eq!(Mode::from_record(b"junk"), Mode::LumiJoin);
        let j = m.json(0);
        assert_eq!((j["mode"].as_str(), j["code"].as_str(), j["normal"].as_str()), (Some("off"), Some("0x0000"), Some("0x0000")));
    }
}
