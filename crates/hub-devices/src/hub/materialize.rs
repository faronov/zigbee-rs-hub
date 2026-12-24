//! Resolution and materialization (3.4): a device's definition layers
//! made into its entities, re-resolution, and entity state messages.

use super::*;

impl<T: ZigbeeTransport> Hub<T> {
    /// Re-resolves `ids` (all devices for `None`) and reconfigures those
    /// whose layers changed; returns `{device, from, to, added, orphaned}`
    /// for each changed device (`from`/`to`: definition IDs above generic).
    pub fn reresolve(&mut self, ids: Option<&[String]>, now: Millis) -> Vec<serde_json::Value> {
        let ids: Vec<String> = match ids {
            Some(v) => v.to_vec(),
            None => self.devices.keys().cloned().collect(),
        };
        let mut report = Vec::new();
        for id in ids {
            let Some(d) = self.devices.get(&id) else {
                continue;
            };
            let layer_ids = |d: &Device| -> Vec<String> {
                d.resolution
                    .layers
                    .iter()
                    .filter(|l| l.source != LayerSource::Generic)
                    .map(|l| l.id.to_string())
                    .collect()
            };
            let before = d.resolution.layers.clone();
            let from = layer_ids(d);
            // Vectors, not sets: a collected set brings a sort (flash).
            let live = |d: &Device| -> Vec<String> {
                d.entities
                    .iter()
                    .filter(|e| !e.orphaned)
                    .map(|e| e.uid(&d.id))
                    .collect()
            };
            let old_uids = live(d);
            self.resolve_device(&id, now);
            let Some(d) = self.devices.get(&id) else {
                continue;
            };
            if d.resolution.layers == before {
                continue;
            }
            let new_uids = live(d);
            let (removed, orphaned): (Vec<&String>, Vec<&String>) = old_uids
                .iter()
                .filter(|u| !new_uids.contains(u))
                .partition(|u| d.entity_index(u).is_none());
            report.push(crate::json!({
                "device": id,
                "from": from,
                "to": layer_ids(d),
                "added": new_uids.iter().filter(|u| !old_uids.contains(u)).collect::<Vec<_>>(),
                "orphaned": orphaned,
                "removed": removed,
            }));
            self.redo_configure(&id, now);
        }
        report
    }

    /// Re-resolves one device and materializes the result (3.4).
    pub fn resolve_device(&mut self, id: &str, now: Millis) {
        let Some(d) = self.devices.get(id) else {
            return;
        };
        let k = d.k();
        // Knowledge rebuilt from a record that could not be read gives no
        // resolution: the device keeps its entities until it is
        // interviewed again.
        if k.is_degraded() {
            return;
        }
        let res = self.resolution_with(d, &k);
        let fp_hash = k.fp.hash();
        drop(k);
        self.materialize(id, res, fp_hash, now);
    }

    /// What the definitions make of `d` now (nothing materialized).
    pub(crate) fn resolution_of(&self, d: &Device) -> crate::resolve::Resolution {
        self.resolution_with(d, &d.k())
    }

    /// [`Self::resolution_of`] with `d`'s knowledge `k`.
    pub(crate) fn resolution_with(&self, d: &Device, k: &Knowledge) -> crate::resolve::Resolution {
        let fp = &k.fp;
        let gp_seen = d.gp.is_some();
        let view = d.attrs_with(k);
        let attrs = &view;
        let defaults = &self.report_defaults;
        let gen_zb = |power: PowerKind| {
            let mut v = generic_entities(fp, &GenericInput { attrs, power });
            defaults.apply(&mut v);
            v
        };
        let gen_gp = |_p: PowerKind| crate::gp::generic::gp_generic_entities(fp, &d.attrs);
        let generic: &dyn Fn(PowerKind) -> Vec<EntityDef> = if gp_seen { &gen_gp } else { &gen_zb };
        let sd = d.cold.schema.fragment.clone();
        let mut res = resolve(&ResolveInput {
            fp,
            generic,
            catalog: self.catalog.as_ref(),
            user: &self.user,
            self_description: sd.as_deref(),
            pinned: d.cold.pinned.as_deref(),
            features: &self.features,
        });
        if res.layers.iter().all(|l| l.source == LayerSource::Generic) {
            let battery =
                res.power.unwrap_or_else(|| d.ident().power()) == PowerKind::Battery || fp.sleepy();
            res.gaps = crate::coverage::structural_gaps(fp, &res.entities, &d.attrs, battery);
        }
        // The endpoint of a reporting op without one, as `build_ops` takes
        // it: what the device's reporting and availability read with every
        // report and tick, without the fingerprint (`cold-data`: no record
        // read per report).
        #[cfg(feature = "cold-data")]
        for op in &mut res.configure {
            if let ConfigureOp::Report { ep, cluster, .. } = op {
                ep.get_or_insert_with(|| crate::configure::first_ep_with(fp, *cluster));
            }
        }
        res
    }

