//! Admin jobs ([`super::super::ZnpAdmin`]): forming, leaving, energy
//! scan, channel change, TX power, tables, ZDO requests, diagnostics, and
//! the parts of jobs that continue after the NCP reset they need;
//! backup and restore in [`super::backup`].

use super::*;

/// The start index of a successful Mgmt_Lqi_rsp / Mgmt_Rtg_rsp payload
/// (after the sequence number: status, total, start index, count, the
/// entries); `None` for a failure status.
pub(super) fn page_start(p: &[u8]) -> Option<u8> {
    if p.first() == Some(&0) {
        p.get(2).copied()
    } else {
        None
    }
}

/// Parses a Mgmt_Lqi_rsp payload (after the sequence number): status,
/// total, start index, the entries (Zigbee spec 2.4.4.3.2).
fn parse_lqi(p: &[u8]) -> Option<(u8, u8, Vec<Neighbor>)> {
    if p.len() < 4 || p[0] != 0 {
        return None;
    }
    let (total, start) = (p[1], p[2]);
    let n = usize::from(p[3]);
    let mut out = Vec::new();
    for i in 0..n {
        let e = p.get(4 + 22 * i..4 + 22 * (i + 1))?;
        let flags = e[18];
        out.push(Neighbor {
            ieee: e[8..16].try_into().unwrap(),
            nwk: u16::from_le_bytes([e[16], e[17]]),
            device_type: flags & 0x03,
            rx_on: (flags >> 2) & 0x03 == 1,
            relationship: (flags >> 4) & 0x07,
            lqi: e[21],
            outgoing_cost: 0,
            age: 0,
        });
    }
    Some((total, start, out))
}

/// Parses a Mgmt_Rtg_rsp payload (spec 2.4.4.3.3): total, start index,
/// the entries.
fn parse_rtg(p: &[u8]) -> Option<(u8, u8, Vec<Route>)> {
    if p.len() < 4 || p[0] != 0 {
        return None;
    }
    let (total, start) = (p[1], p[2]);
    let n = usize::from(p[3]);
    let mut out = Vec::new();
    for i in 0..n {
        let e = p.get(4 + 5 * i..4 + 5 * (i + 1))?;
        out.push(Route {
            dst: u16::from_le_bytes([e[0], e[1]]),
            next_hop: u16::from_le_bytes([e[3], e[4]]),
            status: e[2] & 0x07,
            flags: e[2] >> 3,
        });
    }
    Some((total, start, out))
}

/// The OSAL items [`Worker::clear_nv`] deletes, then the startup option it
/// writes (clear state and configuration).
const CLEARED: [u16; 5] = [
    nv::HAS_CONFIGURED_ZSTACK1,
    nv::HAS_CONFIGURED_ZSTACK3,
    nv::ZIGPY_ZNP_MIGRATION_ID,
    nv::BDBNODEISONANETWORK,
    nv::STARTUP_OPTION,
];

