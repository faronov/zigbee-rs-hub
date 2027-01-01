//! Admin jobs on the worker: forming, the network reset, the energy scan,
//! the coordinator's tables, ZDO requests, diagnostics and the backup
//! export.

use std::sync::Arc;
use std::time::Duration;

use hub_coord::{
    ApsDst, ApsRequest, BackupChild, BackupDevice, BackupItem, BackupLinkKey, Child, CoordError,
    DiagCounter, Diagnostics, EnergyChannel, FormParams, FrameCounters, NcpStatus, Neighbor,
    NetState, NetworkOwnership, NetworkParams, Route, TablesRead, TxOptions,
};
use log::{info, warn};

use super::admin::{Answer, Job, Op, Slot};
use super::convert::{energy_to_rssi, host_error, is_link_error};
use super::worker::{Inflight, LocalWait, Owner, Worker, ZDO_NWK_UPDATE_NOTIFY, ZdoWait};
use crate::host::{Clock, Expect, HostError, Key, Transport};
use crate::msg::{self, *};

/// How long the radio takes to boot after `0x0012`.
const ERASE_BOOT: Duration = Duration::from_secs(5);
/// How often the network state is asked while a formation is pending.
const FORM_POLL_MS: u64 = 1000;
/// The NWK frame counter is persisted every 2¹⁰ frames
/// (`NwkFcSaveCountBitShift`): after a power loss it resumes up to this
/// much higher.
const NWK_FC_STRIDE: u32 = 1024;

fn invalid_state(why: &'static str) -> CoordError {
    CoordError::described(
        CoordError::Backend {
            code: hub_coord::Code {
                backend: hub_coord::BackendKind::Zigate,
                value: 0,
                text: None,
            },
            kind: hub_coord::Kind::InvalidState,
        },
        why,
    )
}

fn err(e: HostError) -> CoordError {
    host_error(&e)
}

impl<T: Transport, C: Clock> Worker<T, C> {
    pub(super) fn run_job(&mut self, job: Job) {
        // Bound to a session: another one since the caller checked (a
        // restart, a reconnect that found another boot) runs nothing.
        if job.epoch.is_some_and(|e| {
            self.state != hub_coord::SessionState::Ready || self.lost || self.epoch != e
        }) {
            return job.fail(hub_coord::session_changed());
        }
        let Job { op, slot, .. } = job;
        match op {
            Op::Form(p) => {
                self.wd_hold = Some("form");
                let r = self.form(p);
                slot.answer(Answer::Form(r.map(|n| (n, self.made()))));
            }
            Op::LeaveReset(expect) => {
                self.wd_hold = Some("network reset");
                // The network the caller decided on, still the radio's: one
                // that came up, went down or changed since is not erased.
                let r = self.expected(expect).and_then(|()| self.leave_reset());
                slot.answer(Answer::Left(r.map(|_| self.made())));
            }
            Op::EnergyScan { mask, exp } => {
                self.wd_hold = Some("energy scan");
                let r = self.energy_scan(mask, exp);
                slot.answer(Answer::Energy(r));
            }
            Op::Tables { routes } => {
                let t = self.tables(routes);
                slot.answer(Answer::Tables(t));
            }
            Op::Zdo {
                nwk,
                cluster,
                zdp,
                t,
            } => self.zdo_job(nwk, cluster, zdp, t, slot),
            Op::Diagnostics => {
                let d = self.diagnostics();
                slot.answer(Answer::Diagnostics(d));
            }
            Op::Backup { keys } => {
                self.wd_hold = Some("backup");
                let r = self.backup(keys);
                slot.answer(Answer::Backup(r));
            }
        }
    }

    /// The radio as a mutation of this worker left it ([`hub_coord::Made`]).
    pub(super) fn made(&self) -> hub_coord::Made {
        let ieee = self.info.as_ref().and_then(|i| i.ieee);
        hub_coord::Made {
            generation: self.epoch,
            network: hub_coord::Expected::from_parts(
                self.net,
                self.network.as_ref(),
                ieee,
                self.rev,
            ),
        }
    }

