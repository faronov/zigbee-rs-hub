//! Control requests (GP requests, group membership, device removal, permit
//! join) and the outcomes of every request ([`Hub::on_outcome`]).
//!
//! A control request carries what follows its outcome ([`Then`]). An API
//! request that a control request decides gets an answer ticket: answered
//! at once when the outcome is known by the time the handler returns
//! ([`Hub::answer`]), otherwise later as [`HubEvent::Answer`], which the
//! API delivers as the deferred result of that request
//! ([`Hub::take_deferred`]).

use super::*;
#[cfg(feature = "green-power")]
use crate::gp::GpSinkSettings;
#[cfg(feature = "green-power")]
use crate::gp::bindings::RemoteWait;
#[cfg(feature = "green-power")]
use crate::gp::types::GpEvent;
use crate::transport::{CoordError, Outcome, Progress, Request, RequestId, Terminal};

/// Answer tickets, apart from command tickets (which count from 1).
const ANSWER_TICKETS: u64 = 1 << 63;

#[cfg(feature = "green-power")]
/// Remote GP answers kept until their request is accepted.
const MAX_EARLY: usize = 4;

/// A control request in flight.
pub(crate) struct Control {
    pub(crate) then: Then,
    /// The API answer it decides.
    answer: Option<AnswerTo>,
}

/// The end of a request, for what follows it ([`Hub::end_request`]).
pub(crate) enum Ended {
    /// A request refused or failed: what its purpose does next.
    Failed {
        device: String,
        purpose: Purpose,
        err: ApiError,
        now: Millis,
    },
    /// A control request's outcome.
    Control {
        control: Control,
        result: Result<(), CoordError>,
        now: Millis,
    },
}

/// An API answer that a control request decides.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AnswerTo {
    ticket: u64,
    /// The events when the request began: the answer goes before every
    /// event the request caused, as when the handler returned it.
    mark: usize,
    /// `Hub::drains` then: after a drain the mark no longer applies.
    drains: u64,
}

impl AnswerTo {
    /// Its ticket.
    pub(crate) fn ticket(self) -> u64 {
        self.ticket
    }
}

/// What follows the outcome of a control request.
pub(crate) enum Then {
    /// Nothing (device removal).
    Nothing,
    /// Hub endpoint group membership: `hub_error`, then the rest of the
    /// group request.
    Membership { group: u16, tail: GroupTail },
    /// A configure step (`group` op).
    Configure { device: String, key: String },
    /// `network/permit_join`, then the GP window for `gp` seconds.
    PermitJoin {
        gp: Option<u8>,
        at: Millis,
        /// Opened to install codes only (its refusals keep their meaning).
        codes_only: bool,
    },
    #[cfg(feature = "green-power")]
    /// The GP commissioning window opened.
    GpOpen {
        duration_s: u16,
        involve_proxies: bool,
        exit_on_first_pairing: bool,
        at: Millis,
    },
    #[cfg(feature = "green-power")]
    /// The GP commissioning window closed.
    GpClose,
    #[cfg(feature = "green-power")]
    /// GP sink settings written; then the window opens (its duration, proxies
    /// involved, exit on the first pairing).
    GpConfig(GpSinkSettings, Option<(u16, bool, bool)>),
    #[cfg(feature = "green-power")]
    /// A GPD's Sink Table entry removed, then this device.
    GpRemove(String),
    #[cfg(feature = "green-power")]
    /// A remote GP request, until the NCP accepts it with its ZCL TSN.
    GpRemote(Box<RemoteWait>),
}

/// The rest of a group request after the hub endpoint's membership.
pub(crate) enum GroupTail {
    /// Nothing (`groups_resync`).
    None,
    /// `groups/create`.
    Create,
    /// `groups/update`.
    Update,
    /// `groups/delete`.
    Delete,
}

/// The ZCL TSN of a remote GP answer.
#[cfg(feature = "green-power")]
fn remote_tsn(ev: &GpEvent) -> Option<u8> {
    match ev {
        GpEvent::RemoteStatus { zcl_tsn, .. }
        | GpEvent::RemoteSinkTable { zcl_tsn, .. }
        | GpEvent::RemoteTranslationTable { zcl_tsn, .. } => Some(*zcl_tsn),
        _ => None,
    }
}

