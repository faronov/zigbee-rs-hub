//! [`NetworkAdmin`] on the host core: each method is the [`Hub`] call (with
//! its call options) the maintenance API made directly before.

use std::sync::Arc;
use std::time::{Duration, Instant};

use hub_coord::install_code::{self, MAX_PENDING, PendingCode};
use hub_coord::{
    BackendKind, BackupSink, Beacon, ChannelChange, Child, Code, CoordError, CoordStatus,
    DiagCounter, Diagnostics, EnergyChannel, FormParams, FrameCounters, FwImage, FwPhase, FwSlot,
    FwSource, FwTimings, LeftKey, LinkKeyTable, NcpFirmware, NcpLog, NcpStatus, Neighbor, NetworkAdmin, NetworkParams, RestoreBlob, RestoreEncoder, RestoreOptions,
    RestoreReport, Route, TablesRead,
};
use zigbee_zrhp::msg::data::{ApsDataRequest, ApsDst, EvtApsDataIndication};
use zigbee_zrhp::msg::ids;
use zigbee_zrhp::msg::system::caps;
use zigbee_zrhp::types::Status;

use super::backup::{RecordEncoder, export_items};
use super::error::{coord_error, legacy_zb_status, zb_status_text};
use super::status::{self, Facts};
use crate::driver::Error;
use crate::install_key::INSTALL_KEYS;
use crate::lifecycle::{FormRequest, FwState, Hub};

/// Network administration of a ZRHP NCP, its firmware update
/// ([`NetworkAdmin::firmware`]: `FW_*` into the inactive A/B slot, the
/// trial boot confirmed by the resume) included.
#[derive(Clone)]
pub struct ZrhpAdmin {
    hub: Hub,
    facts: Arc<Facts>,
}

impl ZrhpAdmin {
    /// The report, and the session generation the restore ended in.
    fn restore_session(
        &self,
        blob: RestoreBlob,
        o: RestoreOptions,
        session: Option<u32>,
        network: Option<u32>,
    ) -> Result<(RestoreReport, u32), CoordError> {
        let opts = crate::lifecycle::RestoreOptions {
            allow_ieee_change: o.allow_ieee_change,
            nwk_margin: o.nwk_margin,
            aps_margin: o.aps_margin,
            min_nwk: o.min_starts.nwk,
            min_aps: o.min_starts.aps,
        };
        let r = self
            .hub
            .backup_restore_in(&blob.0, opts, session, network)
            .map_err(coord_error)?;
        let report = RestoreReport {
            nwk_fc_start: r.nwk_fc_start,
            aps_fc_start: r.aps_fc_start,
            link_keys_on_ncp: r.link_keys_on_ncp,
            link_keys_host_backed: r.link_keys_host_backed,
            children: r.children,
            notes: r.notes,
            keys_left: r.keys_left,
            made: None,
        };
        Ok((report, r.session))
    }

    fn form_session(&self, p: FormParams, session: Option<u32>) -> Result<NetworkParams, CoordError> {
        let req = FormRequest {
            channel_mask: p.channel_mask,
            pan_id: p.pan_id,
            ext_pan_id: p.ext_pan_id,
            network_key: p.network_key,
            tx_power: p.tx_power,
        };
        let r = self.hub.form_in(req, session).map_err(coord_error)?;
        Ok(NetworkParams {
            pan_id: r.pan_id,
            ext_pan_id: r.ext_pan_id,
            channel: r.channel,
            nwk_update_id: r.nwk_update_id,
            key_seq: r.key_seq,
            tx_power: Some(r.tx_power),
        })
    }

    /// Administration through `hub`.
    pub fn new(hub: Hub) -> Self {
        Self {
            hub,
            facts: Arc::default(),
        }
    }
}

