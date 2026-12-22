//! The hub's alarm panel: the IAS ACE server keypads talk to (ZCL r8 §8.3,
//! device-support 5.4 "Keypads", #344).
//!
//! One panel per hub, its state set by the API (`alarm/*`) and by keypads:
//! `disarmed`, `armed_home`, `armed_night`, `armed_away`, `arming` (the
//! exit delay), `pending` (the entry delay), `triggered`. Off until the
//! operator sets a code and enables it (`alarm/config`); then a keypad's
//! Arm, Bypass and queries get their own responses (Arm Response, Get
//! Panel Status Response, Get Zone ID Map / Zone Information / Zone Status
//! Responses, Set Bypassed Zone List, Bypass Response) with the request's
//! TSN and no Default Response besides, and every keypad hears a Panel
//! Status Changed when the state changes (the keypads heard since the
//! start, at most 16). Disarming needs the code;
//! arming too with `arm_requires_code`; a wrong code is answered Invalid
//! Arm/Disarm Code and changes nothing. Off, the requests that have a
//! response get a Default Response UNSUP_COMMAND (0x81, unsupported cluster command): no keypad is told
//! it armed. Emergency, Fire and Panic trigger the panel (their events
//! fire as before, enabled or not). The panel never triggers on zones by
//! itself: automations do (`alarm/set` `pending` or `triggered`). Bypass is
//! not supported (every zone: Not Allowed). Left out of the builds with
//! `no-ias-ace` (zrh-gw03): keypads get the events and the generic
//! Default Response as before.

use super::*;
use crate::generic::AttrView;

/// Store key of the panel's settings and state.
pub const ALARM_KEY: &str = "cfg/alarm";

/// Panel states (HA `alarm_control_panel`'s names).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PanelState {
    /// Disarmed (ZCL PanelStatus 0x00).
    #[default]
    Disarmed,
    /// Armed stay / day-home zones (0x01).
    ArmedHome,
    /// Armed night (0x02).
    ArmedNight,
    /// Armed away / all zones (0x03).
    ArmedAway,
    /// The exit delay (0x04).
    Arming,
    /// The entry delay (0x05).
    Pending,
    /// In alarm (0x07).
    Triggered,
}

const STATES: [(PanelState, &str); 7] = [
    (PanelState::Disarmed, "disarmed"),
    (PanelState::ArmedHome, "armed_home"),
    (PanelState::ArmedNight, "armed_night"),
    (PanelState::ArmedAway, "armed_away"),
    (PanelState::Arming, "arming"),
    (PanelState::Pending, "pending"),
    (PanelState::Triggered, "triggered"),
];

/// ZCL AlarmStatus names (0 none … 6 emergency panic).
const ALARMS: [&str; 7] = [
    "none",
    "burglar",
    "fire",
    "emergency",
    "police_panic",
    "fire_panic",
    "emergency_panic",
];

impl PanelState {
    /// Its name.
    pub fn name(self) -> &'static str {
        STATES
            .iter()
            .find(|s| s.0 == self)
            .map_or("disarmed", |s| s.1)
    }

    fn parse(s: &str) -> Option<Self> {
        STATES.iter().find(|x| x.1 == s).map(|x| x.0)
    }

    /// ZCL PanelStatus.
    fn zcl(self) -> u8 {
        match self {
            Self::Disarmed => 0x00,
            Self::ArmedHome => 0x01,
            Self::ArmedNight => 0x02,
            Self::ArmedAway => 0x03,
            Self::Arming => 0x04,
            Self::Pending => 0x05,
            Self::Triggered => 0x07,
        }
    }

    fn armed(self) -> bool {
        matches!(self, Self::ArmedHome | Self::ArmedNight | Self::ArmedAway)
    }
}

/// The panel.
#[derive(Debug, Clone, Default)]
pub struct AcePanel {
    /// Answering keypads (needs a code).
    pub enabled: bool,
    code: String,
    /// Arming needs the code too.
    pub arm_requires_code: bool,
    /// Seconds between arming and armed.
    pub exit_delay_s: u8,
    /// Seconds between `pending` and `triggered`.
    pub entry_delay_s: u8,
    /// Its state.
    pub state: PanelState,
    /// The armed state the exit delay ends in.
    target: PanelState,
    /// ZCL AlarmStatus while triggered.
    alarm: u8,
    /// When the delay ends (0: none).
    until: Millis,
    /// Bumped by every change to store.
    pub generation: u32,
    /// The keypads (device, endpoint) heard since the start: they hear
    /// every Panel Status Changed.
    keypads: Vec<(String, u8)>,
}

