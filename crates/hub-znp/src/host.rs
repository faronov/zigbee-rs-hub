//! The blocking MT host: one thread owns the UART, sends one SREQ at a
//! time (Z-Stack answers SREQs strictly in order, one outstanding at a
//! time), matches its SRSP by subsystem and command ID, and queues the
//! AREQs that arrive meanwhile for the caller ([`ZnpHost::poll`]).

use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

use crate::command::{Callback, Request, Response, Version};
use crate::frame::{Deframer, Frame, FrameType, subsystem as ss};
use crate::types::{Status, mt_caps};

/// The UART to the NCP.
pub trait Transport: Send {
    /// Writes every byte.
    fn write_all(&mut self, data: &[u8]) -> io::Result<()>;
    /// Waits up to `timeout` for at least one byte; `Ok(0)` on timeout.
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize>;

    /// Discards pending input (stale frames before a session). The
    /// default reads until the line has been quiet for 50 ms, at most 64
    /// reads.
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

    /// Resets the radio into its application by hardware: the board's RST
    /// line, or a USB-UART bridge's RTS on sticks wired for the TI ROM
    /// bootloader (RTS to RESET, DTR to the backdoor pin, which must stay
    /// released). `Ok(false)`: the transport has no such line.
    fn reset_radio(&mut self) -> io::Result<bool> {
        Ok(false)
    }

    /// Receive errors the driver counted (none by default).
    fn line_errors(&self) -> LineErrors {
        LineErrors::default()
    }
}

/// A type-erased transport ([`Transport`] for boxes).
pub type DynTransport = Box<dyn Transport>;

/// A boxed transport, e.g. `Box<dyn Transport>`: a build with more than
/// one kind of port (a UART, a remote radio's TCP link, the probe's port)
/// starts the host on boxed transports, so its code exists once.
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
    fn reset_radio(&mut self) -> io::Result<bool> {
        (**self).reset_radio()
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
        SystemClock {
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
    /// How long an SREQ waits for its SRSP (zigbee-herdsman: 6 s).
    pub sreq_timeout: Duration,
    /// SREQs that may take longer (`BDB_START_COMMISSIONING`,
    /// `ZDO_STARTUP_FROM_APP`: zigbee-herdsman waits 40 s).
    pub slow_sreq_timeout: Duration,
    /// How long one `SYS_PING` of [`ZnpHost::connect`] waits.
    pub ping_timeout: Duration,
    /// How long a soft reset waits for `SYS_RESET_IND`.
    pub reset_timeout: Duration,
    /// AREQs held for the caller at most; older ones are dropped and
    /// counted.
    pub callback_queue: usize,
}

impl Default for HostConfig {
    fn default() -> Self {
        HostConfig {
            sreq_timeout: Duration::from_secs(6),
            slow_sreq_timeout: Duration::from_secs(40),
            ping_timeout: Duration::from_millis(1000),
            reset_timeout: Duration::from_secs(10),
            callback_queue: 256,
        }
    }
}

/// A host failure.
#[derive(Debug)]
pub enum HostError {
    /// The UART failed.
    Io(io::Error),
    /// No SRSP in time.
    Timeout { subsystem: u8, id: u8 },
    /// The NCP does not know the request (`RPC_ERROR`, code 1: invalid
    /// subsystem, 2: invalid command ID, 3: invalid parameter, 4: invalid
    /// length).
    NotRecognized { subsystem: u8, id: u8, code: u8 },
    /// The SRSP could not be decoded.
    Malformed { subsystem: u8, id: u8, why: String },
    /// A request failed with this status.
    Status {
        subsystem: u8,
        id: u8,
        status: Status,
    },
    /// The NCP answered with something else than the request expects.
    Unexpected { subsystem: u8, id: u8, got: String },
    /// The request does not fit one frame.
    TooLarge,
    /// The NCP reset itself (an unprompted `SYS_RESET_IND`).
    NcpReset,
    /// No `SYS_PING` answer: no NCP, a bootloader, or another protocol.
    NoAnswer,
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostError::Io(e) => write!(f, "UART: {e}"),
            HostError::Timeout { subsystem, id } => {
                write!(f, "no response to MT {subsystem:02X}:{id:02X}")
            }
            HostError::NotRecognized {
                subsystem,
                id,
                code,
            } => write!(
                f,
                "MT {subsystem:02X}:{id:02X} not recognized by the NCP (RPC error {code})"
            ),
            HostError::Malformed { subsystem, id, why } => {
                write!(f, "MT {subsystem:02X}:{id:02X}: malformed response: {why}")
            }
            HostError::Status {
                subsystem,
                id,
                status,
            } => write!(f, "MT {subsystem:02X}:{id:02X}: {status:?}"),
            HostError::Unexpected { subsystem, id, got } => {
                write!(f, "MT {subsystem:02X}:{id:02X}: unexpected {got}")
            }
            HostError::TooLarge => f.write_str("request too large for one MT frame"),
            HostError::NcpReset => f.write_str("the NCP reset itself"),
            HostError::NoAnswer => f.write_str("no answer to SYS_PING"),
        }
    }
}