/// Counter names (ZRHP 5.12 link counters, 7.8 registry).
const COUNTER_NAMES: &[(u16, &str)] = &[
    (0x0101, "tx_frames"),
    (0x0102, "tx_bytes"),
    (0x0103, "tx_retransmissions"),
    (0x0104, "tx_rto_expiries"),
    (0x0105, "tx_rejected"),
    (0x0106, "tx_blocked_credit_ms"),
    (0x0107, "tx_blocked_window_ms"),
    (0x0108, "tx_discarded_no_host"),
    (0x0109, "naks_sent"),
    (0x010A, "naks_received"),
    (0x010B, "sessions_established"),
    (0x010C, "link_down_events"),
    (0x0111, "rx_frames"),
    (0x0112, "rx_bytes"),
    (0x0113, "rx_bad_frame"),
    (0x0114, "rx_duplicate"),
    (0x0115, "rx_out_of_order"),
    (0x0116, "rx_epoch_mismatch"),
    (0x0117, "rx_not_in_session"),
    (0x0118, "rx_rejected_sent"),
    (0x0119, "rx_overflow"),
    (0x011A, "rx_stale_reset"),
    (0x011B, "peer_restarted"),
    (0x011C, "peer_resync"),
    (0x0201, "mac_tx"),
    (0x0202, "mac_tx_ack_requested"),
    (0x0203, "mac_tx_no_ack"),
    (0x0204, "mac_tx_errors"),
    (0x0205, "mac_tx_deferred"),
    (0x0206, "mac_data_requests"),
    (0x0207, "frame_pending_acks"),
    (0x0208, "mac_ack_stall_recoveries"),
    (0x0220, "coex_denied"),
    (0x0221, "coex_ack_rx_denied"),
    (0x0222, "coex_ack_tx_denied"),
    (0x0223, "coex_adapter_faults"),
    (0x0230, "mac_rx_retransmissions"),
    (0x0301, "nwk_secured_rx"),
    (0x0302, "nwk_decrypt_failures"),
    (0x0303, "nwk_missing_key"),
    (0x0304, "nwk_replay_rejects"),
    (0x0305, "replay_table_full"),
    (0x0306, "nwk_security_header_errors"),
    (0x0401, "aps_tx"),
    (0x0402, "aps_tx_failed"),
    (0x0403, "aps_rx"),
    (0x0501, "joins_admitted"),
    (0x0502, "joins_denied"),
    (0x0503, "devices_authorized"),
    (0x0504, "authorization_failures"),
    (0x0505, "devices_left"),
    (0x0701, "aps_queue_high_water"),
    (0x0702, "busy_responses"),
    (0x0703, "indications_dropped"),
    (0x0704, "log_dropped"),
    (0x0705, "bad_batches"),
    (0x0706, "child_poll_events"),
    (0x0707, "child_polls_coalesced"),
    (0x0708, "child_polls_dropped"),
    (0x0709, "stack_high_water"),
    (0x070A, "stack_size"),
];

fn counter_name(id: u16) -> Option<&'static str> {
    COUNTER_NAMES
        .iter()
        .find(|(i, _)| *i == id)
        .map(|(_, n)| *n)
}

fn group_name(id: u16) -> &'static str {
    [
        "", "link", "mac", "nwk", "aps", "security", "tables", "queues", "gp",
    ]
    .get(usize::from(id >> 8))
    .copied()
    .unwrap_or("other")
}

fn counter((id, value): (u16, u32)) -> DiagCounter {
    DiagCounter {
        id,
        group: group_name(id),
        name: counter_name(id),
        value,
    }
}

impl NetworkAdmin for ZrhpAdmin {
    fn status(&self) -> Option<CoordStatus> {
        Some(status::status(&self.hub, &self.facts))
    }

    fn form(&self, p: FormParams) -> Result<NetworkParams, CoordError> {
        self.form_session(p, None)
    }

    /// The host's session generation, not the NCP's cookie: a reboot that
    /// keeps the cookie is another session for destructive calls.
    fn admin_generation(&self) -> Option<u32> {
        if status::status(&self.hub, &self.facts).session != hub_coord::SessionState::Ready {
            return None;
        }
        self.hub.session_generation()
    }

    fn form_in(&self, epoch: u32, p: FormParams) -> Result<NetworkParams, CoordError> {
        self.form_session(p, Some(epoch))
    }

    /// The formation does not restart the NCP: what it made is the
    /// network in session `epoch`, read right after the formation's
    /// confirmation; another session by then made nothing of it.
    fn form_made_in(&self, epoch: u32, p: FormParams) -> Result<(NetworkParams, hub_coord::Made), CoordError> {
        let n = self.form_session(p, Some(epoch))?;
        if self.hub.session_generation() != Some(epoch) {
            return Err(CoordError::described(
                CoordError::DeliveryUnknown,
                "the NCP's session changed after the formation: what it formed is not known",
            ));
        }
        Ok((n, hub_coord::Made::of(epoch, &status::status(&self.hub, &self.facts))))
    }