    /// [`hub_coord::Expected`] against the radio right before the erase:
    /// its network state read (`HUB_NET_STATE`), the UART read and every
    /// queued report applied, then the radio's own answer compared, not
    /// the worker's picture of it: another IEEE, passthrough off, a failed
    /// status, another network or state than the session holds ends the
    /// session (its picture is stale) and refuses. A reconnect of the link
    /// not verified yet refuses too.
    fn expected(&mut self, expect: Option<hub_coord::Expected>) -> Result<(), CoordError> {
        let Some(e) = expect else { return Ok(()) };
        let ns = match self.net_state() {
            Ok(ns) => ns,
            Err(e) => {
                self.link_error(&e);
                return Err(err(e));
            }
        };
        self.reconcile_network(&ns);
        self.keep_link();
        self.dispatch(true);
        if self.lost {
            return Err(CoordError::LinkDown);
        }
        if self.reconnect_unverified() {
            return Err(hub_coord::session_changed());
        }
        let state = match self.node_state_of(&ns) {
            node_state::UP => NetState::Up,
            node_state::DOWN => NetState::FormedDown,
            _ => NetState::None,
        };
        let network =
            (state != NetState::None).then(|| (ns.ext_pan_id_wire(), ns.pan_id, ns.channel));
        let held = self
            .network
            .as_ref()
            .map(|n| (n.ext_pan_id, n.pan_id, n.channel));
        let why = if ns.ieee != self.ieee {
            Some("the radio answers with another IEEE address")
        } else if ns.mode != mode::ALL {
            Some("the radio's passthrough is off (it restarted unseen)")
        } else if ns.status != hub_status::OK {
            Some("the radio reports a failed network state")
        } else if state != self.net || (state != NetState::None && network != held) {
            Some("the radio runs another network state than the session holds")
        } else {
            None
        };
        if let Some(why) = why {
            warn!("zigate: before the erase: {why}: a new session");
            self.rev = self.rev.wrapping_add(1);
            self.lost = true;
            return Err(hub_coord::network_changed());
        }
        e.check(hub_coord::Expected::from_parts(
            state,
            self.network.as_ref(),
            Some(ns.ieee.to_le_bytes()),
            self.rev,
        ))
    }

    fn status_call(&mut self, t: u16, data: &[u8]) -> Result<(), CoordError> {
        match self.host.call(t, data, None) {
            Ok(_) => Ok(()),
            Err(e) => {
                self.link_error(&e);
                Err(err(e))
            }
        }
    }

    fn form(&mut self, p: FormParams) -> Result<NetworkParams, CoordError> {
        if self.late_form.is_some() {
            // A retry must not issue a second START_NETWORK on an unknown
            // outcome. Only a verified empty radio permits another attempt.
            let ns = self.net_state().map_err(|e| {
                self.link_error(&e);
                err(e)
            })?;
            self.reconcile_network(&ns);
            if ns.status != hub_status::OK
                || ns.mode != mode::ALL
                || ns.ieee != self.ieee
                || ns.node_state != node_state::NO_NETWORK
                || self.reconnect_unverified()
            {
                return Err(invalid_state(
                    "check the previous formation before retrying",
                ));
            }
            self.late_form = None;
        }
        if self.net != NetState::None {
            return Err(invalid_state(
                "the radio has a network: reset it first (network/reset)",
            ));
        }
        if matches!(self.ownership, NetworkOwnership::Mismatch { .. }) {
            return Err(invalid_state(
                "the radio's stored state is not usable: reset it first (network/reset)",
            ));
        }
        if p.pan_id.is_some() || p.network_key.is_some() {
            return Err(CoordError::described(
                CoordError::Unsupported,
                "the ZiGate picks the PAN ID and the network key itself",
            ));
        }
        self.status_call(ty::SET_CHANNEL_MASK, &p.channel_mask.to_be_bytes())?;
        if let Some(e) = p.ext_pan_id {
            self.status_call(ty::SET_EXT_PANID, &u64::from_le_bytes(e).to_be_bytes())?;
        }
        self.status_call(ty::START_NETWORK, &[])?;
        // The 0x8024 report may never come (an image whose report latch a
        // failed start of this boot consumed): the network state is asked
        // too, every FORM_POLL_MS.
        let deadline = self.now() + self.opts.formation_timeout.as_millis() as u64;
        loop {
            let poll_at = (self.now() + FORM_POLL_MS).min(deadline);
            if self.wait(poll_at, |w| w.net == NetState::Up) {
                break;
            }
            if self.lost || self.now() >= deadline {
                if !self.lost {
                    self.late_form = Some((p.channel_mask, p.ext_pan_id));
                    self.down_poll_at = self.now();
                }
                return Err(CoordError::described(
                    CoordError::Timeout,
                    "the network did not come up",
                ));
            }
            match self.net_state() {
                Ok(ns) if self.node_state_of(&ns) == node_state::UP => {
                    info!("zigate: the network is up (no formation report)");
                    self.network_came_up();
                }
                Ok(_) => {}
                Err(e) if is_link_error(&e) => {
                    self.link_error(&e);
                    return Err(err(e));
                }
                // A poll that failed is asked again until the deadline;
                // the formation, already started, is not repeated.
                Err(e) => warn!("zigate: network state while forming: {e}"),
            }
        }
        info!("zigate: network formed");
        self.network.ok_or(CoordError::Timeout)
    }