impl std::error::Error for HostError {}

impl From<io::Error> for HostError {
    fn from(e: io::Error) -> Self {
        HostError::Io(e)
    }
}

/// Host counters, since the host was made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostCounters {
    pub tx_frames: u32,
    pub rx_frames: u32,
    pub rx_bad_fcs: u32,
    pub rx_bad_header: u32,
    pub rx_skipped_bytes: u32,
    pub sreqs: u32,
    /// SREQs the NCP answered (an `RPC_ERROR` too).
    pub sreq_answers: u32,
    pub sreq_timeouts: u32,
    pub rpc_errors: u32,
    /// SRSPs that answered no outstanding SREQ (a late one).
    pub stray_srsps: u32,
    pub callbacks: u32,
    /// AREQs that could not be decoded.
    pub bad_callbacks: u32,
    /// AREQs dropped because the queue was full.
    pub dropped_callbacks: u32,
    pub resets: u32,
    /// `SYS_RESET_IND`s seen (the host's resets included).
    pub reset_inds: u32,
    pub line: LineErrors,
}

/// What [`ZnpHost::connect`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NcpHello {
    /// `SYS_PING` capabilities ([`mt_caps`]).
    pub capabilities: u16,
    pub version: Version,
    /// How the NCP was reached: 0 at once, 1 after a hardware reset, 2
    /// after the bootloader skip byte.
    pub attempt: u8,
}

impl NcpHello {
    /// Z-Stack 3 (the BDB subsystem is compiled in).
    pub fn zstack3(&self) -> bool {
        self.capabilities & mt_caps::APP_CNF != 0
    }
}

/// The bootloader skip byte of the CC253x serial bootloader (zigbee-
/// herdsman writes it when a CC2530/CC2531 does not answer `SYS_PING`);
/// harmless for an application that does not know it.
pub const SKIP_BOOTLOADER: u8 = 0xEF;

/// [`SKIP_BOOTLOADER`] 256 times, as zigpy-znp sends it: it also ends a
/// frame that another host's bytes left Z-Stack's MT receiver in (after an
/// SOF it takes up to 258 bytes as one frame before it looks for the next
/// SOF).
pub const SKIP_BOOTLOADER_RUN: [u8; 256] = [SKIP_BOOTLOADER; 256];

/// The blocking MT host.
pub struct ZnpHost<T: Transport, C: Clock> {
    transport: T,
    clock: C,
    cfg: HostConfig,
    deframer: Deframer,
    frames: Vec<Frame>,
    /// And when they came, by the host's clock.
    callbacks: VecDeque<(Callback, u32)>,
    counters: HostCounters,
    rx: Vec<u8>,
    /// Bytes of the last read.
    last_read: usize,
    /// An SREQ timed out: its SRSP may still come (a TCP bridge's buffers,
    /// a stalled connection) and would answer the next SREQ of the same
    /// command. Until a `SYS_PING` is answered, each SREQ is preceded by
    /// one ([`ZnpHost::call_with`]).
    resync: bool,
}