    /// With `expect`: the NCP's network is read first (an earlier call may
    /// have changed it unseen), then compared; the driver compares the
    /// network revision again when it takes the leave for the wire (an
    /// `EVT_NETWORK_STATE` received meanwhile refuses it, nothing sent).
    /// `NWK_LEAVE_RESET` does not restart the NCP: the radio stays in
    /// `epoch` (a later call bound to it is refused when anything changed).
    fn leave_reset_in(&self, epoch: u32, announce: bool, expect: Option<hub_coord::Expected>) -> Result<hub_coord::Made, CoordError> {
        if let Some(e) = expect {
            if self.hub.read_network_in(epoch).map_err(coord_error)? {
                return Err(hub_coord::network_changed());
            }
            e.check(hub_coord::Expected::of(&status::status(&self.hub, &self.facts)))?;
        }
        self.hub.leave_reset_bound(announce, Some(epoch), expect.map(|e| e.revision)).map_err(coord_error)?;
        Ok(hub_coord::Made::of(epoch, &status::status(&self.hub, &self.facts)))
    }

    fn leave_reset(&self, announce: bool) -> Result<(), CoordError> {
        self.hub.leave_reset(announce).map_err(coord_error)
    }

    fn energy_scan(&self, mask: u32, exp: u8) -> Result<Vec<EnergyChannel>, CoordError> {
        let scan = self.hub.energy_scan(mask, exp, 1).map_err(coord_error)?;
        Ok(scan
            .iter()
            .map(|c| EnergyChannel {
                channel: c.channel,
                max_rssi_dbm: c.max_rssi_dbm,
                energy: c.energy,
            })
            .collect())
    }

    fn active_scan(&self, mask: u32, exp: u8) -> Result<Vec<Beacon>, CoordError> {
        let found = self.hub.active_scan(mask, exp).map_err(coord_error)?;
        Ok(found
            .iter()
            .map(|b| Beacon {
                channel: b.channel,
                pan_id: b.pan,
                ext_pan_id: b.epid,
                src: b.src,
                lqi: b.lqi,
                rssi: b.rssi,
                permit_join: b.permit != 0,
                stack_profile: b.stack_profile,
                update_id: b.update_id,
            })
            .collect())
    }

    fn change_channel(&self, ch: u8) -> Result<ChannelChange, CoordError> {
        let r = self.hub.change_channel(ch).map_err(coord_error)?;
        Ok(ChannelChange {
            channel: r.channel,
            nwk_update_id: r.nwk_update_id,
        })
    }

    fn set_tx_power(&self, dbm: i8) -> Result<i8, CoordError> {
        self.hub.set_tx_power(dbm).map_err(coord_error)
    }

    fn watchdog(&self) -> Option<hub_coord::watchdog::WatchdogReport> {
        self.hub.watchdog_report()
    }

    fn tx_power_setting(&self) -> Option<i8> {
        self.hub.stored_tx_power()
    }

    fn ncp_log(&self, level: Option<u8>) -> Result<NcpLog, CoordError> {
        if let Some(level) = level {
            self.hub.set_ncp_log(level).map_err(coord_error)?;
        }
        let l = self.hub.ncp_log();
        Ok(NcpLog {
            level: l.level,
            forwarded: l.forwarded,
            suppressed: l.suppressed,
            dropped: l.dropped,
        })
    }

    fn coordinator_tables(&self, routes: bool) -> TablesRead {
        let neighbors = self
            .hub
            .coordinator_neighbors()
            .map_err(coord_error)
            .map(|list| {
                list.iter()
                    .map(|n| Neighbor {
                        ieee: n.ieee.0,
                        nwk: n.nwk,
                        device_type: n.device_type,
                        rx_on: n.rx_on != 0,
                        relationship: n.relationship,
                        lqi: n.lqi,
                        outgoing_cost: n.outgoing_cost,
                        age: n.age,
                    })
                    .collect()
            });
        let children = self
            .hub
            .coordinator_children()
            .map_err(coord_error)
            .map(|list| {
                list.iter()
                    .map(|c| Child {
                        ieee: c.ieee.0,
                        nwk: c.nwk,
                        capability: c.capability,
                        timeout_exp: c.timeout_exp,
                        last_poll_ms: c.last_poll_ms,
                    })
                    .collect()
            });
        let routes = routes.then(|| {
            self.hub
                .coordinator_routes()
                .map_err(coord_error)
                .map(|list| {
                    list.iter()
                        .map(|r| Route {
                            dst: r.dst,
                            next_hop: r.next_hop,
                            status: r.status,
                            flags: r.flags,
                        })
                        .collect()
                })
        });
        TablesRead {
            neighbors,
            children,
            routes,
        }
    }

