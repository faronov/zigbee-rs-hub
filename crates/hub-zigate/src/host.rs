//! The blocking ZiGate host: one thread owns the UART, sends one command
//! at a time, matches its outer `0x8000` status by the command's type and
//! its typed response by type and token (hub commands), transaction (key
//! export) or type alone (the stock diagnostics), and queues the events
//! that arrive meanwhile for the caller ([`ZigateHost::poll`]).
//!
//! The firmware answers commands strictly in order. After a command timed
//! out, its late answer could match the next command of the same type: the
//! next command is therefore preceded by a `HUB_NET_STATE` with a fresh
//! token, whose answer drains everything the firmware sent before it.

use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

use crate::frame::{Deframer, Frame, encode};
use crate::msg::{self, Status, ty};

/// The UART to the radio.
pub trait Transport: Send {
    /// Writes every byte.
    fn write_all(&mut self, data: &[u8]) -> io::Result<()>;
    /// Waits up to `timeout` for at least one byte; `Ok(0)` on timeout.
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize>;

    /// Discards pending input. The default reads until the line has been
    /// quiet for 50 ms, at most 64 reads.
    fn discard_input(&mut self) -> io::Result<()> {
        let mut buf = [0u8; 64];
        for _ in 0..64 {
            match self.read(&mut buf, Duration::from_millis(50)) {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Receive errors the driver counted (none by default).
    fn line_errors(&self) -> LineErrors {
        LineErrors::default()
    }
}

/// A type-erased transport.
pub type DynTransport = Box<dyn Transport>;

impl<T: Transport + ?Sized> Transport for Box<T> {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        (**self).write_all(data)
    }
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        (**self).read(buf, timeout)
    }
    fn discard_input(&mut self) -> io::Result<()> {
        (**self).discard_input()
    }
    fn line_errors(&self) -> LineErrors {
        (**self).line_errors()
    }
}

/// Receive errors of a UART driver, since it started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LineErrors {
    /// Bytes lost: receive FIFO overflows, driver buffer full.
    pub overruns: u32,
    /// Framing and parity errors.
    pub errors: u32,
}

/// Milliseconds since an arbitrary start.
pub trait Clock: Send {
    fn now_ms(&self) -> u64;
}

/// [`Clock`] over [`Instant`].
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    start: Instant,
}

impl Default for SystemClock {
    fn default() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
}

/// Host parameters.
#[derive(Debug, Clone)]
pub struct HostConfig {
    /// How long a command waits for its status and response. The firmware
    /// answers locally, within milliseconds.
    pub command_timeout: Duration,
    /// How long the resynchronising `HUB_NET_STATE` after a timeout waits.
    pub resync_timeout: Duration,
    /// Events held for the caller at most; older ones are dropped and
    /// counted.
    pub event_queue: usize,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            command_timeout: Duration::from_secs(3),
            resync_timeout: Duration::from_millis(1000),
            event_queue: 256,
        }
    }
}

/// A host failure.
#[derive(Debug)]
pub enum HostError {
    /// The UART failed.
    Io(io::Error),
    /// No status or response in time.
    Timeout { ty: u16 },
    /// The outer `0x8000` status was not success.
    Status { ty: u16, status: u8 },
    /// The response could not be decoded.
    Malformed { ty: u16, why: String },
    /// The command does not fit one frame.
    TooLarge,
    /// The radio restarted while the command waited.
    NcpReset,
    /// A guarded command ([`ZigateHost::call_unchanged`]) was not sent: a
    /// network or restart report arrived, or the link connected again,
    /// since the caller's last look.
    Changed,
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "UART: {e}"),
            Self::Timeout { ty } => write!(f, "no answer to ZiGate command 0x{ty:04X}"),
            Self::Status { ty, status } => write!(
                f,
                "ZiGate command 0x{ty:04X}: status {status} ({})",
                status_text(*status)
            ),
            Self::Malformed { ty, why } => {
                write!(f, "ZiGate command 0x{ty:04X}: malformed response: {why}")
            }
            Self::TooLarge => f.write_str("command too large for one ZiGate frame"),
            Self::NcpReset => f.write_str("the radio restarted"),
            Self::Changed => f.write_str(
                "the radio reported a change, or its link connected again, before the command went out: not sent",
            ),
        }
    }
}