    /// Erases the radio's network; the radio restarts. Returns the session
    /// after the restart, once it is the same radio (its IEEE address):
    /// the formation or restore that follows binds to it.
    fn leave_reset(&mut self) -> Result<u32, CoordError> {
        let ieee = self.ieee;
        // Sent on the connection the check above read, with no report
        // queued since: else refused, nothing erased.
        let remote = self.opts.remote.clone();
        let seen = self.link_seen;
        let mut still = move || remote.as_ref().is_none_or(|r| r.connections() == seen);
        match self
            .host
            .call_unchanged(ty::ERASE_PERSISTENT_DATA, &[], None, &mut still)
        {
            Err(HostError::Changed) => {
                self.dispatch(true);
                return Err(hub_coord::network_changed());
            }
            Ok(_) | Err(HostError::NcpReset | HostError::Timeout { .. }) => {}
            Err(e) => {
                self.link_error(&e);
                return Err(err(e));
            }
        }
        let booted = self.host.wait_for(ERASE_BOOT, |f| f.ty == ty::HUB_READY);
        if let Err(e) = booted {
            self.link_error(&e);
            return Err(err(e));
        }
        self.end_session();
        self.start_session();
        if !self.up {
            self.lost = true;
            return Err(CoordError::described(
                CoordError::LinkDown,
                "no session with the radio after its reset",
            ));
        }
        if self.ieee != ieee {
            let e = invalid_state("");
            return Err(CoordError::described(
                e,
                format!(
                    "after its reset the radio reports IEEE {:016X}, not {ieee:016X}: another radio; nothing more is done on it",
                    self.ieee
                ),
            ));
        }
        if self.net != NetState::None {
            return Err(invalid_state("the radio kept its network"));
        }
        info!("zigate: network erased");
        Ok(self.epoch)
    }

    fn energy_scan(&mut self, mask: u32, exp: u8) -> Result<Vec<EnergyChannel>, CoordError> {
        if self.net != NetState::Up {
            return Err(invalid_state("no network: the ZiGate scans through it"));
        }
        let mask = mask & 0x07FF_F800;
        if mask == 0 {
            return Err(CoordError::Other("no channel to scan".into()));
        }
        // Mgmt_NWK_Update_req allows durations 0–5.
        let exp = exp.min(5);
        self.local = Some(LocalWait {
            cluster: ZDO_NWK_UPDATE_NOTIFY,
            got: None,
        });
        let r = self.status_call(
            ty::MGMT_NWK_UPDATE,
            &msg::mgmt_nwk_update_request(0x0000, mask, exp, 1),
        );
        if let Err(e) = r {
            self.local = None;
            return Err(e);
        }
        let per = 15.36 * f64::from((1u32 << exp) + 1);
        let ms = (f64::from(mask.count_ones()) * per) as u64 + 5_000;
        let deadline = self.now() + ms;
        let got = self.wait(deadline, |w| {
            w.local.as_ref().is_some_and(|l| l.got.is_some())
        });
        let p = self.local.take().and_then(|l| l.got);
        let Some(p) = p.filter(|_| got) else {
            return Err(CoordError::described(
                CoordError::Timeout,
                "no Mgmt_NWK_Update_notify from the coordinator",
            ));
        };
        parse_notify(&p)
    }