impl<T: ZigbeeTransport> Hub<T> {
    /// The progress or the final outcome of request `id`, in the order the
    /// coordinator reports them.
    pub fn on_outcome(&mut self, id: RequestId, outcome: Outcome, now: Millis) {
        match outcome {
            #[cfg(feature = "green-power")]
            Outcome::Progress(Progress::Accepted { zcl_tsn }) => self.gp_accepted(id, zcl_tsn, now),
            #[cfg(not(feature = "green-power"))]
            Outcome::Progress(Progress::Accepted { .. }) => {}
            Outcome::Done(t) => match self.controls.remove(&id) {
                Some(c) => {
                    let r = match t {
                        Terminal::Delivered | Terminal::Sent | Terminal::Done(_) => Ok(()),
                        Terminal::NotDelivered(e) | Terminal::Refused(e) | Terminal::Unknown(e) => {
                            Err(e)
                        }
                        Terminal::Cancelled => Err(CoordError::Other("cancelled".into())),
                    };
                    self.finish(c, r, now);
                }
                None => self.aps_done(id, t, now),
            },
        }
    }

    /// `network/permit_join` on one router or all; `include_gp` then opens
    /// the GP commissioning window for as long, or closes it (0);
    /// `install_codes_only`: the trust center admits devices with an install
    /// code only.
    pub fn permit_join(
        &mut self,
        duration_s: u8,
        target: Option<u16>,
        include_gp: bool,
        install_codes_only: bool,
        now: Millis,
    ) -> Result<J, ApiError> {
        // Refused at once when the network is known not to come up by
        // itself; one still starting (no session yet, not started) goes to
        // the transport, which holds device traffic for the first
        // session's decision.
        if duration_s > 0
            && let Some(e) = self
                .transport
                .network_info()
                .and_then(|i| network_not_up(&i))
            && e.reason() != Some("starting")
        {
            return Err(e);
        }
        if duration_s > 0 {
            self.has_room()?;
        }
        let ticket = self.answer_ticket();
        let then = Then::PermitJoin {
            gp: include_gp.then_some(duration_s),
            at: now,
            codes_only: install_codes_only,
        };
        let req = Request::PermitJoin {
            duration_s,
            target,
            install_codes_only,
        };
        self.control(req, then, Some(ticket), now);
        self.answer(ticket)
    }

    /// `device_limit` when no new device fits.
    pub(crate) fn has_room(&self) -> Result<(), ApiError> {
        if !self.full() {
            return Ok(());
        }
        Err(ApiError::new(
            "device_limit",
            format!(
                "the hub holds its limit of {} devices (no PSRAM): remove a device before joining another",
                self.devices.len()
            ),
        ))
    }

    /// Submits a control request; a refusal ends it at once.
    pub(crate) fn control(
        &mut self,
        req: Request,
        then: Then,
        answer: Option<AnswerTo>,
        now: Millis,
    ) {
        match self.transport.submit(req) {
            Ok(id) => {
                self.controls.insert(id, Control { then, answer });
                while let Some((id, o)) = self.transport.completed() {
                    self.on_outcome(id, o, now);
                }
            }
            Err(e) => self.refused(Ended::Control {
                control: Control { then, answer },
                result: Err(e),
                now,
            }),
        }
    }

    /// The end of a request the transport refused: handled at once, or
    /// kept for [`Self::end_refused`] by a transport that defers them
    /// ([`ZigbeeTransport::DEFER_REFUSALS`]).
    pub(crate) fn refused(&mut self, e: Ended) {
        if T::DEFER_REFUSALS {
            self.refused.push_back(e);
        } else {
            self.end_request(e);
        }
    }

    /// Handles the ends of the requests the transport refused since the
    /// last call, and of those refused meanwhile
    /// ([`ZigbeeTransport::DEFER_REFUSALS`]: the app, after each input).
    pub fn end_refused(&mut self) {
        while let Some(e) = self.refused.pop_front() {
            self.end_request(e);
        }
    }

    /// A ticket for an API answer that a control request decides; taken
    /// before the request emits any event.
    pub(crate) fn answer_ticket(&mut self) -> AnswerTo {
        self.answers += 1;
        AnswerTo {
            ticket: ANSWER_TICKETS | self.answers,
            mark: self.events.len(),
            drains: self.drains,
        }
    }

