//! The app's side of the LUMI manufacturer code policy
//! ([`crate::mfrcode`], `docs/coordinator-boundary.md` §2.8): the joins and
//! announcements it reacts to, the interviews it waits for, its request to
//! the coordinator, the setting and its API.

use hub_coord::{Request, RequestId, SessionState as CoordSession, Terminal};
use hub_devices::device::{InterviewStep, Millis};
use hub_devices::hub::{ApiError, HubEvent};
use hub_store::kv;
use log::{info, warn};
use serde_json::Value as J;

use super::Runner;
use crate::admin::{self, Head};
use crate::mfrcode::{self, Applied, Mode};

impl Runner {
    /// The stored mode (at the start).
    pub(super) fn mfr_load(&mut self) {
        let mode = kv::get(&*self.records, mfrcode::KEY).map(|v| Mode::from_record(&v)).unwrap_or_default();
        self.mfr.set_mode(mode);
    }

    /// A device joined or announced itself while joining was open.
    pub(super) fn mfr_joined(&mut self, ieee: u64, now: Millis) {
        let first = self.mfr.desired() != Some(mfrcode::LUMI);
        if self.mfr.joined(ieee, now) {
            if first {
                info!("app: LUMI device {ieee:016x} joining: coordinator manufacturer code 0x115F until its interview completes");
            }
            self.mfr_pump(now);
        }
    }

    /// The engine's events: completed interviews and removed devices end
    /// their holds (a known device that rejoined and is not interviewed
    /// again: [`Self::mfr_pump`]).
    pub(super) fn mfr_events(&mut self, events: &[HubEvent], now: Millis) {
        let ieee = |id: &str| id.strip_prefix("zb:").and_then(|h| u64::from_str_radix(h, 16).ok());
        for e in events {
            match e {
                HubEvent::InterviewProgress { device, step } if step == "done" => {
                    if let Some(i) = ieee(device) {
                        self.mfr.interviewed(i, now);
                    }
                }
                HubEvent::DeviceRemoved(device) => {
                    if let Some(i) = ieee(device) {
                        self.mfr.forget(i);
                    }
                }
                _ => {}
            }
        }
    }

    /// Ends the holds that are over and sends the code the hub wants when
    /// the NCP's differs (a new session, a hold that began or ended).
    pub(super) fn mfr_pump(&mut self, now: Millis) {
        let st = self.engine.transport.status();
        self.mfr.session(st.epoch, st.caps.as_deref());
        for ieee in self.mfr.settling(now) {
            let id = hub_devices::hub::zigbee_id(ieee);
            if self.engine.device(&id).is_some_and(|d| d.interview == InterviewStep::Done) {
                self.mfr.interviewed(ieee, now);
            }
        }
        for ieee in self.mfr.expire(now) {
            info!("app: LUMI device {ieee:016x} no longer holds the coordinator manufacturer code");
        }
        // Once the first session's start was handled: in the tick, after
        // that session's NCP device import (a fixed order of requests).
        let ready = st.session == CoordSession::Ready && self.registered;
        let Some(code) = self.mfr.next(ready, now) else { return };
        match self.engine.transport.submit_own(Request::ManufacturerCode { code }) {
            Ok(id) => self.mfr.submitted(id, code),
            Err(e) => {
                let a = self.mfr.refused(&e, now);
                self.mfr_log(a);
            }
        }
    }

    /// The outcome of the policy's request; `false`: not its request.
    pub(super) fn mfr_outcome(&mut self, id: RequestId, t: &Terminal, now: Millis) -> bool {
        match self.mfr.outcome(id, t, now) {
            Some(a) => {
                self.mfr_log(a);
                true
            }
            None => false,
        }
    }

    fn mfr_log(&self, a: Applied) {
        match a {
            Applied::Set(code) => info!("app: coordinator manufacturer code 0x{code:04X}"),
            Applied::Unsupported(e) => {
                warn!("app: the NCP cannot set the coordinator manufacturer code ({e}): LUMI devices may not stay joined")
            }
            Applied::Failed(e) => warn!("app: coordinator manufacturer code not set ({e}): tried again"),
        }
    }

    /// `network/manufacturer_code` (the state) and
    /// `network/manufacturer_code/set` {`mode`}: stored, applied at once.
    pub(super) fn mfr_request(&mut self, head: &Head, now: Millis) -> String {
        if head.ty == "network/manufacturer_code/set" {
            let mode = match head.v.get("mode").and_then(J::as_str).and_then(Mode::parse) {
                Some(m) => m,
                None => return admin::frame(head.id, Err(ApiError::new("invalid_value", "mode: off, lumi_join or always"))),
            };
            let record = mode.record();
            if let Err(e) = kv::with(&*self.records, |s| s.put(mfrcode::KEY, record.as_bytes())) {
                return admin::frame(head.id, Err(ApiError::new("failed", format!("not stored: {e}"))));
            }
            info!("app: manufacturer code mode {}", mode.as_str());
            self.mfr.set_mode(mode);
            self.mfr_pump(now);
        }
        admin::frame(head.id, Ok(self.mfr.json(now)))
    }
}