    fn tables(&mut self, routes: bool) -> TablesRead {
        let ns = self.neighbours(false);
        let (neighbors, children) = match ns {
            Ok(ns) => {
                let neighbors = ns
                    .iter()
                    .map(|n| Neighbor {
                        ieee: n.ieee.to_le_bytes(),
                        nwk: n.nwk,
                        device_type: if n.ffd { 1 } else { 2 },
                        rx_on: n.rx_on,
                        relationship: n.relationship,
                        lqi: n.lqi,
                        outgoing_cost: n.outgoing_cost,
                        age: n.age,
                    })
                    .collect();
                let children = ns
                    .iter()
                    .filter(|n| n.relationship == 1 && !n.ffd)
                    .map(|n| Child {
                        ieee: n.ieee.to_le_bytes(),
                        nwk: n.nwk,
                        capability: if n.rx_on { 0x88 } else { 0x80 },
                        timeout_exp: n.zed_timeout,
                        last_poll_ms: 0,
                    })
                    .collect();
                (Ok(neighbors), Ok(children))
            }
            Err(e) => {
                self.link_error(&e);
                (Err(err(e)), Err(CoordError::Unsupported))
            }
        };
        let routes = routes.then(|| self.routes());
        TablesRead {
            neighbors,
            children,
            routes,
        }
    }

    fn routes(&mut self) -> Result<Vec<Route>, CoordError> {
        let mut out = Vec::new();
        let mut start = 0u8;
        for _ in 0..32 {
            let a = self.host.call(
                ty::ROUTES,
                &msg::page_request(start, ROUTES_MAX),
                Some(Expect {
                    ty: ty::ROUTES_RSP,
                    key: Key::None,
                }),
            );
            let a = match a {
                Ok(a) => a,
                Err(e) => {
                    self.link_error(&e);
                    return Err(err(e));
                }
            };
            let p = RouteRow::decode_page(&a.rsp.map(|f| f.data).unwrap_or_default())
                .map_err(|e| CoordError::Other(e.to_string().into()))?;
            if p.status != 0 {
                break;
            }
            out.extend(p.rows.iter().map(|r| Route {
                dst: r.dst,
                next_hop: r.next_hop,
                status: r.status,
                flags: r.flags,
            }));
            if p.next >= p.total || p.next <= start {
                break;
            }
            start = p.next;
        }
        Ok(out)
    }

    fn zdo_job(&mut self, nwk: u16, cluster: u16, zdp: Vec<u8>, t: Duration, slot: Arc<Slot>) {
        if !self.up {
            return slot.answer(Answer::Zdo(Err(CoordError::LinkDown)));
        }
        let req = ApsRequest {
            dst: ApsDst::Nwk(nwk),
            dst_ep: 0,
            src_ep: 0,
            profile: 0,
            cluster,
            payload: zdp,
            options: TxOptions::default(),
        };
        let a = match self.aps_send(&req) {
            Ok(a) => a,
            Err(e) => return slot.answer(Answer::Zdo(Err(e))),
        };
        let tsn = req.payload[0];
        match self.send(&a) {
            Ok(Ok(counter)) => {
                let now = self.now();
                let ms = t.as_millis() as u64;
                self.inflight.push(Inflight {
                    counter: Some(counter),
                    owner: Owner::Zdo,
                    deadline: now + ms,
                    acked: false,
                    ack_from: None,
                });
                self.zdo.push(ZdoWait {
                    nwk,
                    cluster: cluster | 0x8000,
                    tsn,
                    counter: Some(counter),
                    deadline: now + 2 * ms,
                    slot,
                });
            }
            Ok(Err(e)) => slot.answer(Answer::Zdo(Err(e))),
            Err(e) => {
                self.link_error(&e);
                slot.answer(Answer::Zdo(Err(err(e))));
            }
        }
    }