    /// The API answer `a`: its result when the control request already
    /// ended, otherwise `null` and the ticket left for the API
    /// ([`Self::take_deferred`]).
    pub(crate) fn answer(&mut self, a: AnswerTo) -> Result<J, ApiError> {
        let i = self
            .events
            .iter()
            .position(|e| matches!(e, HubEvent::Answer { ticket, .. } if *ticket == a.ticket));
        match i.map(|i| self.events.remove(i)) {
            Some(HubEvent::Answer { result, .. }) => result,
            _ => {
                self.deferred = Some(a.ticket);
                Ok(J::Null)
            }
        }
    }

    /// The ticket whose [`HubEvent::Answer`] answers the request just
    /// handled (its return value is a placeholder).
    pub(crate) fn take_deferred(&mut self) -> Option<u64> {
        self.deferred.take()
    }

    /// A control request's outcome: what follows it, at once or after the
    /// end being handled ([`Self::end_request`]).
    fn finish(&mut self, c: Control, r: Result<(), CoordError>, now: Millis) {
        self.end_request(Ended::Control {
            control: c,
            result: r,
            now,
        });
    }

    /// Handles the end of a request at once or, while the end of another
    /// is handled, after it, in order, before the outermost one returns.
    ///
    /// What follows an end sends the next request (a configure op, an
    /// interview step, a group or GP request), which the transport may
    /// refuse at once too (no session, its queue full, the network not
    /// the records'): that end came back here nested, with the frames of
    /// the follow-up and of the send on the stack again, one level per
    /// refused request. A device's configure queue or its interview on a
    /// transport that refused everything went that deep, past the ESP32
    /// app thread's stack and into the heap below it. Queued here, a
    /// chain of refusals takes one level.
    pub(crate) fn end_request(&mut self, e: Ended) {
        if let Some(waiting) = self.ending.as_mut() {
            waiting.push_back(e);
            return;
        }
        self.ending = Some(Default::default());
        let mut next = Some(e);
        while let Some(e) = next {
            match e {
                Ended::Failed {
                    device,
                    purpose,
                    err,
                    now,
                } => self.purpose_failed(&device, &purpose, err, now),
                Ended::Control {
                    control,
                    result,
                    now,
                } => self.control_ended(control, result, now),
            }
            next = self.ending.as_mut().and_then(|w| w.pop_front());
        }
        self.ending = None;
    }

