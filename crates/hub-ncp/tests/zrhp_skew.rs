//! ZRHP version skew: this crate's host core and coordinator backend against
//! the zigbee-rs NCP of every pinned revision (`tools/zrhp-skew/README.md`).
//!
//! Each NCP is a process: the revision's own NCP code (link, dispatcher,
//! coordinator port, Trust Center) on a mock MAC, built by
//! `tools/zrhp-skew/build-ncps.py`, with a scripted router that joins once
//! the host opens joining and then hands on Route Records. The scenarios
//! check what the hub's engine would see (`hub_coord` events and terminals)
//! and what crossed the link, per negotiated capability rather than per
//! version: the pins say which capabilities each revision must negotiate.
//!
//! ```text
//! tools/zrhp-skew/build-ncps.py
//! ZRHP_SKEW_NCPS=target/zrhp-skew/ncps.json cargo test -p hub-ncp --test zrhp_skew -- --ignored --nocapture
//! ```
//!
//! Writes a report (`ZRHP_SKEW_REPORT`, default next to the NCP list) that
//! `tools/zrhp-skew/report.py` renders, and fails if any scenario failed.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hub_coord::{
    ApsDst, ApsRequest, BackendConfig, CoordEvent, Coordinator, EndpointConfig, EventQueue,
    NetworkAdmin, Request, RequestId, SessionEvent, Terminal, TxOptions,
};
use hub_ncp::coord::{ZrhpAdmin, ZrhpCoordinator};
use hub_ncp::store::{Flash, MemFlash, Store};
use hub_ncp::transport::{Line, PortRx, PortTx};
use hub_ncp::zrhp::msg::ids;
use hub_ncp::{FormRequest, Hub, HubConfig, Ownership, Rng, SessionState};
use serde_json::{Value, json};

/// NCP capability bits of the ZRHP spec (8.8) the pins name; newer than the
/// hub's `zigbee-zrhp` in places.
const CAPS: [(&str, u64); 3] = [
    ("child_poll_events", 1 << 25),
    ("route_record_events", 1 << 26),
    ("install_keys", 1 << 27),
];
/// `host_caps` opt-ins: `EVT_CHILD_POLL` (bit4), `EVT_ROUTE_RECORD` (bit5).
const HOST_CHILD_POLLS: u64 = 1 << 4;
const HOST_ROUTE_RECORDS: u64 = 1 << 5;
const NCP_CHILD_POLLS: u64 = 1 << 25;
const NCP_ROUTE_RECORDS: u64 = 1 << 26;
const NCP_INSTALL_KEYS: u64 = 1 << 27;
/// The NCP's counters (`DIAG_GET_COUNTERS`, group N in mask bit N - 1):
/// `route_record_events` (NCP, 0x07xx) and the concentrator's accepted
/// Route Records (NWK, 0x03xx).
const COUNTER_RR_EVENTS: u16 = 0x070B;
const COUNTER_RR_ACCEPTED: u16 = 0x0308;
const GROUP_NWK: u8 = 1 << 2;
const GROUP_NCP: u8 = 1 << 6;
/// The scripted end device whose path the Route Records carry
/// (tools/zrhp-skew/ncp: `ED`, `R2`), and how many it sends.
const ED: u16 = 0x6A2E;
const R2: u16 = 0x5D11;
const ROUTE_RECORDS: u32 = 12;

const T: Duration = Duration::from_secs(30);
/// Longer than the backend's own APS confirm timeout (60 s).
const TERMINAL: Duration = Duration::from_secs(90);

type Outcome = Result<String, String>;

macro_rules! ensure {
    ($cond:expr, $($why:tt)+) => {
        if !$cond {
            return Err(format!($($why)+));
        }
    };
}

// ── The NCP process ────────────────────────────────────────────────────

struct Ncp {
    label: String,
    role: String,
    rev: String,
    path: PathBuf,
    expect: BTreeMap<String, bool>,
}

/// One NCP binary as a process on stdin/stdout. A process that exits (a
/// `SYS_RESET`) or is killed (a power cycle) is started again, factory-new:
/// its RAM stores are gone, like a replaced NCP.
struct Proc {
    shared: Arc<ProcShared>,
}

struct ProcShared {
    path: PathBuf,
    args: Vec<String>,
    log: PathBuf,
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
    /// Where the bytes of every generation go: the current host's receive half.
    sink: Mutex<Option<Sender<Vec<u8>>>>,
    generation: AtomicU32,
    stopping: AtomicBool,
}