impl<T: Transport, C: Clock> ZnpHost<T, C> {
    pub fn new(transport: T, clock: C, cfg: HostConfig) -> Self {
        ZnpHost {
            transport,
            clock,
            cfg,
            deframer: Deframer::new(),
            frames: Vec::new(),
            callbacks: VecDeque::new(),
            counters: HostCounters::default(),
            rx: vec![0; 256],
            last_read: 0,
            resync: false,
        }
    }

    pub fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    /// Milliseconds since `at` (wraps after 49 days).
    pub fn since(&self, at: u32) -> u32 {
        (self.clock.now_ms() as u32).wrapping_sub(at)
    }

    pub fn config(&self) -> &HostConfig {
        &self.cfg
    }

    pub fn counters(&self) -> HostCounters {
        let d = self.deframer.stats();
        HostCounters {
            rx_bad_fcs: d.bad_fcs,
            rx_bad_header: d.bad_header,
            rx_skipped_bytes: d.skipped,
            line: self.transport.line_errors(),
            ..self.counters
        }
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// The next queued AREQ.
    pub fn poll(&mut self) -> Option<Callback> {
        self.poll_heard().map(|(c, _)| c)
    }

    /// The next queued AREQ, and when it was received ([`Self::since`]).
    pub fn poll_heard(&mut self) -> Option<(Callback, u32)> {
        self.callbacks.pop_front()
    }

    /// AREQs queued.
    pub fn queued(&self) -> usize {
        self.callbacks.len()
    }

    /// Drops queued AREQs and partial input.
    pub fn clear(&mut self) {
        self.callbacks.clear();
        self.deframer.clear();
        self.frames.clear();
    }

    fn write(&mut self, f: &Frame) -> Result<(), HostError> {
        let bytes = f.encode().ok_or(HostError::TooLarge)?;
        self.transport.write_all(&bytes)?;
        self.counters.tx_frames += 1;
        Ok(())
    }

    /// Reads for up to `timeout`; complete frames are handled: AREQs
    /// queued, SRSPs returned in order.
    fn read_frames(&mut self, timeout: Duration) -> Result<Vec<Frame>, HostError> {
        let n = match self.transport.read(&mut self.rx, timeout) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => 0,
            Err(e) => return Err(e.into()),
        };
        self.last_read = n;
        if n == 0 {
            return Ok(Vec::new());
        }
        let mut frames = std::mem::take(&mut self.frames);
        self.deframer.push(&self.rx[..n], &mut frames);
        let mut srsps = Vec::new();
        for f in frames.drain(..) {
            self.counters.rx_frames += 1;
            match f.ty {
                FrameType::Areq => self.on_areq(&f),
                FrameType::Srsp => srsps.push(f),
                _ => {}
            }
        }
        self.frames = frames;
        Ok(srsps)
    }

    fn on_areq(&mut self, f: &Frame) {
        match Callback::decode(f) {
            Ok(cb) => {
                self.counters.callbacks += 1;
                if matches!(cb, Callback::ResetInd { .. }) {
                    self.counters.reset_inds += 1;
                }
                if self.callbacks.len() >= self.cfg.callback_queue.max(1) {
                    self.callbacks.pop_front();
                    self.counters.dropped_callbacks += 1;
                }
                self.callbacks.push_back((cb, self.clock.now_ms() as u32));
            }
            Err(_) => self.counters.bad_callbacks += 1,
        }
    }

    /// Reads input for up to `timeout`, queuing AREQs; stray SRSPs are
    /// counted and dropped.
    pub fn pump(&mut self, timeout: Duration) -> Result<(), HostError> {
        let srsps = self.read_frames(timeout)?;
        self.counters.stray_srsps += srsps.len() as u32;
        Ok(())
    }