impl<T: Transport, C: Clock> Worker<T, C> {
    /// The network the caller decided on is still the one the worker
    /// holds ([`hub_coord::Expected`]): compared after the UART was read
    /// and every indication that came (during the job's reads too) was
    /// applied, right before the mutation.
    pub(super) fn expected(
        &mut self,
        expect: Option<hub_coord::Expected>,
    ) -> Result<(), CoordError> {
        let Some(e) = expect else { return Ok(()) };
        self.keep_link();
        self.dispatch(true);
        if self.lost {
            return Err(CoordError::LinkDown);
        }
        // A reconnect while the link was read (another radio may answer
        // with the same IEEE cache and revision): not this radio's token.
        if self.reconnect_unverified() {
            return Err(hub_coord::session_changed());
        }
        let ieee = self.info.as_ref().and_then(|i| i.ieee);
        e.check(hub_coord::Expected::from_parts(
            self.net,
            self.network.as_ref(),
            ieee,
            self.rev,
        ))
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

    pub(super) fn admin(&mut self, job: Job) {
        // Bound to a session: another one since the caller checked (a
        // restart, a reconnect) runs nothing.
        if job
            .epoch
            .is_some_and(|e| self.state != SessionState::Ready || self.lost || self.epoch != e)
        {
            return job.fail(hub_coord::session_changed());
        }
        let Job { op, slot, .. } = job;
        // The watchdog judges none of these (nor the NCP resets of a
        // formation, a network reset or a restore); a scan has the radio
        // for seconds, a formation for minutes.
        self.wd_hold = match op {
            Op::Form(_) => Some("form"),
            Op::LeaveReset(_) => Some("network reset"),
            Op::EnergyScan { .. } => Some("scan"),
            Op::ChangeChannel(_) => Some("channel change"),
            Op::Backup { .. } => Some("backup"),
            Op::RestoreCheck(..) | Op::KeyRoom(_) | Op::Restore(..) => Some("restore"),
            _ => self.wd_hold,
        };
        let answer = match op {
            Op::Form(p) => {
                self.codes.clear();
                return self.form_start(p, slot);
            }
            Op::LeaveReset(expect) => return self.leave_start(expect, slot),
            Op::EnergyScan { mask, exp } => Answer::Energy(self.energy_scan(mask, exp)),
            Op::ChangeChannel(ch) => Answer::Channel(self.change_channel(ch)),
            Op::SetTxPower(dbm) => Answer::TxPower(self.set_tx_power(dbm)),
            Op::Tables { routes } => {
                let both = self.neighbors();
                let (neighbors, children) = match both {
                    Ok(n) => {
                        let children = n
                            .iter()
                            .filter(|x| x.relationship == 1)
                            .map(|x| Child {
                                ieee: x.ieee,
                                nwk: x.nwk,
                                capability: match (x.device_type, x.rx_on) {
                                    (1, _) => 0x8E,
                                    (_, true) => 0x8C,
                                    _ => 0x80,
                                },
                                timeout_exp: 0,
                                last_poll_ms: 0,
                            })
                            .collect();
                        (Ok(n), Ok(children))
                    }
                    Err(e) => (Err(e.clone()), Err(e)),
                };
                let routes = routes.then(|| self.routes());
                Answer::Tables(TablesRead {
                    neighbors,
                    children,
                    routes,
                })
            }
            Op::Zdo {
                nwk,
                cluster,
                zdp,
                t,
            } => {
                let tsn = zdp[0];
                let cmd = Request::AfDataRequestExt {
                    mode: addr_mode::NWK,
                    addr: crate::command::short_addr(nwk),
                    dst_ep: 0,
                    dst_pan: 0,
                    src_ep: 0,
                    cluster,
                    tsn: 0,
                    options: tx_options::SUPPRESS_ROUTE_DISC_NETWORK | tx_options::ACK_REQUEST,
                    radius: self.opts.radius,
                    data: zdp,
                };
                match self.host.call(&cmd) {
                    Ok(r) if r.status().is_some_and(Status::is_success) => {
                        // Z-Stack confirms no ZDO frame: the response alone
                        // (delivery and answer: twice the time).
                        let t_ms = t.as_millis() as u64;
                        self.zdo.push(ZdoWait {
                            nwk,
                            cluster,
                            tsn,
                            deadline: self.now() + 2 * t_ms,
                            slot,
                        });
                        return;
                    }
                    Ok(r) => Answer::Zdo(Err(znp_error(
                        "AF_DATA_REQUEST_EXT",
                        r.status().unwrap_or(Status::FAILURE),
                    ))),
                    Err(e) => {
                        self.link_error(&e);
                        Answer::Zdo(Err(host_error(&e)))
                    }
                }
            }
            Op::Diagnostics => Answer::Diagnostics(self.diagnostics()),
            Op::Backup { keys } => Answer::Backup(self.backup_items(keys)),
            // The indications that came while the check read are applied
            // before its answer: the caller's next status shows them.
            Op::RestoreCheck(plan, o) => {
                let r = Answer::Check(
                    self.restore_check(&plan, o)
                        .map(|(nwk, _, aps)| RestoreStarts { nwk, aps }),
                );
                self.dispatch(true);
                r
            }
            Op::KeyRoom(plan) => {
                let r = self.key_room(&plan).map_err(|e| self.admin_error(e));
                self.dispatch(true);
                Answer::KeyRoom(r)
            }
            Op::Restore(plan, o, expect) => {
                self.codes.clear();
                return self.restore_start(plan, o, expect, slot);
            }
            Op::InstallCodeAdd { ieee, key, ttl } => {
                Answer::Unit(self.install_code_add(ieee, key, ttl))
            }
            Op::InstallCodeRemove(ieee) => Answer::Removed(self.install_code_remove(ieee)),
            Op::InstallCodes => {
                self.expire_codes();
                Answer::Codes(self.codes.list(self.now()))
            }
        };
        slot.answer(answer);
    }

    /// [`hub_coord::NetworkAdmin::install_code_add`]: the trust center's
    /// entry at once (Z-Stack keeps it in its NV), erased when it expires.
    fn install_code_add(
        &mut self,
        ieee: u64,
        key: [u8; 16],
        ttl: Duration,
    ) -> Result<(), CoordError> {
        self.expire_codes();
        let expires_at = self.now().saturating_add(ttl.as_millis() as u64);
        if !self.codes.contains(ieee)
            && self.codes.entries().len() >= hub_coord::install_code::MAX_PENDING
        {
            return Err(hub_coord::install_code::table_full(
                hub_coord::BackendKind::Znp,
            ));
        }
        match self.add_tc_key(ieee, key) {
            Ok(s) if s.is_success() => {}
            Ok(s) => return Err(znp_error("APP_CNF_BDB_ADD_INSTALLCODE", s)),
            Err(e) => {
                self.link_error(&e);
                return Err(host_error(&e));
            }
        }
        self.codes.add(ieee, key, expires_at);
        info!(
            "znp: install code of {ieee:016X} added ({} s)",
            ttl.as_secs()
        );
        Ok(())
    }

    /// [`hub_coord::NetworkAdmin::install_code_remove`]: its trust center
    /// entry goes too, unless the trust center admitted its device (the
    /// entry may be its link key now).
    fn install_code_remove(&mut self, ieee: u64) -> Result<bool, CoordError> {
        let Some(e) = self.codes.remove(ieee) else {
            return Ok(false);
        };
        if e.admitted {
            info!(
                "znp: install code of {ieee:016X} removed (its device was admitted: the trust center keeps its key)"
            );
            return Ok(true);
        }
        if let Err(e) = self.drop_tc_key(ieee) {
            self.link_error(&e);
            return Err(host_error(&e));
        }
        info!("znp: install code of {ieee:016X} removed");
        Ok(true)
    }

    /// The part of a job after its NCP reset, in the new session.
    pub(super) fn resume(&mut self, p: Pending) {
        self.wd_hold = Some(match p {
            Pending::Form(..) => "form",
            Pending::Leave(..) => "network reset",
            Pending::Restore(..) => "restore",
        });
        // Only on the radio the job reset: another one behind the bridge
        // gets nothing of it.
        let at = match &p {
            Pending::Form(_, _, at) | Pending::Leave(_, at) | Pending::Restore(_, _, at) => *at,
        };
        if let Err(e) = self.same_link(at) {
            let e = self.admin_error(e);
            match p {
                Pending::Form(_, slot, _) => slot.answer(Answer::Form(Err(e))),
                Pending::Leave(slot, _) => slot.answer(Answer::Left(Err(e))),
                Pending::Restore(_, slot, _) => slot.answer(Answer::Restore(Err(e))),
            }
            return;
        }
        match p {
            Pending::Form(params, slot, _) => {
                let r = self.form_finish(params);
                slot.answer(Answer::Form(r.map(|n| (n, self.made()))));
            }
            Pending::Leave(slot, _) => {
                let r = if self.ownership == NetworkOwnership::NoNetwork {
                    Ok(self.made())
                } else {
                    Err(CoordError::described(
                        CoordError::DeliveryUnknown,
                        "the NCP still stores a network after the reset",
                    ))
                };
                slot.answer(Answer::Left(r));
            }
            Pending::Restore(r, slot, _) => {
                let r = self.restore_finish(*r).map(|mut rep| {
                    rep.made = Some(self.made());
                    rep
                });
                slot.answer(Answer::Restore(r));
            }
        }
    }

    /// A host failure of an admin job: the session ends on a link error.
    pub(super) fn admin_error(&mut self, e: HostError) -> CoordError {
        self.link_error(&e);
        host_error(&e)
    }

    pub(super) fn not_up() -> CoordError {
        CoordError::described(
            CoordError::Backend {
                code: Code {
                    backend: hub_coord::BackendKind::Znp,
                    value: u16::from(Status::NWK_INVALID_REQUEST.0),
                    text: None,
                },
                kind: Kind::InvalidState,
            },
            "the NCP has no network up",
        )
    }

    fn invalid_state(why: &'static str) -> CoordError {
        CoordError::described(
            CoordError::Backend {
                code: Code {
                    backend: hub_coord::BackendKind::Znp,
                    value: u16::from(Status::NWK_INVALID_REQUEST.0),
                    text: None,
                },
                kind: Kind::InvalidState,
            },
            why,
        )
    }

    /// Clears the network state in NV for the next start
    /// (`ZCD_NV_STARTUP_OPTION` clear state and configuration, the
    /// "configured" flags deleted, as zigpy-znp's `reset_network_info` and
    /// zigbee-herdsman's `clearAdapter` do). The NWK frame counters of the
    /// security material persist (Z-Stack keeps them across a factory
    /// reset unless asked otherwise).
    pub(super) fn clear_nv(&mut self) -> Result<(), HostError> {
        let lens = self.clear_nv_lengths()?;
        self.clear_nv_known(lens, None)
    }

    /// The items [`clear_nv`](Self::clear_nv) changes, with their lengths:
    /// read before a network token is compared, so that the clear itself
    /// only writes.
    pub(super) fn clear_nv_lengths(&mut self) -> Result<[(u16, u16); 5], HostError> {
        let mut out = [(0, 0); 5];
        for (o, id) in out.iter_mut().zip(CLEARED) {
            *o = (id, self.host.osal_len(id)?);
        }
        Ok(out)
    }

    /// The writes of [`clear_nv`](Self::clear_nv) with lengths read before.
    /// `link`: the radio's link connections the caller verified; one more
    /// since (a reconnect, maybe another radio) stops before the next
    /// write.
    pub(super) fn clear_nv_known(
        &mut self,
        lens: [(u16, u16); 5],
        link: Option<u32>,
    ) -> Result<(), HostError> {
        for (id, len) in lens {
            if link.is_some_and(|n| {
                self.opts
                    .remote
                    .as_ref()
                    .is_some_and(|r| r.connections() != n)
            }) {
                return Err(HostError::Io(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "the radio's link connected again: the NV clear stopped",
                )));
            }
            if id == nv::STARTUP_OPTION {
                self.host.osal_write_len(
                    id,
                    &[startup_option::CLEAR_STATE | startup_option::CLEAR_CONFIG],
                    len,
                    true,
                )?;
            } else {
                self.host.osal_delete_len(id, len)?;
            }
        }
        Ok(())
    }

