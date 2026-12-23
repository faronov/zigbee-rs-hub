//! GP bindings in the host store (`gpb/<id>`, network-scoped, written and
//! restored beside the groups by the application's registry) and in network
//! backups (`metadata.internal.zigbee_rs.gp_bindings`).
//!
//! The stored form is the API's record without what only the running hub
//! knows (when a target was last read, its last error). A request under
//! way is lost with the process: [`Hub::gp_resume`] starts it again once
//! the network is up.
//!
//! [`GP_MARK_KEY`] is written with them: the last ID given out, and the
//! proof that no older hub ran since. Hubs up to 0.7.4 do not know `gpb/`
//! records and keep them when they clear the network's records; records of
//! `bnd/` that they do not use they delete within half a minute. Bindings
//! without the mark are therefore not restored.

use serde_json::Value as J;

use super::bindings::*;
use super::types::GpdId;
use crate::device::Millis;
use crate::hub::Hub;
use crate::json;
use crate::transport::ZigbeeTransport;

/// Store key prefix of the GP bindings.
pub const GP_BIND_KEY: &str = "gpb/";
/// The bindings' mark (see the module).
pub const GP_MARK_KEY: &str = "bnd/gp";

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

    /// A stored record; `backup`: from a backup file, so the targets may
    /// hold something else by now.
    fn restored(v: &J, backup: bool) -> Result<Self, String> {
        // The parser of `gp/bindings/create`: the stored fields are its.
        let c: CreateBinding = serde_json::from_value(json!({
            "gpd": v["gpd"],
            "trigger": v["trigger"],
            "target": v["target"],
            "action": v["action"],
            "executor": v["choice"],
        }))
        .map_err(|e| e.to_string())?;
        let id = v["id"].as_u64().and_then(|i| i.try_into().ok());
        let gpd = GpdId::from_device_id(&c.gpd).ok_or("no Green Power device ID")?;
        let text = |k: &str| v[k].as_str().map(str::to_string);
        let (device, hub) = (Some(Executor::Device), Some(Executor::Hub));
        let executor = match &v["executor"] {
            J::Null => None,
            x if x == "device" => device,
            x if x == "hub" => hub,
            _ => return Err("unknown executor".into()),
        };
        // What the hub runs, or was about to decide on, starts as `pending`
        // unless its targets were found free before.
        let (executor, state) = match (v["state"].as_str().unwrap_or(""), executor) {
            ("active", Some(Executor::Hub)) if !backup => (hub, BindState::Active),
            ("active", Some(Executor::Device)) if !backup => (device, BindState::Active),
            ("active" | "pending" | "drift", Some(Executor::Device)) => (device, BindState::Drift),
            ("removing", Some(Executor::Device)) => (device, BindState::Removing),
            ("failed", Some(Executor::Device)) => (
                device,
                BindState::Failed {
                    zcl_status: text("zcl_status"),
                    reason: text("reason").unwrap_or_default(),
                },
            ),
            ("unsupported", _) => (None, BindState::Unsupported),
            ("pending" | "failed", None) if c.executor == ExecutorChoice::Device => {
                (None, BindState::Unsupported)
            }
            ("active", None) => return Err("active without an executor".into()),
            ("active" | "pending" | "failed" | "removing" | "drift", _) => {
                (hub, BindState::Pending)
            }
            _ => return Err("unknown state".into()),
        };
        let mut targets = Vec::new();
        for t in v["targets"].as_array().ok_or("no targets")? {
            let ep = t["endpoint"].as_u64().and_then(|e| e.try_into().ok());
            let (Some(d), Some(endpoint)) = (t["device"].as_str(), ep) else {
                return Err("a target without device or endpoint".into());
            };
            let named = match &c.target {
                BindTarget::Device { device, .. } => device == d,
                BindTarget::Group { .. } => true,
            };
            if !named {
                return Err("targets of another device".into());
            }
            targets.push(TargetState {
                device: d.to_string(),
                endpoint,
                step: match (&t["step"], executor == device) {
                    (J::Null, _) | (_, false) => TargetStep::CheckPairing,
                    (s, _) if s == "removed" => TargetStep::Removed,
                    _ => return Err("unknown target step".into()),
                },
                last_verified: None,
                error: None,
            });
        }
        let b = Self {
            id: id.ok_or("no ID")?,
            gpd,
            trigger: c.trigger,
            target: c.target,
            action: c.action,
            choice: c.executor,
            executor,
            state,
            // The hub's own waits for whom it finds when it starts.
            targets: if executor == device {
                targets
            } else {
                Vec::new()
            },
            next_choice: serde_json::from_value(v["next_choice"].clone())
                .map_err(|e| e.to_string())?,
        };
        b.check()?;
        Ok(b)
    }
}