    /// Sends an AREQ (`SYS_RESET_REQ`).
    pub fn send(&mut self, req: &Request) -> Result<(), HostError> {
        self.write(&req.frame())
    }

    /// Sends SREQ `req` and waits for its SRSP. AREQs that come meanwhile
    /// are queued. An `RPC_ERROR` for the request is
    /// [`HostError::NotRecognized`]; a `SYS_RESET_IND` meanwhile is
    /// [`HostError::NcpReset`] (the NCP restarted: no SRSP will come).
    pub fn call(&mut self, req: &Request) -> Result<Response, HostError> {
        let slow = matches!(
            req,
            Request::BdbStartCommissioning { .. } | Request::StartupFromApp { .. }
        );
        let timeout = if slow {
            self.cfg.slow_sreq_timeout
        } else {
            self.cfg.sreq_timeout
        };
        self.call_with(req, timeout)
    }

    /// [`Self::call`] with its own timeout.
    ///
    /// After an SREQ timed out, a `SYS_PING` goes first: Z-Stack answers
    /// SREQs in order and the stream keeps it, so a late SRSP of the
    /// earlier request arrives before the ping's and is dropped as stray
    /// instead of answering this request. Without an answer to the ping
    /// the request is not sent ([`HostError::Timeout`]). The ping is the
    /// host's own: its answer is not counted as an SREQ answered (the
    /// watchdog's sign of a running stack), its timeout is.
    pub fn call_with(&mut self, req: &Request, timeout: Duration) -> Result<Response, HostError> {
        let ping = matches!(req, Request::Ping);
        if self.resync && !ping {
            let t = self.cfg.ping_timeout.min(timeout);
            let answered = self.counters.sreq_answers;
            let synced = self.exchange(&Request::Ping, t).is_ok();
            self.counters.sreq_answers = answered;
            if !synced {
                let (subsystem, id) = req.ids();
                return Err(HostError::Timeout { subsystem, id });
            }
            self.resync = false;
            self.drain_arrived()?;
        }
        let r = self.exchange(req, timeout);
        match &r {
            Err(HostError::Timeout { .. }) => self.resync = true,
            Ok(_) if ping => self.resync = false,
            _ => {}
        }
        r
    }

    /// What has arrived already, hardly waiting: AREQs queued, SRSPs
    /// dropped as stray (late answers after a resynchronising ping).
    fn drain_arrived(&mut self) -> Result<(), HostError> {
        for _ in 0..16 {
            self.pump(Duration::from_millis(1))?;
            if self.last_read == 0 {
                break;
            }
        }
        Ok(())
    }

    fn exchange(&mut self, req: &Request, timeout: Duration) -> Result<Response, HostError> {
        let (subsystem, id) = req.ids();
        self.write(&req.frame())?;
        self.counters.sreqs += 1;
        let deadline = self.now_ms() + timeout.as_millis() as u64;
        let resets = self.counters.reset_inds;
        loop {
            if self.counters.reset_inds != resets {
                return Err(HostError::NcpReset);
            }
            let now = self.now_ms();
            if now >= deadline {
                self.counters.sreq_timeouts += 1;
                return Err(HostError::Timeout { subsystem, id });
            }
            let left = Duration::from_millis((deadline - now).min(50));
            for f in self.read_frames(left)? {
                let mine = f.subsystem == subsystem && f.id == id;
                if f.subsystem == ss::RPC_ERROR {
                    if let Ok(Response::RpcError {
                        code,
                        req_subsystem,
                        req_id,
                    }) = Response::decode(&f)
                        && req_subsystem == subsystem
                        && req_id == id
                    {
                        self.counters.rpc_errors += 1;
                        self.counters.sreq_answers += 1;
                        return Err(HostError::NotRecognized {
                            subsystem,
                            id,
                            code,
                        });
                    }
                    self.counters.stray_srsps += 1;
                    continue;
                }
                if !mine {
                    self.counters.stray_srsps += 1;
                    continue;
                }
                self.counters.sreq_answers += 1;
                return Response::decode(&f).map_err(|e| HostError::Malformed {
                    subsystem,
                    id,
                    why: e.to_string(),
                });
            }
        }
    }