impl AcePanel {
    /// What the store keeps (the code too; never sent to clients).
    pub fn to_bytes(&self) -> Vec<u8> {
        // A delay does not survive a restart: its end state is kept.
        let state = match self.state {
            PanelState::Arming => self.target,
            PanelState::Pending => PanelState::Triggered,
            s => s,
        };
        json!({
            "enabled": self.enabled,
            "code": self.code,
            "arm_requires_code": self.arm_requires_code,
            "exit_delay_s": self.exit_delay_s,
            "entry_delay_s": self.entry_delay_s,
            "state": state.name(),
            "alarm": self.alarm.max(u8::from(state == PanelState::Triggered)),
        })
        .to_string()
        .into_bytes()
    }

    fn seconds(&self, now: Millis) -> u8 {
        if self.until == 0 {
            return 0;
        }
        (self.until.saturating_sub(now).div_ceil(1000)).min(255) as u8
    }

    /// `alarm/get`.
    pub fn record(&self, now: Millis) -> J {
        json!({
            "enabled": self.enabled,
            "state": self.state.name(),
            "alarm": ALARMS.get(usize::from(self.alarm)).copied().unwrap_or("none"),
            "seconds_remaining": self.seconds(now),
            "code_set": !self.code.is_empty(),
            "arm_requires_code": self.arm_requires_code,
            "exit_delay_s": self.exit_delay_s,
            "entry_delay_s": self.entry_delay_s,
        })
    }
}

fn bad(m: &str) -> ApiError {
    ApiError::new("invalid_format", m)
}

/// A ZCL character string's bytes and the rest.
fn zstr(p: &[u8]) -> Option<(&[u8], &[u8])> {
    let n = usize::from(*p.first()?);
    if n == 0xFF {
        return Some((&[], &p[1..]));
    }
    Some((p.get(1..1 + n)?, &p[1 + n..]))
}

impl<T: ZigbeeTransport> Hub<T> {
    /// The stored panel ([`ALARM_KEY`]), before the devices load.
    pub fn alarm_load(&mut self, bytes: &[u8]) -> Result<(), String> {
        let v: J = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        let p = &mut self.ace;
        p.code = v["code"].as_str().unwrap_or("").into();
        p.enabled = v["enabled"] == true && !p.code.is_empty();
        p.arm_requires_code = v["arm_requires_code"] == true;
        let s = |k: &str| v[k].as_u64().unwrap_or(0).min(255) as u8;
        p.exit_delay_s = s("exit_delay_s");
        p.entry_delay_s = s("entry_delay_s");
        p.state = v["state"]
            .as_str()
            .and_then(PanelState::parse)
            .unwrap_or_default();
        p.alarm = if p.state == PanelState::Triggered {
            s("alarm").clamp(1, 6)
        } else {
            0
        };
        Ok(())
    }

    /// The panel.
    pub fn alarm_panel(&self) -> &AcePanel {
        &self.ace
    }