/// Bindings of a backup file, added to `list` as they arrive in pieces:
/// all of them can be restored, or the error says which cannot and nothing
/// may be restored.
#[inline(never)]
pub fn check_bindings(piece: &J, list: &mut Vec<GpBindingRecord>) -> Result<(), String> {
    let piece = piece.as_array().ok_or("gp_bindings is not a list")?;
    for v in piece {
        let at = list.len();
        if at >= MAX_BINDINGS {
            return Err(format!("more than {MAX_BINDINGS} Green Power bindings"));
        }
        let b =
            GpBindingRecord::restored(v, true).map_err(|e| format!("gp_bindings[{at}]: {e}"))?;
        if list.iter().any(|x| x.id == b.id) {
            return Err(format!("gp_bindings[{at}]: ID {} twice", b.id));
        }
        list.push(b);
    }
    Ok(())
}

impl<T: ZigbeeTransport> Hub<T> {
    /// Records to store: the mark, then `gpb/<8 hex>` → binding JSON.
    /// None before the first binding. Each is made when it is asked for.
    pub fn gp_export(&self) -> impl Iterator<Item = (String, Vec<u8>)> + '_ {
        let mark = (self.gp.next_id > 0).then(|| {
            let v = json!({"last_id": self.gp.next_id}).to_string();
            (GP_MARK_KEY.to_string(), v.into_bytes())
        });
        let records = self.gp.bindings.iter().map(|b| {
            let key = format!("{GP_BIND_KEY}{:08x}", b.id);
            (key, b.stored().to_string().into_bytes())
        });
        mark.into_iter().chain(records)
    }

    /// The stored mark, then each stored binding's key, whether the record
    /// can be read or not: their IDs are not given out again.
    pub fn gp_reserve(&mut self, key: &str, mark: &[u8]) {
        let id = match key.strip_prefix(GP_BIND_KEY) {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => serde_json::from_slice::<J>(mark)
                .ok()
                .and_then(|v| v["last_id"].as_u64()?.try_into().ok()),
        };
        self.gp.next_id = self.gp.next_id.max(id.unwrap_or(0));
    }

    /// Restores one stored binding (after the devices).
    #[inline(never)]
    pub fn gp_import(&mut self, bytes: &[u8]) -> Result<(), String> {
        let v: J = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        let b = GpBindingRecord::restored(&v, false)?;
        self.gp.next_id = self.gp.next_id.max(b.id);
        self.gp.bindings.retain(|x| x.id != b.id);
        self.gp.bindings.push(b);
        // Its targets are asked once the network is up.
        self.gp.ready = false;
        Ok(())
    }

    /// Replaces all bindings (a restored backup's; none when the network's
    /// records are cleared). Nothing is sent before [`Self::gp_resume`].
    #[inline(never)]
    pub fn gp_replace_bindings(&mut self, list: Vec<GpBindingRecord>) {
        for b in std::mem::take(&mut self.gp.bindings) {
            self.binding_gone(&b);
        }
        self.gp.links.clear();
        self.gp.ready = false;
        for b in list {
            let id = b.id;
            self.gp.next_id = self.gp.next_id.max(id);
            self.gp.bindings.push(b);
            self.binding_event(id);
        }
    }

    /// Once per NCP session, when the network is up: the targets of
    /// bindings under way are asked.
    pub fn gp_resume(&mut self, now: Millis) {
        self.gp.ready = true;
        self.verify_bindings(None, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> J {
        json!({"id": 7, "gpd": "gp:0011223344556677:3",
            "trigger": {"command_id": 0x69, "contact_mask": 1},
            "target": {"group": 0x0100, "members": [["zb:0000000000000001", 11]]},
            "action": {"profile": 0x0104, "cluster": 6, "command": 2, "payload": {"mode": "fixed", "bytes": [1, 2]}},
            "choice": "auto", "executor": "hub", "state": "active", "targets": []})
    }

    fn with(edits: J) -> J {
        let mut r = record();
        for (k, v) in edits.as_object().unwrap() {
            r[k.as_str()] = v.clone();
        }
        r
    }

    #[test]
    fn a_binding_reads_back() {
        let target = json!([{"device": "zb:0000000000000001", "endpoint": 11}]);
        for (edits, state, backup) in [
            (json!({}), "active", "pending"),
            (json!({"state": "pending"}), "pending", "pending"),
            (
                json!({"executor": "device", "targets": target}),
                "active",
                "drift",
            ),
            (
                json!({"executor": "device", "targets": target, "state": "removing", "next_choice": "hub"}),
                "removing",
                "removing",
            ),
            (
                json!({"executor": null, "state": "unsupported"}),
                "unsupported",
                "unsupported",
            ),
        ] {
            let r = with(edits);
            for (from_backup, state) in [(false, state), (true, backup)] {
                let b = GpBindingRecord::restored(&r, from_backup).unwrap();
                let mut want = r.clone();
                want["state"] = state.into();
                assert_eq!(b.stored(), want);
            }
        }
    }

    /// A backup is taken as a whole or not at all.
    #[test]
    fn a_damaged_list_of_bindings_is_refused() {
        let ok = |n: u32| (1..=n).map(|i| with(json!({"id": i}))).collect::<Vec<_>>();
        assert_eq!(check_bindings(&json!(ok(64)), &mut Vec::new()), Ok(()));
        let mut l = Vec::new();
        check_bindings(&json!(ok(1)), &mut l).unwrap();
        let again = check_bindings(&json!(ok(1)), &mut l).unwrap_err();
        assert!(again.contains("ID 1 twice"), "in a later piece");
        assert!(check_bindings(&json!(ok(65)), &mut Vec::new()).is_err());
        assert!(check_bindings(&json!({"0": record()}), &mut Vec::new()).is_err());
        for bad in [
            json!({"id": 0}),
            json!({"id": 1u64 << 32}),
            json!({"id": null}),
            json!({"gpd": "zb:1"}),
            json!({"state": "actve"}),
            json!({"state": null}),
            json!({"executor": "light"}),
            json!({"executor": null}),
            json!({"choice": "both"}),
            json!({"next_choice": "both"}),
            json!({"target": {"group": 0}}),
            json!({"target": {"group": 0x0100, "members": [["zb:1", 0]]}}),
            json!({"target": {"device": "zb:1"}}),
            json!({"targets": null}),
            json!({"targets": [{"device": "zb:1"}]}),
            json!({"target": {"device": "zb:1", "endpoint": 1}, "targets": [{"device": "zb:2", "endpoint": 1}]}),
            json!({"executor": "device", "targets": [{"device": "zb:1", "endpoint": 1, "step": "gone"}]}),
            json!({"action": {"cluster": 6, "command": 2, "payload": {"mode": "fixed", "bytes": [1, 2, 3, 4, 5, 6, 7, 8, 9]}}}),
        ] {
            let l = json!([
                with(json!({"id": 1})),
                with(json!({"id": 2})),
                with(bad.clone())
            ]);
            let e = check_bindings(&l, &mut Vec::new()).expect_err(&bad.to_string());
            assert!(e.starts_with("gp_bindings[2]"), "{e}");
        }
    }
}
