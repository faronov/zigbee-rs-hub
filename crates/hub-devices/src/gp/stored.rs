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

use super::GpSinkSettings;
use super::bindings::*;
use super::types::GpdId;
pub use super::{GP_BIND_KEY, GP_CONFIG_KEY, GP_MARK_KEY};
use crate::api::messages::Fields;
use crate::device::Millis;
use crate::hub::Hub;
use crate::json;
use crate::transport::ZigbeeTransport;

/// What a stored record asks for: its fields are those of
/// `gp/bindings/create`, whose reader reads them.
pub(super) fn wish(v: &J) -> Result<CreateBinding, String> {
    let mut fields = Fields::new();
    for (k, from) in [
        ("gpd", "gpd"),
        ("trigger", "trigger"),
        ("target", "target"),
        ("action", "action"),
        ("executor", "choice"),
    ] {
        fields.insert(k.into(), v[from].clone());
    }
    CreateBinding::from_fields(&mut fields)
}

impl GpBindingRecord {
    fn stored(&self) -> J {
        let mut v = self.full_json();
        if let (BindTarget::Group { members, .. }, Some(l)) =
            (&self.target, v["targets"].as_array_mut())
        {
            // More members than a record names: those are asked again.
            l.retain(|t| members.iter().any(|(m, _)| t["device"] == m.as_str()));
        }
        for t in v["targets"].as_array_mut().into_iter().flatten() {
            if let Some(t) = t.as_object_mut() {
                t.remove("last_verified");
                t.remove("error");
                // A read of the target is no reason to write the record.
                if t.get("step").is_some_and(|s| s != "removed" && s != "done") {
                    t.remove("step");
                }
            }
        }
        v
    }

