//! The app's side of the join workarounds ([`crate::mfrcode`],
//! `docs/coordinator-boundary.md` §2.8): the joins and announcements they
//! react to, the interviews they wait for, the catalog's rules, the
//! request to the coordinator, the settings and their API.

use hub_coord::{Request, RequestId, SessionState as CoordSession, Terminal};
use hub_devices::device::{InterviewStep, Millis};
use hub_devices::hub::{ApiError, HubEvent};
use hub_store::kv;
use log::{info, warn};
use serde_json::Value as J;

use super::Runner;
use crate::admin::{self, Head};
use crate::mfrcode::{self, Applied, IeeePrefix, Settings};

/// The catalog's rules are read again this often (one index lookup).
const CATALOG_CHECK_MS: Millis = 60_000;

impl Runner {
    /// The stored settings (at the start).
    pub(super) fn mfr_load(&mut self) {
        let s = kv::get(&*self.records, mfrcode::KEY).map(|v| Settings::from_record(&v)).unwrap_or_default();
        self.mfr.set_settings(s);
    }

    /// A device joined, or announced itself while joining was open: its
    /// rule (by its IEEE prefix, else its definition's code) decides the
    /// code, at once (it may read the coordinator's node descriptor next).
    pub(super) fn mfr_joined(&mut self, ieee: u64, now: Millis) {
        let id = hub_devices::hub::zigbee_id(ieee);
        let definition = self.engine.device(&id).and_then(|d| d.resolution.join_mfr_code);
        let open = self.joining_open(now);
        let before = self.mfr.desired();
        if let Some(r) = self.mfr.joined(ieee, definition, open, now) {
            info!(
                "app: {id} joining: coordinator manufacturer code 0x{:04X} ({} rule {}) until its interview completes",
                r.code,
                r.source.as_str(),
                r.prefix.text()
            );
        }
        if self.mfr.desired() != before {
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

    /// The catalog's rules (once a minute), the joining window, the holds
    /// that are over; then the code the hub wants when the NCP's differs
    /// (a new session, a join, a hold that ended, joining closed).
    pub(super) fn mfr_pump(&mut self, now: Millis) {
        if self.mfr.catalog_due(now, CATALOG_CHECK_MS) {
            let rules = self.engine.catalog_join_workarounds();
            if self.mfr.set_catalog(&rules) {
                info!("app: the catalog's join workarounds: {} rules", rules.len());
            }
        }
        let st = self.engine.transport.status();
        self.mfr.session(st.epoch, st.caps.as_deref());
        self.mfr.window(self.joining_open(now));
        for ieee in self.mfr.settling(now) {
            let id = hub_devices::hub::zigbee_id(ieee);
            if self.engine.device(&id).is_some_and(|d| d.interview == InterviewStep::Done) {
                self.mfr.interviewed(ieee, now);
            }
        }
        for ieee in self.mfr.expire(now) {
            info!("app: {} no longer holds the coordinator manufacturer code", hub_devices::hub::zigbee_id(ieee));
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
                warn!("app: the NCP cannot set the coordinator manufacturer code ({e}): join workarounds off")
            }
            Applied::Failed(e) => warn!("app: coordinator manufacturer code not set ({e}): tried again"),
        }
    }

    /// `network/manufacturer_code` (the state, the rules in force);
    /// `…/set` {`enabled`, `fixed`}; `…/rule/set` {`match`, `code`,
    /// `enabled`}; `…/rule/remove` {`match`}. Changes are stored and
    /// applied at once.
    pub(super) fn mfr_request(&mut self, head: &Head, now: Millis) -> String {
        let bad = |m: &str| ApiError::new("invalid_value", m);
        let v = &head.v;
        let prefix = || {
            v.get("match")
                .and_then(J::as_str)
                .and_then(IeeePrefix::parse)
                .ok_or_else(|| bad("match: an IEEE prefix of 3 to 8 bytes in hex (54:ef:44) or an address"))
        };
        let r: Result<(), ApiError> = match head.ty.as_str() {
            "network/manufacturer_code" => Ok(()),
            "network/manufacturer_code/set" => (|| {
                let mut s = self.mfr.settings().clone();
                if let Some(e) = v.get("enabled") {
                    s.enabled = e.as_bool().ok_or_else(|| bad("enabled: true or false"))?;
                }
                match v.get("fixed") {
                    None => {}
                    Some(J::Null) => s.fixed = None,
                    Some(c) => s.fixed = Some(mfrcode::parse_code(c).ok_or_else(|| bad("fixed: a code (0x115F) or null"))?),
                }
                self.mfr.set_settings(s);
                Ok(())
            })(),
            "network/manufacturer_code/rule/set" => (|| {
                let p = prefix()?;
                let code = v.get("code").and_then(mfrcode::parse_code).ok_or_else(|| bad("code: 0x0000 to 0xFFFF"))?;
                let enabled = match v.get("enabled") {
                    None => true,
                    Some(e) => e.as_bool().ok_or_else(|| bad("enabled: true or false"))?,
                };
                self.mfr.set_rule(p, code, enabled).map_err(|e| ApiError::new("no_space", e))
            })(),
            "network/manufacturer_code/rule/remove" => {
                prefix().and_then(|p| self.mfr.remove_rule(p).then_some(()).ok_or_else(|| ApiError::new("not_found", "no rule of the operator's for this match")))
            }
            _ => Err(ApiError::new("unknown_command", "unknown request type")),
        };
        if let Err(e) = r {
            return admin::frame(head.id, Err(e));
        }
        if head.ty != "network/manufacturer_code" {
            let record = self.mfr.settings().record();
            if let Err(e) = kv::with(&*self.records, |s| s.put(mfrcode::KEY, record.as_bytes())) {
                // Applied for this run all the same.
                warn!("app: join workarounds not stored: {e}");
                return admin::frame(head.id, Err(ApiError::new("failed", format!("not stored: {e}"))));
            }
            info!("app: join workarounds changed ({})", head.ty);
            self.mfr_pump(now);
        }
        admin::frame(head.id, Ok(self.mfr.json(now)))
    }
}