    /// `alarm/config`: `enabled`, `code` (1–16 characters; null removes it
    /// and disables the panel), `arm_requires_code`, `exit_delay_s`,
    /// `entry_delay_s` (0–255); what is missing stays.
    pub fn alarm_config(&mut self, v: &J, now: Millis) -> Result<J, ApiError> {
        let mut p = self.ace.clone();
        match v.get("code") {
            None => {}
            Some(J::Null) => {
                p.code.clear();
                p.enabled = false;
            }
            Some(J::String(c)) if (1..=16).contains(&c.len()) => p.code = c.clone(),
            Some(_) => return Err(bad("code: 1 to 16 characters, or null")),
        }
        if let Some(b) = v.get("arm_requires_code") {
            p.arm_requires_code = b
                .as_bool()
                .ok_or_else(|| bad("arm_requires_code: a bool"))?;
        }
        for (k, f) in [
            ("exit_delay_s", &mut p.exit_delay_s),
            ("entry_delay_s", &mut p.entry_delay_s),
        ] {
            if let Some(n) = v.get(k) {
                *f = n
                    .as_u64()
                    .and_then(|n| u8::try_from(n).ok())
                    .ok_or_else(|| bad("delays: 0 to 255 s"))?;
            }
        }
        if let Some(b) = v.get("enabled") {
            p.enabled = b.as_bool().ok_or_else(|| bad("enabled: a bool"))?;
        }
        if p.enabled && p.code.is_empty() {
            return Err(ApiError::new(
                "invalid_state",
                "the panel needs a code before it is enabled",
            ));
        }
        let off = !p.enabled && self.ace.enabled;
        p.generation = p.generation.wrapping_add(1);
        self.ace = p;
        if off {
            // Disabled: keypads stop showing an armed panel.
            self.alarm_apply(PanelState::Disarmed, 0, now);
        } else {
            self.alarm_event(now);
        }
        Ok(self.ace.record(now))
    }

    /// `alarm/set`: `state` (`disarmed`, `armed_home`, `armed_night`,
    /// `armed_away`, `pending`, `triggered`); `code`, when given, must be
    /// the panel's. Arming goes through the exit delay, `pending` through
    /// the entry delay. Arming in alarm or its entry delay is refused as a
    /// keypad's Arm is (not ready): disarming ends them.
    pub fn alarm_set(
        &mut self,
        state: &str,
        code: Option<&str>,
        now: Millis,
    ) -> Result<J, ApiError> {
        if !self.ace.enabled {
            return Err(ApiError::new(
                "invalid_state",
                "the alarm panel is not enabled (alarm/config)",
            ));
        }
        if code.is_some_and(|c| c != self.ace.code) {
            return Err(ApiError::new("invalid_code", "wrong code"));
        }
        let s = PanelState::parse(state)
            .filter(|s| !matches!(s, PanelState::Arming))
            .ok_or_else(|| {
                bad("state: disarmed, armed_home, armed_night, armed_away, pending or triggered")
            })?;
        if s.armed() && matches!(self.ace.state, PanelState::Pending | PanelState::Triggered) {
            return Err(ApiError::new(
                "invalid_state",
                "not ready to arm: the panel is in alarm or its entry delay (disarm it first)",
            ));
        }
        self.alarm_to(s, 1, now);
        Ok(self.ace.record(now))
    }

    /// Goes to `s` through its delay (an armed state, `pending`);
    /// `alarm`: the AlarmStatus of `triggered`.
    fn alarm_to(&mut self, s: PanelState, alarm: u8, now: Millis) {
        let p = &mut self.ace;
        match s {
            _ if s.armed() && p.exit_delay_s > 0 && p.state != s => {
                p.target = s;
                p.until = now + u64::from(p.exit_delay_s) * 1000;
                self.alarm_apply(PanelState::Arming, 0, now);
            }
            PanelState::Pending if p.entry_delay_s > 0 => {
                if p.state != PanelState::Pending && p.state != PanelState::Triggered {
                    p.until = now + u64::from(p.entry_delay_s) * 1000;
                    self.alarm_apply(PanelState::Pending, 0, now);
                }
            }
            PanelState::Pending | PanelState::Triggered => {
                self.alarm_apply(PanelState::Triggered, alarm, now)
            }
            _ => {
                p.until = 0;
                self.alarm_apply(s, 0, now);
            }
        }
    }

    /// The panel changes: stored, announced, every keypad told.
    fn alarm_apply(&mut self, s: PanelState, alarm: u8, now: Millis) {
        let p = &mut self.ace;
        if !matches!(s, PanelState::Arming | PanelState::Pending) {
            p.until = 0;
        }
        p.state = s;
        p.alarm = if s == PanelState::Triggered {
            alarm.clamp(1, 6)
        } else {
            0
        };
        p.generation = p.generation.wrapping_add(1);
        self.alarm_event(now);
        let payload = self.panel_status(now);
        let keypads = self.ace.keypads.clone();
        for (id, ep) in keypads {
            if !self.devices.contains_key(&id) {
                continue;
            }
            let tsn = self.next_zcl_tsn();
            let f = ace_frame(tsn, 0x04, payload.clone());
            self.send_zcl(&id, ep, cl::IAS_ACE, f, Purpose::None, now);
        }
    }