    fn zdo_request(
        &self,
        nwk: u16,
        cluster: u16,
        zdp: &[u8],
        t: Duration,
    ) -> Result<Vec<u8>, CoordError> {
        let Some(&tsn) = zdp.first() else {
            return Err(CoordError::Other(
                "no ZDP transaction sequence number".into(),
            ));
        };
        let req = ApsDataRequest {
            dst: ApsDst::Nwk(nwk),
            dst_ep: 0,
            src_ep: 0,
            profile: 0,
            cluster,
            tx_options: 0,
            radius: 0,
            non_member_radius: 0,
            priority: 1,
            relays: None,
            alias: None,
            asdu: zdp,
        };
        // Subscribed before sending: the response may precede the confirm.
        let events = self.hub.subscribe();
        let confirm = self.hub.send_aps(&req, t).map_err(|e| match e {
            // No confirm in time: delivered or not, unknown.
            Error::Timeout => CoordError::described(CoordError::DeliveryUnknown, e.to_string()),
            e => coord_error(e),
        })?;
        if confirm.status != 0 {
            // Named in the numbering of the NCP image in use.
            let legacy =
                (self.hub.client().session()).is_some_and(|s| legacy_zb_status(&s.negotiated.fw));
            let code = Code {
                backend: BackendKind::Zrhp,
                value: u16::from(confirm.zb_status),
                text: zb_status_text(confirm.zb_status, legacy),
            };
            return Err(CoordError::NoAck(code));
        }
        let until = Instant::now() + t;
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            let Ok(m) = events.recv_timeout(left) else {
                break;
            };
            if m.msg_id != ids::EVT_APS_DATA_INDICATION {
                continue;
            }
            let Ok(ind) = m.decode::<EvtApsDataIndication>() else {
                continue;
            };
            if ind.src_nwk == nwk
                && ind.profile == 0
                && ind.cluster == cluster | 0x8000
                && ind.asdu.0.first() == Some(&tsn)
            {
                return Ok(ind.asdu.0[1..].to_vec());
            }
        }
        Err(CoordError::Timeout)
    }

    fn diagnostics(&self, groups: u8, reset: bool) -> Diagnostics {
        let ncp = &self.hub;
        let mut unsupported: Vec<&'static str> = Vec::new();
        let mut errors = Vec::new();
        let mut note = |what: &'static str, e: Error| match e {
            Error::Status(Status::UnsupportedCommand) => unsupported.push(what),
            e => errors.push(format!("{what}: {e}")),
        };
        if reset && let Err(e) = ncp.diag_reset_counters(groups) {
            note("DIAG_RESET_COUNTERS", e);
        }
        let counters = ncp.diag_counters(groups).unwrap_or_else(|e| {
            note("DIAG_GET_COUNTERS", e);
            Vec::new()
        });
        let status = ncp.ncp_status().map_err(|e| note("SYS_GET_STATUS", e)).ok();
        let fc = ncp
            .frame_counters()
            .map_err(|e| note("SEC_GET_FRAME_COUNTERS", e))
            .ok();
        let host = ncp.client().counters().entries();
        Diagnostics {
            status: status.map(|s| NcpStatus {
                network_state: s.network_state,
                uptime_s: Some(s.uptime_s),
                free_aps_slots: Some(s.free_aps_slots),
                host_absent_queue: s.host_absent_queue,
                dirty_writebacks: s.dirty_writebacks,
                restore_in_progress: s.restore_in_progress != 0,
                key_export_locked: s.flags & 0x01 != 0,
                paging_active: s.flags & 0x02 != 0,
                pta_coex: s.flags & 0x04 != 0,
                gp_commissioning: s.flags & 0x08 != 0,
                permit_join: s.flags & 0x10 != 0,
            }),
            counters: counters.into_iter().map(counter).collect(),
            frame_counters: fc.map(|f| FrameCounters {
                nwk: f.nwk_current,
                nwk_limit: f.nwk_limit,
                aps: f.aps_current,
                aps_limit: f.aps_limit,
                stride: f.stride,
            }),
            host_link: host.into_iter().map(counter).collect(),
            coex: ncp.ncp_has(caps::PTA_COEX),
            tx_power_set: ncp.stored_tx_power(),
            ezsp_hashed_tclk: Some(ncp.ncp_has(caps::EZSP_HASHED_TCLK)),
            ncp_log: self.ncp_log(None).ok(),
            watchdog: ncp.watchdog_report(),
            unsupported,
            errors,
        }
    }

    fn backup_export(&self, keys: bool, sink: &mut dyn BackupSink) -> Result<(), CoordError> {
        let stream = self.hub.backup_export(keys).map_err(coord_error)?;
        export_items(&stream, sink)
    }

    fn restore_encoder(&self) -> Result<Box<dyn RestoreEncoder>, CoordError> {
        Ok(Box::<RecordEncoder>::default())
    }

    fn backup_restore(
        &self,
        blob: RestoreBlob,
        o: RestoreOptions,
    ) -> Result<RestoreReport, CoordError> {
        self.restore_session(blob, o, None, None).map(|(r, _)| r)
    }

    /// The NCP's network is read first and compared with `expect` (the
    /// network the restore was decided on, or the blank one its leave
    /// left); the commit goes out only while the network revision is
    /// still `expect`'s.
    fn backup_restore_in(
        &self,
        generation: u32,
        expect: hub_coord::Expected,
        blob: RestoreBlob,
        o: RestoreOptions,
    ) -> Result<RestoreReport, CoordError> {
        if self.hub.read_network_in(generation).map_err(coord_error)? {
            return Err(hub_coord::network_changed());
        }
        expect.check(hub_coord::Expected::of(&status::status(&self.hub, &self.facts)))?;
        let (mut r, generation) = self.restore_session(blob, o, Some(generation), Some(expect.revision))?;
        r.made = Some(hub_coord::Made::of(generation, &status::status(&self.hub, &self.facts)));
        Ok(r)
    }

    fn link_keys(&self, generation: u32) -> Result<LinkKeyTable, CoordError> {
        self.hub.link_keys_in(generation).map_err(coord_error)
    }

    fn link_key_batch(&self) -> usize {
        self.hub.link_key_batch()
    }

    fn write_link_keys(
        &self,
        generation: u32,
        keys: &[LeftKey],
    ) -> Result<Vec<Result<(), CoordError>>, CoordError> {
        let r = self
            .hub
            .write_link_keys_in(generation, keys)
            .map_err(coord_error)?;
        // Its flash failed: all of them again later. Those it has by then
        // cost it nothing.
        if r.contains(&Status::StorageError) {
            return Err(coord_error(Error::Status(Status::StorageError)));
        }
        Ok(r.into_iter()
            .map(|s| match s {
                // The device got a newer key there since the backup.
                Status::Success | Status::Conflict => Ok(()),
                s => Err(coord_error(Error::Status(s))),
            })
            .collect())
    }

    /// `SEC_SET_INSTALL_KEY` (an NCP with capability bit 27,
    /// `docs/install-codes.md`): the hub keeps the code too, replays it
    /// after an NCP restart and drops it at its device's Device_annce.
    fn firmware(&self) -> Option<&dyn NcpFirmware> {
        Some(self)
    }

    fn install_code_add(&self, ieee: u64, key: [u8; 16], ttl: Duration) -> Result<(), CoordError> {
        self.hub
            .install_code_add(ieee, key, ttl)
            .map_err(|e| match e {
                Error::Status(Status::NoSpace) => table_full(&self.hub),
                e => coord_error(e),
            })
    }

    fn install_code_remove(&self, ieee: u64) -> Result<bool, CoordError> {
        self.hub.install_code_remove(ieee).map_err(coord_error)
    }

    fn install_codes(&self) -> Result<Vec<PendingCode>, CoordError> {
        if !self.hub.ncp_has(INSTALL_KEYS) {
            return Err(CoordError::Unsupported);
        }
        Ok(self.hub.install_codes())
    }
}

