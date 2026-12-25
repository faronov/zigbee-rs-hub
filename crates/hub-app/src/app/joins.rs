//! Joining and removed devices: when joining may open, its events and
//! its guard on a low heap, removed devices kept out, devices paired
//! again, and migrated devices applied.

use hub_devices::gp::bindings::GpBindingRecord;
#[cfg(feature = "green-power")]
use hub_devices::gp::stored::GP_BIND_KEY;

use super::*;

/// A removed device that joins this long after joining closed is still
/// paired again ([`Runner::joining_open`]).
const JOIN_GRACE_MS: Millis = 10_000;

/// The field of a `network/permit_join` that opens joining although the
/// host store could not be opened (what joins is lost at the next restart).
pub const CONFIRM_UNSAVED: &str = "confirm_unsaved";

/// Why a request `req` that opens joining or the Green Power window is
/// refused, from a session or an automation ([`new_device_refused`]);
/// `None` lets it through (closing always goes).
pub(super) fn join_refused(req: &serde_json::Value, records: &dyn Records, cfg: &AppConfig) -> Option<hub_devices::hub::ApiError> {
    if !matches!(req["type"].as_str(), Some("network/permit_join" | "gp/commissioning/open")) || req["duration_s"].as_u64() == Some(0) {
        return None;
    }
    new_device_refused(req[CONFIRM_UNSAVED] == true, records, cfg)
}

/// Why the hub takes no new device now: the host store could not be opened
/// (`store_unavailable`, unless that is `confirmed`), or the internal heap
/// is below [`AppConfig::join_min_free`] (`low_memory`).
pub(super) fn new_device_refused(confirmed: bool, records: &dyn Records, cfg: &AppConfig) -> Option<hub_devices::hub::ApiError> {
    if let Some(why) = records.stats().unavailable.filter(|_| !confirmed) {
        return Some(hub_devices::hub::ApiError::new(
            "store_unavailable",
            format!(
                "the host store could not be opened ({why}): a device paired now is lost at the next restart. \
                 Send again with \"{CONFIRM_UNSAVED}\": true to open joining anyway"
            ),
        ));
    }
    let min = cfg.join_min_free?;
    let (free, _) = cfg.platform.as_ref()?.heap()?;
    (free < min).then(|| {
        hub_devices::hub::ApiError::new(
            "low_memory",
            format!(
                "{} KiB of internal RAM free, a new device needs the hub to keep {} KiB (no PSRAM): \
                 remove a device or restart the hub",
                free / 1024,
                min / 1024
            ),
        )
    })
}

/// Opened, closed (or expired), or re-opened since the last look; the
/// countdown itself is not an event.
fn permit_changed(before: u32, now: u32) -> bool {
    (before == 0) != (now == 0) || now > before
}

impl Runner {
    /// The Zigbee devices `devices/remove` removed: remembered, so that the
    /// coordinator's tables do not bring them back. Asked to leave just now
    /// (their answer is no reason to ask again).
    pub(super) fn note_removed(&mut self, now: Millis) {
        for ieee in self.engine.take_removed() {
            info!("app: device {ieee:016x} removed: not imported from the NCP again unless it is paired again");
            self.removed.add(ieee);
            self.removed.ask_again(ieee, now);
            let id = hub_devices::hub::zigbee_id(ieee);
            self.device_gone(&id, now);
            self.admin.link_keys.lock().unwrap().gone(&*self.records, ieee);
            // It had left before, its new record not written yet.
            self.registry.forget_departed(&*self.records, &id);
            // Created again, it is no longer the import's.
            self.ncp_imported.remove(&ieee);
        }
    }

    /// A frame of a device the operator removed (its IEEE known: the
    /// frame's, or a Device_annce's): asked to leave again, the frame goes
    /// no further. A Device_annce while joining is open is the device paired
    /// again: no longer removed (see [`Removed`]).
    pub(super) fn removed_heard(&mut self, i: &hub_devices::transport::ApsIndication, now: Millis) -> bool {
        let annce = i.profile == 0 && i.cluster == hub_devices::zdo::cluster::DEVICE_ANNCE;
        let announced = i.payload.get(3..11).filter(|_| annce).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
        let Some(ieee) = announced.or(i.src_ieee).filter(|x| self.removed.contains(*x)) else {
            return false;
        };
        if annce && self.joining_open(now) {
            self.removed.clear(ieee);
            info!("app: removed device {ieee:016x} announced itself while joining was open: paired again");
            return false;
        }
        self.remove_again(ieee, i.src_nwk, if annce { "announce" } else { "frame" }, now);
        true
    }

    /// A device paired again (a new join, a rejoin or an announcement
    /// while joining is open): its stored record, if not loaded, is
    /// replaced by its new one.
    pub(super) fn paired_again(&mut self, ieee: u64) {
        let id = hub_devices::hub::zigbee_id(ieee);
        if self.registry.release(&id) {
            info!("app: {id} paired again: its stored record, not loaded, is replaced");
        }
    }

