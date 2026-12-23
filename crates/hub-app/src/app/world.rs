//! The automations' world: the engine and an internal API session for
//! their commands and `request` actions, their clock, and the runs that
//! wait for what their requests decide.

use super::*;

/// The session automations send their `request` actions through.
pub(super) const AUTOMATIONS_SESSION: SessionId = 1 << 40;

/// The wall clock once it is set (SNTP): anything before 2024 is a clock
/// that still counts from its power-on.
fn wall_s() -> Option<i64> {
    let s = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    (s >= 1_704_067_200).then_some(s)
}

/// What the automations act on: the engine, and the API for their
/// commands and `request` actions (group commands, scenes) through an
/// internal session whose deferred results come back as frames.
pub(super) struct AppWorld<'a> {
    engine: &'a mut Engine<CoordTransport>,
    api: &'a mut ApiServer,
    /// For [`join_refused`].
    records: &'a dyn Records,
    cfg: &'a AppConfig,
    now: Millis,
    next_id: &'a mut u64,
    /// Results of request actions whose run waits for control requests.
    results: &'a mut RequestResults,
}

type ApiResult = Result<serde_json::Value, hub_devices::hub::ApiError>;

pub(super) type RequestResults = Vec<(u64, ApiResult)>;

/// A result frame of the internal session.
pub(super) fn reply(frame: &str) -> Option<(u64, Result<serde_json::Value, hub_devices::hub::ApiError>)> {
    let r: serde_json::Value = serde_json::from_slice(frame.as_bytes()).ok()?;
    let id = r["id"].as_u64().filter(|_| r["type"] == "result")?;
    Some((
        id,
        match r["success"].as_bool() {
            Some(true) => Ok(r["result"].clone()),
            _ => Err(hub_devices::hub::ApiError::new(
                r["error"]["code"].as_str().unwrap_or("failed"),
                r["error"]["message"].as_str().unwrap_or(""),
            )),
        },
    ))
}

impl AppWorld<'_> {
    /// Sends `req` on the internal session: its ID, and the result unless
    /// it follows later.
    fn call(&mut self, mut req: serde_json::Value) -> (u64, Option<Result<serde_json::Value, hub_devices::hub::ApiError>>) {
        *self.next_id += 1;
        let id = *self.next_id;
        req["id"] = id.into();
        let head = match Head::of(req) {
            Ok(head) => head,
            Err((_, m)) => return (id, Some(Err(hub_devices::hub::ApiError::new("invalid_format", m)))),
        };
        let frames: Vec<String> = self
            .api
            .handle_head(self.engine, AUTOMATIONS_SESSION, head, self.now, None)
            .into_iter()
            .map(|f| f.render(self.engine, self.now))
            .collect();
        settle(self.engine, self.now);
        if frames.is_empty() {
            return (id, self.api.take_result(self.engine, AUTOMATIONS_SESSION, id));
        }
        (id, frames.first().and_then(|f| reply(f)).map(|(_, r)| r))
    }
}

impl World for AppWorld<'_> {
    fn state(&self, uid: &str) -> Option<serde_json::Value> {
        self.engine.state_of(uid)
    }

    fn available(&self, device: &str) -> Option<bool> {
        self.engine.device(device).map(|d| d.available)
    }

    fn command(
        &mut self,
        uid: &str,
        command: &str,
        params: &serde_json::Value,
    ) -> Result<(u64, &'static str), hub_devices::hub::ApiError> {
        let req = hub_devices::json!({"type": "entities/command", "uid": uid, "command": command, "params": params});
        match self.call(req) {
            (id, None) => Ok((id, "pending")),
            (id, Some(Ok(r))) => Ok((id, if r["status"] == "queued" { "queued" } else { "ok" })),
            (_, Some(Err(e))) => Err(e),
        }
    }

    fn request(&mut self, req: &serde_json::Value) -> Result<(u64, Option<serde_json::Value>), hub_devices::hub::ApiError> {
        if let Some(e) = join_refused(req, self.records, self.cfg) {
            return Err(e);
        }
        let before = self.engine.transport.controls_submitted();
        let (id, r) = self.call(req.clone());
        // What the request's control requests decide (its deferred result,
        // the rest of a group deletion) is done before the rule's next
        // action: the run waits for them.
        let submitted = self.engine.transport.controls_submitted() != before;
        if self.engine.transport.controls_open() && (submitted || r.is_none()) {
            if let Some(r) = r {
                self.results.push((id, r));
            }
            return Ok((id, None));
        }
        match r {
            Some(r) => r.map(|v| (id, Some(v))),
            // A deferred result (a device command): sent.
            None => Ok((id, Some(serde_json::Value::Null))),
        }
    }
}