    /// The highest NWK frame counter of the security material (every
    /// network the NCP knew): a floor for the next network.
    pub(super) fn frame_counter_floor(&mut self) -> Result<u32, HostError> {
        let mut max = 0;
        self.host
            .nv_scan_table(exnv::NWK_SEC_MATERIAL_TABLE, 64, |_, v| {
                if let Ok(e) = NwkSecMaterial::decode(v) {
                    max = max.max(e.frame_counter);
                }
            })?;
        Ok(max)
    }

    /// The NWK frame counter of network `epid` (the global entry, all
    /// ones, when it has none of its own).
    pub(super) fn frame_counter_of(&mut self, epid: [u8; 8]) -> Result<Option<u32>, HostError> {
        let (mut own, mut global) = (None, None);
        self.host
            .nv_scan_table(exnv::NWK_SEC_MATERIAL_TABLE, 64, |_, v| {
                let Ok(e) = NwkSecMaterial::decode(v) else {
                    return;
                };
                if e.ext_pan_id == epid {
                    own = own.or(Some(e.frame_counter));
                } else if e.ext_pan_id == [0xFF; 8] {
                    global = global.or(Some(e.frame_counter));
                }
            })?;
        Ok(own.or(global))
    }

    /// Forming (design §2.6 `form`), first part: only over a definite "no
    /// network"; the NV is cleared and the NCP reset (a new session).
    fn form_start(&mut self, p: FormParams, slot: Arc<Slot>) {
        let at = self.relink();
        if self.ownership != NetworkOwnership::NoNetwork {
            let why = if self.net == NetState::Up {
                "the NCP already runs a network"
            } else {
                "the NCP may still store a network (leave_reset first)"
            };
            slot.answer(Answer::Form(Err(Self::invalid_state(why))));
            return;
        }
        if let Err(e) = self.clear_nv() {
            let e = self.admin_error(e);
            slot.answer(Answer::Form(Err(e)));
            return;
        }
        self.pending = Some(Pending::Form(p, slot, at));
        self.lost = true;
    }

