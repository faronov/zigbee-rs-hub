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

/// Cluster commands whose effect depends on the state they find: done
/// twice they do something else than done once.
const RELATIVE: &[(u16, &[u8])] = &[
    // Toggle.
    (cl::ON_OFF, &[0x02]),
    (cl::DOOR_LOCK, &[0x02]),
    // Move and Step, also with On/Off.
    (cl::LEVEL, &[0x01, 0x02, 0x05, 0x06]),
    // Move and Step: hue, saturation, colour, enhanced hue, temperature.
    (
        cl::COLOR,
        &[0x01, 0x02, 0x04, 0x05, 0x08, 0x09, 0x41, 0x42, 0x4B, 0x4C],
    ),
    // Setpoint Raise/Lower.
    (cl::THERMOSTAT, &[0x00]),
];

/// Whether a command is sent only once when the radio took it: the device
/// may have done it, whatever became of its ACK or answer. The relative
/// ones ([`RELATIVE`]), and the manufacturers' own, of which the hub does
/// not know what they do.
pub(super) fn runs_once(purpose: &Purpose, req: &ApsRequest) -> bool {
    let command = match purpose {
        Purpose::Command(_) => true,
        #[cfg(feature = "advanced")]
        Purpose::Console { .. } => true,
        _ => false,
    };
    // Cluster specific; a manufacturer's code comes before the number.
    let Some(fc) = req
        .payload
        .first()
        .filter(|fc| command && **fc & 0x03 == 0x01)
    else {
        return false;
    };
    let relative = |cmd| {
        RELATIVE
            .iter()
            .any(|(c, cmds)| *c == req.cluster && cmds.contains(cmd))
    };
    fc & 0x04 != 0 || req.cluster >= 0xFC00 || req.payload.get(2).is_some_and(relative)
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
        let device = self.devices.get(dev_id);
        readdress(&mut req, device.and_then(Device::nwk));
        let lost = device.is_some_and(|d| d.ieee().is_some() && d.nwk().is_none());
        // Every number in use is as a full queue.
        let tracked = !matches!(purpose, Purpose::None | Purpose::App);
        let sent = if tracked && self.pending.contains_key(&(zdo, tsn)) {
            Err(CoordError::Busy)
        } else if lost {
            Err(CoordError::Other(
                "the device's address in this network is not known: it has to join".into(),
            ))
        } else {
            self.transport.submit(Request::Aps(req.clone()))
        };
        let rid = match sent {
            Ok(rid) => rid,
            Err(e) => {
                self.refused(control::Ended::Failed {
                    device: dev_id.to_string(),
                    purpose,
                    err: not_sent(if lost { "not_delivered" } else { "busy" }, &e),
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
    fn relative_and_manufacturer_commands_run_once() {
        let once = |purpose: Purpose, frame_type, cluster, mfr, cmd| {
            let req = ApsRequest {
                dst: ApsDst::Nwk(1),
                dst_ep: 1,
                src_ep: 1,
                profile: 0x0104,
                cluster,
                payload: ZclFrame::command(frame_type, 2, cmd, mfr, vec![2, 2]).encode(),
                options: TxOptions::default(),
            };
            runs_once(&purpose, &req)
        };
        let command =
            |cluster, cmd| once(Purpose::Command(1), FrameType::Cluster, cluster, None, cmd);
        for (cluster, cmds) in [
            (0x0006, &[0x02][..]),
            (0x0101, &[0x02]),
            (0x0008, &[0x01, 0x02, 0x05, 0x06]),
            (
                0x0300,
                &[0x01, 0x02, 0x04, 0x05, 0x08, 0x09, 0x41, 0x42, 0x4B, 0x4C],
            ),
            (0x0201, &[0x00]),
            (0xFC00, &[0x00]),
        ] {
            for cmd in cmds {
                assert!(command(cluster, *cmd), "{cluster:04x} {cmd:02x}");
            }
        }
        // Identify; Recall Scene; Off, On, On with Timed Off; Move to
        // Level, Stop; Move to Hue, Color, Color Temperature; Up, Down,
        // Stop, Go to; Lock, Unlock; Start Warning.
        for (cluster, cmds) in [
            (0x0003, &[0x00][..]),
            (0x0005, &[0x05]),
            (0x0006, &[0x00, 0x01, 0x42]),
            (0x0008, &[0x00, 0x03, 0x04, 0x07]),
            (0x0300, &[0x00, 0x06, 0x07, 0x0A, 0x47]),
            (0x0102, &[0x00, 0x01, 0x02, 0x05, 0x08]),
            (0x0101, &[0x00, 0x01]),
            (0x0502, &[0x00]),
        ] {
            for cmd in cmds {
                assert!(!command(cluster, *cmd), "{cluster:04x} {cmd:02x}");
            }
        }
        let mfr = Some(0x115F);
        assert!(once(Purpose::Command(1), FrameType::Cluster, 6, mfr, 0x00));
        // Write Attributes; a configure op.
        assert!(!once(Purpose::Command(1), FrameType::Global, 6, mfr, 0x02));
        assert!(!once(
            Purpose::Configure("x".into()),
            FrameType::Cluster,
            6,
            None,
            0x02
        ));
        #[cfg(feature = "advanced")]
        {
            let console = Purpose::Console {
                ticket: 1,
                cluster_answer: true,
            };
            assert!(once(console, FrameType::Cluster, 8, None, 0x02));
        }
    }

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