    #[inline(never)]
    fn control_ended(&mut self, c: Control, r: Result<(), CoordError>, now: Millis) {
        let Control { then, answer } = c;
        let start = self.events.len();
        let busy = |e: CoordError| ApiError::new("busy", e.to_string());
        let result = match then {
            Then::Nothing => None,
            Then::Membership { group, tail } => self.membership_done(group, tail, r.err(), now),
            Then::Configure { device, key } => {
                let full = r.as_ref().is_err_and(|e| {
                    matches!(
                        e.meaning(),
                        CoordError::Backend {
                            kind: hub_coord::Kind::TableFull,
                            ..
                        }
                    )
                });
                self.group_table_full |= full;
                let status = match (&r, full) {
                    (Ok(()), _) => "SUCCESS",
                    (_, true) => "TABLE_FULL",
                    _ => "FAILURE",
                };
                self.configure_done(&device, &key, r.is_ok(), status.into(), now);
                None
            }
            Then::PermitJoin { gp, at, codes_only } => match (r, gp) {
                // A window for install codes only: INVALID_STATE is "no
                // code waits" there.
                (Err(e), _) if codes_only => Some(Err(codes_only_error(e))),
                // The NCP found its network not up after all (the facts
                // checked before the request were older).
                (Err(e), _) if refused_not_up(&e) => Some(Err(self.not_up_now())),
                (Err(e), _) => Some(Err(busy(e))),
                #[cfg(feature = "green-power")]
                (Ok(()), Some(0)) => {
                    self.gp_close(answer, at);
                    None
                }
                #[cfg(feature = "green-power")]
                (Ok(()), Some(d)) => {
                    self.gp_open(u16::from(d), true, false, answer, at);
                    None
                }
                #[cfg(not(feature = "green-power"))]
                (Ok(()), Some(_)) => {
                    let _ = at;
                    Some(Ok(J::Null))
                }
                (Ok(()), None) => Some(Ok(J::Null)),
            },
            #[cfg(feature = "green-power")]
            Then::GpOpen {
                duration_s,
                involve_proxies,
                exit_on_first_pairing,
                at,
            } => Some(r.map_err(busy).map(|()| {
                self.gp_window_opened(duration_s, involve_proxies, exit_on_first_pairing, at);
                J::Null
            })),
            #[cfg(feature = "green-power")]
            Then::GpClose => Some(r.map_err(busy).map(|()| {
                self.gp_window_closed(1, now);
                J::Null
            })),
            #[cfg(feature = "green-power")]
            Then::GpConfig(s, open) => {
                self.gp_config_written(s, r.is_ok(), now);
                match (r, open) {
                    (Err(e), _) => Some(Err(busy(e))),
                    (Ok(()), None) => Some(Ok(J::Null)),
                    (Ok(()), Some((duration_s, proxies, exit))) => {
                        self.gp_open(duration_s, proxies, exit, answer, now);
                        None
                    }
                }
            }
            #[cfg(feature = "green-power")]
            Then::GpRemove(id) => Some(r.map_err(busy).map(|()| {
                self.forget_device(&id);
                J::Null
            })),
            #[cfg(feature = "green-power")]
            Then::GpRemote(w) => {
                // Ended without a TSN: no answer can be told from others.
                let why = r
                    .err()
                    .map_or("no answer to wait for".into(), |e| format!("not sent: {e}"));
                self.remote_lost(&w, &why, now);
                self.gp_early_gc();
                None
            }
        };
        if let (Some(a), Some(result)) = (answer, result) {
            // Before the events of the request, as when the handler returned
            // it; once those went out, before the events of what follows.
            let at = if a.drains == self.drains {
                a.mark
            } else {
                start
            };
            let at = at.min(self.events.len());
            let ticket = a.ticket;
            self.events.insert(at, HubEvent::Answer { ticket, result });
        }
    }
}

#[cfg(feature = "green-power")]
impl<T: ZigbeeTransport> Hub<T> {
    /// A remote GP request accepted: its wait is keyed by the ZCL TSN from
    /// now on, and answers that came first are handled.
    fn gp_accepted(&mut self, id: RequestId, zcl_tsn: Option<u8>, now: Millis) {
        if !matches!(self.controls.get(&id), Some(c) if matches!(c.then, Then::GpRemote(_))) {
            return;
        }
        let Some(Control {
            then: Then::GpRemote(w),
            ..
        }) = self.controls.remove(&id)
        else {
            return;
        };
        if zcl_tsn.is_none() {
            self.remote_lost(&w, "no answer to wait for", now);
        } else if let Some(t) = zcl_tsn {
            if let Some(old) = self.gp.remote.insert(t, *w) {
                self.remote_lost(&old, "it does not answer", now);
            }
            let (due, keep) = std::mem::take(&mut self.gp.early)
                .into_iter()
                .partition(|e| remote_tsn(e) == Some(t));
            self.gp.early = keep;
            for ev in due {
                self.on_gp_event(ev, now);
            }
        }
        self.gp_early_gc();
    }

    /// A remote GP answer that may belong to a request not accepted yet
    /// (its TSN unknown) is kept for it: `None`.
    pub(crate) fn gp_early(&mut self, ev: GpEvent) -> Option<GpEvent> {
        match remote_tsn(&ev) {
            Some(t) if !self.gp.remote.contains_key(&t) && self.gp_unaccepted() => {
                if self.gp.early.len() >= MAX_EARLY {
                    self.gp.early.pop_front();
                }
                self.gp.early.push_back(ev);
                None
            }
            _ => Some(ev),
        }
    }

    fn gp_unaccepted(&self) -> bool {
        self.controls
            .values()
            .any(|c| matches!(c.then, Then::GpRemote(_)))
    }

    fn gp_early_gc(&mut self) {
        if !self.gp_unaccepted() {
            self.gp.early.clear();
        }
    }
}