    /// Forming, second part: the commissioning items in NV (PAN ID,
    /// extended PAN ID, network key, channels; zigbee-herdsman's
    /// `updateCommissioningNvItems`), then BDB network formation; the
    /// coordinator reports itself started. Z-Stack picks the channel of
    /// the mask (an energy scan when it has several).
    fn form_finish(&mut self, p: FormParams) -> Result<NetworkParams, CoordError> {
        if self.ownership != NetworkOwnership::NoNetwork {
            return Err(Self::invalid_state(
                "the NCP still stores a network after the reset",
            ));
        }
        let mask = p.channel_mask & 0x07FF_F800;
        if mask == 0 {
            return Err(CoordError::Other("no channel in the mask".into()));
        }
        let r = self.random16().map_err(|e| self.admin_error(e))?;
        let pan_id = p.pan_id.unwrap_or(match u16::from_le_bytes([r[0], r[1]]) {
            0 => 1,
            x if x >= 0xFFF8 => x & 0x7FFF,
            x => x,
        });
        let ext_pan_id = p.ext_pan_id.unwrap_or_else(|| {
            let mut e = [0u8; 8];
            e.copy_from_slice(&r[2..10]);
            if e == [0; 8] || e == [0xFF; 8] {
                e[0] = 0x5A;
            }
            e
        });
        let key = match p.network_key {
            Some(k) => k,
            None => self.random16().map_err(|e| self.admin_error(e))?,
        };
        let items: [(u16, Vec<u8>); 7] = [
            (nv::CHANLIST, mask.to_le_bytes().to_vec()),
            (nv::PANID, pan_id.to_le_bytes().to_vec()),
            (nv::EXTENDED_PAN_ID, ext_pan_id.to_vec()),
            (nv::APS_USE_EXT_PANID, ext_pan_id.to_vec()),
            (nv::PRECFGKEYS_ENABLE, vec![0]),
            (nv::PRECFGKEY, key.to_vec()),
            (nv::LOGICAL_TYPE, vec![LOGICAL_TYPE_COORDINATOR]),
        ];
        let r = (|| -> Result<(), HostError> {
            for (id, v) in &items {
                self.host.osal_write(*id, v, true)?;
            }
            self.host.call_ok(&Request::BdbSetChannel {
                primary: true,
                channels: mask,
            })?;
            self.host.call_ok(&Request::BdbSetChannel {
                primary: false,
                channels: 0,
            })?;
            self.bdb = None;
            self.host.call_ok(&Request::BdbStartCommissioning {
                mode: bdb_mode::NWK_FORMATION,
            })?;
            Ok(())
        })();
        r.map_err(|e| self.admin_error(e))?;
        self.out.emit(CoordEvent::NetworkState(NetChange::Forming));
        let deadline = self.now() + self.opts.formation_timeout.as_millis() as u64;
        if !self.wait(deadline, |w| w.net == NetState::Up) {
            return Err(if self.lost {
                CoordError::LinkDown
            } else {
                CoordError::described(
                    CoordError::Timeout,
                    "BDB formation: the coordinator did not start in time (interference on the channel); it may still start later",
                )
            });
        }
        let settled = self.settle_nib().map_err(|e| self.admin_error(e))?;
        if settled.is_none() {
            return Err(CoordError::described(
                CoordError::Timeout,
                "the NIB shows no network after forming",
            ));
        }
        self.register().map_err(|e| self.admin_error(e))?;
        self.host
            .osal_write(nv::HAS_CONFIGURED_ZSTACK3, &[nv::CONFIGURED], true)
            .map_err(|e| self.admin_error(e))?;
        if self.tx_power.is_none() && p.tx_power != 0 {
            match self.host.call(&Request::SetTxPower { dbm: p.tx_power }) {
                Ok(Response::TxPower { value: 0 }) => {}
                r => warn!("znp: TX power {} dBm: {r:?}", p.tx_power),
            }
        }
        self.refresh_network();
        self.left_fc = None;
        if let Some(n) = &mut self.network
            && self.tx_power.is_none()
            && p.tx_power != 0
        {
            n.tx_power = Some(p.tx_power);
        }
        self.publish();
        self.network.ok_or_else(|| {
            CoordError::described(
                CoordError::DeliveryUnknown,
                "network not readable after forming",
            )
        })
    }