impl std::error::Error for HostError {}

impl From<io::Error> for HostError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// The meaning of an outer `0x8000` status.
pub fn status_text(s: u8) -> &'static str {
    match s {
        msg::status::SUCCESS => "success",
        msg::status::INCORRECT_PARAMETERS => "incorrect parameters",
        msg::status::UNHANDLED_COMMAND => "unhandled command",
        msg::status::BUSY => "busy",
        msg::status::STACK_ALREADY_STARTED => "stack already started",
        _ => "stack status",
    }
}

/// Host counters, since the host was made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostCounters {
    pub tx_frames: u32,
    pub rx_frames: u32,
    pub rx_bad_checksum: u32,
    pub rx_bad_length: u32,
    pub rx_malformed: u32,
    pub rx_skipped_bytes: u32,
    pub commands: u32,
    /// Commands the radio answered (an error status too).
    pub answers: u32,
    pub timeouts: u32,
    /// Statuses and responses that answered no outstanding command.
    pub stray: u32,
    pub events: u32,
    /// Events dropped because the queue was full.
    pub dropped_events: u32,
    /// Restart frames seen (`0x8006`, `0x8007`, `0x8D3F`).
    pub restarts: u32,
    pub line: LineErrors,
}

/// How a typed response names its command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// By its type only (stock and diagnostic responses).
    None,
    /// The hub ABI's token (bytes 1–2).
    Token(u16),
    /// The key export's transaction (bytes 2–5).
    Txn(u32),
}

/// The typed response a command expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Expect {
    pub ty: u16,
    pub key: Key,
}

impl Expect {
    fn matches(&self, f: &Frame) -> bool {
        f.ty == self.ty
            && match self.key {
                Key::None => true,
                Key::Token(t) => f.data.get(1..3) == Some(&t.to_be_bytes()[..]),
                Key::Txn(t) => f.data.get(2..6) == Some(&t.to_be_bytes()[..]),
            }
    }
}

/// A command's answer.
#[derive(Debug, Clone)]
pub struct Answer {
    /// Its outer status (a success the response implied when the status
    /// frame was lost).
    pub status: Status,
    /// Its typed response, when it expects one.
    pub rsp: Option<Frame>,
}

/// Frames that are news to the caller (queued for [`ZigateHost::poll`]);
/// anything else that answers no command is stray.
pub fn is_event(t: u16) -> bool {
    matches!(
        t,
        ty::HUB_APS_IND
            | ty::HUB_READY
            | ty::RESTART_FACTORY_NEW
            | ty::RESTART_NOT_FACTORY_NEW
            | ty::DEVICE_ANNOUNCE
            | ty::LEAVE_INDICATION
            | ty::NETWORK_JOINED_FORMED
            | ty::APS_DATA_ACK
            | ty::APS_DATA_CONFIRM
            | ty::APS_DATA_CONFIRM_FAILED
            | ty::MGMT_NWK_UPDATE_RSP
            | ty::DATA_INDICATION
    )
}

/// A frame the firmware sends at every boot.
pub fn is_restart(t: u16) -> bool {
    matches!(
        t,
        ty::RESTART_FACTORY_NEW | ty::RESTART_NOT_FACTORY_NEW | ty::HUB_READY
    )
}

/// Every frame at log level trace (the backend's builds): the HIL's view
/// of the line. The key export's responses are not shown.
#[cfg(feature = "coord")]
fn trace_frame(dir: &str, t: u16, data: &[u8]) {
    if !log::log_enabled!(log::Level::Trace) {
        return;
    }
    if matches!(
        t,
        ty::OCB_SECRET_CORE_RSP | ty::OCB_LINK_KEY_RSP | ty::HUB_LINK_KEY
    ) {
        // The prefix (versions, transaction, status) holds no key.
        let n = if t == ty::HUB_LINK_KEY { 4 } else { 7 };
        let hex: String = data.iter().take(n).map(|b| format!("{b:02x}")).collect();
        return log::trace!(
            "zigate {dir} {t:04X} {hex}… ({} bytes, keys not shown)",
            data.len()
        );
    }
    let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
    log::trace!("zigate {dir} {t:04X} {hex}");
}

#[cfg(not(feature = "coord"))]
fn trace_frame(_: &str, _: u16, _: &[u8]) {}

