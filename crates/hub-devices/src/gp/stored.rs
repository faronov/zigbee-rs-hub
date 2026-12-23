//! GP bindings in the host store (`gpb/<id>`, network-scoped, written and
//! restored beside the groups by the application's registry) and in network
//! backups (`metadata.internal.zigbee_rs.gp_bindings`).
//!
//! The stored form is the API's record without what only the running hub
//! knows (when a target was last read, its last error). A request under
//! way is lost with the process: [`Hub::gp_resume`] starts it again once
//! the network is up.

use serde_json::Value as J;

use super::bindings::*;
use super::types::GpdId;
use crate::device::Millis;
use crate::hub::Hub;
use crate::json;
use crate::transport::ZigbeeTransport;

/// Store key prefix of the GP bindings.
pub const GP_BIND_KEY: &str = "gpb/";
/// The targets' Translation Tables are read again after this long.
const CHECK_MS: Millis = 24 * 3600 * 1000;
/// Sooner, when a target did not answer.
const RECHECK_MS: Millis = 15 * 60 * 1000;

impl GpBindingRecord {
    fn stored(&self) -> J {
        let mut v = self.to_json();
        for t in v["targets"].as_array_mut().into_iter().flatten() {
            if let Some(t) = t.as_object_mut() {
                t.remove("last_verified");
                t.remove("error");
                // A read of the target is no reason to write the record.
                if t.get("step").is_some_and(|s| s != "removed") {
                    t.remove("step");
                }
            }
        }
        v
    }

    fn restored(v: &J) -> Option<Self> {
        // The parser of `gp/bindings/create`: the stored fields are its.
        let c: CreateBinding = serde_json::from_value(json!({
            "gpd": v["gpd"],
            "trigger": v["trigger"],
            "target": v["target"],
            "action": v["action"],
            "executor": v["choice"],
        }))
        .ok()?;
        let text = |k: &str| v[k].as_str().map(str::to_string);
        let executor = match v["executor"].as_str() {
            Some("device") => Some(Executor::Device),
            Some("hub") => Some(Executor::Hub),
            _ => None,
        };
        let state = match (v["state"].as_str()?, executor) {
            ("failed", _) => BindState::Failed {
                zcl_status: text("zcl_status"),
                reason: text("reason").unwrap_or_default(),
            },
            ("unsupported", _) => BindState::Unsupported,
            ("removing", _) => BindState::Removing,
            (_, None) => BindState::Pending,
            // Interrupted while it was programmed: read and completed.
            ("pending" | "drift", Some(Executor::Device)) => BindState::Drift,
            _ => BindState::Active,
        };
        let targets = v["targets"].as_array()?;
        Some(Self {
            id: v["id"].as_u64()?.try_into().ok()?,
            gpd: GpdId::from_device_id(&c.gpd)?,
            trigger: c.trigger,
            target: c.target,
            action: c.action,
            choice: c.executor,
            executor,
            state,
            targets: targets
                .iter()
                .filter_map(|t| {
                    Some(TargetState {
                        device: t["device"].as_str()?.to_string(),
                        endpoint: t["endpoint"].as_u64()?.try_into().ok()?,
                        step: match t["step"].as_str() {
                            Some("removed") => TargetStep::Removed,
                            _ => TargetStep::Verify,
                        },
                        last_verified: None,
                        error: None,
                    })
                })
                .collect(),
            next_choice: serde_json::from_value(v["next_choice"].clone()).unwrap_or_default(),
        })
    }
}

impl<T: ZigbeeTransport> Hub<T> {
    /// Records to store: `gpb/<8 hex>` → binding JSON.
    #[inline(never)]
    pub fn gp_export(&self) -> Vec<(String, Vec<u8>)> {
        self.gp
            .bindings
            .iter()
            .map(|b| {
                let key = format!("{GP_BIND_KEY}{:08x}", b.id);
                (key, b.stored().to_string().into_bytes())
            })
            .collect()
    }

    /// Restores one stored binding (after the devices).
    #[inline(never)]
    pub fn gp_import(&mut self, bytes: &[u8]) -> Result<(), String> {
        let v: J = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        let b = GpBindingRecord::restored(&v).ok_or("not a GP binding")?;
        self.gp.next_id = self.gp.next_id.max(b.id);
        self.gp.bindings.retain(|x| x.id != b.id);
        self.gp.bindings.push(b);
        Ok(())
    }

    /// Replaces all bindings (a restored backup's, in their stored form;
    /// none when the network's records are cleared). Nothing is sent.
    #[inline(never)]
    pub fn gp_replace_bindings(&mut self, list: &[J]) -> usize {
        for b in std::mem::take(&mut self.gp.bindings) {
            self.binding_gone(&b);
        }
        self.gp.remote.retain(|_, w| w.binding.is_none());
        for b in list.iter().filter_map(GpBindingRecord::restored) {
            let id = b.id;
            self.gp.next_id = self.gp.next_id.max(id);
            self.gp.bindings.push(b);
            self.binding_event(id);
        }
        self.gp.bindings.len()
    }