/// Why nothing can join the network `network/info` describes (`info`), with
/// what to do about it; `None`: the network is up, or nothing is known
/// against it. A radio that runs no Zigbee stack answers its own `fault`
/// (`ncp_layout_mismatch`); a network not up, `network_not_up` with the
/// `reason`: the session not ready or the network not started yet
/// (`starting`), a stored network the radio keeps off the air (`held`),
/// none formed (`no_network`), the hub's network gone from the radio
/// (`lost`), another radio or network (`mismatch`), else `not_up`.
#[inline(never)]
pub fn network_not_up(info: &J) -> Option<ApiError> {
    if let Some(f) = info.get("fault").filter(|f| f.is_object()) {
        let m = f["message"]
            .as_str()
            .unwrap_or("the radio runs no Zigbee stack");
        return Some(ApiError::new(why::LAYOUT_MISMATCH_CODE, m));
    }
    let state = info.get("state")?.as_str()?;
    if state == "up" {
        return None;
    }
    let ownership = info["ownership"].as_str().unwrap_or("");
    let i = if info["session"] != "ready" {
        why::STARTING
    } else if info.get("held").is_some_and(J::is_object) {
        why::HELD
    } else if state == "formed_down" && ownership == "owned" {
        why::STARTED
    } else {
        match ownership {
            "no_network" => why::NO_NETWORK,
            "lost" => why::LOST,
            "mismatch" => why::MISMATCH,
            _ => why::NOT_UP,
        }
    };
    Some(ApiError::new(why::NOT_UP_CODE, why::NOT_UP_ERRORS[i].0))
}

/// The `reason` and `hint` of the errors above (API 1.15), found by their
/// code and message ([`of`]).
pub mod why {
    use crate::hub::ErrorWhy;

    /// The code of a network that is not up.
    pub const NOT_UP_CODE: &str = "network_not_up";
    /// The code of a radio whose firmware does not fit its flash.
    pub const LAYOUT_MISMATCH_CODE: &str = "ncp_layout_mismatch";
    /// [`NOT_UP_ERRORS`]: no network formed.
    pub const NO_NETWORK: usize = 0;
    /// The hub's network is gone from the radio.
    pub const LOST: usize = 1;
    /// Another radio, or another network on it.
    pub const MISMATCH: usize = 2;
    /// A stored network the radio keeps off the air.
    pub const HELD: usize = 3;
    /// No session with the radio yet.
    pub const STARTING: usize = 4;
    /// The hub's network formed, not started yet.
    pub const STARTED: usize = 5;
    /// Not up, nothing more known.
    pub const NOT_UP: usize = 6;
    /// The radio refused as not up.
    pub const REFUSED: usize = 7;
    /// `network_not_up` messages with their reason and hint.
    pub static NOT_UP_ERRORS: [(&str, ErrorWhy); 8] = [
        (
            "there is no Zigbee network yet",
            ErrorWhy {
                reason: "no_network",
                hint: "create one: Create network on the Network card",
            },
        ),
        (
            "the radio has lost the hub's network",
            ErrorWhy {
                reason: "lost",
                hint: "restore it from a backup, or start a New network (Settings)",
            },
        ),
        (
            "the radio is not this hub's, or runs another network",
            ErrorWhy {
                reason: "mismatch",
                hint: "restore the hub's network onto it, start a New network (Settings), or switch back to the hub's radio",
            },
        ),
        (
            "the radio keeps a network this hub does not own off the air",
            ErrorWhy {
                reason: "held",
                hint: "Settings › Network: Adopt network, or New network",
            },
        ),
        (
            "the radio is not ready yet",
            ErrorWhy {
                reason: "starting",
                hint: "try again in a few seconds",
            },
        ),
        (
            "the network is starting",
            ErrorWhy {
                reason: "starting",
                hint: "try again in a few seconds",
            },
        ),
        (
            "the Zigbee network is not up",
            ErrorWhy {
                reason: "not_up",
                hint: "see Settings › Network",
            },
        ),
        (
            "the radio says the Zigbee network is not up",
            ErrorWhy {
                reason: "not_up",
                hint: "see Settings › Network",
            },
        ),
    ];
    /// A radio firmware built for a larger flash than the radio has.
    pub static LAYOUT_MISMATCH: ErrorWhy = ErrorWhy {
        reason: "ncp_layout_mismatch",
        hint: "install the radio image for its flash (Settings › Zigbee radio firmware, or the web flasher)",
    };