impl ProcShared {
    fn spawn(self: &Arc<Self>) -> io::Result<()> {
        let log = File::options().create(true).append(true).open(&self.log)?;
        let mut child = Command::new(&self.path)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()?;
        let mut stdout = child.stdout.take().expect("piped");
        *self.stdin.lock().unwrap() = child.stdin.take();
        *self.child.lock().unwrap() = Some(child);
        self.generation.fetch_add(1, Ordering::SeqCst);
        let me = self.clone();
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        if let Some(sink) = me.sink.lock().unwrap().as_ref() {
                            let _ = sink.send(buf[..n].to_vec());
                        }
                    }
                }
            }
        });
        Ok(())
    }
}

impl Proc {
    fn start(ncp: &Ncp, log: PathBuf) -> io::Result<Self> {
        let shared = Arc::new(ProcShared {
            path: ncp.path.clone(),
            args: ["--label", &ncp.label, "--air", "router"]
                .into_iter()
                .map(String::from)
                // The NCP stack's own log in its stderr file.
                .chain(
                    std::env::var("ZRHP_SKEW_NCP_LOG")
                        .ok()
                        .into_iter()
                        .flat_map(|l| ["--log".into(), l]),
                )
                .collect(),
            log,
            stdin: Mutex::new(None),
            child: Mutex::new(None),
            sink: Mutex::new(None),
            generation: AtomicU32::new(0),
            stopping: AtomicBool::new(false),
        });
        shared.spawn()?;
        let sup = shared.clone();
        thread::spawn(move || {
            while !sup.stopping.load(Ordering::SeqCst) {
                let exited = sup
                    .child
                    .lock()
                    .unwrap()
                    .as_mut()
                    .is_some_and(|c| c.try_wait().ok().flatten().is_some());
                if exited && !sup.stopping.load(Ordering::SeqCst) && sup.spawn().is_err() {
                    return;
                }
                thread::sleep(Duration::from_millis(5));
            }
        });
        Ok(Self { shared })
    }

    /// A host link to the process: the receive half takes over from the
    /// previous one (a restarted host).
    fn ports(&self) -> (ProcRx, ProcTx) {
        let (tx, rx) = mpsc::channel();
        *self.shared.sink.lock().unwrap() = Some(tx);
        (
            ProcRx {
                rx,
                pending: Vec::new(),
            },
            ProcTx {
                shared: self.shared.clone(),
            },
        )
    }

    fn generation(&self) -> u32 {
        self.shared.generation.load(Ordering::SeqCst)
    }

