//! Requests: the queue in order, APS sends and their confirms, control
//! requests (barriers), deadlines.

use super::*;

impl<T: Transport, C: Clock> Worker<T, C> {
    /// Ends queued request `id` without sending it.
    pub(super) fn end_queued(&mut self, id: RequestId, t: Terminal) {
        let t = if self.shared.tickets.dequeue(id) {
            t
        } else {
            Terminal::Cancelled
        };
        self.done(id, t);
    }

    /// Unicasts on the NCP waiting for their confirm.
    pub(super) fn slots_used(&self) -> usize {
        self.inflight
            .iter()
            .filter(|f| f.unicast && matches!(f.owner, Owner::Request(_)) && f.tsn != 0)
            .count()
    }

    pub(super) fn max_in_flight(&self) -> usize {
        usize::from(self.opts.max_in_flight.max(1))
    }

    /// Runs the next queued request, if it may go now.
    pub(super) fn step_queue(&mut self) -> bool {
        if self.fifo.is_empty() {
            return false;
        }
        if !self.traffic_open() {
            if self.gate.holding(self.now()) {
                return false;
            }
            self.drop_held_requests();
            return true;
        }
        let Some((_, cmd)) = self.fifo.front() else {
            return false;
        };
        if let Cmd::Aps { req, .. } = &**cmd
            && needs_confirm(req)
            && self.slots_used() >= self.max_in_flight()
        {
            return false;
        }
        let (id, cmd) = self.fifo.pop_front().expect("front exists");
        if !self.shared.tickets.dequeue(id) {
            self.done(id, Terminal::Cancelled);
            return true;
        }
        // Indications that came before go first.
        self.dispatch(true);
        match *cmd {
            Cmd::Aps { req, timeout } => self.send_aps(id, req, timeout),
            cmd => {
                let t = self.control(cmd);
                self.dispatch(true);
                if self.lost {
                    self.park(id);
                } else {
                    self.done(id, t);
                }
            }
        }
        true
    }

    /// A request whose outcome the end of the session decides.
    pub(super) fn park(&mut self, id: RequestId) {
        self.inflight.push(Inflight {
            tsn: 0,
            ep: 0,
            owner: Owner::Request(id),
            deadline: u64::MAX,
            unicast: false,
            acked: false,
            dst: None,
        });
    }

    /// A free AF transaction ID (1–255; 0 marks parked requests).
    pub(super) fn alloc_tsn(&mut self) -> u8 {
        for _ in 0..255 {
            self.next_tsn = if self.next_tsn == 255 {
                1
            } else {
                self.next_tsn + 1
            };
            let tsn = self.next_tsn;
            if !self.inflight.iter().any(|f| f.tsn == tsn) {
                return tsn;
            }
        }
        // Every ID taken: the oldest expired or swallowed one is given up.
        if let Some(i) = self
            .inflight
            .iter()
            .position(|f| matches!(f.owner, Owner::Expired(_) | Owner::Internal))
        {
            return self.inflight.remove(i).tsn;
        }
        self.next_tsn
    }