    /// [`Self::call`], then the response's status must be success.
    pub fn call_ok(&mut self, req: &Request) -> Result<Response, HostError> {
        let r = self.call(req)?;
        match r.status() {
            Some(s) if !s.is_success() => {
                let (subsystem, id) = req.ids();
                Err(HostError::Status {
                    subsystem,
                    id,
                    status: s,
                })
            }
            _ => Ok(r),
        }
    }

    /// Reads until a queued AREQ satisfies `pred` (removed and returned)
    /// or `timeout` passes; other AREQs stay queued.
    pub fn wait_for(
        &mut self,
        timeout: Duration,
        mut pred: impl FnMut(&Callback) -> bool,
    ) -> Result<Option<Callback>, HostError> {
        let deadline = self.now_ms() + timeout.as_millis() as u64;
        loop {
            if let Some(i) = self.callbacks.iter().position(|(c, _)| pred(c)) {
                return Ok(self.callbacks.remove(i).map(|(c, _)| c));
            }
            let now = self.now_ms();
            if now >= deadline {
                return Ok(None);
            }
            self.pump(Duration::from_millis((deadline - now).min(50)))?;
        }
    }

    /// A soft reset (`SYS_RESET_REQ`), and its `SYS_RESET_IND`. AREQs
    /// queued before it are dropped.
    pub fn reset(&mut self) -> Result<Callback, HostError> {
        self.clear();
        self.send(&Request::ResetReq { soft: true })?;
        self.counters.resets += 1;
        let ind = self.wait_for(self.cfg.reset_timeout, |c| {
            matches!(c, Callback::ResetInd { .. })
        })?;
        // Anything before the indication belongs to the old run, late
        // SRSPs included.
        self.callbacks.clear();
        self.resync = false;
        ind.ok_or(HostError::Timeout {
            subsystem: ss::SYS,
            id: crate::command::id::SYS_RESET_REQ,
        })
    }