    /// Leaves the network: its NWK frame counter kept as a floor for a
    /// restore, the NV cleared, the NCP reset (a new session, which must
    /// report no network). With `expect` ([`hub_coord::Expected`]) only on
    /// that network: the floor is read first, then the token is compared,
    /// then the NV is cleared with nothing in between.
    fn leave_start(&mut self, expect: Option<hub_coord::Expected>, slot: Arc<Slot>) {
        let at = self.relink();
        let floor = if self.net != NetState::None {
            match self.frame_counter_floor() {
                Ok(f) => Some(f),
                Err(e) => return slot.answer(Answer::Left(Err(self.admin_error(e)))),
            }
        } else {
            None
        };
        // Every read first: the items' lengths too.
        let lens = match self.clear_nv_lengths() {
            Ok(l) => l,
            Err(e) => return slot.answer(Answer::Left(Err(self.admin_error(e)))),
        };
        if let Err(e) = self.expected(expect) {
            return slot.answer(Answer::Left(Err(e)));
        }
        self.codes.clear();
        if floor.is_some() {
            self.left_fc = floor;
        }
        let link = self.link_seen_now();
        if let Err(e) = self.clear_nv_known(lens, link) {
            let e = self.admin_error(e);
            slot.answer(Answer::Left(Err(e)));
            return;
        }
        self.out.emit(CoordEvent::NetworkState(NetChange::Leaving));
        self.pending = Some(Pending::Leave(slot, at));
        self.lost = true;
    }