/// The NCP's install-key table, or the hub's copy of it, is full.
/// `FW_*` (spec 7.9) through the [`Hub`]: it keeps the activated update
/// in its store and confirms the trial image when it resumes the network.
impl NcpFirmware for ZrhpAdmin {
    fn slots(&self) -> Result<Vec<FwSlot>, CoordError> {
        let slots = self.hub.fw_slots().map_err(coord_error)?;
        Ok(slots
            .into_iter()
            .map(|s| FwSlot { slot: s.slot, state: s.state, version: s.version, sha256: s.sha256 })
            .collect())
    }

    fn preflight(&self, image: &FwImage) -> Result<(), CoordError> {
        let session = self
            .hub
            .client()
            .session()
            .ok_or_else(|| CoordError::described(CoordError::LinkDown, "the NCP has no session"))?;
        if !session.negotiated.has(caps::NCP_FW_UPDATE) {
            return Err(CoordError::described(CoordError::Unsupported, "the NCP does not offer FW_* (no NCP_FW_UPDATE)"));
        }
        let slot_size = session.info.as_ref().and_then(|i| crate::lifecycle::ncp_slot_size(i.flash_size));
        if let Some(max) = slot_size.filter(|max| image.size > *max) {
            return Err(CoordError::described(
                CoordError::Unsupported,
                format!("an image of {} B does not fit the NCP's slot of {max} B", image.size),
            ));
        }
        if matches!(self.hub.status().fw, FwState::Staging { .. } | FwState::Verifying { .. } | FwState::Activated { .. }) {
            return Err(CoordError::described(CoordError::Busy, "an NCP update is under way"));
        }
        let slots = self.hub.fw_slots().map_err(coord_error)?;
        if crate::fw::running(&slots).is_some_and(|r| r.state == crate::fw::slot_state::RUNNING_TRIAL) {
            return Err(CoordError::described(
                CoordError::Busy,
                "the NCP runs a trial image that is not confirmed yet (its other slot is the rollback target)",
            ));
        }
        Ok(())
    }