    pub(super) fn materialize(
        &mut self,
        id: &str,
        mut res: crate::resolve::Resolution,
        fp_hash: String,
        now: Millis,
    ) {
        // The device's entities own the resolved ones; the resolution kept
        // with the device holds none (nothing reads them there, and a copy
        // per entity was a quarter of a device's memory).
        let mut resolved = std::mem::take(&mut res.entities);
        for r in &mut resolved {
            r.def = self.defs.intern(r.def.clone());
        }
        // Kept with the device: no room beyond what it holds (a vector's
        // first push makes room for four).
        res.layers.shrink_to_fit();
        res.configure.shrink_to_fit();
        res.ignore.shrink_to_fit();
        res.diagnostics.shrink_to_fit();
        // One copy for the devices with an equal one (devices of a model).
        let res = self
            .devices
            .values()
            .find(|o| *o.resolution == res)
            .map_or_else(|| std::sync::Arc::new(res), |o| o.resolution.clone());
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        let old_layers = d.resolution.layers.clone();
        let gaps_changed = d.resolution.gaps != res.gaps;
        // An entity more while the device waits for its reads: read too.
        let new_read = if d.reads_due() {
            super::startup::ReadDue::new()
        } else {
            Default::default()
        };
        let mut old: crate::vecmap::VecMap<String, Entity> =
            d.entities.drain(..).map(|e| (e.uid(&d.id), e)).collect();
        let mut added = Vec::new();
        let mut revived = Vec::new();
        let mut updated = Vec::new();
        let mut entities = Vec::new();
        for r in resolved {
            let uid = format!("{}:{}:{}", d.id, r.ep, r.def.key);
            match old.remove(&uid) {
                Some(mut e) => {
                    let before = e.record(&d.id);
                    if e.orphaned {
                        revived.push(uid.clone());
                    }
                    e.r = r;
                    e.orphaned = false;
                    if e.record(&d.id) != before {
                        updated.push(uid.clone());
                    }
                    entities.push(e);
                }
                None => {
                    let mut st = EntityState::default();
                    if let Binding::Hub { default } = &r.def.value.binding {
                        st.set_value(
                            d.cold
                                .options
                                .get(&r.def.key)
                                .cloned()
                                .unwrap_or_else(|| default.clone()),
                        );
                    }
                    let mut cold = crate::cold::Cold::<EntityUser>::default();
                    if let Some(i) = d.cold.later.iter().position(|o| o.uid == uid) {
                        let o = d.cold.later.swap_remove(i);
                        cold.user_name = o.name;
                        cold.user_enabled = o.enabled;
                    }
                    added.push(uid.clone());
                    entities.push(Entity {
                        r,
                        state: st,
                        orphaned: false,
                        read: new_read,
                        cold,
                    });
                }
            }
        }
        // With the same fingerprint an entity vanishes because the
        // definitions changed (a catalog installed, a user definition, a
        // pin): it is gone for good, so it is removed (HA drops it). After a
        // re-interview that changed the fingerprint it is kept as an orphan
        // (its endpoint may come back).
        let same_fp = d.fp_hash.as_deref() == Some(fp_hash.as_str());
        // Another fingerprint (a re-interview) has other index keys: none
        // of its shards counts as checked any more, so Find definition and
        // `missing` fetch its own.
        if d.fp_hash.is_some() && !same_fp {
            d.refused_version = 0;
            d.refused_checked.clear();
        }
        let mut orphaned = Vec::new();
        let mut removed = Vec::new();
        for (uid, mut e) in old {
            if same_fp && !e.orphaned {
                removed.push(uid);
                continue;
            }
            if !e.orphaned {
                e.orphaned = true;
                orphaned.push(uid.clone());
            }
            entities.push(e);
        }
        entities.shrink_to_fit();
        d.entities = entities;
        d.fp_hash = Some(Sym::new(&fp_hash));
        let layers_changed = old_layers != res.layers;
        d.resolution = res;
        self.defs.purge();
        self.set_dispatch(id);
        for u in &added {
            self.emit(HubEvent::EntityAdded(u.clone()));
        }
        for u in updated.iter().chain(&orphaned) {
            self.emit(HubEvent::EntityUpdated(u.clone()));
        }
        for u in &removed {
            self.emit(HubEvent::EntityRemoved(u.clone()));
        }
        if !added.is_empty() || !orphaned.is_empty() || !removed.is_empty() || layers_changed {
            self.emit(HubEvent::ResolutionChanged {
                device: id.to_string(),
                added: added.clone(),
                orphaned,
                removed,
            });
            self.emit(HubEvent::DeviceUpdated(id.to_string()));
        } else if gaps_changed {
            // The record's `support_gaps`.
            self.emit(HubEvent::DeviceUpdated(id.to_string()));
        }
        // New entities start from what the hub already knows (a read that
        // made an optional attribute appear, a GP report that created it).
        let d = &self.devices[id];
        let view = d.attrs_view();
        let mut work = Vec::new();
        for (i, e) in d.entities.iter().enumerate() {
            let uid = e.uid(&d.id);
            if !added.contains(&uid) && !revived.contains(&uid) {
                continue;
            }
            let vals = std::iter::once((None, &e.r.def.value)).chain(
                e.r.def
                    .parts
                    .iter()
                    .enumerate()
                    .map(|(k, p)| (Some(k), &p.1)),
            );
            for (pi, vd) in vals {
                let key = match &vd.binding {
                    Binding::Zcl(z) => Some((e.r.ep, z.cluster, z.attr, z.mfr)),
                    Binding::Gp(GpBinding::Report {
                        cluster, attr, mfr, ..
                    }) => Some((e.r.ep, *cluster, *attr, *mfr)),
                    _ => None,
                };
                if let Some(v) = key.and_then(|k| view.get(&k)).and_then(|a| a.value) {
                    work.push((i, pi, values::from_zcl(v)));
                }
            }
        }
        let seeded: crate::vecmap::VecSet<usize> = work.iter().map(|w| w.0).collect();
        let unseeded: Vec<String> = d
            .entities
            .iter()
            .enumerate()
            .map(|(i, e)| (i, e.uid(&d.id)))
            .filter(|(i, uid)| added.contains(uid) && !seeded.contains(i))
            .map(|(_, uid)| uid)
            .collect();
        self.apply_raw(id, work, false, now);
        for u in unseeded {
            self.publish_state(&u);
        }
    }

    /// Emits an `entity_state` for a uid.
    pub(crate) fn publish_state(&mut self, uid: &str) {
        self.publish(uid, false);
    }

    /// [`Self::publish_state`]; `pushed`: the device sent the value on its
    /// own (an attribute report, a command, a Tuya DP, a GP frame; never a
    /// read response or a value the hub set): the event's state message
    /// says so with `pushed: true` for local automations (`reported`
    /// triggers); the API drops it.
    pub(crate) fn publish(&mut self, uid: &str, pushed: bool) {
        if self.quiet {
            // The groups follow at the end of the load.
            return;
        }
        let Some((d, e)) = self.entity(uid) else {
            return;
        };
        let mut msg = e.state_msg(&d.id, d.available);
        if pushed {
            msg["pushed"] = true.into();
        }
        self.emit(HubEvent::EntityState(msg));
        self.zg_member_changed(uid);
    }
}