    /// Sends an MT ZDO command to the coordinator itself and waits for
    /// its answer (`rsp_id` AREQ or the raw `cluster` frame; a table
    /// page's for `start` only).
    fn local_zdo(
        &mut self,
        req: &Request,
        rsp_id: u8,
        cluster: u16,
        start: Option<u8>,
        timeout_ms: u64,
    ) -> Result<Vec<u8>, CoordError> {
        self.local = Some(LocalWait {
            rsp_id,
            cluster,
            src: 0x0000,
            start,
            got: None,
        });
        match self.host.call(req) {
            Ok(r) if r.status().is_some_and(Status::is_success) => {}
            Ok(r) => {
                self.local = None;
                let (s, i) = req.ids();
                return Err(znp_error(
                    &format!("MT {s:02X}:{i:02X}"),
                    r.status().unwrap_or(Status::FAILURE),
                ));
            }
            Err(e) => {
                self.local = None;
                return Err(self.admin_error(e));
            }
        }
        let deadline = self.now() + timeout_ms;
        self.wait(deadline, |w| {
            w.local.as_ref().is_some_and(|l| l.got.is_some())
        });
        match self.local.take().and_then(|l| l.got) {
            Some(p) => Ok(p),
            None if self.lost => Err(CoordError::LinkDown),
            None => Err(CoordError::described(
                CoordError::Timeout,
                "no ZDO answer from the coordinator",
            )),
        }
    }

    /// An energy scan by the coordinator's own Mgmt_NWK_Update_req
    /// (`ZDO_MGMT_NWK_UPDATE_REQ` to itself, the answer its
    /// Mgmt_NWK_Update_notify; zigpy-znp scans the same way). Z-Stack
    /// takes durations 0–5 (longer ones are cut to 5); the network must be
    /// up.
    pub(super) fn energy_scan(
        &mut self,
        mask: u32,
        exp: u8,
    ) -> Result<Vec<EnergyChannel>, CoordError> {
        let mask = mask & 0x07FF_F800;
        if mask == 0 {
            return Err(CoordError::Other("scan: channel mask without 11-26".into()));
        }
        if self.net != NetState::Up {
            return Err(Self::not_up());
        }
        let exp = exp.min(5);
        let total = mask.count_ones() as u8;
        let per = (15.36 * f64::from((1u32 << exp) + 1)) as u64 + 1;
        let req = Request::MgmtNwkUpdateReq {
            dst: 0x0000,
            mode: addr_mode::NWK,
            channels: mask,
            duration: exp,
            count: 1,
            manager: 0x0000,
        };
        let p = self.local_zdo(
            &req,
            id::ZDO_MGMT_NWK_UPDATE_NOTIFY,
            0x8038,
            None,
            per * u64::from(total) + 10_000,
        )?;
        // Status, scanned channels (4), total and failed transmissions
        // (2 + 2), count, the energies.
        if p.len() < 10 || p[0] != 0 {
            return Err(CoordError::Other(
                format!("Mgmt_NWK_Update_notify: status {:?}", p.first()).into(),
            ));
        }
        let scanned = u32::from_le_bytes(p[1..5].try_into().unwrap());
        let n = usize::from(p[9]);
        let values = p.get(10..10 + n).unwrap_or(&p[10..]);
        let out: Vec<EnergyChannel> = channels(scanned)
            .zip(values.iter())
            .map(|(channel, e)| EnergyChannel {
                channel,
                max_rssi_dbm: super::super::energy_to_rssi(*e),
                energy: *e,
            })
            .collect();
        self.out.emit(CoordEvent::ScanProgress {
            scan: 0,
            done: out.len() as u8,
            total,
        });
        Ok(out)
    }

    /// Moves the network to channel `ch` as zigpy-znp does: a
    /// Mgmt_NWK_Update_req (duration 0xFE, the next update ID) broadcast
    /// to all devices twice, then `ZDO_MGMT_NWK_UPDATE_REQ` to the
    /// coordinator itself, whose NIB then shows the new channel.
    pub(super) fn change_channel(&mut self, ch: u8) -> Result<ChannelChange, CoordError> {
        if !(11..=26).contains(&ch) {
            return Err(CoordError::Other(
                format!("channel {ch} outside 11-26").into(),
            ));
        }
        if self.net != NetState::Up {
            return Err(Self::not_up());
        }
        let Some(n) = self.network else {
            return Err(Self::not_up());
        };
        if n.channel == ch {
            return Ok(ChannelChange {
                channel: ch,
                nwk_update_id: n.nwk_update_id,
            });
        }
        let mask = 1u32 << ch;
        let update_id = n.nwk_update_id.wrapping_add(1);
        for i in 0..2 {
            let tsn = self.next_zdo_tsn();
            let mut zdp = vec![tsn];
            zdp.extend_from_slice(&mask.to_le_bytes());
            zdp.push(0xFE);
            zdp.push(update_id);
            let cmd = Request::AfDataRequestExt {
                mode: addr_mode::BROADCAST,
                addr: crate::command::short_addr(0xFFFF),
                dst_ep: 0,
                dst_pan: 0,
                src_ep: 0,
                cluster: 0x0038,
                tsn: 0,
                options: 0,
                radius: self.opts.radius,
                data: zdp,
            };
            match self.host.call_ok(&cmd) {
                Ok(_) => {}
                Err(e) => return Err(self.admin_error(e)),
            }
            if i == 0 {
                let until = self.now() + 1000;
                self.wait(until, |_| false);
            }
        }
        let req = Request::MgmtNwkUpdateReq {
            dst: 0x0000,
            mode: addr_mode::NWK,
            channels: mask,
            duration: 0xFE,
            count: 0,
            manager: 0x0000,
        };
        if let Err(e) = self.host.call_ok(&req) {
            return Err(self.admin_error(e));
        }
        // nwkBroadcastDeliveryTime (3 s set) plus margin.
        let deadline = self.now() + 15_000;
        loop {
            match self.host.osal_read(nv::NIB) {
                Ok(Some(b)) => {
                    if let Ok(nib) = Nib::decode(&b)
                        && nib.channel() == ch
                    {
                        break;
                    }
                }
                Ok(None) => {}
                Err(e) => return Err(self.admin_error(e)),
            }
            if self.now() >= deadline || self.lost {
                return Err(if self.lost {
                    CoordError::LinkDown
                } else {
                    CoordError::described(CoordError::Timeout, "the NIB shows the old channel")
                });
            }
            let until = self.now() + 1000;
            self.wait(until, |_| false);
        }
        self.refresh_network();
        let n = self.network.ok_or(CoordError::DeliveryUnknown)?;
        Ok(ChannelChange {
            channel: n.channel,
            nwk_update_id: n.nwk_update_id,
        })
    }