    /// The short address of `ieee`: learned from joins and announcements,
    /// else the NCP's address manager.
    pub(super) fn resolve(&mut self, ieee: u64) -> Result<Option<u16>, HostError> {
        if let Some((_, nwk)) = self.nwk_cache.iter().find(|(i, _)| *i == ieee) {
            return Ok(Some(*nwk));
        }
        match self.host.call(&Request::AddrMgrExtAddrLookup {
            ieee: ieee.to_le_bytes(),
        })? {
            Response::NwkAddr { nwk } if nwk < 0xFFF8 => {
                self.learn(ieee, nwk);
                Ok(Some(nwk))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn send_aps(&mut self, id: RequestId, req: ApsRequest, timeout: Duration) {
        if !req.options.due(self.up_since) {
            warn!("znp: a press is dropped: it is old or of an earlier session");
            return self.done(id, Terminal::Refused(CoordError::LinkDown));
        }
        let zdo = req.src_ep == 0 || req.profile == 0;
        let (mode, addr, dst) = match req.dst {
            ApsDst::Nwk(n) if n >= 0xFFF8 => {
                (addr_mode::BROADCAST, crate::command::short_addr(n), None)
            }
            ApsDst::Nwk(n) => (addr_mode::NWK, crate::command::short_addr(n), Some(n)),
            ApsDst::Group(g) => (addr_mode::GROUP, crate::command::short_addr(g), None),
            ApsDst::Ieee(ieee) => {
                let r = self.resolve(ieee);
                self.dispatch(true);
                match r {
                    Ok(Some(n)) => (addr_mode::NWK, crate::command::short_addr(n), Some(n)),
                    // Z-Stack resolves an IEEE destination itself.
                    Ok(None) => (addr_mode::IEEE, ieee.to_le_bytes(), None),
                    Err(e) => {
                        self.send_failed(id, 0, &e);
                        return;
                    }
                }
            }
        };
        let unicast = mode == addr_mode::NWK || mode == addr_mode::IEEE;
        let acked = unicast && req.options.ack;
        let mut options = tx_options::SUPPRESS_ROUTE_DISC_NETWORK;
        if acked {
            options |= tx_options::ACK_REQUEST;
        }
        // Z-Stack confirms unicasts and group frames of an application
        // endpoint; ZDO frames and broadcasts get no confirm.
        let confirmed = !zdo && (unicast || mode == addr_mode::GROUP);
        let tsn = self.alloc_tsn();
        let cmd = Request::AfDataRequestExt {
            mode,
            addr,
            dst_ep: if mode == addr_mode::GROUP {
                0xFF
            } else {
                req.dst_ep
            },
            dst_pan: 0,
            src_ep: req.src_ep,
            cluster: req.cluster,
            tsn,
            options,
            radius: self.opts.radius,
            data: req.payload,
        };
        let r = self.host.call(&cmd);
        // The confirm may be queued behind the SRSP already: the request is
        // registered (and accepted) before the queued indications go on.
        let status = match r {
            Ok(resp) => resp.status(),
            Err(e) => {
                self.send_failed(id, if confirmed { tsn } else { 0 }, &e);
                self.dispatch(true);
                return;
            }
        };
        match status {
            Some(s) if s.is_success() => {
                self.out.emit(CoordEvent::Progress {
                    id,
                    p: Progress::Accepted { zcl_tsn: None },
                });
                let now = self.now();
                if confirmed && unicast {
                    let deadline =
                        now.saturating_add(u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX));
                    self.inflight.push(Inflight {
                        tsn,
                        ep: req.src_ep,
                        owner: Owner::Request(id),
                        deadline,
                        unicast,
                        acked,
                        dst,
                    });
                } else {
                    if confirmed {
                        // A group frame: its confirm comes late (after the
                        // broadcast's passive ACKs) and is swallowed.
                        self.inflight.push(Inflight {
                            tsn,
                            ep: req.src_ep,
                            owner: Owner::Internal,
                            deadline: now + self.opts.confirm_timeout.as_millis() as u64,
                            unicast: false,
                            acked: false,
                            dst: None,
                        });
                    }
                    self.done(id, Terminal::Sent);
                }
            }
            Some(s) => self.done(id, Terminal::Refused(znp_error("AF_DATA_REQUEST_EXT", s))),
            None => self.done(
                id,
                Terminal::Unknown(CoordError::Other("AF_DATA_REQUEST_EXT: no status".into())),
            ),
        }
        self.dispatch(true);
    }

    /// A send without a usable response.
    pub(super) fn send_failed(&mut self, id: RequestId, tsn: u8, e: &HostError) {
        self.link_error(e);
        if self.lost {
            self.park(id);
            return;
        }
        match e {
            HostError::Timeout { .. } => {
                // The NCP may still send it: the ID waits for a late
                // confirm.
                if tsn != 0 {
                    let now = self.now();
                    self.inflight.push(Inflight {
                        tsn,
                        ep: 0,
                        owner: Owner::Expired(now),
                        deadline: u64::MAX,
                        unicast: false,
                        acked: false,
                        dst: None,
                    });
                }
                let e = CoordError::described(CoordError::DeliveryUnknown, e.to_string());
                self.done(id, Terminal::Unknown(e));
            }
            HostError::NotRecognized { .. } | HostError::TooLarge => {
                self.done(id, Terminal::Refused(host_error(e)))
            }
            e => self.done(id, Terminal::Unknown(host_error(e))),
        }
    }

    /// An `AF_DATA_CONFIRM`.
    pub(super) fn on_confirm(&mut self, status: Status, ep: u8, tsn: u8) {
        let Some(i) = self
            .inflight
            .iter()
            .position(|f| f.tsn == tsn && f.tsn != 0 && (f.ep == ep || f.ep == 0))
        else {
            debug!("znp: AF_DATA_CONFIRM for unknown transaction {tsn}");
            return;
        };
        let f = self.inflight.remove(i);
        if let Owner::Request(id) = f.owner {
            let t = confirm_terminal(status, f.unicast, f.acked);
            if matches!(status, Status::NWK_NO_ROUTE | Status::MAC_NO_ACK)
                && let Some(dst) = f.dst
            {
                self.discover_route(dst);
            }
            self.done(id, t);
        }
    }

    /// Asks the NCP for a route to `dst` (for the engine's retry; zigbee-
    /// herdsman and zigpy-znp do the same after a failed unicast).
    pub(super) fn discover_route(&mut self, dst: u16) {
        self.stats.route_discoveries += 1;
        let r = self.host.call(&Request::ExtRouteDisc {
            dst,
            options: 0,
            radius: self.opts.radius,
        });
        if let Err(e) = r {
            debug!("znp: route discovery to 0x{dst:04X}: {e}");
            self.link_error(&e);
        }
    }

    /// Deadlines: requests without confirm, ZDO waits, the permit-join
    /// window, IDs kept for late confirms.
    pub(super) fn expire(&mut self) {
        let now = self.now();
        let mut timed_out = Vec::new();
        for f in &mut self.inflight {
            if let Owner::Request(id) = f.owner
                && f.tsn != 0
                && now >= f.deadline
            {
                timed_out.push(id);
                f.owner = Owner::Expired(now);
            }
        }
        self.inflight.retain(|f| match f.owner {
            Owner::Expired(t) => now < t + EXPIRED_GRACE_MS,
            Owner::Internal => now < f.deadline,
            Owner::Request(_) => true,
        });
        for id in timed_out {
            self.done(id, Terminal::Unknown(CoordError::Timeout));
        }
        let mut i = 0;
        while i < self.zdo.len() {
            if now >= self.zdo[i].deadline {
                let w = self.zdo.remove(i);
                w.slot.answer(Answer::Zdo(Err(CoordError::Timeout)));
            } else {
                i += 1;
            }
        }
        self.expire_codes();
        // A router's window ends without the coordinator's.
        if self.codes_only && now >= self.codes_only_until {
            self.joining_closed();
        }
        if let Some(until) = self.permit_until {
            if now >= until {
                self.permit_until = None;
                self.joining_closed();
                self.out.emit(CoordEvent::PermitJoin { remaining_s: 0 });
                self.publish();
            } else {
                let s = until.saturating_sub(now).div_ceil(1000) as u32;
                if s != self.permit_published {
                    self.permit_published = s;
                    self.publish();
                }
            }
        }
    }

    /// A control request, run to completion (a barrier).
    pub(super) fn control(&mut self, cmd: Cmd) -> Terminal {
        let r = match cmd {
            Cmd::Group {
                endpoint,
                group,
                add,
            } => self.group(endpoint, group, add),
            Cmd::Remove { ieee, nwk } => self.remove_device(ieee, nwk),
            Cmd::PermitJoin { secs, target, only } => self.permit_join(secs, target, only),
            Cmd::Inventory => self
                .inventory()
                .map(|inv| Terminal::Done(Reply::Inventory(Box::new(inv)))),
            Cmd::Aps { .. } => unreachable!("APS requests are sent by send_aps"),
        };
        match r {
            Ok(t) => t,
            Err(e) => {
                self.link_error(&e);
                match e {
                    HostError::Status { status, .. } => {
                        Terminal::Refused(znp_error(&e.to_string(), status))
                    }
                    e if is_link_error(&e) => Terminal::Unknown(CoordError::described(
                        CoordError::DeliveryUnknown,
                        e.to_string(),
                    )),
                    e => Terminal::Unknown(host_error(&e)),
                }
            }
        }
    }

    /// Group membership in the APS group table (NV): adding a member or
    /// removing a non-member is done already.
    pub(super) fn group(
        &mut self,
        endpoint: u8,
        group: u16,
        add: bool,
    ) -> Result<Terminal, HostError> {
        if add {
            let s = self
                .host
                .call(&Request::ExtAddGroup {
                    ep: endpoint,
                    group,
                    name: Vec::new(),
                })?
                .status()
                .unwrap_or(Status::FAILURE);
            if s.is_success() || s == Status::APS_DUPLICATE_ENTRY {
                return Ok(Terminal::Done(Reply::None));
            }
            return Ok(Terminal::Refused(znp_error("ZDO_EXT_ADD_GROUP", s)));
        }
        let s = self
            .host
            .call(&Request::ExtRemoveGroup {
                ep: endpoint,
                group,
            })?
            .status();
        if !s.is_some_and(Status::is_success) {
            debug!(
                "znp: group 0x{group:04X} of endpoint {endpoint} not removed: {s:?} (no member)"
            );
        }
        Ok(Terminal::Done(Reply::None))
    }

    pub(super) fn next_zdo_tsn(&mut self) -> u8 {
        self.zdo_tsn = self.zdo_tsn.wrapping_add(1);
        self.zdo_tsn
    }

    /// Opens joining (design §5): `ZDO_MGMT_PERMIT_JOIN_REQ`, which
    /// Z-Stack needs for the trust center to hand out the network key
    /// (zigpy-znp), broadcast to the routers and the coordinator, or to one
    /// router (and, on builds before 20210708, the coordinator too, whose
    /// joining the key distribution required). 0 closes.
    ///
    /// `only` (`docs/install-codes.md`): the trust center admits devices
    /// with an install code only (`bdbJoinUsesInstallCodeKey`) while
    /// joining is open; it is cleared when the window closes.
    pub(super) fn permit_join(
        &mut self,
        secs: u8,
        target: Option<u16>,
        only: bool,
    ) -> Result<Terminal, HostError> {
        let secs = secs.min(MAX_PERMIT_S);
        if secs > 0 && only {
            self.expire_codes();
            if self.codes.is_empty() {
                return Ok(Terminal::Refused(CoordError::described(
                    CoordError::Backend {
                        code: Code {
                            backend: hub_coord::BackendKind::Znp,
                            value: 0,
                            text: None,
                        },
                        kind: Kind::InvalidState,
                    },
                    "no install code waits for its device: add one before opening joining to install codes only",
                )));
            }
        }
        let only = only && secs > 0;
        if only {
            // Before the request: a router's answer is awaited with the
            // loop's deadlines running, which would end the flag at once.
            self.codes_only_until = self.now() + u64::from(secs) * 1000;
        }
        if only != self.codes_only {
            let r = self
                .host
                .call(&Request::BdbSetJoinUsesInstallCodeKey { on: only })?;
            let s = r.status().unwrap_or(Status::FAILURE);
            if !s.is_success() {
                return Ok(Terminal::Refused(znp_error(
                    "APP_CNF_BDB_SET_JOINUSESINSTALLCODEKEY",
                    s,
                )));
            }
            self.codes_only = only;
        }
        let was_open = self.permit_until.take().is_some();
        let build = self
            .hello
            .and_then(|h| h.version.code_revision)
            .unwrap_or(0);
        let r = self.open_joining(secs, target, build);
        let ok = matches!(r, Ok(Terminal::Done(_)));
        if only && !ok {
            self.joining_closed();
        }
        let coordinator = match target {
            None | Some(0x0000) => true,
            Some(_) => build < super::super::ROUTER_PERMIT_BUILD,
        };
        if ok && secs > 0 && coordinator {
            self.permit_until = Some(self.now() + u64::from(secs) * 1000);
        }
        if ok && coordinator {
            self.coord_window(secs);
        }
        let remaining = if ok && coordinator {
            u32::from(secs)
        } else {
            0
        };
        self.permit_published = remaining;
        self.publish();
        if ok || was_open {
            self.out.emit(CoordEvent::PermitJoin {
                remaining_s: remaining,
            });
        }
        r
    }

    /// `ZDO_MGMT_PERMIT_JOIN_REQ` to `dst`; a router's window (all of
    /// them for a broadcast) counts as open once the request went out,
    /// whether or not its answer comes back ([`Self::join_kind`]).
    fn permit_req(&mut self, dst: u16, secs: u8) -> Result<Status, HostError> {
        let mode = if dst >= 0xFFF8 {
            addr_mode::BROADCAST
        } else {
            addr_mode::NWK
        };
        let r = self.host.call(&Request::MgmtPermitJoinReq {
            mode,
            dst,
            duration: secs,
            tc_significance: 1,
        })?;
        let s = r.status().unwrap_or(Status::FAILURE);
        if s.is_success() && dst != 0x0000 {
            self.router_window(dst, secs);
        }
        Ok(s)
    }

    fn open_joining(
        &mut self,
        secs: u8,
        target: Option<u16>,
        build: u32,
    ) -> Result<Terminal, HostError> {
        match target {
            None => {
                let s = self.permit_req(0xFFFC, secs)?;
                if !s.is_success() {
                    return Ok(Terminal::Refused(znp_error("ZDO_MGMT_PERMIT_JOIN_REQ", s)));
                }
                if build < super::super::ROUTER_PERMIT_BUILD {
                    self.permit_req(0x0000, secs)?;
                }
            }
            Some(dst) => {
                if dst != 0x0000 && build < super::super::ROUTER_PERMIT_BUILD {
                    self.permit_req(0x0000, secs)?;
                }
                self.local = Some(LocalWait {
                    rsp_id: id::ZDO_MGMT_PERMIT_JOIN_RSP,
                    cluster: 0x8036,
                    src: dst,
                    start: None,
                    got: None,
                });
                let s = self.permit_req(dst, secs)?;
                if !s.is_success() {
                    self.local = None;
                    return Ok(Terminal::Refused(znp_error("ZDO_MGMT_PERMIT_JOIN_REQ", s)));
                }
                let deadline =
                    self.now() + self.opts.confirm_timeout.as_millis().min(10_000) as u64;
                self.wait(deadline, |w| {
                    w.local.as_ref().is_some_and(|l| l.got.is_some())
                });
                let got = self.local.take().and_then(|l| l.got);
                match got {
                    Some(p) if p.first() == Some(&0) => {}
                    Some(p) => {
                        let s = Status(p.first().copied().unwrap_or(0xFF));
                        return Ok(Terminal::NotDelivered(znp_error(
                            "Mgmt_Permit_Joining_rsp",
                            s,
                        )));
                    }
                    None if self.lost => {
                        return Ok(Terminal::Unknown(CoordError::described(
                            CoordError::DeliveryUnknown,
                            "NCP reset or link lost",
                        )));
                    }
                    None => return Ok(Terminal::NotDelivered(CoordError::Timeout)),
                }
            }
        }
        Ok(Terminal::Done(Reply::None))
    }

    /// Joining closed: the trust center admits devices without an install
    /// code again.
    #[inline(never)]
    pub(super) fn joining_closed(&mut self) {
        if !self.codes_only {
            return;
        }
        match self
            .host
            .call(&Request::BdbSetJoinUsesInstallCodeKey { on: false })
        {
            Ok(r) if r.status().is_some_and(Status::is_success) => self.codes_only = false,
            Ok(r) => warn!("znp: bdbJoinUsesInstallCodeKey not cleared: {r:?}"),
            Err(e) => {
                warn!("znp: bdbJoinUsesInstallCodeKey not cleared: {e}");
                self.link_error(&e);
            }
        }
    }

    /// The trust center's key of `ieee` from its install code
    /// (`APP_CNF_BDB_ADD_INSTALLCODE`, the derived key: Z-Stack takes
    /// install codes of 16 bytes only).
    pub(super) fn add_tc_key(&mut self, ieee: u64, key: [u8; 16]) -> Result<Status, HostError> {
        let r = self.host.call(&Request::BdbAddInstallCode {
            format: crate::command::install_code_format::KEY,
            ieee: ieee.to_le_bytes(),
            code: key.to_vec(),
        })?;
        Ok(r.status().unwrap_or(Status::FAILURE))
    }

    /// Erases a code's trust center entry (`ZDO_REMOVE_LINK_KEY`, which
    /// clears its TCLK entry and its install code entry).
    pub(super) fn drop_tc_key(&mut self, ieee: u64) -> Result<(), HostError> {
        let r = self.host.call(&Request::RemoveLinkKey {
            ieee: ieee.to_le_bytes(),
        })?;
        if !r.status().is_some_and(Status::is_success) {
            debug!("znp: the install code entry of {ieee:016X}: {r:?}");
        }
        Ok(())
    }

    /// Drops the install codes that expired, and the trust center entries
    /// of those whose devices it never admitted.
    #[inline(never)]
    pub(super) fn expire_codes(&mut self) {
        for e in self.codes.expire(self.now()) {
            info!("znp: the install code of {:016X} expired", e.ieee);
            if e.admitted {
                continue;
            }
            if let Err(err) = self.drop_tc_key(e.ieee) {
                warn!("znp: the install code of {:016X} not erased: {err}", e.ieee);
                self.link_error(&err);
                return;
            }
        }
    }

    /// The coordinator's part of a removal (the engine sends
    /// Mgmt_Leave_req itself): the address is forgotten, a device a router
    /// parented gets an APS Remove-Device through that parent
    /// (`ZDO_EXT_SEC_APS_REMOVE_REQ`), and its link key and frame counters
    /// go (`ZDO_REMOVE_LINK_KEY`). A child of the coordinator keeps its
    /// association until it leaves or ages out: dropping it before it
    /// polled would lose the Mgmt_Leave_req queued for it. Statuses are
    /// logged, not errors.
    pub(super) fn remove_device(
        &mut self,
        ieee: u64,
        nwk: Option<u16>,
    ) -> Result<Terminal, HostError> {
        // Behind its new join under another address: not that one.
        let now = self.nwk_cache.iter().find(|(i, _)| *i == ieee);
        if now.is_some_and(|(_, n)| nwk.is_some_and(|x| x != *n)) {
            return Ok(Terminal::Done(Reply::None));
        }
        self.nwk_cache.retain(|(i, _)| *i != ieee);
        let parent = self
            .parents
            .iter()
            .find(|(i, _)| *i == ieee)
            .map(|(_, p)| *p);
        self.parents.retain(|(i, _)| *i != ieee);
        let eui = ieee.to_le_bytes();
        if let (Some(p), Some(n)) = (parent, nwk)
            && p != 0x0000
            && p < 0xFFF8
        {
            let r = self.host.call(&Request::ExtSecApsRemoveReq {
                nwk: n,
                ieee: eui,
                parent: p,
            })?;
            if !r.status().is_some_and(Status::is_success) {
                warn!("znp: Remove-Device of {ieee:016X} through 0x{p:04X}: {r:?}");
            }
        }
        let r = self.host.call(&Request::RemoveLinkKey { ieee: eui })?;
        debug!(
            "znp: {ieee:016X} (0x{:04X}) removed; link key: {:?}",
            nwk.unwrap_or(0xFFFF),
            r.status()
        );
        Ok(Terminal::Done(Reply::None))
    }

    /// The devices of the address manager (children: associated).
    pub(super) fn inventory(&mut self) -> Result<Inventory, HostError> {
        let mut inv = Inventory::default();
        for (_, e) in self.address_manager()? {
            let child = e.user & addr_mgr_user::ASSOC != 0;
            inv.devices.push(InventoryDevice {
                ieee: u64::from_le_bytes(e.ieee),
                nwk: (e.nwk < 0xFFF8).then_some(e.nwk),
                capability: None,
                device_type: child.then_some(2),
            });
        }
        Ok(inv)
    }

    /// The devices of the address manager table, with their entries'
    /// indexes (the link key table refers to them): only those, not the
    /// table's hundreds of empty slots.
    pub(super) fn address_manager(&mut self) -> Result<Vec<(u16, AddrMgrEntry)>, HostError> {
        let mut out = Vec::new();
        self.host.nv_scan_table(exnv::ADDRMGR, TABLE_MAX, |i, v| {
            if let Some(e) = AddrMgrEntry::decode(v).ok().filter(AddrMgrEntry::is_device) {
                out.push((i, e));
            }
        })?;
        Ok(out)
    }
}

/// An APS request that waits for a confirm on the NCP: a unicast from an
/// application endpoint.
fn needs_confirm(req: &ApsRequest) -> bool {
    req.src_ep != 0
        && req.profile != 0
        && !matches!(req.dst, ApsDst::Nwk(n) if n >= 0xFFF8)
        && !matches!(req.dst, ApsDst::Group(_))
}