    fn update(&self, image: &FwImage, src: &mut dyn FwSource) -> Result<u8, CoordError> {
        struct Src<'a>(&'a mut dyn FwSource);
        impl crate::fw::FwSource for Src<'_> {
            fn read_at(&mut self, offset: u32, buf: &mut [u8]) -> std::io::Result<usize> {
                self.0.read_at(offset, buf)
            }
        }
        let image = crate::fw::FwImage {
            size: image.size,
            sha256: image.sha256,
            version: image.version,
            format: image.format,
            flags: image.flags,
        };
        self.hub.fw_update(&image, &mut Src(src)).map_err(coord_error)
    }

    fn confirm(&self) -> Result<(), CoordError> {
        self.hub.fw_confirm().map_err(coord_error)
    }

    fn pending(&self) -> FwPhase {
        match self.hub.status().fw {
            FwState::Idle => FwPhase::Idle,
            FwState::Staging { written, total } => FwPhase::Staging { written, total },
            FwState::Verifying { total } => FwPhase::Verifying { total },
            FwState::Activated { version } => FwPhase::Activated { version },
            FwState::Confirmed { version } => FwPhase::Confirmed { version },
            FwState::RolledBack { expected, running } => FwPhase::RolledBack { expected, running },
            FwState::Failed(why) => FwPhase::Failed(why),
        }
    }

    fn abort(&self) -> Result<(), CoordError> {
        self.hub.fw_abort().map_err(coord_error)
    }

    fn timings(&self) -> FwTimings {
        self.hub.fw_timings()
    }
}

fn table_full(hub: &Hub) -> CoordError {
    let (waiting, limit) = (hub.install_codes().len(), hub.install_code_capacity());
    if waiting < limit {
        // Codes of an earlier hub session the NCP still holds.
        return CoordError::described(
            coord_error(Error::Status(Status::NoSpace)),
            "the NCP's install code table is full (it may hold codes of an earlier hub run until they expire)",
        );
    }
    if limit >= MAX_PENDING {
        return install_code::table_full(BackendKind::Zrhp);
    }
    CoordError::described(
        coord_error(Error::Status(Status::NoSpace)),
        format!("the NCP holds {limit} install codes at most: remove one first"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_names() {
        assert_eq!(counter_name(0x0101), Some("tx_frames"));
        assert_eq!(counter_name(0x0113), Some("rx_bad_frame"));
        assert_eq!(counter_name(0x011C), Some("peer_resync"));
        assert_eq!(counter_name(0x0702), Some("busy_responses"));
        assert_eq!(counter_name(0x0203), Some("mac_tx_no_ack"));
        assert_eq!(counter_name(0x0505), Some("devices_left"));
        // NCP 0.1.7 (spec 7.8): MAC retransmissions caught before NWK.
        assert_eq!(counter_name(0x0230), Some("mac_rx_retransmissions"));
        assert_eq!(counter_name(0x070A), Some("stack_size"));
        assert_eq!(counter_name(0x0805), None);
        assert_eq!(group_name(0x0805), "gp");
        assert_eq!(
            counter((0x0805, 3)),
            DiagCounter {
                id: 0x0805,
                group: "gp",
                name: None,
                value: 3
            }
        );
    }
}