    /// Sets the radio power (`SYS_SET_TX_POWER`: Z-Stack 3.x.0 answers a
    /// status); applied again in every session.
    pub(super) fn set_tx_power(&mut self, dbm: i8) -> Result<i8, CoordError> {
        match self.host.call(&Request::SetTxPower { dbm }) {
            Ok(Response::TxPower { value: 0 }) => {
                self.tx_power = Some(dbm);
                *self.shared.tx_power.lock().unwrap() = Some(dbm);
                if let Some(n) = &mut self.network {
                    n.tx_power = Some(dbm);
                }
                self.publish();
                Ok(dbm)
            }
            Ok(Response::TxPower { value }) => {
                Err(znp_error("SYS_SET_TX_POWER", Status(value as u8)))
            }
            Ok(other) => Err(CoordError::Other(
                format!("SYS_SET_TX_POWER: {other:?}").into(),
            )),
            Err(e) => Err(self.admin_error(e)),
        }
    }

    /// The coordinator's neighbor table (Mgmt_Lqi_req to itself, page by
    /// page: each answer is its page's, by start index).
    pub(super) fn neighbors(&mut self) -> Result<Vec<Neighbor>, CoordError> {
        if self.net != NetState::Up {
            return Err(Self::not_up());
        }
        let mut out: Vec<Neighbor> = Vec::new();
        let mut start = 0u8;
        loop {
            let p = self.local_zdo(
                &Request::MgmtLqiReq { dst: 0, start },
                id::ZDO_MGMT_LQI_RSP,
                0x8031,
                Some(start),
                5_000,
            )?;
            let Some((total, _, page)) = parse_lqi(&p) else {
                return Err(CoordError::Other("malformed Mgmt_Lqi_rsp".into()));
            };
            let next = usize::from(start) + page.len();
            out.extend(page);
            if next == usize::from(start) || next >= usize::from(total) {
                return Ok(out);
            }
            start = next as u8;
        }
    }

    /// The coordinator's routing table (Mgmt_Rtg_req to itself, page by
    /// page as the neighbors); inactive entries left out.
    pub(super) fn routes(&mut self) -> Result<Vec<Route>, CoordError> {
        if self.net != NetState::Up {
            return Err(Self::not_up());
        }
        let mut out: Vec<Route> = Vec::new();
        let mut start = 0u8;
        loop {
            let p = self.local_zdo(
                &Request::MgmtRtgReq { dst: 0, start },
                id::ZDO_MGMT_RTG_RSP,
                0x8032,
                Some(start),
                5_000,
            )?;
            let Some((total, _, page)) = parse_rtg(&p) else {
                return Err(CoordError::Other("malformed Mgmt_Rtg_rsp".into()));
            };
            let next = usize::from(start) + page.len();
            out.extend(page.into_iter().filter(|r| r.status != 3));
            if next == usize::from(start) || next >= usize::from(total) {
                return Ok(out);
            }
            start = next as u8;
        }
    }