/// The blocking ZiGate host.
pub struct ZigateHost<T: Transport, C: Clock> {
    transport: T,
    clock: C,
    cfg: HostConfig,
    deframer: Deframer,
    /// Frames read, not looked at yet.
    inbox: VecDeque<Frame>,
    events: VecDeque<Frame>,
    extended: Option<u8>,
    counters: HostCounters,
    rx: Vec<u8>,
    token: u16,
    resync: bool,
}

impl<T: Transport, C: Clock> ZigateHost<T, C> {
    pub fn new(transport: T, clock: C, cfg: HostConfig) -> Self {
        Self {
            transport,
            clock,
            cfg,
            deframer: Deframer::new(true),
            inbox: VecDeque::new(),
            events: VecDeque::new(),
            extended: None,
            counters: HostCounters::default(),
            rx: vec![0; 512],
            token: 0,
            resync: false,
        }
    }

    pub fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    pub fn config(&self) -> &HostConfig {
        &self.cfg
    }

    pub fn counters(&self) -> HostCounters {
        let d = self.deframer.stats();
        HostCounters {
            rx_bad_checksum: d.bad_checksum,
            rx_bad_length: d.bad_length,
            rx_malformed: d.malformed,
            rx_skipped_bytes: d.skipped,
            line: self.transport.line_errors(),
            ..self.counters
        }
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// The next token of a hub command (never 0).
    pub fn token(&mut self) -> u16 {
        self.token = self.token.wrapping_add(1).max(1);
        self.token
    }

    /// The next queued event.
    pub fn poll(&mut self) -> Option<Frame> {
        self.events.pop_front()
    }

    /// Keeps only the queued events `keep` accepts.
    pub fn retain_events(&mut self, keep: impl FnMut(&Frame) -> bool) {
        self.events.retain(keep);
    }

    /// Events queued.
    pub fn queued(&self) -> usize {
        self.events.len()
    }

    /// Drops queued events, frames and partial input.
    pub fn clear(&mut self) {
        self.events.clear();
        self.inbox.clear();
        self.deframer.clear();
        self.resync = false;
    }

    /// Discards the radio's pending input, then [`Self::clear`].
    pub fn discard(&mut self) -> Result<(), HostError> {
        self.transport.discard_input()?;
        self.clear();
        Ok(())
    }

    /// Sends a command without waiting for anything (`RESET`, `ERASE`).
    pub fn send(&mut self, t: u16, data: &[u8]) -> Result<(), HostError> {
        trace_frame("tx", t, data);
        let bytes = encode(t, data).ok_or(HostError::TooLarge)?;
        self.transport.write_all(&bytes)?;
        self.counters.tx_frames += 1;
        Ok(())
    }

    fn read(&mut self, timeout: Duration) -> Result<usize, HostError> {
        let n = match self.transport.read(&mut self.rx, timeout) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => 0,
            Err(e) => return Err(e.into()),
        };
        if n > 0 {
            let mut frames = Vec::new();
            self.deframer.push(&self.rx[..n], &mut frames);
            for f in &frames {
                trace_frame("rx", f.ty, &f.data);
            }
            self.counters.rx_frames += frames.len() as u32;
            self.inbox.extend(frames);
        }
        Ok(n)
    }

    /// The ZPS extended status that came since the last look
    /// ([`ty::EXTENDED_STATUS`]): it comes just before the refusal of the
    /// request it is about.
    pub fn take_extended(&mut self) -> Option<u8> {
        self.extended.take()
    }

    /// An unrequested frame: queued when it is news, else counted.
    fn route(&mut self, f: Frame) {
        if is_restart(f.ty) {
            self.counters.restarts += 1;
        }
        if f.ty == ty::EXTENDED_STATUS {
            self.extended = f.data.first().copied();
            return;
        }
        if !is_event(f.ty) {
            if matches!(f.ty >> 8, 0x80 | 0x8D) {
                self.counters.stray += 1;
            }
            return;
        }
        self.counters.events += 1;
        if self.events.len() >= self.cfg.event_queue.max(1) {
            self.events.pop_front();
            self.counters.dropped_events += 1;
        }
        self.events.push_back(f);
    }