    /// Power-cycle the NCP: kill it; the supervisor starts it again.
    fn power_cycle(&self) -> u32 {
        let generation = self.generation();
        if let Some(child) = self.shared.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
        let t = Instant::now();
        while self.generation() == generation && t.elapsed() < T {
            thread::sleep(Duration::from_millis(2));
        }
        self.generation()
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        *self.shared.stdin.lock().unwrap() = None;
        if let Some(mut child) = self.shared.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct ProcRx {
    rx: Receiver<Vec<u8>>,
    pending: Vec<u8>,
}

impl PortRx for ProcRx {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        if self.pending.is_empty() {
            match self.rx.recv_timeout(timeout) {
                Ok(chunk) => self.pending = chunk,
                Err(RecvTimeoutError::Timeout) => return Ok(0),
                Err(RecvTimeoutError::Disconnected) => {
                    thread::sleep(timeout);
                    return Ok(0);
                }
            }
        }
        while let Ok(chunk) = self.rx.try_recv() {
            self.pending.extend_from_slice(&chunk);
        }
        let n = buf.len().min(self.pending.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

struct ProcTx {
    shared: Arc<ProcShared>,
}

impl PortTx for ProcTx {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        // Bytes to an NCP that is down are lost, as on a UART.
        if let Some(stdin) = self.shared.stdin.lock().unwrap().as_mut() {
            let _ = stdin.write_all(data).and_then(|()| stdin.flush());
        }
        Ok(())
    }
    fn set_line(&mut self, _line: Line) -> io::Result<()> {
        Ok(())
    }
}

// ── The host side ──────────────────────────────────────────────────────

/// The host store's flash, shared by the hubs of one run (a host restart).
#[derive(Clone)]
struct SharedFlash(Arc<Mutex<MemFlash>>);

impl Flash for SharedFlash {
    fn sector_size(&self) -> u32 {
        self.0.lock().unwrap().sector_size()
    }
    fn sectors(&self) -> u32 {
        self.0.lock().unwrap().sectors()
    }
    fn read(&mut self, o: u32, b: &mut [u8]) -> io::Result<()> {
        self.0.lock().unwrap().read(o, b)
    }
    fn write(&mut self, o: u32, d: &[u8]) -> io::Result<()> {
        self.0.lock().unwrap().write(o, d)
    }
    fn erase(&mut self, s: u32) -> io::Result<()> {
        self.0.lock().unwrap().erase(s)
    }
}

fn rng() -> Rng {
    let n = Arc::new(AtomicU32::new(0x2545_F491));
    Arc::new(move |buf: &mut [u8]| {
        for b in buf {
            let x = n.fetch_add(0x9E37_79B9, Ordering::Relaxed);
            *b = (x >> 13) as u8 ^ (x >> 24) as u8;
        }
    })
}

/// A hub (host core and coordinator backend) on one NCP process.
struct Host {
    hub: Hub,
    coord: ZrhpCoordinator,
    queue: Arc<EventQueue>,
    events: Vec<CoordEvent>,
    /// Message IDs of every NCP event the host core received.
    seen: Arc<Mutex<Vec<u16>>>,
}

impl Host {
    fn start(proc: &Proc, flash: &SharedFlash) -> Result<Self, String> {
        let (rx, tx) = proc.ports();
        let mut cfg = HubConfig::default();
        cfg.driver.lines = vec![Line::BR_DEFAULT];
        let store = Store::open(Box::new(flash.clone())).map_err(|e| format!("store: {e}"))?;
        let hub = Hub::start(cfg, rx, tx, None, store, rng());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        hub.subscribe_into(Box::new(move |m, _| {
            log.lock().unwrap().push(m.msg_id);
            true
        }));
        let queue = Arc::new(EventQueue::new(hub_coord::EVENT_SLOTS, Box::new(|| {})));
        let coord = ZrhpCoordinator::start(
            hub.clone(),
            BackendConfig {
                endpoints: vec![EndpointConfig {
                    ep: 1,
                    profile: 0x0104,
                    device_id: 0x0005,
                    version: 0,
                    in_clusters: vec![0x0000],
                    out_clusters: vec![0x0006],
                }],
            },
            queue.clone(),
        );
        Ok(Self {
            hub,
            coord,
            queue,
            events: Vec::new(),
            seen,
        })
    }

    fn stop(self) {
        drop(self.coord);
        self.hub.shutdown();
    }

    fn drain(&mut self) {
        let events = &mut self.events;
        self.queue.drain(usize::MAX, |e| events.push(e));
    }

    /// Waits for an event `pick` returns something for (also one already
    /// collected from `from` on).
    fn wait<R>(
        &mut self,
        from: usize,
        timeout: Duration,
        what: &str,
        pick: impl Fn(&CoordEvent) -> Option<R>,
    ) -> Result<R, String> {
        let t = Instant::now();
        loop {
            self.drain();
            if let Some(found) = self.events[from.min(self.events.len())..]
                .iter()
                .find_map(&pick)
            {
                return Ok(found);
            }
            ensure!(t.elapsed() < timeout, "no {what} within {timeout:?}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_session_up(&mut self, from: usize) -> Result<u32, String> {
        self.wait(from, T, "session Up", |e| match e {
            CoordEvent::Session(s) => match &**s {
                SessionEvent::Up { epoch, .. } => Some(*epoch),
                _ => None,
            },
            _ => None,
        })
    }

    fn submit(&mut self, req: Request) -> Result<RequestId, String> {
        self.coord
            .submit(req, None)
            .map_err(|e| format!("submit refused: {e:?}"))
    }

    /// The terminal of each of `ids`, failing on a second one for any.
    fn terminals(&mut self, ids: &[RequestId], timeout: Duration) -> Result<Vec<Terminal>, String> {
        let t = Instant::now();
        loop {
            self.drain();
            let done = done_counts(&self.events);
            if ids.iter().all(|id| done.contains_key(id)) {
                break;
            }
            ensure!(
                t.elapsed() < timeout,
                "no terminal within {timeout:?} for {:?}",
                ids.iter()
                    .filter(|id| !done.contains_key(id))
                    .collect::<Vec<_>>()
            );
            thread::sleep(Duration::from_millis(10));
        }
        // A late duplicate would come soon after.
        thread::sleep(Duration::from_millis(1500));
        self.drain();
        let done = done_counts(&self.events);
        let mut out = Vec::new();
        for id in ids {
            let all = &done[id];
            ensure!(
                all.len() == 1,
                "request {id:?} ended {} times: {all:?}",
                all.len()
            );
            out.push(all[0].clone());
        }
        Ok(out)
    }

    fn seen(&self, msg_id: u16) -> usize {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|&&m| m == msg_id)
            .count()
    }

    fn counters(&self, groups: u8) -> Result<BTreeMap<u16, u32>, String> {
        self.hub
            .diag_counters(groups)
            .map(|c| c.into_iter().collect())
            .map_err(|e| format!("DIAG_GET_COUNTERS: {e:?}"))
    }
}

fn done_counts(events: &[CoordEvent]) -> BTreeMap<RequestId, Vec<Terminal>> {
    let mut out: BTreeMap<RequestId, Vec<Terminal>> = BTreeMap::new();
    for e in events {
        if let CoordEvent::Done { id, t } = e {
            out.entry(*id).or_default().push(t.clone());
        }
    }
    out
}

fn on_off(dst: ApsDst, ack: bool, seq: u8) -> Request {
    Request::Aps(ApsRequest {
        dst,
        dst_ep: 1,
        src_ep: 1,
        profile: 0x0104,
        cluster: 0x0006,
        payload: vec![0x01, seq, 0x02],
        options: TxOptions {
            ack,
            ..TxOptions::default()
        },
    })
}

fn wait_until(timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let t = Instant::now();
    while !done() {
        if t.elapsed() >= timeout {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
    true
}

/// `n× Terminal` per kind.
fn summary(ts: &[Terminal]) -> String {
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for t in ts {
        *kinds.entry(format!("{t:?}")).or_default() += 1;
    }
    kinds
        .into_iter()
        .map(|(k, n)| format!("{n}× {k}"))
        .collect::<Vec<_>>()
        .join(", ")
}

// ── Scenarios ──────────────────────────────────────────────────────────

/// What a run of one NCP establishes for the later scenarios.
#[derive(Default)]
struct Net {
    router: Option<u16>,
    pan_id: u16,
    ext_pan_id: [u8; 8],
}

/// The NCP negotiates the capabilities its pin says; the host opts in to
/// what it consumes and only to what the NCP offers.
fn negotiation(ncp: &Ncp, host: &mut Host, facts: &mut BTreeMap<String, Value>) -> Outcome {
    ensure!(
        host.hub.wait_ready(T),
        "no NCP session ({:?})",
        host.hub.client().state()
    );
    let session = host.hub.client().session().ok_or("no session")?;
    let n = &session.negotiated;
    facts.insert("fw".into(), json!(n.fw));
    facts.insert("protocol".into(), json!(format!("{}.{}", n.major, n.minor)));
    facts.insert("ncp_caps".into(), json!(format!("{:#x}", n.ncp_caps)));
    facts.insert("host_caps".into(), json!(format!("{:#x}", n.host_caps)));
    let caps: BTreeMap<&str, bool> = CAPS
        .iter()
        .map(|&(name, bit)| (name, n.ncp_caps & bit != 0))
        .collect();
    facts.insert("caps".into(), json!(caps));
    ensure!(
        n.fw == format!("zrhp-skew-ncp/{}", ncp.label),
        "talking to {:?}",
        n.fw
    );
    ensure!(n.major == 1, "protocol {}.{}", n.major, n.minor);
    for (name, want) in &ncp.expect {
        let got = caps
            .get(name.as_str())
            .ok_or_else(|| format!("pin expects unknown capability {name}"))?;
        ensure!(got == want, "{name}: negotiated {got}, the pin says {want}");
    }
    ensure!(
        n.host_caps & HOST_ROUTE_RECORDS == 0 || n.ncp_caps & NCP_ROUTE_RECORDS != 0,
        "host opted in to Route Record events the NCP does not offer"
    );
    ensure!(
        (n.host_caps & HOST_CHILD_POLLS != 0) == (n.ncp_caps & NCP_CHILD_POLLS != 0),
        "child poll events: host_caps {:#x} for ncp_caps {:#x}",
        n.host_caps,
        n.ncp_caps
    );
    Ok(format!(
        "{} protocol {}.{}, ncp_caps {:#x}, host_caps {:#x}",
        n.fw, n.major, n.minor, n.ncp_caps, n.host_caps
    ))
}

/// Forms a network and lets the scripted router join; Route Records reach
/// the host only when both sides opted in, never otherwise.
fn route_records(host: &mut Host, net: &mut Net, facts: &mut BTreeMap<String, Value>) -> Outcome {
    let from = host.events.len();
    let formed = host
        .hub
        .form(FormRequest::default())
        .map_err(|e| format!("form: {e:?}"))?;
    net.pan_id = formed.pan_id;
    net.ext_pan_id = formed.ext_pan_id;
    host.wait_session_up(0)?;
    let id = host.submit(Request::PermitJoin {
        duration_s: 60,
        target: None,
        install_codes_only: false,
    })?;
    let t = host.terminals(&[id], T)?;
    ensure!(matches!(t[0], Terminal::Done(_)), "permit join: {:?}", t[0]);
    let (ieee, nwk) = host.wait(from, T, "DeviceJoined", |e| match e {
        CoordEvent::DeviceJoined { ieee, nwk, .. } => Some((*ieee, *nwk)),
        _ => None,
    })?;
    host.wait(from, T, "DeviceAuthorized", |e| match e {
        CoordEvent::DeviceAuthorized { nwk: n, .. } if *n == nwk => Some(()),
        _ => None,
    })?;
    net.router = Some(nwk);
    let session = host.hub.client().session().ok_or("no session")?;
    let (ncp_caps, host_caps) = (session.negotiated.ncp_caps, session.negotiated.host_caps);
    let opted_in = host_caps & HOST_ROUTE_RECORDS != 0 && ncp_caps & NCP_ROUTE_RECORDS != 0;
    // The router hands on its Route Records, one per 400 ms; an NCP
    // without the concentrator counter gets the same time.
    let counted = wait_until(Duration::from_secs(12), || {
        host.counters(GROUP_NWK)
            .ok()
            .and_then(|c| c.get(&COUNTER_RR_ACCEPTED).copied())
            .is_some_and(|n| n >= ROUTE_RECORDS)
    });
    if !counted {
        thread::sleep(Duration::from_secs(1));
    }
    let counters = host.counters(GROUP_NWK | GROUP_NCP)?;
    let accepted = counters.get(&COUNTER_RR_ACCEPTED).copied();
    let sent = counters.get(&COUNTER_RR_EVENTS).copied();
    host.drain();
    let events = host.seen(ids::EVT_ROUTE_RECORD);
    let coord_records: Vec<(u16, Vec<u16>)> = host.events[from..]
        .iter()
        .filter_map(|e| match e {
            CoordEvent::RouteRecord { src, relays } => Some((*src, relays.clone())),
            _ => None,
        })
        .collect();
    facts.insert(
        "route_records".into(),
        json!({"accepted": accepted, "events_sent": sent, "events_received": events,
               "engine_events": coord_records.len(), "host_opted_in": opted_in}),
    );
    if ncp_caps & NCP_ROUTE_RECORDS != 0 {
        ensure!(
            accepted.is_some_and(|n| n > 0),
            "the concentrator accepted no Route Record ({counters:?})"
        );
    }
    if opted_in {
        ensure!(events > 0, "opted in, but no EVT_ROUTE_RECORD");
        ensure!(
            sent == Some(events as u32),
            "the NCP sent {sent:?} EVT_ROUTE_RECORD, the host got {events}"
        );
        if let Some((src, relays)) = coord_records.first() {
            ensure!(*src == ED, "Route Record of 0x{src:04X}");
            ensure!(
                relays == &[R2, nwk] || relays == &[nwk],
                "relays {relays:04X?}, router 0x{nwk:04X}"
            );
        }
    } else {
        ensure!(
            events == 0,
            "{events} EVT_ROUTE_RECORD without the host's opt-in"
        );
        ensure!(
            sent.unwrap_or(0) == 0,
            "the NCP counted {sent:?} Route Record events"
        );
    }
    Ok(format!(
        "router 0x{nwk:04X} ({ieee:016X}) joined; Route Records accepted {accepted:?}, \
         EVT_ROUTE_RECORD sent {sent:?} / received {events}, engine events {}, host opted in: {opted_in}",
        coord_records.len()
    ))
}

/// Install codes follow capability bit 27. Without it an install code and
/// install-code-only joining are refused and joining stays closed; with it
/// the code is taken and joining opens to install codes only.
fn install_codes(host: &mut Host) -> Outcome {
    let session = host.hub.client().session().ok_or("no session")?;
    let keys = session.negotiated.ncp_caps & NCP_INSTALL_KEYS != 0;
    let close = host.submit(Request::PermitJoin {
        duration_s: 0,
        target: None,
        install_codes_only: false,
    })?;
    host.terminals(&[close], T)?;
    ensure!(
        wait_until(Duration::from_secs(5), || host.hub.status().permit_join_s
            == 0),
        "joining did not close"
    );
    // A made-up device and its install-code key.
    let added = ZrhpAdmin::new(host.hub.clone()).install_code_add(
        0x00A1_B2C3_D4E5_F607,
        [0x5A; 16],
        Duration::from_secs(600),
    );
    let request = Request::PermitJoin {
        duration_s: 30,
        target: None,
        install_codes_only: true,
    };
    let outcome = match host.coord.submit(request, None) {
        Err(e) => Err(format!("refused at submit: {e:?}")),
        Ok(id) => match host.terminals(&[id], T)?.remove(0) {
            Terminal::Done(_) => Ok(()),
            t => Err(format!("{t:?}")),
        },
    };
    thread::sleep(Duration::from_millis(500));
    let open_s = host.hub.status().permit_join_s;
    if keys {
        ensure!(
            added.is_ok(),
            "install code on an NCP with install keys: {added:?}"
        );
        ensure!(outcome.is_ok(), "install-code-only joining: {outcome:?}");
        ensure!(open_s > 0, "install-code-only joining did not open");
        let close = host.submit(Request::PermitJoin {
            duration_s: 0,
            target: None,
            install_codes_only: false,
        })?;
        host.terminals(&[close], T)?;
        return Ok(format!(
            "bit 27: the code taken, install-code-only joining open ({open_s} s)"
        ));
    }
    ensure!(
        added.is_err(),
        "an install code taken by an NCP without install keys"
    );
    let refused = outcome
        .err()
        .ok_or("install-code-only joining accepted by an NCP without install keys")?;
    ensure!(
        open_s == 0,
        "joining opened ({open_s} s) although install-code-only joining was refused"
    );
    Ok(format!(
        "no bit 27: the code refused ({:?}), install-code-only joining {refused}; joining stays closed",
        added.err()
    ))
}

/// A mix of APS requests: each ends exactly once, and an acknowledged
/// unicast the destination never acknowledges is never `Delivered`. (Which
/// terminal a success without an APS ACK gets is the backend's mapping,
/// reported, not checked.)
fn one_terminal(host: &mut Host, net: &Net) -> Outcome {
    let router = net.router.ok_or("no router joined")?;
    let reqs = [
        (
            "acked unicast to the router (it never ACKs)",
            on_off(ApsDst::Nwk(router), true, 1),
        ),
        (
            "acked unicast to the router (it never ACKs)",
            on_off(ApsDst::Nwk(router), true, 2),
        ),
        (
            "unacked unicast to the router",
            on_off(ApsDst::Nwk(router), false, 3),
        ),
        (
            "unacked unicast to the router",
            on_off(ApsDst::Nwk(router), false, 4),
        ),
        ("broadcast", on_off(ApsDst::Nwk(0xFFFD), false, 5)),
        ("groupcast", on_off(ApsDst::Group(0x2A2A), false, 6)),
        (
            "acked unicast to an unknown address",
            on_off(ApsDst::Nwk(0x7A7A), true, 7),
        ),
    ];
    let mut ids = Vec::new();
    for (_, req) in &reqs {
        ids.push(host.submit(req.clone())?);
    }
    let t = host.terminals(&ids, TERMINAL)?;
    for ((what, _), t) in reqs.iter().zip(&t) {
        ensure!(
            !matches!(t, Terminal::Cancelled | Terminal::Done(_)),
            "{what}: {t:?}"
        );
        ensure!(
            !what.starts_with("acked") || !matches!(t, Terminal::Delivered),
            "{what}: delivered"
        );
    }
    Ok(reqs
        .iter()
        .zip(&t)
        .map(|((what, _), t)| format!("{what}: {t:?}"))
        .collect::<Vec<_>>()
        .join("; "))
}

/// The host restarts (a new hub on the stored network, same NCP): it
/// resumes without forming, and requests flow.
fn resumed_connection(
    proc: &Proc,
    flash: &SharedFlash,
    host: Host,
    net: &Net,
) -> Result<(Host, String), String> {
    let generation = proc.generation();
    host.stop();
    let mut host = Host::start(proc, flash)?;
    ensure!(
        host.hub.wait_status(T, |s| s.ownership == Ownership::Owned),
        "after the host restart: {:?}",
        host.hub.status().ownership
    );
    let up = host.wait_session_up(0)?;
    let network = host.hub.status().network.ok_or("no NWK_GET_INFO")?;
    ensure!(
        network.pan_id == net.pan_id && network.ext_pan_id == net.ext_pan_id,
        "the network changed: PAN 0x{:04X}, was 0x{:04X}",
        network.pan_id,
        net.pan_id
    );
    ensure!(proc.generation() == generation, "the NCP restarted");
    let router = net.router.ok_or("no router joined")?;
    let id = host.submit(on_off(ApsDst::Nwk(router), false, 9))?;
    let t = host.terminals(&[id], TERMINAL)?;
    ensure!(
        matches!(t[0], Terminal::Sent | Terminal::Delivered),
        "unicast after the resume: {:?}",
        t[0]
    );
    Ok((
        host,
        format!(
            "owned, same PAN 0x{:04X}, session epoch {up}; unicast {:?}",
            net.pan_id, t[0]
        ),
    ))
}

/// Requests in flight across a host link reset (resynchronisation, the NCP
/// keeps its state) and across an NCP power cycle (factory-new NCP): each
/// ends exactly once; the hub forms no other network on its own.
fn session_reset(proc: &Proc, host: &mut Host, net: &Net) -> Outcome {
    let router = net.router.ok_or("no router joined")?;
    let batch = |host: &mut Host, base: u8| -> Result<Vec<RequestId>, String> {
        let mut ids = Vec::new();
        for i in 0..4 {
            ids.push(host.submit(on_off(ApsDst::Nwk(router), true, base + i))?);
        }
        for i in 4..6 {
            ids.push(host.submit(on_off(ApsDst::Nwk(router), false, base + i))?);
        }
        Ok(ids)
    };
    // 1. The host resynchronises its link mid-batch.
    let ids = batch(host, 0x20)?;
    thread::sleep(Duration::from_millis(30));
    host.hub.client().reopen();
    let resync = host.terminals(&ids, TERMINAL)?;
    ensure!(
        wait_until(T, || host.hub.client().state() == SessionState::Ready),
        "no session after the resync"
    );

    // 2. The NCP loses power mid-batch and comes back factory-new.
    let from = host.events.len();
    let cookie = host.hub.client().session().map(|s| s.link.peer_cookie);
    let ids = batch(host, 0x30)?;
    thread::sleep(Duration::from_millis(30));
    let generation = proc.power_cycle();
    let cycle = host.terminals(&ids, TERMINAL)?;
    host.wait(from, T, "session Down", |e| match e {
        CoordEvent::Session(s) if matches!(**s, SessionEvent::Down) => Some(()),
        _ => None,
    })?;
    host.wait_session_up(from)?;
    ensure!(
        host.hub.client().session().map(|s| s.link.peer_cookie) != cookie,
        "the same NCP session after the power cycle"
    );
    ensure!(
        host.hub.wait_status(T, |s| matches!(
            s.ownership,
            Ownership::Lost | Ownership::Owned
        )),
        "ownership {:?}",
        host.hub.status().ownership
    );
    let status = host.hub.status();
    if status.ownership == Ownership::Owned {
        let network = status.network.as_ref().ok_or("no NWK_GET_INFO")?;
        ensure!(
            network.pan_id == net.pan_id && network.ext_pan_id == net.ext_pan_id,
            "a different network after the power cycle: PAN 0x{:04X}",
            network.pan_id
        );
    }
    Ok(format!(
        "link resync: {}; NCP power cycle (process {generation}): {}; then ownership {:?}",
        summary(&resync),
        summary(&cycle),
        status.ownership
    ))
}

// ── The run ────────────────────────────────────────────────────────────

const SCENARIOS: [&str; 6] = [
    "negotiation",
    "route_records",
    "install_codes",
    "one_terminal_per_request",
    "resumed_connection",
    "session_reset_mid_operation",
];

struct Run<'a> {
    ncp: &'a Ncp,
    results: Vec<Value>,
    failed: Vec<String>,
}

impl Run<'_> {
    fn record(&mut self, scenario: &str, outcome: Outcome) -> bool {
        let ok = outcome.is_ok();
        let (result, detail) = match outcome {
            Ok(detail) => ("pass", detail),
            Err(why) => ("fail", why),
        };
        eprintln!("[{}] {scenario}: {result}: {detail}", self.ncp.label);
        if !ok {
            self.failed
                .push(format!("{} / {scenario}: {detail}", self.ncp.label));
        }
        self.results
            .push(json!({"scenario": scenario, "result": result, "detail": detail}));
        ok
    }

    /// A scenario that did not run is reported as such, never as a pass.
    fn not_run(&mut self, scenario: &str, why: &str) {
        eprintln!("[{}] {scenario}: not run: {why}", self.ncp.label);
        self.failed
            .push(format!("{} / {scenario}: not run ({why})", self.ncp.label));
        self.results
            .push(json!({"scenario": scenario, "result": "not run", "detail": why}));
    }

    fn ran(&self) -> usize {
        self.results.len()
    }
}

fn scenarios(run: &mut Run<'_>, proc: &Proc, facts: &mut BTreeMap<String, Value>) {
    let flash = SharedFlash(Arc::new(Mutex::new(MemFlash::new(32, 4096))));
    let mut host = match Host::start(proc, &flash) {
        Ok(host) => host,
        Err(why) => return run.not_run("negotiation", &why),
    };
    let mut net = Net::default();
    if !run.record("negotiation", negotiation(run.ncp, &mut host, facts))
        || !run.record("route_records", route_records(&mut host, &mut net, facts))
    {
        return host.stop();
    }
    run.record("install_codes", install_codes(&mut host));
    run.record("one_terminal_per_request", one_terminal(&mut host, &net));
    match resumed_connection(proc, &flash, host, &net) {
        Ok((mut host, detail)) => {
            run.record("resumed_connection", Ok(detail));
            run.record(
                "session_reset_mid_operation",
                session_reset(proc, &mut host, &net),
            );
            host.stop();
        }
        Err(why) => {
            run.record("resumed_connection", Err(why));
        }
    }
}

fn run_ncp(ncp: &Ncp, logs: &Path) -> (Value, Vec<String>) {
    let mut run = Run {
        ncp,
        results: Vec::new(),
        failed: Vec::new(),
    };
    let mut facts = BTreeMap::new();
    let log = logs.join(format!("{}.log", ncp.label));
    let _ = std::fs::remove_file(&log);
    let started = Instant::now();
    match Proc::start(ncp, log.clone()) {
        Ok(proc) => scenarios(&mut run, &proc, &mut facts),
        Err(e) => run.not_run(
            "negotiation",
            &format!("cannot start {}: {e}", ncp.path.display()),
        ),
    }
    for scenario in &SCENARIOS[run.ran()..] {
        run.not_run(scenario, "an earlier step failed");
    }
    let report = json!({
        "label": ncp.label,
        "role": ncp.role,
        "rev": ncp.rev,
        "seconds": started.elapsed().as_secs(),
        "facts": facts,
        "log": log.file_name().map(|n| n.to_string_lossy().into_owned()),
        "scenarios": run.results,
    });
    (report, run.failed)
}

fn load_ncps(path: &Path) -> Vec<Ncp> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let list: Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let ncps = list["ncps"]
        .as_array()
        .unwrap_or_else(|| panic!("{}: no ncps", path.display()));
    assert!(
        !ncps.is_empty(),
        "{}: no NCPs to run against",
        path.display()
    );
    ncps.iter()
        .map(|n| Ncp {
            label: n["label"].as_str().expect("label").to_owned(),
            role: n["role"].as_str().unwrap_or("").to_owned(),
            rev: n["rev"].as_str().unwrap_or("").to_owned(),
            path: PathBuf::from(n["path"].as_str().expect("path")),
            expect: n["expect"]
                .as_object()
                .map(|o| {
                    o.iter()
                        .filter_map(|(k, v)| Some((k.clone(), v.as_bool()?)))
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect()
}

#[test]
#[ignore = "needs the NCPs of tools/zrhp-skew/build-ncps.py (ZRHP_SKEW_NCPS)"]
fn version_skew() {
    let list = PathBuf::from(
        std::env::var_os("ZRHP_SKEW_NCPS")
            .expect("ZRHP_SKEW_NCPS: the ncps.json tools/zrhp-skew/build-ncps.py wrote"),
    );
    // Relative to the workspace (cargo runs the test in the crate's directory).
    let list = if list.is_relative() {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(list)
    } else {
        list
    };
    let ncps = load_ncps(&list);
    let dir = list.parent().unwrap_or(Path::new(".")).to_path_buf();
    let report_path = std::env::var_os("ZRHP_SKEW_REPORT")
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join("report.json"));
    let mut runs = Vec::new();
    let mut failed = Vec::new();
    for ncp in &ncps {
        let (report, f) = run_ncp(ncp, &dir);
        runs.push(report);
        failed.extend(f);
    }
    let hub_commit = std::env::var("GITHUB_SHA").ok().or_else(|| {
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    });
    let report = json!({
        "schema": 1,
        "hub_commit": hub_commit,
        "scenarios": SCENARIOS,
        "ncps": runs,
    });
    if let Some(parent) = report_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(
        &report_path,
        serde_json::to_string_pretty(&report).unwrap() + "\n",
    )
    .unwrap_or_else(|e| panic!("{}: {e}", report_path.display()));
    eprintln!("report: {}", report_path.display());
    assert!(
        failed.is_empty(),
        "version skew failures:\n{}",
        failed.join("\n")
    );
}