    fn ping(&mut self) -> Result<Option<u16>, HostError> {
        match self.call_with(&Request::Ping, self.cfg.ping_timeout) {
            Ok(Response::Ping { capabilities }) => Ok(Some(capabilities)),
            // A boot indication (after a reset line or a power-up) while
            // pinging: ping again.
            Ok(_)
            | Err(HostError::Timeout { .. })
            | Err(HostError::Malformed { .. })
            | Err(HostError::NcpReset) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Finds the NCP: stale input discarded, then `SYS_PING`; when that
    /// is not answered, a hardware reset of the radio where the transport
    /// has one (a CC2652 stick whose bootloader line held it), then the
    /// CC253x bootloader skip bytes ([`SKIP_BOOTLOADER_RUN`]), each
    /// followed by pings (for up to 6 s after the reset, 3 s after the
    /// bytes; zigpy-znp and zigbee-herdsman probe the same ways). Then
    /// `SYS_VERSION`.
    pub fn connect(&mut self) -> Result<NcpHello, HostError> {
        self.transport.discard_input()?;
        self.clear();
        let mut caps = self.ping()?;
        let mut attempt = 0;
        if caps.is_none() && self.transport.reset_radio()? {
            attempt = 1;
            // A CC2652P stick (Koenkk 20250321) reports its boot 3.6 to
            // 4.4 s after the reset line is released (HIL).
            caps = self.ping_for(Duration::from_secs(6))?;
        }
        if caps.is_none() {
            attempt = 2;
            self.transport.write_all(&SKIP_BOOTLOADER_RUN)?;
            caps = self.ping_for(Duration::from_secs(3))?;
        }
        let capabilities = caps.ok_or(HostError::NoAnswer)?;
        let version = match self.call(&Request::Version)? {
            Response::Version(v) => v,
            other => {
                return Err(HostError::Unexpected {
                    subsystem: ss::SYS,
                    id: crate::command::id::SYS_VERSION,
                    got: format!("{other:?}"),
                });
            }
        };
        // A boot indication of the reset above is not a reset later.
        self.callbacks
            .retain(|(c, _)| !matches!(c, Callback::ResetInd { .. }));
        Ok(NcpHello {
            capabilities,
            version,
            attempt,
        })
    }

    fn ping_for(&mut self, total: Duration) -> Result<Option<u16>, HostError> {
        let deadline = self.now_ms() + total.as_millis() as u64;
        while self.now_ms() < deadline {
            if let Some(c) = self.ping()? {
                return Ok(Some(c));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Frame;

    /// Answers by script: the first `SYS_GET_EXTADDR` gets no SRSP in
    /// time; it comes late, just before the answer to the next SREQ, as
    /// out of a bridge's buffers.
    #[derive(Default)]
    struct Late {
        rx: VecDeque<u8>,
        asked: Vec<(u8, u8)>,
        late: bool,
    }

    fn srsp(req: &Request, rsp: &Response) -> Vec<u8> {
        let (ss, id) = req.ids();
        rsp.frame(ss, id).encode().unwrap()
    }

    impl Transport for Late {
        fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
            let mut frames = Vec::new();
            Deframer::new().push(data, &mut frames);
            for f in frames {
                let f: Frame = f;
                self.asked.push((f.subsystem, f.id));
                let ext = |b: u8| Response::ExtAddr { ieee: [b; 8] };
                if std::mem::take(&mut self.late) {
                    self.rx.extend(srsp(&Request::GetExtAddr, &ext(0xAA)));
                }
                match (Request::decode(&f).unwrap().unwrap(), self.asked.len()) {
                    (Request::GetExtAddr, 1) => self.late = true,
                    (Request::Ping, _) => {
                        let ping = Response::Ping {
                            capabilities: 0x07D9,
                        };
                        self.rx.extend(srsp(&Request::Ping, &ping));
                    }
                    (Request::GetExtAddr, _) => {
                        self.rx.extend(srsp(&Request::GetExtAddr, &ext(0xBB)))
                    }
                    (r, _) => panic!("{r:?}"),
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

    /// Another host's bytes (an `FE` and a LEN of 250) left Z-Stack's MT
    /// receiver inside a frame: pings are swallowed until the skip bytes
    /// end it.
    #[test]
    fn connect_ends_a_frame_another_host_left_open() {
        use crate::sim::{Sim, SimConfig};
        let (sim, mut t, clock) = Sim::new(SimConfig::default());
        t.reset_line = false;
        t.write_all(&[0xFE, 0xFA, 0x21, 0x01]).unwrap();
        let mut host = ZnpHost::new(t, clock, HostConfig::default());
        let hello = host.connect().unwrap();
        assert_eq!(
            (hello.attempt, hello.version.code_revision),
            (2, Some(20250321))
        );
        assert_eq!(sim.ncp(|n| n.resets()), 0);
    }

    #[test]
    fn a_late_srsp_does_not_answer_the_next_request() {
        let mut host = ZnpHost::new(
            Late::default(),
            SystemClock::default(),
            HostConfig::default(),
        );
        let short = Duration::from_millis(30);
        assert!(matches!(
            host.call_with(&Request::GetExtAddr, short),
            Err(HostError::Timeout { .. })
        ));
        assert_eq!(
            host.call(&Request::GetExtAddr).unwrap(),
            Response::ExtAddr { ieee: [0xBB; 8] }
        );
        assert_eq!(host.counters().stray_srsps, 1);
        assert_eq!(
            host.transport_mut().asked,
            [(1, 0x04), (1, 0x01), (1, 0x04)]
        );
        // In step again: no ping first.
        host.call(&Request::GetExtAddr).unwrap();
        assert_eq!(host.transport_mut().asked.len(), 4);
    }
}
