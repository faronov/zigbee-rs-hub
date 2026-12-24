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
#[cfg(feature = "catalog-full")]
const CATALOG_CHECK_MS: Millis = 60_000;

impl Runner {
    /// The stored settings (at the start).
    #[inline(never)]
    pub(super) fn mfr_load(&mut self) {
        let s = kv::get(&*self.records, mfrcode::KEY).map(|v| Settings::from_record(&v)).unwrap_or_default();
        self.mfr.set_settings(s);
    }

    /// A device joined, or announced itself while joining was open
    /// (`announce`): its rule (by its IEEE prefix, else its definition's
    /// code) decides the code, at once (it may read the coordinator's node
    /// descriptor next); an announcement only holds a device's code
    /// ([`mfrcode::MfrCode::joined`]).
    #[inline(never)]
    pub(super) fn mfr_joined(&mut self, ieee: u64, announce: bool, now: Millis) {
        let id = hub_devices::hub::zigbee_id(ieee);
        let definition = self.engine.device(&id).and_then(|d| d.resolution.join_mfr_code);
        let open = self.joining_open(now);
        let before = self.mfr.desired();
        self.mfr.joined(ieee, definition, open, announce, now);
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
                HubEvent::DeviceRemoved(device, _) => {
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
        // The record is in the catalog bank: hubs with the full catalog.
        #[cfg(feature = "catalog-full")]
        if self.mfr.catalog_due(now, CATALOG_CHECK_MS) {
            let rules = self.engine.catalog_join_workarounds();
            self.mfr.set_catalog(&rules);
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
        self.mfr.expire(now);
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

    /// The outcome of the policy's request; `false`: not its request. A
    /// code wanted meanwhile (a join while it was in flight) goes out at
    /// once, not with the next tick.
    pub(super) fn mfr_outcome(&mut self, id: RequestId, t: &Terminal, now: Millis) -> bool {
        match self.mfr.outcome(id, t, now) {
            Some(a) => {
                self.mfr_log(a);
                self.mfr_pump(now);
                true
            }
            None => false,
        }
    }

    fn mfr_log(&self, a: Applied) {
        match a {
            Applied::Set(code) => info!("app: coordinator manufacturer code 0x{code:04X} ({})", self.mfr.reason().name()),
            Applied::Unsupported(e) => {
                warn!("app: the NCP cannot set the coordinator manufacturer code ({e}): join workarounds off")
            }
            Applied::Failed(e) => warn!("app: coordinator manufacturer code not set ({e}): tried again"),
        }
    }

    /// `network/manufacturer_code` (the state, the rules in force) and
    /// `…/set` {`enabled`, `fixed`, `rules` (the operator's, replaced)}:
    /// stored and applied at once.
    #[inline(never)]
    pub(super) fn mfr_request(&mut self, head: &Head, now: Millis) -> String {
        if head.ty.ends_with("/set") {
            if let Err(e) = self.mfr_set(&head.v) {
                return admin::frame(head.id, Err(e));
            }
            let record = self.mfr.settings().record();
            if let Err(e) = kv::with(&*self.records, |s| s.put(mfrcode::KEY, &record)) {
                // Applied for this run all the same.
                return admin::frame(head.id, Err(ApiError::new("failed", format!("not stored: {e}"))));
            }
            self.mfr_pump(now);
        }
        let r = crate::jw::Jw::result(head.id, 1024).and_then(|mut w| {
            self.mfr.write(&mut w, now);
            w.finish()
        });
        r.unwrap_or_else(|e| admin::frame(head.id, Err(e)))
    }

    /// `…/set` {`enabled`, `fixed`, `rules`}: what is given.
    #[inline(never)]
    fn mfr_set(&mut self, v: &J) -> Result<(), ApiError> {
        let enabled = match v.get("enabled") {
            None => None,
            Some(e) => Some(e.as_bool().ok_or_else(|| bad("enabled: true or false"))?),
        };
        let fixed = match v.get("fixed") {
            None => None,
            Some(J::Null) => Some(None),
            Some(c) => Some(Some(mfrcode::parse_code(c).ok_or_else(|| bad("fixed: a code (0x115F) or null"))?)),
        };
        let rules = match v.get("rules") {
            None => None,
            Some(r) => {
                let r = r.as_array().ok_or_else(|| bad("rules: a list of {match, code, enabled}"))?;
                let mut out: Vec<mfrcode::Rule> = Vec::with_capacity(r.len().min(mfrcode::MAX_USER_RULES));
                for x in r {
                    let rule = mfrcode::Rule {
                        prefix: x["match"]
                            .as_str()
                            .and_then(IeeePrefix::parse)
                            .ok_or_else(|| bad("match: an IEEE prefix of 3 to 8 bytes (54:ef:44) or an address"))?,
                        code: mfrcode::parse_code(&x["code"]).ok_or_else(|| bad("code: 0x0000 to 0xFFFF"))?,
                        enabled: x["enabled"].as_bool().unwrap_or(true),
                        source: mfrcode::Source::User,
                    };
                    // One rule a prefix (`54:EF:44` = `54ef44`): the last wins.
                    match out.iter().position(|o| o.prefix == rule.prefix) {
                        Some(i) => out[i] = rule,
                        None if out.len() == mfrcode::MAX_USER_RULES => {
                            return Err(ApiError::new("no_space", "at most 16 rules"));
                        }
                        None => out.push(rule),
                    }
                }
                Some(out)
            }
        };
        self.mfr.configure(enabled, fixed, rules);
        Ok(())
    }
}

fn bad(m: &str) -> ApiError {
    ApiError::new("invalid_value", m)
}
