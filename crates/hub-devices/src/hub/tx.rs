//! Sending: requests to devices, their tracking and tries, and the queue
//! of a sleepy device's requests, sent when it is awake.

use super::*;

/// How many times a request is sent before it fails, timeouts and failed
/// deliveries alike. A sleepy device's request waits for the device's
/// next frame between its tries, so for it these bound the wake-ups one
/// interview step takes; zigbee-herdsman's interview tries the Node
/// descriptor 6 times, the endpoint list and each Basic attribute twice
/// (a Simple descriptor: its ZDO request's own retry, also 2 here).
pub(super) fn max_tries(purpose: &Purpose, sleepy: bool) -> u8 {
    use InterviewStep::{ActiveEp, Basic, NodeDesc, SimpleDesc};
    match purpose {
        Purpose::Check => 1,
        // A mains device's removal has its own deadline; a sleepy device
        // may wake up several times before the leave reaches it.
        Purpose::Remove if !sleepy => 2,
        Purpose::Interview(NodeDesc) | Purpose::Remove if sleepy => 6,
        Purpose::Interview(ActiveEp | SimpleDesc(_) | Basic(_)) if sleepy => 2,
        _ => 3,
    }
}

/// Gives an encoded ZDO or ZCL request another sequence number.
fn set_tsn(req: &mut ApsRequest, tsn: u8) {
    let at = match req.payload.first() {
        _ if req.profile == 0 => 0,
        // Frame control: manufacturer specific, its code comes before.
        Some(fc) if fc & 0x04 != 0 => 3,
        _ => 1,
    };
    if let Some(b) = req.payload.get_mut(at) {
        *b = tsn;
    }
}

/// A request to a device goes to its current address when it is sent
/// again (a retry, a request parked for a sleeping device): after a
/// rejoin under a new NWK address, also the address of interest of the
/// ZDO descriptor requests about it (Node, Power, Simple, Active EP).
pub(super) fn readdress(req: &mut ApsRequest, nwk: Option<u16>) {
    let (ApsDst::Nwk(old), Some(nwk)) = (req.dst, nwk) else {
        return;
    };
    if old == nwk {
        return;
    }
    req.dst = ApsDst::Nwk(nwk);
    if req.profile == 0
        && (0x0002..=0x0005).contains(&req.cluster)
        && req.payload.get(1..3) == Some(&old.to_le_bytes()[..])
    {
        req.payload[1..3].copy_from_slice(&nwk.to_le_bytes());
    }
}

/// The error of an undeliverable request: the delivery status (ZRHP:
/// `EVT_APS_DATA_CONFIRM.zb_status`, named in the NCP's numbering).
pub(super) fn not_delivered(e: &CoordError) -> ApiError {
    let message = match e.meaning() {
        CoordError::NoAck(c) | CoordError::Backend { code: c, .. } => match c.text {
            Some(t) => format!("not delivered: {t} (zb_status 0x{:02X})", c.value),
            None => format!("not delivered (zb_status 0x{:02X})", c.value),
        },
        _ => format!("not delivered: {e}"),
    };
    ApiError::new("not_delivered", message)
}

/// The error of a request the radio did not take: `code`, or
/// `invalid_value` for one that is too long, which no repeat helps.
pub(super) fn not_sent(code: &str, e: &CoordError) -> ApiError {
    if e.is_too_long() {
        return ApiError::new(
            "invalid_value",
            format!(
                "the request is too long for one radio message ({e}): ask for fewer attributes at once, or send less data"
            ),
        );
    }
    let why = match (e, e.meaning()) {
        (_, CoordError::Busy) => "the radio's queue is full, try again in a moment".into(),
        (CoordError::LinkDown, _) => "the radio is not connected".into(),
        _ => e.to_string(),
    };
    ApiError::new(code, format!("not sent: {why}"))
}

impl<T: ZigbeeTransport> Hub<T> {
    /// Builds a ZCL request from the hub to a device endpoint.
    pub(crate) fn zcl_request(
        &self,
        dev: &Device,
        ep: u8,
        cluster: u16,
        frame: &ZclFrame,
    ) -> ApsRequest {
        let profile = dev.ident().ep(ep).map_or(crate::zcl::PROFILE_HA, |e| {
            if e.profile == crate::zcl::PROFILE_ZLL {
                crate::zcl::PROFILE_HA
            } else {
                e.profile
            }
        });
        ApsRequest {
            dst: ApsDst::Nwk(dev.nwk().unwrap_or(0xFFFE)),
            dst_ep: ep,
            src_ep: self.cfg.hub_endpoint,
            profile,
            cluster,
            payload: frame.encode(),
            options: TxOptions {
                ack: true,
                extended_timeout: dev.sleepy(),
                ..TxOptions::default()
            },
        }
    }

    /// Sends (or queues for a sleepy device) and tracks the response.
    pub(crate) fn send_tracked(
        &mut self,
        dev_id: &str,
        req: ApsRequest,
        purpose: Purpose,
        tsn: u8,
        zdo: bool,
        now: Millis,
    ) {
        let _ = self.send_or_queue(dev_id, req, purpose, tsn, zdo, now);
    }