    /// Once per NCP session, when the network is up: bindings still
    /// undecided are decided, the targets of the others are read, removals
    /// go on.
    pub fn gp_resume(&mut self, now: Millis) {
        self.gp.next_check = Some(now + CHECK_MS);
        let undecided: Vec<u32> = self
            .gp
            .bindings
            .iter()
            .filter(|b| b.executor.is_none() && b.state == BindState::Pending)
            .map(|b| b.id)
            .collect();
        for id in undecided {
            self.decide_binding(id, now);
        }
        self.verify_bindings(None, now);
    }

    /// The daily read of the targets, or an earlier one of those that did
    /// not answer.
    pub(crate) fn gp_check_due(&mut self, now: Millis) {
        if self.gp.next_check.is_some_and(|t| now >= t) {
            self.gp.next_check = Some(now + CHECK_MS);
            self.verify_bindings(None, now);
        }
    }

    /// A target did not answer (`why`). One that was only being read may
    /// well hold the binding (a light without power): it stays as it is and
    /// is asked again.
    pub(crate) fn remote_lost(&mut self, w: &RemoteWait, why: String, now: Millis) {
        let Some(id) = w.binding else { return };
        let programmed = self.gp.bindings.iter().any(|b| {
            b.id == id
                && matches!(
                    b.state,
                    BindState::Active | BindState::Drift | BindState::Removing
                )
        });
        let removing = matches!(
            w.step,
            TargetStep::RemoveTranslation | TargetStep::RemovePairing | TargetStep::CheckPairing
        );
        if !removing && !(programmed && w.step == TargetStep::Verify) {
            return self.binding_failed(id, None, why);
        }
        if let Some(t) = self.gp.next_check.as_mut() {
            *t = (*t).min(now + RECHECK_MS);
        }
        if let Some(t) = self
            .binding_mut(id)
            .and_then(|b| b.targets.iter_mut().find(|t| t.device == w.target))
        {
            t.error = Some(why);
        }
        self.binding_event(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gp::types::TranslationPayload;

    fn record(executor: Option<Executor>, state: BindState, step: TargetStep) -> GpBindingRecord {
        GpBindingRecord {
            id: 7,
            gpd: GpdId::Ieee {
                ieee: 0x0011_2233_4455_6677,
                endpoint: 3,
            },
            trigger: BindTrigger {
                command_id: 0x69,
                contact_mask: Some(1),
                contact_value: None,
            },
            target: BindTarget::Group {
                group: 0x0100,
                members: vec![("zb:0000000000000001".into(), 11)],
            },
            action: BindAction {
                profile: 0x0104,
                cluster: 6,
                command: 2,
                payload: TranslationPayload::Fixed(vec![1, 2]),
            },
            choice: ExecutorChoice::Device,
            executor,
            state,
            targets: vec![TargetState {
                device: "zb:0000000000000001".into(),
                endpoint: 11,
                step,
                last_verified: Some(5),
                error: Some("timeout".into()),
            }],
            next_choice: Some(ExecutorChoice::Hub),
        }
    }

    #[test]
    fn a_binding_reads_back_and_what_was_under_way_starts_again() {
        let failed = || BindState::Failed {
            zcl_status: Some("FAILURE".into()),
            reason: "why".into(),
        };
        use {Executor as E, TargetStep as S};
        for (executor, state, step, state_after, step_after) in [
            (
                Some(E::Device),
                BindState::Active,
                S::Done,
                BindState::Active,
                S::Verify,
            ),
            (
                Some(E::Device),
                BindState::Pending,
                S::Pairing,
                BindState::Drift,
                S::Verify,
            ),
            (
                Some(E::Device),
                BindState::Removing,
                S::Removed,
                BindState::Removing,
                S::Removed,
            ),
            (Some(E::Device), failed(), S::Verify, failed(), S::Verify),
            (
                Some(E::Hub),
                BindState::Active,
                S::Done,
                BindState::Active,
                S::Verify,
            ),
            (
                None,
                BindState::Pending,
                S::Probe,
                BindState::Pending,
                S::Verify,
            ),
            (
                None,
                BindState::Unsupported,
                S::Probe,
                BindState::Unsupported,
                S::Verify,
            ),
        ] {
            let b = record(executor, state, step);
            let bytes = b.stored().to_string();
            assert!(!bytes.contains("last_verified") && !bytes.contains("timeout"));
            let back = GpBindingRecord::restored(&serde_json::from_str(&bytes).unwrap()).unwrap();
            let mut want = b;
            want.state = state_after;
            want.targets[0].step = step_after;
            want.targets[0].last_verified = None;
            want.targets[0].error = None;
            assert_eq!(back, want);
        }
        assert!(GpBindingRecord::restored(&json!({"id": 1})).is_none());
    }
}