    /// Host counters, the NWK frame counter, the NCP's state.
    pub(super) fn diagnostics(&mut self) -> Diagnostics {
        let mut d = Diagnostics {
            tx_power_set: self.tx_power,
            watchdog: self.shared.watchdog.lock().unwrap().clone(),
            ..Diagnostics::default()
        };
        if let Some(n) = self.network {
            match self.frame_counter_of(n.ext_pan_id) {
                Ok(Some(fc)) => d.counters.push(DiagCounter {
                    id: 0x0300,
                    group: "security",
                    name: Some("nwk_frame_counter"),
                    value: fc,
                }),
                Ok(None) => {}
                Err(e) => {
                    d.errors.push(format!("frame counter: {e}"));
                    self.link_error(&e);
                }
            }
        }
        match self.host.call(&Request::GetDeviceInfo) {
            Ok(Response::DeviceInfo(i)) => d.counters.push(DiagCounter {
                id: 0x0301,
                group: "nwk",
                name: Some("children"),
                value: i.associated.len() as u32,
            }),
            Ok(_) => {}
            Err(e) => {
                d.errors.push(format!("UTIL_GET_DEVICE_INFO: {e}"));
                self.link_error(&e);
            }
        }
        d.status = Some(NcpStatus {
            network_state: match self.net {
                NetState::None => 0,
                NetState::FormedDown => 1,
                NetState::Up => 2,
            },
            uptime_s: None,
            free_aps_slots: None,
            host_absent_queue: 0,
            dirty_writebacks: 0,
            restore_in_progress: false,
            key_export_locked: self.key_readable == Some(false),
            paging_active: false,
            pta_coex: false,
            gp_commissioning: false,
            permit_join: self.permit_until.is_some(),
        });
        let c = self.host.counters();
        let t = self.start.unwrap_or_default();
        let link = [
            (0x0101, "tx_frames", c.tx_frames),
            (0x0102, "rx_frames", c.rx_frames),
            (0x0103, "rx_bad_fcs", c.rx_bad_fcs),
            (0x0104, "rx_bad_header", c.rx_bad_header),
            (0x0105, "rx_skipped_bytes", c.rx_skipped_bytes),
            (0x0201, "sreqs", c.sreqs),
            (0x0202, "sreq_timeouts", c.sreq_timeouts),
            (0x0211, "sreq_answers", c.sreq_answers),
            (0x0203, "rpc_errors", c.rpc_errors),
            (0x0204, "stray_srsps", c.stray_srsps),
            (0x0205, "callbacks", c.callbacks),
            (0x0206, "bad_callbacks", c.bad_callbacks),
            (0x0207, "dropped_callbacks", c.dropped_callbacks),
            (0x0208, "resets", c.resets),
            (0x0209, "sessions", self.stats.sessions),
            (0x020A, "failed_starts", self.failed_starts),
            (0x020B, "devices_left", self.stats.devices_left),
            (0x020C, "route_records", self.stats.route_records),
            (0x020D, "route_discoveries", self.stats.route_discoveries),
            (0x020E, "gp_frames_ignored", self.stats.gp_frames),
            (0x020F, "incoming_ext", self.stats.ext_messages),
            (0x0210, "loopbacks", self.stats.loopbacks),
            (0x0301, "uart_overruns", c.line.overruns),
            (0x0302, "uart_line_errors", c.line.errors),
            (0x0401, "start_ms", t.total_ms),
            (0x0402, "start_connect_ms", t.connect_ms),
            (0x0403, "start_settings_ms", t.settings_ms),
            (0x0404, "start_reset_ms", t.reset_ms),
            (0x0405, "start_network_ms", t.network_ms),
            (0x0406, "start_rest_ms", t.rest_ms),
        ];
        d.host_link = link
            .into_iter()
            .map(|(id, name, value)| DiagCounter {
                id,
                group: match id >> 8 {
                    1 => "link",
                    2 => "host",
                    3 => "uart",
                    _ => "start",
                },
                name: Some(name),
                value,
            })
            .collect();
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mgmt_lqi_and_rtg_payloads() {
        let mut p = vec![0, 2, 0, 1];
        p.extend_from_slice(&[0xDD; 8]);
        p.extend_from_slice(&[7; 8]);
        p.extend_from_slice(&0x1234u16.to_le_bytes());
        p.push(2 | 1 << 4);
        p.push(2);
        p.push(1);
        p.push(180);
        let (total, start, n) = parse_lqi(&p).unwrap();
        assert_eq!((total, start), (2, 0));
        assert_eq!(page_start(&p), Some(0));
        assert_eq!(
            (
                n[0].nwk,
                n[0].device_type,
                n[0].relationship,
                n[0].lqi,
                n[0].rx_on
            ),
            (0x1234, 2, 1, 180, false)
        );
        assert!(parse_lqi(&[0x84]).is_none());
        assert_eq!(page_start(&[0x84]), None);
        let r = parse_rtg(&[0, 12, 10, 1, 0x34, 0x12, 0x08, 0x78, 0x56]).unwrap();
        assert_eq!((r.0, r.1), (12, 10));
        assert_eq!(
            (r.2[0].dst, r.2[0].next_hop, r.2[0].status, r.2[0].flags),
            (0x1234, 0x5678, 0, 1)
        );
    }
}