    fn diagnostics(&mut self) -> Diagnostics {
        let mut d = Diagnostics {
            watchdog: self.shared.watchdog.lock().unwrap().clone(),
            unsupported: vec!["counters", "ncp_log", "tx_power"],
            ..Diagnostics::default()
        };
        match self.net_state() {
            Ok(ns) => {
                d.status = Some(NcpStatus {
                    network_state: self.node_state_of(&ns),
                    uptime_s: None,
                    free_aps_slots: None,
                    host_absent_queue: 0,
                    dirty_writebacks: 0,
                    restore_in_progress: false,
                    key_export_locked: false,
                    paging_active: false,
                    pta_coex: false,
                    gp_commissioning: false,
                    permit_join: ns.permit_join,
                });
                d.frame_counters = Some(FrameCounters {
                    nwk: ns.nwk_frame_counter,
                    nwk_limit: 0,
                    aps: 0,
                    aps_limit: 0,
                    stride: NWK_FC_STRIDE,
                });
                let c = |id, name, value: u8| DiagCounter {
                    id,
                    group: "ncp",
                    name: Some(name),
                    value: u32::from(value),
                };
                d.counters = vec![
                    c(1, "neighbours", ns.neighbours),
                    c(2, "children", ns.children),
                    c(3, "address_map", ns.address_map),
                    c(4, "flash_tclk", ns.flash_tclk),
                    c(5, "npdu_use", ns.npdu_use),
                    c(6, "apdu_use", ns.apdu_use),
                ];
            }
            Err(e) => {
                self.link_error(&e);
                d.errors.push(format!("HUB_NET_STATE: {e}"));
            }
        }
        let h = self.host.counters();
        let c = |id, name, value| DiagCounter {
            id,
            group: "host",
            name: Some(name),
            value,
        };
        d.host_link = vec![
            c(1, "tx_frames", h.tx_frames),
            c(2, "rx_frames", h.rx_frames),
            c(3, "rx_bad_checksum", h.rx_bad_checksum),
            c(4, "rx_bad_length", h.rx_bad_length),
            c(5, "rx_malformed", h.rx_malformed),
            c(6, "rx_skipped_bytes", h.rx_skipped_bytes),
            c(7, "commands", h.commands),
            c(8, "timeouts", h.timeouts),
            c(9, "stray", h.stray),
            c(10, "dropped_events", h.dropped_events),
            c(11, "restarts", h.restarts),
            c(12, "late_outcomes", self.stats.late_outcomes),
            c(13, "uart_overruns", h.line.overruns),
            c(14, "uart_errors", h.line.errors),
        ];
        d
    }

    /// One flash TCLK slot's key (key export, unlocked again while the
    /// radio answers `LOCKED`): `Some(None)` when the slot holds no key
    /// (`NOT_FOUND`, or no TC link key available), `None` when the export
    /// failed (still locked, another status).
    fn flash_link_key(&mut self, index: u8) -> Result<Option<Option<OcbLinkKey>>, HostError> {
        let k = self.with_unlocked(|w, txn| {
            let a = w.host.call(
                ty::OCB_LINK_KEY,
                &msg::ocb_link_key_request(txn, ocb_kind::FLASH_TCLK, index),
                Some(Expect {
                    ty: ty::OCB_LINK_KEY_RSP,
                    key: Key::Txn(txn),
                }),
            )?;
            let k =
                OcbLinkKey::decode(&a.rsp.map(|f| f.data).unwrap_or_default()).map_err(|e| {
                    HostError::Malformed {
                        ty: ty::OCB_LINK_KEY,
                        why: e.to_string(),
                    }
                })?;
            Ok(match k.status {
                ocb_status::OK if k.available & ocb_avail::TC_LINK_KEY != 0 => Ok(Some(k)),
                ocb_status::OK | ocb_status::NOT_FOUND => Ok(None),
                s => Err(s),
            })
        })?;
        Ok(k)
    }