    /// Reads input for up to `timeout`, queuing events.
    pub fn pump(&mut self, timeout: Duration) -> Result<(), HostError> {
        if self.inbox.is_empty() {
            self.read(timeout)?;
        }
        while let Some(f) = self.inbox.pop_front() {
            self.route(f);
        }
        Ok(())
    }

    /// What has arrived already, hardly waiting.
    pub fn drain_arrived(&mut self) -> Result<(), HostError> {
        for _ in 0..16 {
            if self.read(Duration::from_millis(1))? == 0 {
                break;
            }
        }
        self.pump(Duration::ZERO)
    }

    /// Reads until a queued event satisfies `pred` (removed and returned)
    /// or `timeout` passes; other events stay queued.
    pub fn wait_for(
        &mut self,
        timeout: Duration,
        mut pred: impl FnMut(&Frame) -> bool,
    ) -> Result<Option<Frame>, HostError> {
        let deadline = self.now_ms() + timeout.as_millis() as u64;
        loop {
            if let Some(i) = self.events.iter().position(&mut pred) {
                return Ok(self.events.remove(i));
            }
            let now = self.now_ms();
            if now >= deadline {
                return Ok(None);
            }
            self.pump(Duration::from_millis((deadline - now).min(50)))?;
        }
    }

    /// Sends command `t` and waits for its status and, with `expect`, its
    /// typed response, at most [`HostConfig::command_timeout`].
    pub fn call(
        &mut self,
        t: u16,
        data: &[u8],
        expect: Option<Expect>,
    ) -> Result<Answer, HostError> {
        let timeout = self.cfg.command_timeout;
        self.call_with(t, data, expect, timeout)
    }

    /// [`Self::call`] with its own timeout.
    pub fn call_with(
        &mut self,
        t: u16,
        data: &[u8],
        expect: Option<Expect>,
        timeout: Duration,
    ) -> Result<Answer, HostError> {
        if self.resync {
            let tok = self.token();
            let rs = self.exchange(
                ty::HUB_NET_STATE,
                &msg::hub_request(tok),
                Some(Expect {
                    ty: ty::HUB_NET_STATE_RSP,
                    key: Key::Token(tok),
                }),
                self.cfg.resync_timeout.min(timeout),
                false,
                None,
            );
            match rs {
                // A stock image answers it unhandled: in step all the same.
                Ok(_) | Err(HostError::Status { .. }) => self.resync = false,
                Err(HostError::Timeout { .. }) => return Err(HostError::Timeout { ty: t }),
                Err(e) => return Err(e),
            }
        }
        let r = self.exchange(t, data, expect, timeout, true, None);
        if matches!(r, Err(HostError::Timeout { .. })) {
            self.resync = true;
        }
        r
    }

    /// [`Self::call`] bound to what the caller last saw: the frames that
    /// arrived meanwhile are queued as events first, and a network or
    /// restart report among the queued events, a pending resync, or
    /// `still()` false (the link connected again: maybe another radio)
    /// refuses with [`HostError::Changed`], nothing written. The check and
    /// the write follow each other with no read in between.
    pub fn call_unchanged(
        &mut self,
        t: u16,
        data: &[u8],
        expect: Option<Expect>,
        still: &mut dyn FnMut() -> bool,
    ) -> Result<Answer, HostError> {
        if self.resync {
            return Err(HostError::Changed);
        }
        let timeout = self.cfg.command_timeout;
        let r = self.exchange(t, data, expect, timeout, true, Some(still));
        if matches!(r, Err(HostError::Timeout { .. })) {
            self.resync = true;
        }
        r
    }

    /// Whether a queued event changes the network or the session.
    fn state_event_queued(&self) -> bool {
        self.events.iter().any(|f| {
            matches!(
                f.ty,
                ty::NETWORK_JOINED_FORMED
                    | ty::HUB_READY
                    | ty::RESTART_FACTORY_NEW
                    | ty::RESTART_NOT_FACTORY_NEW
            )
        })
    }