    /// A stored record; `backup`: from a backup file, so the targets may
    /// hold something else by now. One no hub writes is refused: what its
    /// state says about the targets cannot be relied on.
    fn restored(v: &J, backup: bool) -> Result<Self, String> {
        let c = wish(v)?;
        let next: Option<ExecutorChoice> =
            serde_json::from_value(v["next_choice"].clone()).map_err(|e| e.to_string())?;
        // Or an image without Green Power restored it (hub-app `gphold`).
        let backup = backup || v["restored"] == true;
        let id = v["id"].as_u64().and_then(|i| i.try_into().ok());
        let gpd = GpdId::from_device_id(&c.gpd).ok_or("no Green Power device ID")?;
        let text = |k: &str| v[k].as_str().map(str::to_string);
        let (device, hub) = (Some(Executor::Device), Some(Executor::Hub));
        let name = v["state"].as_str().unwrap_or("");
        // Of a backup, or not known to be free: found out again.
        let (executor, state) = match (v["executor"].as_str(), name) {
            (Some("hub"), "active") if !backup => (hub, BindState::Active),
            (Some("hub"), "active" | "pending") => (hub, BindState::Pending),
            (Some("device"), "active") if !backup => (device, BindState::Active),
            (Some("device"), "active" | "drift") => (device, BindState::Drift),
            (Some("device"), "removing") => (device, BindState::Removing),
            (Some("device"), "failed") => (
                device,
                BindState::Failed {
                    zcl_status: text("zcl_status"),
                    reason: text("reason").ok_or("failed without a reason")?,
                },
            ),
            (None, "unsupported") if v["executor"].is_null() => (None, BindState::Unsupported),
            _ => return Err(format!("state {name} with executor {}", v["executor"])),
        };
        if (next.is_some() && state != BindState::Removing)
            || (executor == hub && c.executor == ExecutorChoice::Device)
        {
            return Err("the executor and the requested one do not fit".into());
        }
        let mut targets = Vec::new();
        for t in v["targets"].as_array().ok_or("no targets")? {
            let ep = t["endpoint"].as_u64().and_then(|e| e.try_into().ok());
            let (Some(d), Some(endpoint)) = (t["device"].as_str(), ep) else {
                return Err("a target without device or endpoint".into());
            };
            let named = match &c.target {
                BindTarget::Device { device, .. } => device == d,
                BindTarget::Group { members, .. } => members.iter().any(|(m, _)| m == d),
            };
            if !named {
                return Err("a target the binding does not name".into());
            }
            let step = match t["step"].as_str() {
                None if t["step"].is_null() => TargetStep::CheckPairing,
                // What was known of the lamp of another time says nothing.
                Some("done") if executor == hub && backup => TargetStep::CheckPairing,
                Some("done") if executor == hub => TargetStep::Done,
                Some("removed") if executor == device => TargetStep::Removed,
                _ => return Err(format!("target step {} in state {name}", t["step"])),
            };
            targets.push(TargetState {
                device: d.to_string(),
                endpoint,
                step,
                last_verified: None,
                error: None,
            });
        }
        if executor == device && targets.is_empty() {
            return Err("on no device".into());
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
            targets,
            next_choice: next,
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
    /// Records to store: the mark, then `gpb/<8 hex>` → binding JSON
    /// and [`GP_CONFIG_KEY`]. None before the first binding or settings (the
    /// mark says that both are valid). Each is made when it is asked for.
    pub fn gp_export(&self) -> impl Iterator<Item = (String, Vec<u8>)> + '_ {
        let mark = (self.gp.next_id > 0 || self.gp.sink.from_api).then(|| {
            let v = json!({"last_id": self.gp.next_id}).to_string();
            (GP_MARK_KEY.to_string(), v.into_bytes())
        });
        let records = self.gp.bindings.iter().map(|b| {
            let key = format!("{GP_BIND_KEY}{:08x}", b.id);
            (key, b.stored().to_string().into_bytes())
        });
        let s = &self.gp.sink;
        let config = s.from_api.then(|| {
            let v = json!({"security_level": s.security_level, "communication_mode": s.communication_mode});
            (GP_CONFIG_KEY.to_string(), v.to_string().into_bytes())
        });
        mark.into_iter().chain(records).chain(config)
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

    /// Restores one record of [`Self::gp_export`] (after the devices).
    #[inline(never)]
    pub fn gp_import(&mut self, key: &str, bytes: &[u8]) -> Result<(), String> {
        let v: J = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if key == GP_CONFIG_KEY {
            let get = |k: &str| v[k].as_u64().filter(|n| *n <= 3).map(|n| n as u8);
            let (Some(security_level), Some(communication_mode)) =
                (get("security_level"), get("communication_mode"))
            else {
                return Err("not the Green Power settings".into());
            };
            self.gp.sink = GpSinkSettings {
                security_level,
                communication_mode,
                from_api: true,
            };
            return Ok(());
        }
        let b = GpBindingRecord::restored(&v, false)?;
        self.gp.next_id = self.gp.next_id.max(b.id);
        self.gp.bindings.retain(|x| x.id != b.id);
        self.gp.bindings.push(b);
        // Its targets are asked once the network is up.
        self.gp.ready = false;
        Ok(())
    }

    /// The network's records are cleared: no bindings, their IDs start
    /// again, and the default settings.
    pub fn gp_forget(&mut self) {
        self.gp_replace_bindings(Vec::new());
        self.gp.next_id = 0;
        self.gp.sink = GpSinkSettings::default();
        self.transport.gp_clear();
    }

    /// Replaces all bindings (a restored backup's). Nothing is sent before
    /// [`Self::gp_resume`].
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

    /// Bindings came from the store or a backup, and nobody has asked their
    /// targets yet: [`Self::gp_resume`] is due once the network is up,
    /// whatever brought them (the start, a restore, an adoption).
    pub fn gp_waits(&self) -> bool {
        !self.gp.ready && !self.gp.bindings.is_empty()
    }

    /// The network is up: the targets of bindings under way are asked.
    pub fn gp_resume(&mut self, now: Millis) {
        self.gp.ready = true;
        self.gp_apply_config(now);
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
        // What a hub knew of a lamp holds after its restart, not in a
        // backup.
        let done = json!([{"device": "zb:0000000000000001", "endpoint": 11, "step": "done"}]);
        let r = with(json!({"targets": done}));
        assert_eq!(GpBindingRecord::restored(&r, false).unwrap().stored(), r);
        let kept = with(json!({"targets": done, "restored": true}));
        for b in [
            GpBindingRecord::restored(&r, true),
            GpBindingRecord::restored(&kept, false),
        ] {
            let want = with(json!({"targets": target, "state": "pending"}));
            assert_eq!(b.unwrap().stored(), want);
        }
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
            json!({"targets": [{"device": "zb:0000000000000002", "endpoint": 11}]}),
            json!({"executor": "hub", "state": "removing"}),
            json!({"executor": "hub", "state": "drift"}),
            json!({"executor": "hub", "state": "unsupported"}),
            json!({"executor": "hub", "choice": "device"}),
            json!({"executor": "device"}),
            json!({"executor": "device", "state": "failed"}),
            json!({"executor": null, "state": "pending"}),
            json!({"next_choice": "hub"}),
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