    fn backup(&mut self, keys: bool) -> Result<Vec<BackupItem>, CoordError> {
        let r = self.backup_items(keys);
        if let Err(e) = &r {
            self.link_error(e);
        }
        r.map_err(|e| match e {
            HostError::Malformed { why, .. } if why == "locked" => CoordError::described(
                CoordError::Unsupported,
                "the radio refused the key export (an image without it, or locked)",
            ),
            HostError::Malformed { why, .. } if why == "no network" => {
                invalid_state("the radio has no network")
            }
            // A device's link key would be missing: no keyed backup.
            HostError::Malformed { why, .. } if why.contains("flash TCLK slot") => {
                CoordError::Other(format!("incomplete key export: {why}").into())
            }
            e => err(e),
        })
    }

    fn backup_items(&mut self, keys: bool) -> Result<Vec<BackupItem>, HostError> {
        let refuse = |why: &str| HostError::Malformed {
            ty: ty::HUB_NET_STATE,
            why: why.into(),
        };
        let ns = self.net_state()?;
        if matches!(
            ns.node_state,
            node_state::NO_NETWORK | node_state::PERSIST_REJECTED
        ) {
            return Err(refuse("no network"));
        }
        // Only the network the session took: an unusable stored state, or
        // another network or channel than the session's, is not exported.
        if let Some(why) = self.unusable(&ns) {
            return Err(refuse(&why));
        }
        if self.network.as_ref().is_none_or(|n| {
            (n.ext_pan_id, n.pan_id, n.channel) != (ns.ext_pan_id_wire(), ns.pan_id, ns.channel)
        }) {
            return Err(refuse(
                "the radio runs another network or channel than the session's",
            ));
        }
        let ieee = ns.ieee.to_le_bytes();
        let mut items = vec![
            BackupItem::Node {
                ieee,
                ieee_override: false,
            },
            BackupItem::Network {
                pan_id: ns.pan_id,
                ext_pan_id: ns.ext_pan_id_wire(),
                channel: ns.channel,
                channel_mask: 1 << ns.channel,
                nwk_update_id: ns.nwk_update_id,
                nwk_manager: 0x0000,
                security_level: 5,
                tx_power: None,
            },
        ];
        let mut links: Vec<(u64, [u8; 16])> = Vec::new();
        if keys {
            let c = self.secret_core()?.ok_or_else(|| refuse("locked"))?;
            if c.available & ocb_avail::NWK_KEY == 0 {
                return Err(refuse("locked"));
            }
            // The live counter can be ahead of the export's snapshot.
            let nwk_out = c.nwk_out.max(ns.nwk_frame_counter);
            items.push(BackupItem::NetworkKey {
                key: c.nwk_key,
                seq: c.nwk_seq,
                tx_counter: nwk_out,
                active: true,
            });
            if c.available & ocb_avail::TC_LINK_KEY != 0 {
                items.push(BackupItem::TcLinkKey {
                    key: c.tc_key,
                    tc_ieee: ieee,
                    tx_counter: c.tc_out,
                    hashed: false,
                });
            }
            // Images with RESUMED_NETWORK_UP list a slot only while its key
            // is readable; older ones list slots whose key a flash erase
            // took (no key to lose: the radio cannot use it either).
            let listed_readable = self
                .hub
                .as_ref()
                .is_some_and(|h| h.hub_caps & hub_cap::RESUMED_NETWORK_UP != 0);
            for row in self.table_pages(table::FLASH_TCLK, true)? {
                let slot = row.index;
                match self.flash_link_key(slot)? {
                    Some(Some(k)) if k.index != slot || row.ieee.is_some_and(|i| i != k.eui64) => {
                        return Err(refuse(&format!(
                            "link key of flash TCLK slot {slot} is not its device's"
                        )));
                    }
                    Some(Some(k)) => links.push((k.eui64, k.key)),
                    Some(None) if !listed_readable => {
                        warn!(
                            "zigate: backup: no key in flash TCLK slot {slot} ({:?})",
                            row.ieee
                        )
                    }
                    Some(None) => {
                        return Err(refuse(&format!(
                            "flash TCLK slot {slot} is listed but holds no key"
                        )));
                    }
                    None => {
                        return Err(refuse(&format!(
                            "the link key of flash TCLK slot {slot} was not exported"
                        )));
                    }
                }
            }
        }
        let mut devices: Vec<BackupDevice> = Vec::new();
        let mut add = |ieee: u64, nwk: Option<u16>| {
            if ieee == 0 || ieee == u64::MAX || ieee == ns.ieee {
                return;
            }
            let b = ieee.to_le_bytes();
            match devices.iter_mut().find(|d| d.ieee == b) {
                Some(d) => d.nwk = d.nwk.or(nwk),
                None => devices.push(BackupDevice {
                    ieee: b,
                    nwk,
                    is_child: false,
                    child: None,
                    link: None,
                }),
            }
        };
        for row in self.table_pages(table::ADDRESS_MAP, keys)? {
            if let Some(i) = row.ieee {
                add(i, row.nwk);
            }
        }
        for row in self.table_pages(table::MAC, keys)? {
            if let Some(i) = row.ieee {
                add(i, row.nwk);
            }
        }
        // The children come from the neighbour table: a keyed backup needs
        // all of it (a child exported as a router loses its parent).
        let neighbours = match self.neighbours(keys) {
            Ok(n) => n,
            Err(e) if keys || is_link_error(&e) => return Err(e),
            Err(e) => {
                warn!("zigate: backup: neighbour table: {e}");
                Vec::new()
            }
        };
        for n in &neighbours {
            add(n.ieee, Some(n.nwk));
        }
        for (i, _) in &links {
            add(*i, None);
        }
        for d in &mut devices {
            let ieee = u64::from_le_bytes(d.ieee);
            if let Some(n) = neighbours
                .iter()
                .find(|n| n.ieee == ieee && n.relationship == 1 && !n.ffd)
            {
                d.is_child = true;
                d.child = Some(BackupChild {
                    capability: if n.rx_on { 0x88 } else { 0x80 },
                    timeout_exp: n.zed_timeout,
                });
            }
            if let Some((_, key)) = links.iter().find(|(i, _)| *i == ieee) {
                d.link = Some(BackupLinkKey {
                    key: *key,
                    key_seq: 0,
                    attrs: 2,
                    origin: 2,
                    // Not exposed by v2395 for flash TCLK keys.
                    tx_counter: 0,
                    rx_floor: 0,
                });
            }
        }
        items.extend(devices.into_iter().map(BackupItem::Device));
        Ok(items)
    }
}

/// A Mgmt_NWK_Update_notify's ZDP payload (after the sequence number):
/// status, scanned channels, transmissions, failures, then one energy per
/// scanned channel.
fn parse_notify(p: &[u8]) -> Result<Vec<EnergyChannel>, CoordError> {
    let bad = || CoordError::Other("malformed Mgmt_NWK_Update_notify".into());
    if p.len() < 10 {
        return Err(bad());
    }
    if p[0] != 0 {
        return Err(super::convert::zps_error(p[0]));
    }
    let mask = u32::from_le_bytes(p[1..5].try_into().unwrap());
    let n = usize::from(p[9]);
    let energies = p.get(10..10 + n).ok_or_else(bad)?;
    Ok((11..=26u8)
        .filter(|c| mask & (1 << c) != 0)
        .zip(energies)
        .map(|(channel, &energy)| EnergyChannel {
            channel,
            max_rssi_dbm: energy_to_rssi(energy),
            energy,
        })
        .collect())
}