    /// The keys a restore left go to the radio once it runs the hub's
    /// network.
    pub(super) fn link_keys_tick(&mut self, st: &hub_coord::CoordStatus, usable: bool) {
        let own = usable && st.network_state == NetState::Up && self.records.registry() == hub_coord::RegistryState::Owned;
        let network = st.network.as_ref().filter(|_| own).map(|n| n.ext_pan_id);
        let out = self.job_out();
        self.admin.link_keys_tick(&self.net, &self.records, network, out);
    }

    /// Writing them began or ended: told to every client, the devices
    /// whose key the radio has no room for with their names.
    pub(super) fn link_keys_changed(&mut self) {
        let mut keys = self.admin.link_keys.lock().unwrap();
        let names = keys
            .lost()
            .into_iter()
            .filter_map(|i| {
                let d = self.engine.device(&hub_devices::hub::zigbee_id(u64::from_le_bytes(i)))?;
                Some((i, d.user_name.clone().or_else(|| d.model())?))
            })
            .collect();
        keys.name(names);
        let now = keys.json();
        drop(keys);
        self.engine.network_event(hub_devices::json!({"topic": "link_keys", "link_keys": now}));
    }

    /// A removed device heard again (`via` a rejoin, an announcement, a
    /// frame) is asked to leave again, at most once a minute, and stays
    /// removed; a `removed_device_back` network event says so.
    pub(super) fn remove_again(&mut self, ieee: u64, nwk: u16, via: &str, now: Millis) {
        if !self.removed.ask_again(ieee, now) {
            return;
        }
        warn!("app: removed device {ieee:016x} (0x{nwk:04X}) is back ({via}): asked to leave again");
        self.engine.transport.nwk.insert(ieee, nwk);
        self.engine.ask_to_leave(ieee, nwk, now);
        let device = hub_devices::hub::zigbee_id(ieee);
        self.engine.network_event(hub_devices::json!({"topic": "removed_device_back", "device": device, "nwk": nwk, "via": via}));
    }

    /// A device created other than by the NCP device import (a device
    /// announcement, a migration import, the registry) is no longer
    /// removed.
    pub(super) fn note_added(&mut self, events: &[hub_devices::hub::HubEvent]) {
        for e in events {
            if let hub_devices::hub::HubEvent::DeviceAdded(id) = e
                && let Some(ieee) = id.strip_prefix("zb:").and_then(|h| u64::from_str_radix(h, 16).ok())
                && !self.ncp_imported.contains(&ieee)
                && self.removed.clear(ieee)
            {
                info!("app: removed device {ieee:016x} is back");
            }
        }
    }

    /// Joining is open and a device was added while the internal heap is
    /// below [`AppConfig::join_min_free`]: joining closes, as opening it
    /// would have been refused (`low_memory`), and the event `join_closed`
    /// (topic `network`) says why. The Green Power window closes with it.
    /// Opening checks the heap once; devices
    /// that join during the window are checked here. Devices restored at
    /// boot or imported are bounded by the device limit only. Whether it
    /// closed joining.
    pub(super) fn guard_joining(&mut self, events: &[hub_devices::hub::HubEvent], now: Millis) -> bool {
        let Some(min) = self.cfg.join_min_free else {
            return false;
        };
        let (joining, gp) = (self.engine.transport.permit_join_s() != 0, self.engine.gp_window_open());
        if !(joining || gp)
            || !events.iter().any(|e| matches!(e, hub_devices::hub::HubEvent::DeviceAdded(_)))
        {
            return false;
        }
        let Some((free, _)) = self.cfg.platform.as_ref().and_then(|p| p.heap()) else {
            return false;
        };
        if free >= min {
            return false;
        }
        warn!("app: {free} B of internal RAM free, below {min} B: joining closed");
        if gp {
            let _ = self.engine.gp_commissioning_close(now);
        }
        if joining {
            let _ = self.engine.permit_join(0, None, false, false, now);
        }
        let text = format!("{{\"topic\":\"join_closed\",\"reason\":\"low_memory\",\"free\":{free},\"min\":{min}}}");
        self.engine.app_event_text("network", text);
        true
    }