    fn alarm_event(&mut self, now: Millis) {
        let mut v = self.ace.record(now);
        v["topic"] = "alarm_panel".into();
        self.network_event(v);
    }

    /// PanelStatus, SecondsRemaining, AudibleNotification (default sound),
    /// AlarmStatus.
    fn panel_status(&self, now: Millis) -> Vec<u8> {
        let p = &self.ace;
        vec![p.state.zcl(), p.seconds(now), 0x01, p.alarm]
    }

    /// The end of a delay.
    pub(crate) fn alarm_tick(&mut self, now: Millis) {
        let p = &self.ace;
        if p.until == 0 || now < p.until {
            return;
        }
        match p.state {
            PanelState::Arming => self.alarm_apply(p.target, 0, now),
            PanelState::Pending => self.alarm_apply(PanelState::Triggered, 1, now),
            _ => self.ace.until = 0,
        }
    }

    /// A keypad's IAS ACE command (client to server, unicast): whether it
    /// was answered (no Default Response then).
    #[inline(never)]
    pub(crate) fn handle_ace(
        &mut self,
        id: &str,
        ep: u8,
        h: &ZclHeader,
        p: &[u8],
        now: Millis,
    ) -> bool {
        let cmd = h.cmd;
        if !self.ace.keypads.iter().any(|k| k.0 == id && k.1 == ep) && self.ace.keypads.len() < 16 {
            self.ace.keypads.push((id.to_string(), ep));
        }
        let alarm = match cmd {
            0x02 => 6,
            0x03 => 5,
            0x04 => 4,
            _ => 0,
        };
        if alarm != 0 {
            if self.ace.enabled {
                self.alarm_to(PanelState::Triggered, alarm, now);
            }
            return false;
        }
        let rsp = |c: u8, payload: Vec<u8>| Some((c, payload));
        // The state an Arm moves to, after its response.
        let mut then = None;
        let answer: Option<(u8, Vec<u8>)> = if !self.ace.enabled || cmd > 0x09 {
            // No panel: nothing a keypad could take for one.
            let f = ZclFrame {
                header: ZclHeader {
                    frame_type: FrameType::Global,
                    mfr: h.mfr,
                    direction: Direction::ServerToClient,
                    disable_default_response: true,
                    tsn: h.tsn,
                    cmd: global::DEFAULT_RSP,
                },
                payload: zf::default_rsp(cmd, Status::UNSUP_COMMAND),
            };
            self.send_zcl(id, ep, cl::IAS_ACE, f, Purpose::None, now);
            return true;
        } else {
            match cmd {
                // Arm: ArmMode, ArmDisarmCode, ZoneID → ArmNotification.
                0x00 => {
                    let mode = p.first().copied();
                    let code = p.get(1..).and_then(zstr).map(|c| c.0);
                    let ok = code == Some(self.ace.code.as_bytes());
                    let s = self.ace.state;
                    let n = match mode {
                        Some(0) if !ok => 0x04,
                        Some(0) if s == PanelState::Disarmed => 0x06,
                        Some(0) => {
                            then = Some(PanelState::Disarmed);
                            0x00
                        }
                        Some(1..=3) if !ok && self.ace.arm_requires_code => 0x04,
                        Some(1..=3) if matches!(s, PanelState::Pending | PanelState::Triggered) => {
                            0x05
                        }
                        Some(m @ 1..=3) => {
                            let to = [
                                PanelState::ArmedHome,
                                PanelState::ArmedNight,
                                PanelState::ArmedAway,
                            ][usize::from(m - 1)];
                            then = Some(to);
                            m
                        }
                        _ => 0x05,
                    };
                    rsp(0x00, vec![n])
                }
                // Bypass: not supported, every zone Not Allowed.
                0x01 => {
                    let n = p.first().copied().unwrap_or(0);
                    let mut v = vec![n];
                    v.extend(std::iter::repeat_n(0x02, usize::from(n)));
                    rsp(0x07, v)
                }
                // Get Zone ID Map: 16 bitmaps of the zone IDs in use.
                0x05 => {
                    let mut map = [0u16; 16];
                    for (_, _, z) in self.zones() {
                        map[usize::from(z >> 4)] |= 1 << (z & 15);
                    }
                    rsp(0x01, map.iter().flat_map(|m| m.to_le_bytes()).collect())
                }
                // Get Zone Information: ID, type, IEEE, label.
                0x06 => {
                    let z = p.first().copied().unwrap_or(0xFF);
                    let mut v = vec![z];
                    match self.zones().into_iter().find(|x| x.2 == z) {
                        Some((did, zep, _)) => {
                            let d = &self.devices[did.as_str()];
                            let ty = match d.attrs_view().value(zep, cl::IAS_ZONE, 0x0001) {
                                Some(&ZclValue::Uint(t)) => t as u16,
                                _ => 0xFFFF,
                            };
                            v.extend(ty.to_le_bytes());
                            v.extend(d.ieee().unwrap_or(u64::MAX).to_le_bytes());
                            let label = d
                                .user_name
                                .clone()
                                .or_else(|| d.model())
                                .unwrap_or_default();
                            let label = &label.as_bytes()[..label.len().min(32)];
                            v.push(label.len() as u8);
                            v.extend(label);
                        }
                        None => {
                            v.extend(0xFFFFu16.to_le_bytes());
                            v.extend(u64::MAX.to_le_bytes());
                            v.push(0);
                        }
                    }
                    rsp(0x02, v)
                }
                0x07 => rsp(0x05, self.panel_status(now)),
                // Get Bypassed Zone List: none.
                0x08 => rsp(0x06, vec![0]),
                // Get Zone Status: from StartingZoneID, at most
                // MaxNumberOfZoneIDs, those matching the mask if asked.
                0x09 => {
                    let (start, max) = (
                        p.first().copied().unwrap_or(0),
                        p.get(1).copied().unwrap_or(0),
                    );
                    let mask = (p.get(2) == Some(&1))
                        .then(|| p.get(3..5).map_or(0, |m| u16::from_le_bytes([m[0], m[1]])));
                    let mut zones: Vec<(u8, u16)> = self
                        .zones()
                        .into_iter()
                        .filter(|z| z.2 >= start)
                        .map(|(did, zep, z)| {
                            let st = match self.devices[did.as_str()].attrs_view().value(
                                zep,
                                cl::IAS_ZONE,
                                0x0002,
                            ) {
                                Some(&ZclValue::Uint(s)) => s as u16,
                                _ => 0,
                            };
                            (z, st)
                        })
                        .filter(|(_, st)| mask.is_none_or(|m| st & m != 0))
                        .collect();
                    zones.sort_unstable();
                    let complete = zones.len() <= usize::from(max);
                    zones.truncate(usize::from(max));
                    let mut v = vec![u8::from(complete), zones.len() as u8];
                    for (z, st) in zones {
                        v.push(z);
                        v.extend(st.to_le_bytes());
                    }
                    rsp(0x08, v)
                }
                _ => None,
            }
        };
        let Some((c, payload)) = answer else {
            return false;
        };
        let f = ace_frame(h.tsn, c, payload);
        self.send_zcl(id, ep, cl::IAS_ACE, f, Purpose::None, now);
        if let Some(s) = then {
            self.alarm_to(s, 0, now);
        }
        true
    }

    /// The hub's IAS zones: (device, endpoint, zone ID).
    fn zones(&self) -> Vec<(String, u8, u8)> {
        self.devices
            .values()
            .flat_map(|d| {
                d.zones()
                    .map(|(ep, z)| (d.id.clone(), ep, z))
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

/// A server-to-client IAS ACE command (no Default Response asked).
fn ace_frame(tsn: u8, cmd: u8, payload: Vec<u8>) -> ZclFrame {
    ZclFrame {
        header: ZclHeader {
            frame_type: FrameType::Cluster,
            mfr: None,
            direction: Direction::ServerToClient,
            disable_default_response: true,
            tsn,
            cmd,
        },
        payload,
    }
}