    /// [`Self::send_tracked`]: the request's ID, `None` when queued.
    pub(crate) fn send_or_queue(
        &mut self,
        dev_id: &str,
        req: ApsRequest,
        purpose: Purpose,
        tsn: u8,
        zdo: bool,
        now: Millis,
    ) -> Result<Option<RequestId>, CoordError> {
        let Some(dev) = self.devices.get_mut(dev_id) else {
            return Err(CoordError::Other("unknown device".into()));
        };
        if dev.sleepy() && now > dev.awake_until {
            dev.wait.queue.push_back(Queued {
                req,
                purpose,
                tsn,
                tries: 0,
            });
            return Ok(None);
        }
        self.transmit(dev_id, req, purpose, tsn, zdo, 0, now)
            .map(Some)
    }

    /// Sends a request; `tries`: times it was sent before.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn transmit(
        &mut self,
        dev_id: &str,
        mut req: ApsRequest,
        mut purpose: Purpose,
        tsn: u8,
        zdo: bool,
        tries: u8,
        now: Millis,
    ) -> Result<RequestId, CoordError> {
        readdress(&mut req, self.devices.get(dev_id).and_then(Device::nwk));
        // Every number in use is as a full queue.
        let tracked = !matches!(purpose, Purpose::None | Purpose::App);
        let sent = if tracked && self.pending.contains_key(&(zdo, tsn)) {
            Err(CoordError::Busy)
        } else {
            self.transport.submit(Request::Aps(req.clone()))
        };
        let rid = match sent {
            Ok(rid) => rid,
            Err(e) => {
                self.refused(control::Ended::Failed {
                    device: dev_id.to_string(),
                    purpose,
                    err: not_sent("busy", &e),
                    now,
                });
                return Err(e);
            }
        };
        #[cfg(feature = "advanced")]
        self.tap_tx(dev_id, &req, now);
        self.tuya_note_sent(dev_id, &req, now);
        if let Purpose::Group(op) = &mut purpose {
            self.zg_sent(dev_id, op);
        }
        match purpose {
            Purpose::None => {}
            Purpose::App => self.app_sent.push(AppSent {
                id: rid,
                device: dev_id.to_string(),
                cluster: req.cluster,
                at: now,
            }),
            purpose => {
                self.pending.insert(
                    (zdo, tsn),
                    Pending {
                        device: dev_id.to_string(),
                        purpose,
                        sent_at: now,
                        retries: tries,
                        req,
                        rid,
                        rx: self.rx_n,
                    },
                );
            }
        }
        Ok(rid)
    }

    /// Sends Write Attributes to a device endpoint.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn send_write(
        &mut self,
        id: &str,
        ep: u8,
        cluster: u16,
        mfr: Option<u16>,
        recs: &[(u16, TypedValue)],
        purpose: Purpose,
        now: Millis,
    ) {
        let tsn = self.next_zcl_tsn();
        let p = zf::write_attributes(recs).unwrap_or_default();
        let f = ZclFrame::command(FrameType::Global, tsn, global::WRITE_ATTRIBUTES, mfr, p);
        self.send_zcl(id, ep, cluster, f, purpose, now);
    }

    /// Sends a ZCL frame to a device endpoint.
    pub(crate) fn send_zcl(
        &mut self,
        dev_id: &str,
        ep: u8,
        cluster: u16,
        frame: ZclFrame,
        purpose: Purpose,
        now: Millis,
    ) {
        let Some(dev) = self.devices.get(dev_id) else {
            return;
        };
        let req = self.zcl_request(dev, ep, cluster, &frame);
        let tsn = frame.header.tsn;
        self.send_tracked(dev_id, req, purpose, tsn, false, now);
    }

    pub(crate) fn send_zdo(
        &mut self,
        dev_id: &str,
        cluster: u16,
        payload: Vec<u8>,
        purpose: Purpose,
        now: Millis,
    ) {
        let Some(dev) = self.devices.get(dev_id) else {
            return;
        };
        let tsn = payload[0];
        let req = ApsRequest {
            dst: ApsDst::Nwk(dev.nwk().unwrap_or(0xFFFE)),
            dst_ep: 0,
            src_ep: 0,
            profile: 0,
            cluster,
            payload,
            options: TxOptions {
                ack: true,
                extended_timeout: dev.sleepy() || !dev.ident().node_desc(),
                ..TxOptions::default()
            },
        };
        self.send_tracked(dev_id, req, purpose, tsn, true, now);
    }

    pub(crate) fn read_attrs(
        &mut self,
        dev_id: &str,
        ep: u8,
        cluster: u16,
        mfr: Option<u16>,
        attrs: &[u16],
        purpose: Purpose,
        now: Millis,
    ) {
        let f = self.read_frame(mfr, attrs);
        self.send_zcl(dev_id, ep, cluster, f, purpose, now);
    }

    /// A Read Attributes frame.
    pub(super) fn read_frame(&mut self, mfr: Option<u16>, attrs: &[u16]) -> ZclFrame {
        let tsn = self.next_zcl_tsn();
        ZclFrame::command(
            FrameType::Global,
            tsn,
            global::READ_ATTRIBUTES,
            mfr,
            zf::read_attributes(attrs),
        )
    }

    pub(super) fn flush_queue(&mut self, dev_id: &str, now: Millis) {
        let Some(dev) = self.devices.get_mut(dev_id) else {
            return;
        };
        // Taken whole: an emptied queue keeps no buffer.
        let q = dev
            .wait
            .if_set()
            .map(|w| std::mem::take(&mut w.queue))
            .unwrap_or_default();
        dev.wait.tidy();
        let groups = q.iter().any(|i| matches!(i.purpose, Purpose::Group(_)));
        for mut item in q {
            // Not wanted any more (a backup without it was restored).
            if !self.zg_wanted(dev_id, &item.purpose) {
                continue;
            }
            let zdo = item.req.profile == 0;
            // It waited: another request may use its number by now.
            if !matches!(item.purpose, Purpose::None | Purpose::App)
                && self.pending.contains_key(&(zdo, item.tsn))
            {
                item.tsn = if zdo {
                    self.next_zdo_tsn()
                } else {
                    self.next_zcl_tsn()
                };
                set_tsn(&mut item.req, item.tsn);
            }
            let (app, cluster) = (matches!(item.purpose, Purpose::App), item.req.cluster);
            // Refused, a wish waits on with the tries it had: asked for anew
            // it would never have had all.
            let wish = matches!(&item.purpose, Purpose::Group(op) if op.is_wish());
            let again = (wish && item.tries > 0).then(|| item.clone());
            let Err(e) = self.transmit(
                dev_id,
                item.req,
                item.purpose,
                item.tsn,
                zdo,
                item.tries,
                now,
            ) else {
                continue;
            };
            if let (Some(q), Some(d)) = (again, self.devices.get_mut(dev_id)) {
                d.wait.queue.push_back(q);
            }
            if app {
                self.app_outcomes.push(AppOutcome {
                    device: dev_id.to_string(),
                    cluster,
                    id: None,
                    terminal: Terminal::Refused(e),
                });
            }
        }
        // Their records say `queued` no more.
        if groups {
            self.zg_queue_changed(dev_id);
        }
        self.startup_awake(dev_id, now);
    }

    /// The configure request `key` of `dev_id` just sent or parked: it
    /// counts `tries` earlier sends (a request taken back and encoded anew,
    /// [`crate::device::ConfigureState::deferred`]).
    pub(crate) fn keep_tries(&mut self, dev_id: &str, key: &str, tries: u8) {
        let ours =
            |d: &str, p: &Purpose| d == dev_id && matches!(p, Purpose::Configure(k) if k == key);
        if let Some(p) = self
            .pending
            .values_mut()
            .find(|p| ours(&p.device, &p.purpose))
        {
            p.retries = tries;
        } else if let Some(q) = self
            .devices
            .get_mut(dev_id)
            .and_then(|d| d.wait.if_set())
            .and_then(|w| w.queue.iter_mut().find(|q| ours(dev_id, &q.purpose)))
        {
            q.tries = tries;
        }
    }

    /// Parks a sleepy device's request that timed out or was not
    /// delivered until the device is next heard from (one more try
    /// counted), or fails it once it had its tries.
    pub(super) fn park_or_fail(&mut self, mut p: Pending, tsn: u8, err: ApiError, now: Millis) {
        if p.purpose == Purpose::Startup {
            self.startup_lost(&p);
            return;
        }
        let dev = p.device.clone();
        p.retries += 1;
        let parked = p.retries < max_tries(&p.purpose, true);
        if parked {
            let group = matches!(p.purpose, Purpose::Group(_));
            if let Some(d) = self.devices.get_mut(&dev) {
                d.wait.queue.push_back(Queued {
                    req: p.req,
                    purpose: p.purpose.clone(),
                    tsn,
                    tries: p.retries,
                });
            }
            if group {
                self.zg_queue_changed(&dev);
            }
        } else {
            self.fail_purpose(&dev, &p.purpose, err, now);
        }
        // A lumi device stuck in its interview (hub::lumi).
        if parked && matches!(p.purpose, Purpose::Interview(_)) {
            self.lumi_quirk(&dev, false, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_number_in_every_kind_of_frame() {
        for mfr in [None, Some(0x115F)] {
            let f = ZclFrame::command(FrameType::Global, 7, 0, mfr, vec![1, 2]);
            let mut req = ApsRequest {
                dst: ApsDst::Nwk(1),
                dst_ep: 1,
                src_ep: 1,
                profile: 0x0104,
                cluster: 6,
                payload: f.encode(),
                options: TxOptions::default(),
            };
            set_tsn(&mut req, 200);
            let mut other = f;
            other.header.tsn = 200;
            assert_eq!(req.payload, other.encode());
            (req.profile, req.payload) = (0, vec![7, 1, 2]);
            set_tsn(&mut req, 200);
            assert_eq!(req.payload, [200, 1, 2]);
        }
    }
}