impl Runner {
    pub(super) fn clock(&self) -> Clock {
        Clock {
            mono_ms: self.t0.elapsed().as_millis() as u64,
            now_ms: self.now(),
            wall_s: wall_s(),
            // The hub's time zone (hub/time/set), DST included; the admin's
            // clock tick keeps it current.
            tz_offset_s: self.engine.cfg.tz_offset_s,
        }
    }

    /// Runs `f` on the automations with the engine as their world.
    pub(super) fn with_automations<R>(&mut self, f: impl FnOnce(&mut Automations, &mut AppWorld, &Clock) -> R) -> R {
        let clk = self.clock();
        let mut w = AppWorld {
            engine: &mut self.engine,
            api: &mut self.api,
            records: &*self.records,
            cfg: &self.cfg,
            now: clk.now_ms,
            next_id: &mut self.automation_requests,
            results: &mut self.request_results,
        };
        f(&mut self.automations, &mut w, &clk)
    }

    /// Changed rules to the store, automation events to subscribers.
    pub(super) fn pump_automations(&mut self) {
        let dirty = std::mem::take(&mut self.automations.dirty);
        if !dirty.is_empty() {
            let a = &self.automations;
            kv::with(&*self.records, |s| {
                for id in &dirty {
                    let k = format!("{}{id}", automations::PREFIX);
                    let r = match a.rule(id) {
                        Some(rule) => s.put(&k, rule.src.as_bytes()),
                        None => s.delete(&k),
                    };
                    if let Err(e) = r {
                        warn!("automations: {k}: {e}");
                    }
                }
            });
        }
        for e in std::mem::take(&mut self.automations.events) {
            for (sid, frame) in self.api.publish("automations", e) {
                self.send(sid, &frame);
            }
        }
    }

    /// Continues the automation runs that wait for their request action
    /// once no control request is open: with the request's result (known
    /// at once, deferred, or none for a device command, as before); then
    /// answers the `automations/run` requests that waited for them.
    pub(super) fn resume_requests(&mut self) {
        loop {
            let keys = self.automations.waiting_requests();
            self.request_results.retain(|(k, _)| keys.contains(k));
            for key in &keys {
                // Taken before the session's frames are sent.
                if let Some(r) = self.api.take_result(&mut self.engine, AUTOMATIONS_SESSION, *key) {
                    self.request_results.push((*key, r));
                }
            }
            if keys.is_empty() || self.engine.transport.controls_open() {
                break;
            }
            for key in keys {
                let i = self.request_results.iter().position(|(k, _)| *k == key);
                let r = i.map_or(Ok(serde_json::Value::Null), |i| self.request_results.swap_remove(i).1);
                self.with_automations(|a, w, clk| a.request_result(key, r, w, clk));
            }
        }
        if self.run_answers.is_empty() {
            return;
        }
        let (ready, waiting): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.run_answers).into_iter().partition(|(_, _, run)| !self.automations.pending(*run));
        self.run_answers = waiting;
        for (sid, id, run) in ready {
            let v = self.automations.run_result(run);
            self.send(sid, &hub_devices::api::ServerMessage::ok(id, v).to_text());
        }
    }
}