    /// The reason and hint of an error with `code` and `message`, when the
    /// engine names one.
    #[inline(never)]
    pub fn of(code: &str, message: &str) -> Option<&'static ErrorWhy> {
        match code {
            LAYOUT_MISMATCH_CODE => Some(&LAYOUT_MISMATCH),
            NOT_UP_CODE => NOT_UP_ERRORS
                .iter()
                .find(|(m, _)| *m == message)
                .map(|(_, w)| w),
            _ => None,
        }
    }
}

impl<T: ZigbeeTransport> Hub<T> {
    /// [`network_not_up`] now, else [`not_up`].
    #[inline(never)]
    fn not_up_now(&mut self) -> ApiError {
        self.transport
            .network_info()
            .and_then(|i| network_not_up(&i))
            .unwrap_or_else(not_up)
    }
}

/// [`network_not_up`] without facts about the network against it.
fn not_up() -> ApiError {
    ApiError::new(why::NOT_UP_CODE, why::NOT_UP_ERRORS[why::REFUSED].0)
}

/// The backend refused because its network is not up: an invalid state
/// (ZRHP `INVALID_STATE`, EmberZNet `NETWORK_DOWN`/`NOT_JOINED`, Z-Stack's
/// invalid request) or ZRHP `NOT_FORMED`.
fn refused_not_up(e: &CoordError) -> bool {
    match e.meaning() {
        CoordError::Backend {
            kind: hub_coord::Kind::InvalidState,
            ..
        } => true,
        CoordError::Backend { code, .. } => {
            code.backend == hub_coord::BackendKind::Zrhp && code.value == 0x0B
        }
        _ => false,
    }
}

/// The failure of a permit join open to install codes only: `unsupported`
/// (the coordinator has no such policy: ZRHP) and `invalid_value` (no
/// install code waits for its device) keep their meaning; anything else is
/// `busy`, as for every permit join.
fn codes_only_error(e: CoordError) -> ApiError {
    let code = match e.meaning() {
        CoordError::Unsupported => "unsupported",
        CoordError::Backend {
            kind: hub_coord::Kind::InvalidState,
            ..
        } => "invalid_value",
        _ => "busy",
    };
    ApiError::new(code, e.to_string())
}

#[cfg(test)]
mod tests {
    use super::network_not_up;
    use crate::json;

    #[test]
    fn network_not_up_names_the_reason() {
        let ready = |state: &str, ownership: &str| json!({"state": state, "session": "ready", "ownership": ownership});
        let reason = |i| {
            network_not_up(&i).map(|e| (e.code.clone(), e.reason().unwrap_or_default().to_string()))
        };
        let nu = |r: &str| Some(("network_not_up".to_string(), r.to_string()));
        assert_eq!(reason(ready("up", "owned")), None);
        assert_eq!(
            reason(json!({"pan_id": 1})),
            None,
            "nothing known against it"
        );
        assert_eq!(reason(ready("none", "no_network")), nu("no_network"));
        assert_eq!(reason(ready("none", "lost")), nu("lost"));
        assert_eq!(reason(ready("none", "mismatch")), nu("mismatch"));
        assert_eq!(reason(ready("formed_down", "owned")), nu("starting"));
        assert_eq!(reason(ready("none", "observed")), nu("not_up"));
        let mut held = ready("none", "unknown");
        held["held"] = json!({"reason": "foreign"});
        assert_eq!(reason(held), nu("held"));
        assert_eq!(
            reason(json!({"state": "none", "session": "resuming", "ownership": "unknown"})),
            nu("starting")
        );
        let fault = json!({"state": "none", "session": "ready", "ownership": "no_network",
            "fault": {"code": "ncp_layout_mismatch", "message": "m", "hint": "h"}});
        let e = network_not_up(&fault).unwrap();
        assert_eq!(
            (e.code.as_str(), e.message.as_str(), e.hint()),
            (
                "ncp_layout_mismatch",
                "m",
                Some(super::why::LAYOUT_MISMATCH.hint)
            )
        );
        // Serialized with them; any other error as before.
        let j = serde_json::to_value(&e).unwrap();
        assert_eq!(
            (&j["reason"], j["hint"].as_str()),
            (&json!("ncp_layout_mismatch"), e.hint())
        );
        let busy = serde_json::to_value(crate::hub::ApiError::new("busy", "x")).unwrap();
        assert_eq!(busy, json!({"code": "busy", "message": "x"}));
    }
}