    fn exchange(
        &mut self,
        t: u16,
        data: &[u8],
        expect: Option<Expect>,
        timeout: Duration,
        count: bool,
        guard: Option<&mut dyn FnMut() -> bool>,
    ) -> Result<Answer, HostError> {
        trace_frame("tx", t, data);
        let bytes = encode(t, data).ok_or(HostError::TooLarge)?;
        // Frames already read are older than the command.
        self.pump(Duration::ZERO)?;
        if let Some(still) = guard
            && (self.state_event_queued() || !still())
        {
            return Err(HostError::Changed);
        }
        self.transport.write_all(&bytes)?;
        self.counters.tx_frames += 1;
        if count {
            self.counters.commands += 1;
        }
        let deadline = self.now_ms() + timeout.as_millis() as u64;
        let mut status: Option<Status> = None;
        loop {
            while let Some(f) = self.inbox.pop_front() {
                if f.ty == ty::STATUS {
                    match Status::decode(&f.data) {
                        Ok(s) if s.ty == t && status.is_none() => {
                            if count {
                                self.counters.answers += 1;
                            }
                            if s.status != msg::status::SUCCESS {
                                return Err(HostError::Status {
                                    ty: t,
                                    status: s.status,
                                });
                            }
                            if expect.is_none() {
                                return Ok(Answer {
                                    status: s,
                                    rsp: None,
                                });
                            }
                            status = Some(s);
                        }
                        _ => self.counters.stray += 1,
                    }
                    continue;
                }
                if let Some(e) = expect
                    && e.matches(&f)
                {
                    if status.is_none() && count {
                        self.counters.answers += 1;
                    }
                    let status = status.unwrap_or(Status {
                        status: msg::status::SUCCESS,
                        seq: 0,
                        ty: t,
                    });
                    return Ok(Answer {
                        status,
                        rsp: Some(f),
                    });
                }
                let restart = is_restart(f.ty);
                self.route(f);
                if restart {
                    return Err(HostError::NcpReset);
                }
            }
            let now = self.now_ms();
            if now >= deadline {
                if count {
                    self.counters.timeouts += 1;
                }
                return Err(HostError::Timeout { ty: t });
            }
            self.read(Duration::from_millis((deadline - now).min(50)))?;
        }
    }