    /// The devices and groups of a migration (`network/import`): into the
    /// engine (they appear with their entities), the registry written at
    /// once; the answer goes back to the import job.
    #[inline(never)]
    pub(super) fn apply_import(&mut self, b: crate::migrate::Batch, now: Millis) {
        // A restore over records that were closed at the start (foreign,
        // unverified) opened them: their stored devices load first, so
        // that the imported ones replace or keep them, and not the other
        // way round at the next tick.
        self.engine.begin_load();
        self.check_registry(now);
        let mut a = crate::migrate::Applied::default();
        let listed: Vec<u64> = b.devices.iter().map(|d| d.ieee).collect();
        let mut unstored = 0;
        // Each is dropped once it is in, and stored at once: an import cut
        // short goes on from there when it is repeated.
        for d in b.devices {
            match self.engine.import_device(&d, b.mode, now) {
                Ok(action) => a.counts.add(action),
                Err(e) => {
                    warn!("app: import of {:016x}: {e}", d.ieee);
                    a.failed += 1;
                }
            }
            self.engine.transport.nwk.insert(d.ieee, d.nwk);
            let id = hub_devices::hub::zigbee_id(d.ieee);
            drop(d);
            if self.engine.device(&id).is_some() {
                // A stored record that could not be loaded gives way, as
                // when the device is paired again.
                self.registry.release(&id);
                self.note_back(now);
                unstored += usize::from(!self.registry.store_device(&*self.records, &mut self.engine, &id));
            }
            // What its record holds leaves RAM again, as at the start.
            #[cfg(feature = "cold-data")]
            if self.engine.cold_over() {
                self.engine.trim_cold();
            }
        }
        // Not when a device of the import is missing itself, or would be at
        // the next restart.
        if b.remove_missing && a.failed + unstored > 0 {
            warn!("app: import: {} devices failed, {unstored} not stored: none removed", a.failed);
        } else if b.remove_missing {
            let gone: Vec<String> = self
                .engine
                .devices()
                .filter(|d| d.ieee().is_some_and(|i| !listed.contains(&i)))
                .map(|d| d.id.clone())
                .collect();
            for id in &gone {
                self.engine.forget_device(id);
            }
            a.removed = gone.len();
        }
        a.groups = self.engine.zg_merge_groups(&b.groups, now);
        if b.replaces {
            // Before the forced flush below stores them: the replaced
            // network's NCP-imported devices the import does not list.
            self.drop_replaced_imports(&listed);
        }
        self.loaded();
        let errors = self.registry.errors;
        self.registry.flush(&*self.records, &mut self.engine, now, true);
        self.note_unsaved();
        let open = kv::with(&*self.records, |s| s.gate()) == hub_store::Gate::Open;
        a.stored = self.registry.loaded && open && self.registry.errors == errors && a.failed + unstored == 0;
        a.pending = self.engine.imported_pending();
        info!(
            "app: imported {} new, {} replaced, {} kept, {} failed, {} removed, {} groups (stored {})",
            a.counts.new, a.counts.replace, a.counts.keep, a.failed, a.removed, a.groups, a.stored
        );
        let _ = b.done.send(a);
    }

    /// A restored backup's groups and Green Power bindings replace the hub's, those of records the
    /// restore made readable too. Whether they are stored.
    #[inline(never)]
    pub(super) fn restore_groups(
        &mut self,
        groups: Option<&[serde_json::Value]>,
        gp_bindings: Option<Vec<GpBindingRecord>>,
        now: Millis,
    ) -> bool {
        self.engine.begin_load();
        self.check_registry(now);
        if let Some(l) = groups {
            self.engine.zg_replace_groups(l, now);
        }
        self.loaded();
        self.note_touched(now);
        #[cfg(not(feature = "green-power"))]
        let kept = gp_bindings.is_none_or(|l| {
            info!("app: {} Green Power bindings from the restored backup are kept: this image cannot run them", l.len());
            self.registry.keep_gp(&*self.records, l)
        });
        #[cfg(feature = "green-power")]
        let kept = true;
        #[cfg(feature = "green-power")]
        if let Some(l) = gp_bindings {
            info!("app: {} Green Power bindings from the restored backup", l.len());
            self.registry.replaced(GP_BIND_KEY);
            self.engine.gp_replace_bindings(l);
            // Their events come later; the flush below stores them.
            self.registry.touched("grp:", false, now);
        }
        let errors = self.registry.errors;
        self.registry.flush(&*self.records, &mut self.engine, now, true);
        info!("app: {} groups from the restored backup", self.engine.zg.groups.len());
        let open = kv::with(&*self.records, |s| s.gate()) == hub_store::Gate::Open;
        kept && self.registry.loaded && open && self.registry.errors == errors
    }

    /// `permit_join` events whoever opened or closed joining (API, console,
    /// an NCP event) and on expiry: NCP images need not send
    /// `EVT_PERMIT_JOIN_STATE` (the zigbee-rs NCP does not), so the event
    /// follows the host core's remaining time.
    pub(super) fn observe_permit(&mut self) {
        let left = self.engine.transport.permit_join_s();
        if permit_changed(self.permit_left, left) {
            self.engine.network_event(hub_devices::json!({"topic": "permit_join", "remaining_s": left}));
        }
        if self.permit_left > 0 && left == 0 {
            self.permit_closed_at = Some(self.now());
        }
        self.permit_left = left;
    }

    /// Joining is open, or closed less than [`JOIN_GRACE_MS`] ago: the
    /// events of a device that joined at the end of the window may come
    /// a little later.
    pub(super) fn joining_open(&self, now: Millis) -> bool {
        self.engine.transport.permit_join_s() > 0 || self.permit_closed_at.is_some_and(|t| now.saturating_sub(t) < JOIN_GRACE_MS)
    }
}