    /// A hub command with its token; the typed response's payload.
    pub fn hub_call(
        &mut self,
        t: u16,
        build: impl FnOnce(u16) -> Vec<u8>,
    ) -> Result<Vec<u8>, HostError> {
        let tok = self.token();
        let data = build(tok);
        let a = self.call(
            t,
            &data,
            Some(Expect {
                ty: t | 0x8000,
                key: Key::Token(tok),
            }),
        )?;
        Ok(a.rsp.map(|f| f.data).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::encode_with_lqi;

    /// Answers by script: the first `HUB_NET_STATE` gets its answer late,
    /// just before the answer to the next command.
    #[derive(Default)]
    struct Late {
        rx: VecDeque<u8>,
        asked: Vec<u16>,
        late: Option<Vec<u8>>,
    }

    fn net_state(token: u16, channel: u8) -> Vec<u8> {
        let mut b = encode_with_lqi(
            ty::STATUS,
            &Status {
                status: 0,
                seq: 0,
                ty: ty::HUB_NET_STATE,
            }
            .encode(),
            0,
        )
        .unwrap();
        let s = msg::HubNetState {
            token,
            channel,
            ..Default::default()
        };
        b.extend(encode_with_lqi(ty::HUB_NET_STATE_RSP, &s.encode(), 0).unwrap());
        b
    }

    impl Transport for Late {
        fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
            let mut frames = Vec::new();
            Deframer::new(false).push(data, &mut frames);
            for f in frames {
                self.asked.push(f.ty);
                if let Some(late) = self.late.take() {
                    self.rx.extend(late);
                }
                let token = u16::from_be_bytes([f.data[1], f.data[2]]);
                if self.asked.len() == 1 {
                    self.late = Some(net_state(token, 11));
                } else {
                    self.rx.extend(net_state(token, 20));
                }
            }
            Ok(())
        }

        fn read(&mut self, buf: &mut [u8], _: Duration) -> io::Result<usize> {
            let n = buf.len().min(self.rx.len());
            for (d, s) in buf.iter_mut().zip(self.rx.drain(..n)) {
                *d = s;
            }
            Ok(n)
        }
    }

    #[test]
    fn a_late_answer_does_not_answer_the_next_command() {
        let mut host = ZigateHost::new(
            Late::default(),
            SystemClock::default(),
            HostConfig {
                command_timeout: Duration::from_millis(30),
                ..HostConfig::default()
            },
        );
        let call = |h: &mut ZigateHost<Late, SystemClock>| {
            h.hub_call(ty::HUB_NET_STATE, msg::hub_request)
                .map(|d| msg::HubNetState::decode(&d).unwrap().channel)
        };
        assert!(matches!(call(&mut host), Err(HostError::Timeout { .. })));
        assert_eq!(call(&mut host).unwrap(), 20);
        // The late answer and the resync's status: stray, never matched.
        assert!(host.counters().stray >= 1);
        assert_eq!(host.transport_mut().asked.len(), 3, "a resync went first");
        call(&mut host).unwrap();
        assert_eq!(host.transport_mut().asked.len(), 4, "in step again");
    }

    /// A guarded command ([`ZigateHost::call_unchanged`]) is not written
    /// when a network report came after the caller's last look (queued by
    /// the command's own read), nor when the link connected again; with
    /// neither it goes out.
    #[test]
    fn a_guarded_command_is_not_sent_after_a_network_report() {
        #[derive(Default)]
        struct Rec {
            rx: VecDeque<u8>,
            wrote: Vec<u16>,
        }
        impl Transport for Rec {
            fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
                let mut frames = Vec::new();
                Deframer::new(false).push(data, &mut frames);
                for f in frames {
                    self.wrote.push(f.ty);
                    let st = Status {
                        status: 0,
                        seq: 0,
                        ty: f.ty,
                    };
                    self.rx
                        .extend(encode_with_lqi(ty::STATUS, &st.encode(), 0).unwrap());
                }
                Ok(())
            }
            fn read(&mut self, buf: &mut [u8], _: Duration) -> io::Result<usize> {
                let n = buf.len().min(self.rx.len());
                for (d, s) in buf.iter_mut().zip(self.rx.drain(..n)) {
                    *d = s;
                }
                Ok(n)
            }
        }
        let mut host = ZigateHost::new(
            Rec::default(),
            SystemClock::default(),
            HostConfig::default(),
        );
        host.transport_mut().rx.extend(
            encode_with_lqi(
                ty::NETWORK_JOINED_FORMED,
                &[4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 15],
                0,
            )
            .unwrap(),
        );
        let erase = |h: &mut ZigateHost<Rec, SystemClock>, still: bool| {
            h.call_unchanged(ty::ERASE_PERSISTENT_DATA, &[], None, &mut || still)
        };
        assert!(matches!(erase(&mut host, true), Err(HostError::Changed)));
        assert!(
            host.transport_mut().wrote.is_empty(),
            "written after the report"
        );
        while host.poll().is_some() {}
        assert!(matches!(erase(&mut host, false), Err(HostError::Changed)));
        assert!(
            host.transport_mut().wrote.is_empty(),
            "written after a reconnect"
        );
        erase(&mut host, true).unwrap();
        assert_eq!(host.transport_mut().wrote, [ty::ERASE_PERSISTENT_DATA]);
    }

    #[test]
    fn a_restart_while_waiting_ends_the_command() {
        struct Boot(VecDeque<u8>);
        impl Transport for Boot {
            fn write_all(&mut self, _: &[u8]) -> io::Result<()> {
                let r = msg::Ready {
                    abi: (1, 0),
                    boot_nonce: 5,
                    reset_reason: 0,
                    node_state: 0,
                };
                self.0
                    .extend(encode_with_lqi(ty::HUB_READY, &r.encode(), 0).unwrap());
                Ok(())
            }
            fn read(&mut self, buf: &mut [u8], _: Duration) -> io::Result<usize> {
                let n = buf.len().min(self.0.len());
                for (d, s) in buf.iter_mut().zip(self.0.drain(..n)) {
                    *d = s;
                }
                Ok(n)
            }
        }
        let mut host = ZigateHost::new(
            Boot(VecDeque::new()),
            SystemClock::default(),
            HostConfig::default(),
        );
        let r = host.call(ty::GROUP_OP, &[1], None);
        assert!(matches!(r, Err(HostError::NcpReset)), "{r:?}");
        assert_eq!(host.poll().map(|f| f.ty), Some(ty::HUB_READY));
        assert_eq!(host.counters().restarts, 1);
    }
}
